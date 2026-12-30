//! Segment-based splice assembly: accumulate `DirtyUnit`s from the editing
//! primitives against an immutable original source and reassemble the
//! document on flush by splicing regenerated text into untouched bytes.
//!
//! Segments partition the ORIGINAL byte space `[0, base.len()]` (zero-width
//! `Owned` segments are insertion points). Untouched ranges stay `Borrowed`
//! slices of `base` (zero copy); regenerated ranges become `Owned` text.

use crate::editing::{DirtyKind, DirtyUnit};
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ops::Range;

/// One contiguous piece of the reassembled document.
#[derive(Debug, Clone, PartialEq)]
pub enum SourceSegment {
    /// Slice of the untouched original: `base[start..end]` (original coords).
    Borrowed { start: usize, end: usize },
    /// Regenerated text replacing ORIGINAL bytes `start..end`; a zero-width
    /// segment (`start == end`) is an insertion point.
    Owned {
        start: usize,
        end: usize,
        text: String,
    },
}

/// Marker error for a rejected splice unit. The caller falls back to a full
/// serialize; the state is left unchanged, so the rejection reason is
/// deliberately discarded.
#[derive(Debug)]
pub struct SpliceReject;

/// Accumulates edits against an immutable base until `materialize` reassembles
/// the full text. A rejected unit (ineligible, or an unresolvable overlap with
/// previously regenerated text) leaves the state untouched so the caller can
/// fall back to full serialization.
#[derive(Debug, Clone)]
pub struct SpliceState {
    pub segments: Vec<SourceSegment>,
    pub base: Arc<str>,
    pub offsets: Option<Vec<usize>>,
}

impl SpliceState {
    /// A fresh state borrowing the whole base as a single segment.
    ///
    /// ```
    /// use std::sync::Arc;
    /// use pyrs_yaml_core::splice::SpliceState;
    /// let state = SpliceState::new(Arc::from("a: 1\n"));
    /// ```
    pub fn new(base: Arc<str>) -> Self {
        Self {
            segments: vec![SourceSegment::Borrowed {
                start: 0,
                end: base.len(),
            }],
            base,
            offsets: None,
        }
    }

    /// Compute (once) and return the byte offset of each line of `base`.
    /// The offsets are in original-source coordinates — the same space the
    /// segments use — so they stay valid across an edit burst.
    pub fn line_offsets(&mut self) -> &[usize] {
        if self.offsets.is_none() {
            self.offsets = Some(crate::parser::yaml::compute_line_offsets(&self.base));
        }
        self.offsets.as_deref().unwrap()
    }

    /// Fold one edit unit into the segment list. `Err` means the unit cannot
    /// be spliced (ineligible, or it would overwrite previously regenerated
    /// text in an unresolvable way) and the state is UNCHANGED.
    ///
    /// ```
    /// use std::sync::Arc;
    /// use pyrs_yaml_core::splice::SpliceState;
    /// use pyrs_yaml_core::editing::{DirtyKind, DirtyUnit};
    /// let mut state = SpliceState::new(Arc::from("a: 1\nb: 2\n"));
    /// let unit = DirtyUnit {
    ///     kind: DirtyKind::Region { range: 3..4, indent: 0, text: "9".into() },
    ///     eligible: true,
    /// };
    /// state.apply(&unit).unwrap();
    /// assert_eq!(state.materialize(), Some("a: 9\nb: 2\n".to_string()));
    /// ```
    pub fn apply(&mut self, unit: &DirtyUnit) -> Result<(), SpliceReject> {
        if !unit.eligible {
            return Err(SpliceReject);
        }
        match &unit.kind {
            DirtyKind::Insert { at, text } => self.insert(*at, text),
            DirtyKind::Delete { range } => self.replace_range(range, None),
            DirtyKind::Region { range, text, .. } => self.replace_range(range, Some(text)),
        }
    }

