use crate::ast::{NodeMap, ScalarStyle, Tag};
use crate::parser::yaml::anchor_name_within;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use granit_parser::{
    Event, Parser as SaphyrParser, ScalarStyle as SaphyrScalarStyle, Span, SpannedEventReceiver,
    StructureStyle,
};

pub use pyrs_event::{EventSink, NoteOwner, StreamEvent, StreamEventType};

/// A note that has been read but not yet placed: it will lead the next node
/// the consumer builds.
struct PendingNote {
    /// The note's text, sanitised the way the tree sanitises it.
    text: Arc<str>,
    /// Whether the source gave the note a line of its own.
    owns_line: bool,
    /// The note's own place in the source, kept so the event carries it.
    line: usize,
    column: usize,
    /// The note's byte extent, kept for the same reason.
    offset: usize,
    end: usize,
}

/// Where a same-line note lands, in the vocabulary's terms.
enum InlineBinding {
    /// The note trails the node the consumer built last, in its inline slot.
    Preceding,
    /// The note leads the container the consumer built last, in its leading list.
    PrecedingLeading,
    /// The note annotates a node that has not been built yet.
    Following,
}

/// Event receiver that collects `StreamEvent`s from granit-parser.
///
/// Mirrors the pattern used by `AstReceiver` in `parser::mod.rs` but
/// emits lightweight structural events instead of building an AST.
///
/// A note is reported with the two facts the tree knows separately: whether
/// the source gave it a line of its own (`owns_line`), and where the tree
/// files it (`owner`). The tree's own reader is the reference for the second
/// one, so a note that trails the node before it and a note that leads the
/// node after it are told apart even though the source reads alike.
pub struct StreamReceiver<'a> {
    /// Raw source text, needed to read an anchored node's `&name` back at its
    /// span (granit surfaces only the numeric anchor id, never the name).
    yaml_text: &'a str,
    /// Char-index to byte-offset table for non-ASCII input (`None` when ASCII,
    /// so a span char index is already a byte offset).
    char_offsets: Option<Vec<usize>>,
    events: Vec<StreamEvent<'a>>,
    /// Notes read but not yet placed: each leads the next node the consumer
    /// builds.
    ///
    /// A stack rather than a single slot, because a document may stack any
    /// number of comment lines above one key and the single slot kept only the
    /// last of them - a loss the tree does not have.
    pending_notes: Vec<PendingNote>,
    /// Whether the source can hold a note at all.
    ///
    /// Everything below - the pending stack, the node the consumer built last,
    /// the root, the document's end - is only ever read when a note arrives,
    /// and a YAML note starts with `#`, so a source without one cannot produce
    /// a note and the placement machine is dead weight for it. One pass over
    /// the source buys that answer, and it is the same laziness the tree's own
    /// reader has: `AstReceiver` touches a note only when granit hands it one.
    ///
    /// The pass is a scalar byte loop, and the two spellings of the question
    /// are the same loop: `str::contains` and `as_bytes().contains` measured
    /// 252,210,277 instructions each over `stream_medium`'s 2000 parses, the
    /// two builds agreeing to the instruction. An earlier version of this
    /// comment called the `str` form the standard library's vectorised search
    /// and put its cost at "less than a tenth" of the byte-slice form; the
    /// measurement says otherwise, and the claim is withdrawn.
    ///
    /// What the pass costs and what it buys, measured on one tree by rewriting
    /// this line four ways and reading `stream_medium` (a 298-byte document
    /// with no note) once per rewrite:
    ///
    /// - the pass over the document: 483 instructions per parse (966,000 over
    ///   2000 parses, about 1.6 per byte);
    /// - the placement machine it skips: 1,624 instructions per parse;
    /// - so the gate pays for itself by 1,141 instructions per parse, and the
    ///   price of the gate is the scan - not the difference between the two
    ///   `contains` spellings, which is zero.
    has_notes: bool,
    /// The byte end of the node the consumer built last: the candidate a
    /// same-line note binds to.
    last_node_end: Option<usize>,
    /// Whether that node already carries an inline note.
    last_node_noted: bool,
    /// Whether that node is a container the reader has not filled yet.
    last_node_open_container: bool,
    /// Whether the current document has produced its root.
    has_root: bool,
    /// Whether the current document's root is a container.
    root_is_container: bool,
    /// Whether the current document has ended.
    document_ended: bool,
    anchors: NodeMap<usize, String>,
    /// The byte this reader has seen text end at, which is the floor the anchor-name recovery may not
    /// read below.
    ///
    /// It is a single monotone number rather than the tree's per-container tally because that is all
    /// the bound needs: granit reports a node's span, so the most recent non-empty span end is behind
    /// this node's own text, and an `&` further left belongs to something already read - whichever
    /// quoting or comment reading the line suggests (quality-ledger (dr)). Empty spans are not folded
    /// in: that is how granit writes both a block container's own start and its `End` event, which sits
    /// on the token that *follows* the container (`map_end 23..23` between `k2: v2` and `next: 3`), so
    /// folding one would fence the next sibling out of its own `&` and turn a rename into a lost anchor.
    /// The tree reaches the same bound by another route: for a block container it computes the node's
    /// end as the greatest child end, and only a flow's `End` span end counts - which is what skipping
    /// empty spans reproduces.
    window_floor: usize,
    /// Maximum allowed nesting depth for mapping/sequence containers.
    max_depth: usize,
    /// Number of currently open mapping/sequence containers.
    depth: usize,
    /// Set to true when the maximum nesting depth is exceeded.
    max_depth_exceeded: bool,
}

