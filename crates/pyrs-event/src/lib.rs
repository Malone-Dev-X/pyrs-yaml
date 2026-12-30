//! # pyrs-event
//!
//! The event vocabulary the document stream is described in: `StreamStart` / `StreamEnd`,
//! `DocumentStart` / `DocumentEnd`, scalar, mapping and sequence open/close, alias, and comment.
//! It sits beside `pyrs-ast` - the node model - and,
//! like it, is `no_std` + `alloc` and free of any format engine's own types.
//!
//! ## What this crate is now
//!
//! The shape is YAML's, moved verbatim out of `crates/pyrs-yaml-core/src/parser/stream.rs`, and the
//! sequence that had to prove it was neutral rather than merely renamed is finished: `pyrs-json`
//! walks its own scanner into these events, `pyrs-toml` projects them from the intermediate
//! representation its AST route already builds, a fuzz target plus a deterministic seed corpus
//! replay both walks against the tree on every `cargo nextest`, and one Python-facing verb reads all
//! three formats. So the fields below are answered by two producers rather than asserted.
//!
//! What that measured: `anchor` and `Alias` stayed YAML's own — the other two never emit them, and
//! `tag` turned out to generalise, because TOML arrives with `!!timestamp` / `!time` and `!!int`,
//! exactly what its tree stores. `style` reports whatever a given engine remembers, which
//! is why a TOML literal and a basic string read alike. Positions are the producer's to carry: a
//! close event's offset exists in the stream and nowhere else, and a header's key precedes the
//! `MappingStart` it opens.
//!
//! The limit this crate was measured against is now closed: a note carries *two* facts instead of
//! one boolean read two ways. `Comment::owns_line` is the source fact — whether the source gave
//! the note a line of its own — and `Comment::owner` is the placement the tree files it under,
//! expressed as the node the note rides relative to the consumer's own build order. A consumer
//! that rebuilds a tree from a stream can therefore put every note back in the slot it came from
//! — `docs/dev/event-stream.md` carries the decision and the gate that holds it.

#![no_std]

extern crate alloc;

use alloc::borrow::Cow;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ops::ControlFlow;
use pyrs_ast::ast::{ScalarStyle, Tag};

/// One event of a document stream, with the source position it names.
///
/// The scalar text borrows from the parsed source (`Cow<'a, str>`) and owns only what a decoder
/// had to produce — a double-quoted value with escapes arrives already decoded and owned, a plain
/// or block value is a slice of the input. `into_owned` is the escape hatch for an owner that
/// cannot carry the lifetime, which is what the Python boundary needs.
///
/// `line`/`column` answer *where a reader is*; `offset`/`end` answer *which bytes it read*. The two
/// are the same position said in two units, and both are the producer's to report: a consumer that
/// replays or resumes a stream needs the byte, because that is what a file can be seeked to, while
/// a diagnostic needs the line and column.
///
/// `offset..end` is the event's own source range. It is empty where the producer's record carries a
/// position but no text — a TOML event (its IR keeps starts, not ends), a block container's close
/// (granit puts it on the token that follows the container), and a document or stream marker at the
/// edge of the input. It is never reversed, and it always falls on character boundaries, so slicing
/// the source with it cannot panic. Where the range is non-empty it is the token the event names,
/// not the node's whole subtree: a `MappingStart` covers the opening `{` of a flow mapping and
/// nothing of its members, because a producer that streams cannot know where its collection ends
/// without buffering every event after it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamEvent<'a> {
    /// The type of event that occurred.
    pub event_type: StreamEventType<'a>,
    /// The line number (0-indexed) where the event starts.
    pub line: usize,
    /// The column number (0-indexed, counted in characters) where the event starts.
    pub column: usize,
    /// The byte offset of the event's first source byte.
    pub offset: usize,
    /// One past the event's last source byte; equal to `offset` when the event names no text.
    pub end: usize,
}