    /// Insert `text` at original-space offset `at` (a zero-width Owned point).
    fn insert(&mut self, at: usize, text: &str) -> Result<(), SpliceReject> {
        if at > self.base.len() {
            return Err(SpliceReject);
        }
        let mut out: Vec<SourceSegment> = Vec::with_capacity(self.segments.len() + 2);
        let mut inserted = false;
        for seg in &self.segments {
            if inserted {
                out.push(seg.clone());
                continue;
            }
            match seg {
                SourceSegment::Borrowed { start, end } => {
                    if at <= *start {
                        // At-or-before this segment's start: place the point here.
                        out.push(SourceSegment::Owned {
                            start: at,
                            end: at,
                            text: text.to_string(),
                        });
                        out.push(seg.clone());
                        inserted = true;
                    } else if at < *end {
                        // Strictly inside: split the borrowed slice.
                        out.push(SourceSegment::Borrowed {
                            start: *start,
                            end: at,
                        });
                        out.push(SourceSegment::Owned {
                            start: at,
                            end: at,
                            text: text.to_string(),
                        });
                        out.push(SourceSegment::Borrowed {
                            start: at,
                            end: *end,
                        });
                        inserted = true;
                    } else {
                        // at >= end: keep looking at the next segment.
                        out.push(seg.clone());
                    }
                }
                SourceSegment::Owned { start, end, .. } => {
                    if at > *start && at < *end {
                        return Err(SpliceReject);
                    }
                    if at == *start {
                        out.push(SourceSegment::Owned {
                            start: at,
                            end: at,
                            text: text.to_string(),
                        });
                        out.push(seg.clone());
                        inserted = true;
                    } else {
                        out.push(seg.clone());
                    }
                }
            }
        }
        if !inserted {
            out.push(SourceSegment::Owned {
                start: at,
                end: at,
                text: text.to_string(),
            });
        }
        self.segments = out;
        Ok(())
    }

    /// Replace (or, with `text == None`, delete) original bytes `range` with
    /// regenerated text. Fully-overlapped segments are discarded; a range
    /// crossing a previously-Owned segment's interior is rejected (P5).
    fn replace_range(
        &mut self,
        range: &Range<usize>,
        text: Option<&str>,
    ) -> Result<(), SpliceReject> {
        let mut out: Vec<SourceSegment> = Vec::with_capacity(self.segments.len() + 1);
        let mut inserted = false;
        for seg in &self.segments {
            match seg {
                SourceSegment::Borrowed { start, end } => {
                    if *end <= range.start {
                        out.push(seg.clone());
                    } else if *start >= range.end {
                        if !inserted {
                            if let Some(t) = text {
                                out.push(SourceSegment::Owned {
                                    start: range.start,
                                    end: range.end,
                                    text: t.to_string(),
                                });
                            }
                            inserted = true;
                        }
                        out.push(seg.clone());
                    } else if *start >= range.start && *end <= range.end {
                        if !inserted {
                            if let Some(t) = text {
                                out.push(SourceSegment::Owned {
                                    start: range.start,
                                    end: range.end,
                                    text: t.to_string(),
                                });
                            }
                            inserted = true;
                        }
                    } else {
                        // Partially covered: keep the parts outside the range.
                        let s2 = range.start.max(*start);
                        let e2 = range.end.min(*end);
                        if s2 >= e2 {
                            out.push(seg.clone());
                            continue;
                        }
                        if *start < range.start {
                            out.push(SourceSegment::Borrowed {
                                start: *start,
                                end: range.start,
                            });
                        }
                        if !inserted {
                            if let Some(t) = text {
                                out.push(SourceSegment::Owned {
                                    start: range.start,
                                    end: range.end,
                                    text: t.to_string(),
                                });
                            }
                            inserted = true;
                        }
                        if range.end < *end {
                            out.push(SourceSegment::Borrowed {
                                start: range.end,
                                end: *end,
                            });
                        }
                    }
                }
                SourceSegment::Owned { start, end, .. } => {
                    if *start >= range.start && *end <= range.end {
                        // Fully inside the range: replaced by the unit.
                        if !inserted {
                            if let Some(t) = text {
                                out.push(SourceSegment::Owned {
                                    start: range.start,
                                    end: range.end,
                                    text: t.to_string(),
                                });
                            }
                            inserted = true;
                        }
                        continue;
                    }
                    if *start < range.start && range.start < *end {
                        return Err(SpliceReject);
                    }
                    if *start < range.end && range.end < *end {
                        return Err(SpliceReject);
                    }
                    out.push(seg.clone());
                }
            }
        }
        if !inserted && let Some(t) = text {
            out.push(SourceSegment::Owned {
                start: range.start,
                end: range.end,
                text: t.to_string(),
            });
        }
        self.segments = out;
        Ok(())
    }

    /// Reassemble the full document. `None` when every byte was deleted.
    pub fn materialize(&self) -> Option<String> {
        if self.segments.is_empty() {
            return None;
        }
        let mut out = String::with_capacity(self.base.len() + 16);
        for seg in &self.segments {
            match seg {
                SourceSegment::Borrowed { start, end } => out.push_str(&self.base[*start..*end]),
                SourceSegment::Owned { text, .. } => out.push_str(text),
            }
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests;