impl<'a> StreamReceiver<'a> {
    fn new_with_options(yaml_text: &'a str, max_depth: usize) -> Self {
        let is_ascii = yaml_text.is_ascii();
        Self {
            yaml_text,
            char_offsets: (!is_ascii).then(|| super::char_to_byte_offsets(yaml_text)),
            events: Vec::new(),
            pending_notes: Vec::new(),
            has_notes: yaml_text.contains('#'),
            anchors: NodeMap::default(),
            window_floor: 0,
            max_depth,
            depth: 0,
            max_depth_exceeded: false,
            last_node_end: None,
            last_node_noted: false,
            last_node_open_container: false,
            has_root: false,
            root_is_container: false,
            document_ended: false,
        }
    }

    /// Emit one note in the slot the tree files it under.
    fn emit_note(&mut self, note: PendingNote, owner: NoteOwner) {
        self.events.push(StreamEvent {
            event_type: StreamEventType::Comment {
                text: note.text,
                owns_line: note.owns_line,
                owner,
            },
            line: note.line,
            column: note.column,
            offset: note.offset,
            end: note.end,
        });
    }

    /// Emit the notes waiting to lead the next node, in source order.
    fn flush_pending_notes(&mut self) {
        if self.pending_notes.is_empty() {
            return;
        }
        for note in core::mem::take(&mut self.pending_notes) {
            self.emit_note(note, NoteOwner::FollowingLeading);
        }
    }

    /// Emit the notes still pending when the document ends.
    ///
    /// The tree files the first of them in the root's inline slot, because that
    /// is the slot the writer read it from: the writer cannot hang an inline
    /// note on a block container's last line, so it spills the note onto its
    /// own trailing line and the reader reports it back from there. The stream
    /// reports every one of them in that slot - a consumer that rebuilds a tree
    /// keeps the first, which is the tree's own answer.
    fn flush_trailing_notes(&mut self) {
        if self.pending_notes.is_empty() {
            return;
        }
        let owner = if self.has_root {
            NoteOwner::PrecedingInline
        } else {
            // No node of its own: the note leads the null root the tree builds
            // for such a document, and the consumer builds that root next.
            NoteOwner::FollowingLeading
        };
        for note in core::mem::take(&mut self.pending_notes) {
            self.emit_note(note, owner);
        }
    }