impl StreamEvent<'_> {
    /// Copy out of the source this event borrows, yielding an event that owns its text.
    pub fn into_owned(self) -> StreamEvent<'static> {
        StreamEvent {
            event_type: self.event_type.into_owned(),
            line: self.line,
            column: self.column,
            offset: self.offset,
            end: self.end,
        }
    }
}

/// Where a producer sends the events it emits.
///
/// This is the abstraction that makes a synchronous producer cancellable without a runtime: the
/// producer owns the loop, the consumer answers each event, and `Break` turns the loop's own next
/// check into an early exit. A `Vec` implements it by collecting; a closure implements it by
/// deciding.
///
/// A producer that receives `Break` stops before the event it would have emitted next, so
/// `DocumentEnd` and `StreamEnd` are never delivered on that path — the consumer said it did not
/// want the rest. What the consumer can stop is one fact per producer and each entry point says
/// which: a producer that walks the source while emitting stops the walk itself, while one that
/// projects events from a tree built first stops the emission and not the build.
pub trait EventSink<'a> {
    /// Receive one event. `Break` asks the producer to stop emitting.
    fn event(&mut self, event: StreamEvent<'a>) -> ControlFlow<()>;
}

impl<'a> EventSink<'a> for Vec<StreamEvent<'a>> {
    fn event(&mut self, event: StreamEvent<'a>) -> ControlFlow<()> {
        self.push(event);
        ControlFlow::Continue(())
    }
}

impl<'a, F> EventSink<'a> for F
where
    F: FnMut(StreamEvent<'a>) -> ControlFlow<()>,
{
    fn event(&mut self, event: StreamEvent<'a>) -> ControlFlow<()> {
        self(event)
    }
}

/// Which node a note is filed under, and in which of its two slots.
///
/// The tree files every note in one of two slots: the node's *leading* list, for a note that
/// precedes the node, and the node's *inline* slot, for a note that rides the node's own line.
/// The stream reports the same placement, but the consumer that rebuilds a tree sees the nodes
/// in the order the producer emitted them, so "precedes" and "rides" have to be said relative to
/// that order rather than relative to the source text.
///
/// Hence two axes: the direction and the slot.
///
/// - `Following*` — the note belongs to the node the consumer builds **next**.
/// - `Preceding*` — the note belongs to the node the consumer built **last**.
///
/// The direction is what removes the ambiguity the source text cannot: a note between a key and
/// its value is written *before* the value, but the tree files it under the value, and a note
/// after a value but before the next key is written *after* the value yet still belongs to the
/// next key. Only the producer knows which node it filed the note under, so only the producer
/// can answer, and it answers in the consumer's build order.
///
/// The slot is the tree's own two-slot model, so a consumer that rebuilds a tree puts the note
/// back where the tree had it — `pyrs_ast::ast::CustomNode` keeps that model unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum NoteOwner {
    /// The leading list of the node that follows — the consumer builds it next.
    FollowingLeading,
    /// The inline slot of the node that follows — the consumer builds it next.
    FollowingInline,
    /// The leading list of the node that precedes — the consumer built it last.
    PrecedingLeading,
    /// The inline slot of the node that precedes — the consumer built it last.
    PrecedingInline,
}

impl NoteOwner {
    /// Whether this owner points at the node the consumer has not built yet.
    pub fn is_following(self) -> bool {
        matches!(
            self,
            NoteOwner::FollowingLeading | NoteOwner::FollowingInline
        )
    }

    /// Whether this owner points at the node the consumer built last.
    pub fn is_preceding(self) -> bool {
        !self.is_following()
    }

    /// Whether this owner names the node's leading list rather than its inline slot.
    pub fn is_leading(self) -> bool {
        matches!(
            self,
            NoteOwner::FollowingLeading | NoteOwner::PrecedingLeading
        )
    }

    /// Whether this owner names the node's inline slot rather than its leading list.
    pub fn is_inline(self) -> bool {
        !self.is_leading()
    }
}

