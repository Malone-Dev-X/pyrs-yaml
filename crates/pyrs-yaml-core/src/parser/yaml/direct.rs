//! The direct-load surface: which documents the value-only fast path can answer.
//!
//! The fast path materializes a YAML value straight from granit's event stream, without
//! building the round-trip AST. That is sound only for documents whose *value* the event
//! stream determines completely. Anchors, aliases, tags, merge keys, multi-document
//! streams and parse errors have to fall back to the AST pipeline, which owns the
//! authoritative diagnostics.
//!
//! The decision belongs to the engine rather than to the Python binding: it is a property
//! of the document and the grammar, not of the object the value is materialized into. The
//! binding crate supplies the materialization and asks this module whether the document is
//! inside the surface.
//!
//! Two cheap pre-vetoes run before the event stream is collected, because bailing late
//! costs a full collection pass plus the follow-up AST parse:
//!
//! - a single `&` byte flags anchored documents. An alias cannot exist without an anchor
//!   definition, so the anchor marker covers both.
//! - a separator *line* after the first line flags multi-document streams. A leading
//!   `---` (an explicit single-document start) stays on the fast path.
//!
//! Both scans are cheap *filters*, not the decision. An `&` inside a quoted/plain scalar or a
//! comment, and a lone `...` that only closes one document, used to cost those documents the
//! fast path for no correctness reason. A byte-level lexical shape check now decides whether an
//! `&` can be an anchor at all; only suspicious shapes pay for a granit `Scanner` confirmation
//! (a full scan on every `&` document was measured slower than the fast path it saved). A
//! separator-line hit is likewise confirmed by the scanner. Implicit keys get their own cheap
//! guard: the direct builder and the AST disagree on their key order, so they stay on the AST
//! path regardless of the performance filters. The event-layer vetoes below remain the
//! correctness boundary even if a scanner check is ever too permissive.

use alloc::vec::Vec;
use granit_parser::{Event, Parser as SaphyrParser, Span, SpannedEventReceiver};
use pyrs_direct_gate::{
    ampersand_could_be_anchor, anchor_bytes_are_real, document_separator_is_real,
    has_implicit_key_candidate,
};

/// A collected event with the span position granit reports at.
pub struct DirectEvent<'a> {
    /// The event itself; its scalar text borrows from the source.
    pub event: Event<'a>,
    /// Where granit reported the event.
    pub span: Span,
}

/// Phase 1: drain the parser into a Vec, bailing on anything the direct surface cannot
/// reproduce. Parse errors also bail: the AST path reruns and produces the authoritative,
/// byte-identical diagnostic.
struct Collector<'a> {
    events: Vec<DirectEvent<'a>>,
    bail: bool,
    docs: usize,
}

impl<'a> Collector<'a> {
    fn push(&mut self, event: Event<'a>, span: Span) {
        self.events.push(DirectEvent { event, span });
    }
}

impl<'a> SpannedEventReceiver<'a> for Collector<'a> {
    fn on_event(&mut self, event: Event<'a>, span: Span) {
        if self.bail {
            return;
        }
        match &event {
            Event::StreamStart | Event::StreamEnd | Event::Comment(..) => {}
            Event::DocumentStart(..) => {
                self.docs += 1;
                if self.docs > 1 {
                    self.bail = true;
                }
            }
            Event::DocumentEnd => {}
            // Anchors and aliases stay on the AST surface: measured
            // event-span replay never beat parse+to_dict (anchored docs
            // regressed ~+48% paying collection overhead *plus* the AST
            // fallback), and a byte-level pre-veto is impossible since
            // aliases reference anchors by id. Revisit with parser-level
            // integration, not stream-level.
            Event::Alias(_) => self.bail = true,
            Event::Scalar(value, _, anchor_id, tag) => {
                if tag.is_some() || *anchor_id != 0 {
                    self.bail = true;
                    return;
                }
                // Merge keys veto the fast path (the AST layer owns `<<`
                // semantics). Rejected regardless of position: a literal
                // "<<" scalar is vanishingly rare outside merge keys, and
                // losing the fast path there is harmless.
                if value == "<<" {
                    self.bail = true;
                    return;
                }
                self.push(event, span);
            }
            Event::MappingStart(_, anchor_id, tag) | Event::SequenceStart(_, anchor_id, tag) => {
                if tag.is_some() || anchor_id != &0 {
                    self.bail = true;
                    return;
                }
                self.push(event, span);
            }
            Event::MappingEnd | Event::SequenceEnd => self.push(event, span),
            _ => self.bail = true, // granit Event is #[non_exhaustive]
        }
    }
}

/// Cheap line filter for streams that may hold more than one document: a separator at column
/// zero after the first line. Only a whole line equal to `---` / `...`, or one starting with
/// that marker and a space, matches; indented block-scalar content never does. A hit is only a
/// *candidate* — [`document_separator_is_real`] decides whether it is an actual second document
/// or merely the `...` closing a single one.
fn has_later_document_separator(src: &str) -> bool {
    let mut lines = src.lines();
    lines.next();
    lines.any(|l| l == "---" || l == "..." || l.starts_with("--- ") || l.starts_with("... "))
}

/// The events of a document the direct surface can answer, or `None` when the document is
/// outside it.
///
/// `None` is the whole answer for the caller: the AST pipeline owns the diagnostic, so the
/// fast path has nothing to say about *why* a document was refused.
pub fn replicable_events(src: &str) -> Option<Vec<DirectEvent<'_>>> {
    // The implicit-key guard is independent of the performance filters: the builder's key order
    // disagrees with the AST's for those documents, so they must never take the fast path.
    if has_implicit_key_candidate(src) {
        return None;
    }
    // Anchored documents stay on the AST path. The byte scan and the lexical shape check are
    // nanosecond-scale and skip quoted/plain/comment `&` entirely; only a shape that could be a
    // real anchor pays for the scanner confirmation. Aliases cannot exist without an anchor
    // definition, and tags/merge keys are vetoed precisely at the event layer.
    if src.as_bytes().contains(&b'&')
        && ampersand_could_be_anchor(src)
        && anchor_bytes_are_real(src)
    {
        return None;
    }
    // Cheap structural filter for multi-document streams: bailing only when the collector
    // reaches the second DocumentStart wastes a full collection pass plus the AST rerun
    // (measured +58% on multi-document loads). Only a line-start separator hit triggers the
    // scanner check, which distinguishes a lone `...` closing one document from a real second
    // document. A leading `---` (explicit single-doc start) never reaches this check.
    if has_later_document_separator(src) && document_separator_is_real(src) {
        return None;
    }
    let mut collector = Collector {
        events: Vec::new(),
        bail: false,
        docs: 0,
    };
    let mut parser = SaphyrParser::new_from_str(src);
    match parser.load(&mut collector, true) {
        Ok(()) if !collector.bail => Some(collector.events),
        // A parse error bails here and the AST path reruns for the authoritative diagnostic.
        _ => None,
    }
}

#[cfg(test)]
mod tests;