    /// Emit the notes still pending when the stream ends.
    ///
    /// Nothing followed them, so they lead the document's root - where the tree
    /// files them too, since a document with no node of its own becomes a null
    /// root carrying the notes it read. A note that arrives after the document
    /// has ended lands on a root the consumer has already built, so it is the
    /// root's *leading* list of a node built last.
    fn flush_final_notes(&mut self) {
        let owner = if self.has_root {
            NoteOwner::PrecedingLeading
        } else {
            NoteOwner::FollowingLeading
        };
        for note in core::mem::take(&mut self.pending_notes) {
            self.emit_note(note, owner);
        }
    }

    /// Record the document's root: the first node the reader produced, and the
    /// node a trailing note falls back on.
    fn note_the_root(&mut self, is_container: bool) {
        if !self.has_root {
            self.has_root = true;
            self.root_is_container = is_container;
        }
    }

    /// Decide where a same-line note lands.
    ///
    /// Mirrors the tree's `attach_inline_comment`: the note trails the node the
    /// consumer built last, unless a line break separates it from that node -
    /// then it annotates a node that has not arrived yet and leads it instead.
    fn bind_inline(&mut self, comment_byte: usize) -> InlineBinding {
        // The document has ended, so nothing it could trail remains - unless the
        // finished root is a container, which really does report the note back
        // from the last line of its body (the tree's rule, crash-7918272c).
        if self.document_ended && !self.root_is_container {
            return InlineBinding::Following;
        }
        // The node the consumer built last is a container with nothing in it
        // yet: there is no child for the note to trail, so it leads the
        // container - the slot the tree files it in.
        if self.last_node_open_container {
            return InlineBinding::PrecedingLeading;
        }
        let Some(node_end) = self.last_node_end else {
            return InlineBinding::Following;
        };
        // A note on a later line than the candidate annotates a node that has
        // not been produced yet.
        if crate::parser::line_break_between(self.yaml_text, node_end, comment_byte) {
            return InlineBinding::Following;
        }
        // The candidate already carries an inline note; the tree moves this one
        // forward rather than overwriting the first, because two same-line notes
        // cannot share the one inline slot.
        if self.last_node_noted {
            return InlineBinding::Following;
        }
        self.last_node_noted = true;
        InlineBinding::Preceding
    }

    /// Handle a note granit reported: an own-line note leads the next node, and
    /// a same-line note trails the node the consumer built last.
    fn on_comment(
        &mut self,
        text: &str,
        placement: &granit_parser::Placement,
        span: Span,
        line: usize,
        column: usize,
    ) {
        let trimmed = text.trim_matches(pyrs_schema::is_yaml_blank);
        // granit drops a contentless `#`/`# ` on re-read, so a consumer
        // round-tripping through these events would drift on it; surface
        // nothing for an empty comment (mirrors the AST receiver; libFuzzer
        // `yaml_roundtrip` crash-0de6be17).
        if trimmed.is_empty() {
            return;
        }
        // The tree sanitises a note on ingest too, and the two readers have to
        // report the same text: a code point that cannot appear inside a
        // document makes the whole document unparseable (libFuzzer
        // `yaml_roundtrip` crash-2d14c6f6).
        let text: Arc<str> = if trimmed.chars().all(pyrs_schema::is_yaml_document_char) {
            Arc::from(trimmed)
        } else {
            let cleaned: String = trimmed
                .chars()
                .filter(|&c| pyrs_schema::is_yaml_document_char(c))
                .collect();
            let cleaned = cleaned.trim_matches(pyrs_schema::is_yaml_blank);
            if cleaned.is_empty() {
                return;
            }
            Arc::from(cleaned)
        };
        // The source fact: granit reports a note as `Right` exactly when the
        // line carried content before the `#`, so the placement answers "does
        // this note own its line" on its own.
        let owns_line = crate::parser::is_standalone_placement(placement);
        // `granit` spans the note's `#` through its last non-blank character, which is the whole
        // of what the event names - so the span is also the extent the event reports.
        let offset = self.byte_start_of(&span);
        let end = self.byte_end_of(&span);
        if owns_line {
            self.pending_notes.push(PendingNote {
                text,
                owns_line: true,
                line,
                column,
                offset,
                end,
            });
            return;
        }
        if *placement != granit_parser::Placement::Right {
            // Placement is #[non_exhaustive]: other variants are ignored.
            return;
        }
        match self.bind_inline(offset) {
            InlineBinding::Preceding => {
                self.emit_note(
                    PendingNote {
                        text,
                        owns_line: false,
                        line,
                        column,
                        offset,
                        end,
                    },
                    NoteOwner::PrecedingInline,
                );
            }
            InlineBinding::PrecedingLeading => {
                self.emit_note(
                    PendingNote {
                        text,
                        owns_line: false,
                        line,
                        column,
                        offset,
                        end,
                    },
                    NoteOwner::PrecedingLeading,
                );
            }
            InlineBinding::Following => {
                self.pending_notes.push(PendingNote {
                    text,
                    owns_line: false,
                    line,
                    column,
                    offset,
                    end,
                });
            }
        }
    }