/// The type of a streaming YAML event, representing a single occurrence
/// in the YAML document stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamEventType<'a> {
    /// The beginning of the YAML stream.
    StreamStart,
    /// The end of the YAML stream.
    StreamEnd,
    /// The beginning of a YAML document.
    DocumentStart,
    /// The end of a YAML document.
    DocumentEnd,
    /// A scalar value.
    Scalar {
        /// The scalar text, borrowed from the source unless a decode produced it.
        value: Cow<'a, str>,
        /// The scalar style (plain, quoted, literal, folded).
        style: ScalarStyle,
        /// The anchor name, if present.
        anchor: Option<String>,
        /// The YAML tag, if present.
        tag: Option<Tag>,
    },
    /// The beginning of a mapping node.
    MappingStart {
        /// The anchor name, if present.
        anchor: Option<String>,
        /// The YAML tag, if present.
        tag: Option<Tag>,
        /// Whether the source opened the mapping with flow notation (`{...}`).
        ///
        /// A producer whose grammar has no block/flow distinction reports `false`:
        /// this is a fact the producer was handed, not a style the vocabulary invents.
        flow: bool,
    },
    /// The end of a mapping node.
    MappingEnd,
    /// The beginning of a sequence node.
    SequenceStart {
        /// The anchor name, if present.
        anchor: Option<String>,
        /// The YAML tag, if present.
        tag: Option<Tag>,
        /// Whether the source opened the sequence with flow notation (`[...]`).
        flow: bool,
    },
    /// The end of a sequence node.
    SequenceEnd,
    /// An alias reference.
    Alias {
        /// The alias name.
        name: String,
    },
    /// A comment line or inline comment.
    Comment {
        /// The comment text (without the `#` prefix and leading space).
        text: Arc<str>,
        /// Whether the source gave this note a line of its own.
        ///
        /// This is the *source fact*, and it is what the old single `standalone` flag was read as
        /// on the stream side: a note the source wrote on a line by itself (`true`) against one it
        /// wrote at the end of a line that carries something else (`false`).
        owns_line: bool,
        /// Which node the note is filed under, and in which of its two slots.
        ///
        /// This is the *placement*, and it is what the old single `standalone` flag was read as on
        /// the tree side: the tree files a note in the leading list of the node that follows it or
        /// in the inline slot of the node it rides. The two questions are not the same question —
        /// two same-line notes cannot share one inline slot, so the tree files them in the leading
        /// list instead — which is why one boolean could not carry both.
        owner: NoteOwner,
    },
}

impl StreamEventType<'_> {
    /// Own every text this variant carries, dropping the borrow on the source.
    ///
    /// Only the scalar has anything to do: an anchor name is recovered from the source by the
    /// producer (granit hands out a numeric id, never the name) and a comment text is already
    /// shared through `Arc<str>`, so both are owned where they are built.
    pub fn into_owned(self) -> StreamEventType<'static> {
        match self {
            StreamEventType::Scalar {
                value,
                style,
                anchor,
                tag,
            } => StreamEventType::Scalar {
                value: Cow::Owned(value.into_owned()),
                style,
                anchor,
                tag,
            },
            StreamEventType::MappingStart { anchor, tag, flow } => {
                StreamEventType::MappingStart { anchor, tag, flow }
            }
            StreamEventType::SequenceStart { anchor, tag, flow } => {
                StreamEventType::SequenceStart { anchor, tag, flow }
            }
            StreamEventType::Alias { name } => StreamEventType::Alias { name },
            StreamEventType::Comment {
                text,
                owns_line,
                owner,
            } => StreamEventType::Comment {
                text,
                owns_line,
                owner,
            },
            StreamEventType::StreamStart => StreamEventType::StreamStart,
            StreamEventType::StreamEnd => StreamEventType::StreamEnd,
            StreamEventType::DocumentStart => StreamEventType::DocumentStart,
            StreamEventType::DocumentEnd => StreamEventType::DocumentEnd,
            StreamEventType::MappingEnd => StreamEventType::MappingEnd,
            StreamEventType::SequenceEnd => StreamEventType::SequenceEnd,
        }
    }
}