    /// Byte offset of a span's start char index (identity for ASCII input).
    fn byte_start_of(&self, span: &Span) -> usize {
        match &self.char_offsets {
            None => span.start.index(),
            Some(t) => t[span.start.index()],
        }
    }

    /// Byte offset of a span's end char index, the same table read forwards.
    fn byte_end_of(&self, span: &Span) -> usize {
        match &self.char_offsets {
            None => span.end.index(),
            Some(t) => t[span.end.index()],
        }
    }
}

impl<'a> SpannedEventReceiver<'a> for StreamReceiver<'a> {
    fn on_event(&mut self, event: Event<'a>, span: Span) {
        let line = span.start.line().saturating_sub(1);
        let column = span.start.col();

        // Track nesting depth (mirrors AstReceiver: flag when a new container
        // would push the open-container count to or beyond max_depth).
        match &event {
            Event::MappingStart { .. } | Event::SequenceStart { .. } => {
                if self.depth >= self.max_depth {
                    self.max_depth_exceeded = true;
                } else {
                    self.depth += 1;
                }
            }
            Event::MappingEnd | Event::SequenceEnd => {
                self.depth = self.depth.saturating_sub(1);
            }
            _ => {}
        }

        // Handle native comments from granit-parser
        if let Event::Comment(text, placement) = &event {
            self.on_comment(text, placement, span, line, column);
            return;
        }

        let byte_start = self.byte_start_of(&span);
        let byte_end = self.byte_end_of(&span);
        let yaml = self.yaml_text;
        // The floor is read before this event's own span is folded in: it is where the text *behind*
        // this node ended, which is what a `Start` event of an anchored container needs in order to be
        // named from its parent's window, as `begin_container` does on the tree path.
        let floor = self.window_floor;
        let Some(stream_event) = event_to_stream_event(
            event,
            span,
            byte_start,
            byte_end,
            &mut self.anchors,
            &mut |_id| anchor_name_within(yaml, byte_start, Some(floor)),
        ) else {
            return; // non_exhaustive wildcard
        };
        if span.start.index() != span.end.index() && byte_end > self.window_floor {
            self.window_floor = byte_end;
        }

        // The placement machine runs only for a source that can hold a note; a
        // source without one never reaches it (see `has_notes`).
        if self.has_notes {
            // A note read earlier leads the node the consumer builds next, and
            // the tree files it in that node's leading list - so the two agree.
            // An alias is not such a node: the tree's alias carries no metadata
            // slot, so the note passes over it and leads whatever comes after.
            //
            // One match answers both questions - which node leads, and what the
            // node the consumer builds last now is - because the two used to
            // cost two dispatches per event.
            match &stream_event.event_type {
                StreamEventType::Scalar { .. } => {
                    self.flush_pending_notes();
                    self.last_node_end = Some(byte_end);
                    self.last_node_noted = false;
                    self.last_node_open_container = false;
                    self.note_the_root(false);
                }
                StreamEventType::MappingStart { .. } | StreamEventType::SequenceStart { .. } => {
                    self.flush_pending_notes();
                    self.last_node_noted = false;
                    self.last_node_open_container = true;
                    self.note_the_root(true);
                }
                StreamEventType::Alias { .. } => {
                    self.last_node_end = Some(byte_end);
                    self.last_node_noted = false;
                    self.last_node_open_container = false;
                    self.note_the_root(false);
                }
                StreamEventType::MappingEnd | StreamEventType::SequenceEnd => {
                    self.last_node_noted = false;
                    self.last_node_open_container = false;
                    // A flow container's own end carries the boundary. A block
                    // container's end event sits on the token that follows it, so
                    // the last child's end stands - which is the tree's own answer
                    // for a block collection.
                    if span.start.index() != span.end.index() {
                        self.last_node_end = Some(byte_end);
                    }
                }
                StreamEventType::DocumentStart => {
                    self.has_root = false;
                    self.root_is_container = false;
                    self.document_ended = false;
                    self.last_node_end = None;
                    self.last_node_noted = false;
                    self.last_node_open_container = false;
                }
                StreamEventType::DocumentEnd => {
                    // The document's trailing note: the tree files the first pending
                    // note in the root's inline slot, so the stream reports that
                    // slot - after the root was built and before the document ends.
                    self.flush_trailing_notes();
                    self.document_ended = true;
                }
                _ => {}
            }
        }

        self.events.push(stream_event);
    }
}

/// Convert a granit-parser Tag to our Tag format.
fn convert_tag(tag: Option<&granit_parser::Tag>) -> Option<Tag> {
    tag.map(|t| super::convert_tag(t).clone())
}

/// Pure function: granit `Event` + `Span` → `StreamEvent`.
///
/// Contains no comment dependencies (those stay in `StreamReceiver::on_event`);
/// anchor name injected via `resolve_anchor` callback. Returns `None` for
/// non_exhaustive wildcard.
///
/// `offset`/`end` are the span's byte extent, which the caller converts because only it holds the
/// char-index table a non-ASCII source needs. They arrive as parameters rather than being read
/// from `span` here so this function stays independent of how a producer tracks bytes - the
/// incremental reader indexes a stream that is not in memory.
pub fn event_to_stream_event<'a, F>(
    event: Event<'a>,
    span: Span,
    offset: usize,
    end: usize,
    anchor_map: &mut NodeMap<usize, String>,
    resolve_anchor: &mut F,
) -> Option<StreamEvent<'a>>
where
    F: FnMut(usize) -> Option<String>,
{
    let line = span.start.line().saturating_sub(1);
    let column = span.start.col();

    let event_type = match event {
        // granit-parser doesn't have Event::Nothing, use wildcard at end of match
        Event::StreamStart => StreamEventType::StreamStart,
        Event::StreamEnd => StreamEventType::StreamEnd,
        Event::DocumentStart(_, _) => StreamEventType::DocumentStart,
        Event::DocumentEnd => StreamEventType::DocumentEnd,
        Event::Scalar(value, style, anchor_id, tag) => {
            let scalar_style = match style {
                SaphyrScalarStyle::Plain => ScalarStyle::Plain,
                SaphyrScalarStyle::SingleQuoted => ScalarStyle::SingleQuoted,
                SaphyrScalarStyle::DoubleQuoted => ScalarStyle::DoubleQuoted,
                SaphyrScalarStyle::Literal => ScalarStyle::Literal,
                SaphyrScalarStyle::Folded => ScalarStyle::Folded,
            };
            // granit already delivers the decoded double-quoted value; a
            // second unescape here would decode `"\\n"`-style raw pairs wrong
            // (see create_scalar in the tree parser). The `Cow` moves in rather
            // than being copied out: a plain, quoted-without-escapes or block
            // scalar is a slice of the source, and an escaped double-quoted one
            // already owns the string granit decoded — either way this line used
            // to allocate a second copy of every scalar in the document.
            let anchor = resolve_anchor_name(anchor_id, anchor_map, resolve_anchor);
            let tag_obj = convert_tag(tag.as_deref());
            StreamEventType::Scalar {
                value,
                style: scalar_style,
                anchor,
                tag: tag_obj,
            }
        }
        Event::MappingStart(style, anchor_id, tag) => {
            let anchor = resolve_anchor_name(anchor_id, anchor_map, resolve_anchor);
            let tag_obj = convert_tag(tag.as_deref());
            StreamEventType::MappingStart {
                anchor,
                tag: tag_obj,
                // granit hands the source's notation to this producer; the
                // event reports it rather than re-deriving it from the tree.
                flow: matches!(style, StructureStyle::Flow),
            }
        }
        Event::MappingEnd => StreamEventType::MappingEnd,
        Event::SequenceStart(style, anchor_id, tag) => {
            let anchor = resolve_anchor_name(anchor_id, anchor_map, resolve_anchor);
            let tag_obj = convert_tag(tag.as_deref());
            StreamEventType::SequenceStart {
                anchor,
                tag: tag_obj,
                flow: matches!(style, StructureStyle::Flow),
            }
        }
        Event::SequenceEnd => StreamEventType::SequenceEnd,
        Event::Alias(anchor_id) => {
            let name = anchor_map
                .get(&anchor_id)
                .cloned()
                .unwrap_or_else(|| format!("alias_{}", anchor_id));
            StreamEventType::Alias { name }
        }
        _ => return None, // granit-parser is non_exhaustive
    };

    Some(StreamEvent {
        event_type,
        line,
        column,
        offset,
        end,
    })
}