/// The line/column machinery a producer needs in order to report positions.
///
/// A tokenizer moves through byte offsets; the vocabulary reports the granit convention the YAML
/// engine already hands out - a 0-indexed line and a column counted in characters from the start of
/// that line. So each producer converts, and the conversion is the same arithmetic. One pass over
/// the source indexes its line starts, and a cursor makes the producer's own stream - which arrives
/// in source order - cost one pass over the text for the whole stream, no matter how many events it
/// reports. Counting from the line start per event instead was quadratic on a one-line document.
///
/// Lines break at `\n`, because that is what both engines' own diagnostics count: `err` in
/// `pyrs-json` and `err_at` in `pyrs-toml`, so an event and the error for the same byte never
/// disagree about where they sit.
pub struct LineTable<'a> {
    text: &'a str,
    starts: Vec<usize>,
    /// The last answered position and its `(line, column)`: events arrive in source order, so a
    /// producer's whole stream costs one pass over the text instead of one pass per event.
    cursor: Cursor,
    /// Characters stepped over by the cursor, so a test can prove the sweep is linear. Counted in
    /// every build - the increment is one add on the path the cursor is already walking.
    visited: usize,
}

/// Where the last [`LineTable::line_col`] answer left off.
#[derive(Clone, Copy)]
struct Cursor {
    pos: usize,
    line: usize,
    column: usize,
}

impl<'a> LineTable<'a> {
    /// Index the line starts of `text`.
    pub fn new(text: &'a str) -> Self {
        let bytes = text.as_bytes();
        let mut starts = Vec::with_capacity(8);
        starts.push(0usize);
        // A ``\n`` byte cannot hide inside a multi-byte character - continuation bytes are all at or
        // above 0x80 - so the line starts need no UTF-8 awareness and can be found eight bytes a
        // time. The scalar walk this replaces cost 18.90% of the long-value line scenario's own
        // instructions on the enforcing image.
        let mut at = 0usize;
        while at + 8 <= bytes.len() {
            if let Ok(chunk) = <[u8; 8]>::try_from(&bytes[at..at + 8]) {
                let mut mask = newline_lanes(u64::from_le_bytes(chunk), at, bytes);
                while mask != 0 {
                    starts.push(at + (mask.trailing_zeros() as usize) / 8 + 1);
                    mask &= mask - 1;
                }
            }
            at += 8;
        }
        while at < bytes.len() {
            if bytes[at] == b'\n' {
                starts.push(at + 1);
            }
            at += 1;
        }
        Self {
            text,
            starts,
            cursor: Cursor {
                pos: 0,
                line: 0,
                column: 0,
            },
            visited: 0,
        }
    }

    /// The 0-indexed `(line, column)` pair of a byte offset, the column counted in characters.
    ///
    /// An offset at or past the end of the source is clamped, and one that falls inside a
    /// multi-byte character is snapped down to that character's start: a producer that stopped
    /// mid-code point reports a position rather than panicking.
    ///
    /// A position at or after the last answer advances the cursor across the bytes in between. A
    /// position *before* it re-derives the answer from the line start, which costs that line's
    /// length and leaves the cursor there; no producer reports out of order today, and the fallback
    /// is what keeps the answers right if one starts to.
    pub fn line_col(&mut self, pos: usize) -> (usize, usize) {
        let pos = pos.min(self.text.len());
        if pos < self.cursor.pos {
            return self.recompute(pos);
        }
        let bytes = self.text.as_bytes();
        let (mut at, mut line, mut column) =
            (self.cursor.pos, self.cursor.line, self.cursor.column);
        let mut visited = 0usize;
        // Eight bytes at a time while all eight are single-width, so the column can advance by the
        // byte count instead of one step per character. On the enforcing image this walk read
        // 51.79% of the long-value and 21.09% of the short-value line scenario's own instructions
        // (`docs/dev/perf.md`); a word holding any byte at or above 0x80 is left to it, because its
        // characters may be two to four bytes wide.
        while at + 8 <= pos {
            let Ok(chunk) = <[u8; 8]>::try_from(&bytes[at..at + 8]) else {
                break;
            };
            let word = u64::from_le_bytes(chunk);
            if word & HIGH_BYTES != 0 {
                break;
            }
            let lanes = newline_lanes(word, at, bytes);
            if lanes == 0 {
                column += 8;
            } else {
                line += lanes.count_ones() as usize;
                // The highest set lane is the line the cursor ends on: every byte after it, up to
                // the end of the word, sits on that line.
                column = 7 - (63 - lanes.leading_zeros() as usize) / 8;
            }
            at += 8;
            visited += 8;
        }
        while at < pos {
            let step = utf8_len(bytes[at]);
            if at + step > pos {
                break;
            }
            if bytes[at] == b'\n' {
                line += 1;
                column = 0;
            } else {
                column += 1;
            }
            at += step;
            visited += 1;
        }
        self.cursor = Cursor {
            pos: at,
            line,
            column,
        };
        self.visited += visited;
        (line, column)
    }