/// Resolve and register an anchor name for a non-zero anchor id.
///
/// A `None` from `resolve_anchor` means there is no anchor to name (the source ran out), so
/// nothing is registered — the same reading the string path gives for `next_anchor_name()`.
fn resolve_anchor_name<F>(
    anchor_id: usize,
    anchor_map: &mut NodeMap<usize, String>,
    resolve_anchor: &mut F,
) -> Option<String>
where
    F: FnMut(usize) -> Option<String>,
{
    if anchor_id == 0 {
        return None;
    }
    match resolve_anchor(anchor_id) {
        Some(name) => {
            anchor_map.insert(anchor_id, name.clone());
            Some(name)
        }
        None => None,
    }
}

/// Parse a YAML string into a stream of `StreamEvent`s.
///
/// Consumes the YAML string and returns a vector of streaming events
/// that represent every structural element in the document.
///
/// # Arguments
/// * `yaml` - The YAML content string.
///
/// # Returns
/// Success: a `Vec<StreamEvent>` borrowing `yaml`, representing the complete event stream.
/// Failure: a `ParseError` with line/column information.
///
/// # Examples
/// ```rust
/// use pyrs_yaml_core::parser::stream::parse_stream;
/// let events = parse_stream("key: value").unwrap();
/// assert!(!events.is_empty());
/// ```
pub fn parse_stream(yaml: &str) -> Result<Vec<StreamEvent<'_>>, super::ParseError> {
    parse_stream_with_options(yaml, 1000)
}

/// Parse a YAML string into a stream of events with a maximum nesting depth.
///
/// # Arguments
/// * `yaml` - The YAML content string.
/// * `max_depth` - Maximum allowed nesting depth for mapping/sequence containers.
///
/// # Returns
/// Success: a `Vec<StreamEvent>` borrowing `yaml`, representing the complete event stream.
/// Failure: a `ParseError` with line/column information.
pub fn parse_stream_with_options(
    yaml: &str,
    max_depth: usize,
) -> Result<Vec<StreamEvent<'_>>, super::ParseError> {
    if pyrs_schema::is_yaml_blank_only(yaml) {
        return Ok(Vec::new());
    }

    let mut receiver = StreamReceiver::new_with_options(yaml, max_depth);
    let mut parser = SaphyrParser::new_from_str_with_options(yaml, super::granit_parse_options());

    parser
        .load(&mut receiver, true)
        .map_err(|e| super::ParseError::Syntax {
            message: format!("YAML parse error: {}", e),
            line: 0,
            col: 0,
        })?;

    if receiver.max_depth_exceeded {
        return Err(super::ParseError::MaxDepthExceeded(super::DepthError(
            max_depth,
        )));
    }

    // A note nothing followed leads the document's root, which is where the
    // tree files it too.
    receiver.flush_final_notes();

    Ok(receiver.events)
}

#[cfg(test)]
mod tests;