    /// Characters the cursor has stepped over since construction.
    pub fn visited(&self) -> usize {
        self.visited
    }

    /// The slow path: a position behind the cursor, answered by counting from its line's start.
    fn recompute(&mut self, pos: usize) -> (usize, usize) {
        let line = self
            .starts
            .partition_point(|&start| start <= pos)
            .saturating_sub(1);
        let start = self.starts[line];
        let cut = floor_char_boundary(self.text, pos.max(start));
        let column = self.text[start..cut].chars().count();
        self.cursor = Cursor {
            pos: cut,
            line,
            column,
        };
        (line, column)
    }
}

/// The high bit of every byte lane, used to spot a lane that has been shifted into it.
const HIGH_BYTES: u64 = 0x8080_8080_8080_8080;
/// One per byte lane, so a subtract borrows across a whole word at once.
const LANE_ONES: u64 = 0x0101_0101_0101_0101;
/// `\n` in every lane, so XOR makes the lanes that held one read as zero.
const NEWLINE_LANES: u64 = 0x0A0A_0A0A_0A0A_0A0A;

/// The high bit of each lane of `word` whose byte was zero.
///
/// The subtract borrows out of every non-zero lane into the one above it; `!word` then clears the
/// lanes that had a high bit of their own, leaving exactly the zero lanes. Standard word-at-a-time
/// string search, in core with no dependency and no unsafe.
#[inline]
fn zero_lanes(word: u64) -> u64 {
    word.wrapping_sub(LANE_ONES) & !word & HIGH_BYTES
}

/// The lanes of `word` that hold a line-feed byte, one high bit each, checked against the source.
///
/// The zero-lane test over-reports: a borrow out of a zero lane can turn the lane above it into
/// `0xFF`, and `0x01` followed by a `0x00` therefore reads as a break too. Checking the few
/// candidates against the byte they claim is what makes the answer exact, and it runs only on a word
/// that has a candidate - every word without one still costs the single test.
#[inline]
fn newline_lanes(word: u64, base: usize, bytes: &[u8]) -> u64 {
    let mut candidates = zero_lanes(word ^ NEWLINE_LANES);
    let mut lanes = 0u64;
    while candidates != 0 {
        let bit = candidates.trailing_zeros();
        if bytes.get(base + (bit / 8) as usize) == Some(&b'\n') {
            lanes |= 1 << bit;
        }
        candidates &= candidates - 1;
    }
    lanes
}

/// The byte length a UTF-8 character starting with `first` occupies.
fn utf8_len(first: u8) -> usize {
    match first {
        0x00..=0x7F => 1,
        0xC0..=0xDF => 2,
        0xE0..=0xEF => 3,
        _ => 4,
    }
}

/// Stable equivalent of `str::floor_char_boundary` (unstable on `str`).
fn floor_char_boundary(s: &str, index: usize) -> usize {
    if index >= s.len() {
        return s.len();
    }
    let mut i = index;
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

#[cfg(test)]
mod tests;
