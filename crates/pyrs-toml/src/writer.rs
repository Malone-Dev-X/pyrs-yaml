//! CustomNode -> TOML text.
//!
//! Projection rules mirror the historical `to_toml` behaviour so the engine
//! swap is behaviour-compatible:
//!
//! - top-level non-table values are emitted first as `key = value` lines
//!   (TOML requires this ordering, since `[table]` headers close the top
//!   scope for later bare `key = value` assignments);
//! - direct sub-mappings are emitted as `[name]` sections with their own
//!   key-value lines; deeper or mixed-shape descendants are emitted as
//!   inline tables (`{ k = v, ... }`);
//! - empty mappings render as `{}` to preserve the "explicit table" nature
//!   at the top level (`[name]` header, no children) and as inline `{}`
//!   at value positions;
//! - null values, aliases, and non-scalar keys are stable errors: TOML
//!   cannot represent them.

use crate::fmt_yaml_float;
use alloc::{
    string::{String, ToString},
    vec::Vec,
};
use core::fmt::Write as _;
use pyrs_ast::ast::{CustomNode, NodeMap, ScalarStyle};
use pyrs_ast::error::{ParseError, SerializeError};
use pyrs_schema::types::{Schema, YamlType};

/// Initial capacity for the document buffer; the argument and its measurements live on the
/// JSON writer's `OUT_CAPACITY`. This writer's half of it, in counted instructions on the same
/// host: `to_toml_medium` 28,980,558 → 23,915,923 (−17.5%), `to_toml_notes` 16,468,905 →
/// 12,071,715 (−26.7%), `to_toml_long_strings` 30,857,011 → 29,239,827 (−5.2%).
const OUT_CAPACITY: usize = 512;

/// Render a value-only AST as TOML text. `SerializeError::UnsupportedValue` carries
/// the rejection reason for shapes TOML cannot represent.
pub fn to_toml(node: &CustomNode) -> Result<String, SerializeError> {
    let CustomNode::Mapping { pairs, .. } = node else {
        return Err(SerializeError::UnsupportedValue("toml-requires-table-root"));
    };
    let mut out = String::with_capacity(OUT_CAPACITY);
    // PR #131: a document-level standalone comment (the very first `# note`
    // of a TOML doc, or a note on a YAML-origin root) lands on the root
    // mapping's leading-note list — the same shape the JSON writer
    // handles via `emit_root_leading`. The pair/section emitters below read
    // only per-key and per-table slots, so without this the root note is
    // dropped on a TOML -> hub -> TOML round trip. Native TOML parses place
    // the first note on the first key instead, so this stays a no-op there.
    for c in node.leading_comments() {
        write_note(&mut out, &c.text);
    }
    // A note the hub put on the root's inline slot has no `key = value` line to
    // ride, so it gets a line of its own — which is also where a TOML reader
    // reports a document-leading comment back from, keeping the round trip stable.
    if let Some(c) = node.comment().filter(|c| !c.standalone) {
        write_note(&mut out, &c.text);
    }
    let mut sections: Vec<(&CustomNode, &CustomNode)> = Vec::new();
    // TOML puts every root key/value before any root table header, so a table the tree places
    // ahead of a later pair cannot keep its header form without moving that pair's key ahead of it
    // - which is what the round trip did to the mapping's order (proptest
    // `prop_toml_roundtrip_preserves_the_tree` at 20 000 cases: `0` holding a table and then `a`
    // came back as `a`, `0`). Such a table is written inline, at its own position. A document
    // parsed from TOML never reaches this, because header text already lists its pairs first.
    let is_section = |v: &CustomNode| {
        matches!(v, CustomNode::Mapping { pairs, flow_style, .. }
            if !pairs.is_empty() && !flow_style)
    };
    let last_pair = pairs.iter().rposition(|(_, v)| !is_section(v));
    let mut first_pair = true;
    let mut unscanned = true;
    for (idx, (k, v)) in pairs.iter().enumerate() {
        if unscanned && !k.is_identity_clean() {
            unscanned = false;
            reject_colliding_texts(pairs)?;
        }
        match v {
            CustomNode::Mapping {
                pairs: inner,
                flow_style,
                ..
            } if !inner.is_empty() && !flow_style => {
                // A section header is emitted after every top-level pair, so the key and its table
                // are held on to rather than written here. The name is *not* materialised: the
                // header arms below append the key through `push_scalar_key`, the same writer every
                // pair line uses, so this is the one place the section pass used to allocate.
                //
                // `flow_style` is the source's own answer to "is this a section?": a reader that saw
                // `p = { a = 1 }` marks the mapping flow, and only a reader that saw `[p]` leaves it
                // block. Ignoring that bit rewrote every root-level inline table as a header, which
                // is not a style change but a shape change - the TOML grammar makes a header's plain
                // keys precede it, so siblings moved (`p = { a = 1 } # t` + `q = 2` came back as
                // `q = 2` then `[p]`), the note re-homed from the pair line to the header line, and
                // one TOML round through the hub was not stable. Nested and array-position inline
                // tables already kept their form, because they reach `emit_pair`.
                if last_pair.is_some_and(|later| later > idx) {
                    if !first_pair && v.blank_before() {
                        out.push('\n');
                    }
                    first_pair = false;
                    emit_pair(&mut out, k, v)?;
                } else {
                    sections.push((k, v));
                }
            }
            other => {
                // Design Q2: never emit a blank line before the very first
                // pair of a document; the leading-newline hint only
                // becomes visual for subsequent pairs.
                if !first_pair && other.blank_before() {
                    out.push('\n');
                }
                first_pair = false;
                emit_pair(&mut out, k, other)?;
            }
        }
    }
    for (idx, (key_node, tbl)) in sections.iter().enumerate() {
        // PR #114 places the section header's leading notes on the child
        // mapping's own list, freeing the parent key slot
        // for future use and letting a header carry BOTH its leading stack and
        // an inline note. The fallbacks keep #109-era hand-built nodes
        // and YAML-origin documents rendering identically.
        let own = tbl.leading_comments();
        // The key's stack and the section's own stack are two slots: #114 moved a header's leading
        // notes onto the child mapping, which freed the parent key's slot rather than replacing it,
        // and the header line below carries at most one inline note. Reading one list *instead of*
        // the other lost the key's note whenever both were non-empty - found by
        // `prop_toml_writer_carries_every_note` at 20,000 cases, and pinned by
        // `a_key_line_stack_beside_a_section_stack_loses_neither_note`, which holds both the order
        // (the key's lines above the section's own) and the fact that re-emitting that text returns
        // it, so the round trip settles on the first hop instead of hiding the loss in a fixed point.
        let key_leading = key_node.leading_comments();
        let own_notes: &[pyrs_ast::ast::Comment] = if !own.is_empty() {
            own
        } else if let Some(c) = tbl.comment().filter(|c| c.standalone) {
            core::slice::from_ref(c)
        } else {
            &[]
        };
        // Blank line before a section separator acts like the KV rule:
        // skip it for the first section if any top-level pairs already
        // appeared, since the section break is already visual.
        if tbl.blank_before() && !(idx == 0 && out.is_empty()) {
            out.push('\n');
        }
        for c in key_leading {
            write_note(&mut out, &c.text);
        }
        for c in own_notes {
            write_note(&mut out, &c.text);
        }
        if key_leading.is_empty() && own_notes.is_empty() {
            // Pre-#114 shape: the note rides the parent key's `comment` field.
            if let Some(c) = key_node.comment().filter(|c| c.standalone) {
                write_note(&mut out, &c.text);
            }
        }
        // A header line holds one comment and the section's own note owns it, so a key that carries a
        // note of its own takes the line above — the position this crate's reader reports a header's
        // leading note from, and the same demotion `emit_pair` makes for a `key = value` line. Without
        // it, `[0] # n` answered for both slots and the key's note vanished.
        if tbl.comment().is_some_and(|c| !c.standalone)
            && let Some(c) = key_node.comment().filter(|c| !c.standalone)
        {
            write_note(&mut out, &c.text);
        }
        // A TOML-origin node keeps the header's inline note on the section mapping; a YAML-origin one
        // hands it over on the KEY node's inline slot, because in `sec: # note` the note ends the
        // key's line. Reading only the mapping's slot dropped the note outright - the same defect
        // #146 fixed for an inline member, one level up.
        let header_inline = tbl
            .comment()
            .filter(|c| !c.standalone)
            .or_else(|| key_node.comment().filter(|c| !c.standalone));
        match header_inline {
            Some(c) if !c.standalone => {
                out.push('[');
                push_scalar_key(&mut out, key_node)?;
                out.push_str("] # ");
                push_note_text(&mut out, &c.text);
                out.push('\n');
            }
            _ => {
                out.push('[');
                push_scalar_key(&mut out, key_node)?;
                out.push_str("]\n");
            }
        }
        let CustomNode::Mapping { pairs, .. } = tbl else {
            unreachable!("sections collected are mappings");
        };
        let mut unscanned = true;
        for (i, (k, v)) in pairs.iter().enumerate() {
            if unscanned && !k.is_identity_clean() {
                unscanned = false;
                reject_colliding_texts(pairs)?;
            }
            if i > 0 && v.blank_before() {
                out.push('\n');
            }
            emit_pair(&mut out, k, v)?;
        }
    }
    Ok(out)
}

/// The text one TOML comment carrier can hold on its line: trimmed, and with every line break written
/// as a space. A TOML comment ends at the break and the reader refuses a bare carriage return outright,
/// so `# a\r!` is not TOML at all — the tail would reach the reader as content, or the writer's own
/// output would be rejected. Pushed rather than returned, so a text with no break — every note a TOML
/// reader can produce — reaches `out` without a temporary.
fn push_note_text(out: &mut String, text: &str) {
    let trimmed = text.trim();
    // Byte-wise, as in the YAML serializer: a byte equal to `\n` or `\r` can only be that ASCII
    // character in UTF-8, so the search is exact without decoding.
    if trimmed
        .as_bytes()
        .iter()
        .any(|b| *b == b'\n' || *b == b'\r')
    {
        out.push_str(&trimmed.replace(['\n', '\r'], " "));
    } else {
        out.push_str(trimmed);
    }
}

/// One standalone `# note` line. Pushed rather than `writeln!` because the document emitter writes
/// one of these per comment line and `String as fmt::Write` costs a `Formatter` and a `write_str`
/// call each time. Byte-identical to the macro it replaces.
fn write_note(out: &mut String, text: &str) {
    out.push_str("# ");
    push_note_text(out, text);
    out.push('\n');
}

/// The leading notes a value carries that its own spelling cannot place.
///
/// [`write_value`]'s two container arms demote a decorated container and write its own leading notes
/// above its first member — so a non-empty container never comes to this helper with anything to
/// report, and asking it is one discriminant. Two shapes do have notes with nowhere to sit:
///
/// - An **empty** container. `# b` inside `[ ]` or `{ }` reaches no member and this crate's reader
///   hands back nothing for it, so the compact form is the only spelling left and the note had no
///   line inside the value to go on.
/// - A **scalar** whose note stands on its own line. TOML has no value position that reports a
///   leading note back — a `# b` line reaches this crate's reader as the *key's* note — and
///   `emit_pair` read only the value's inline slot, so a standalone note on the value vanished.
///
/// Both belong to the line the caller owns: the pair emitters take these notes and write them above
/// the key, which is where a TOML reader reports a member's leading note from. The owner then reads
/// back as the key rather than the value — the same relocation [`write_notated_table`] already
/// accepts for a key's inline note, and the boundary ruling this crate's own reader keeps — so the
/// second emission writes the note from that slot at the same position and the text settles.
///
/// Returns the empty slice for anything else, so the two callers ask one question per member line.
fn unplaced_value_notes(node: &CustomNode) -> &[pyrs_ast::ast::Comment] {
    match node {
        CustomNode::Sequence { items, .. } if items.is_empty() => node.leading_comments(),
        CustomNode::Mapping { pairs, .. } if pairs.is_empty() => node.leading_comments(),
        CustomNode::Scalar { .. } => node.leading_comments(),
        _ => &[],
    }
}

/// Emit one `key = value` line together with any leading (standalone) or
/// trailing (inline) comments attached via `NodeMeta::comment`.
fn emit_pair(
    out: &mut String,
    key_node: &CustomNode,
    value_node: &CustomNode,
) -> Result<(), SerializeError> {
    // PR #114: the native parser puts leading notes into the dedicated
    // `leading_comments` list. The pre-#114 shape (a standalone note in
    // `comment`) still renders, so documents produced by the YAML path
    // or hand-built fixtures keep working.
    for c in key_node.leading_comments() {
        write_note(out, &c.text);
    }
    if key_node.leading_comments().is_empty()
        && let Some(c) = key_node.comment().filter(|c| c.standalone)
    {
        write_note(out, &c.text);
    }
    // The notes this value's own spelling cannot place, on the line the key owns — the only line a
    // TOML reader reports a member's leading note from. See [`unplaced_value_notes`].
    for c in unplaced_value_notes(value_node) {
        write_note(out, &c.text);
    }
    // A key's own-line note and its value's own-line note cannot share the member line: TOML gives a
    // `key = value` line one comment and the value's note owns it. The key's note takes the line
    // above, which is where [`write_notated_table`] already sends a key's inline note for the same
    // reason — and where this crate's reader reports a member's leading note from, so the next
    // emission writes the same text from the key's own leading list.
    if value_node.comment().is_some_and(|c| !c.standalone)
        && let Some(c) = key_node.comment().filter(|c| !c.standalone)
    {
        write_note(out, &c.text);
    }
    push_scalar_key(out, key_node)?;
    out.push_str(" = ");
    write_value(out, value_node)?;
    // A TOML-origin note on this line is reported on the VALUE node, which is what this used to read.
    // A YAML key-line note (`key: # note`) arrives on the KEY node's inline slot - the same blind slot
    // the section header had, one level into the body.
    let inline = value_node
        .comment()
        .filter(|c| !c.standalone)
        .or_else(|| key_node.comment().filter(|c| !c.standalone));
    if let Some(c) = inline {
        out.push_str(" # ");
        push_note_text(out, &c.text);
    }
    out.push('\n');
    Ok(())
}

/// Append a key's TOML spelling to `out`.
fn push_scalar_key(out: &mut String, k: &CustomNode) -> Result<(), SerializeError> {
    match k {
        CustomNode::Scalar { value, .. } => {
            push_key(out, value);
            Ok(())
        }
        _ => Err(SerializeError::UnsupportedValue(
            "toml-keys-must-be-scalars",
        )),
    }
}

/// Refuse a mapping whose keys are two keys in YAML but one key in TOML.
///
/// TOML spells a key by its text and nothing else, so `c: 0` beside `!A c: "!"` - a document the
/// reader accepts, because a tag is part of a key's identity in YAML - would emit `c = 0` and
/// `c = "!"`: text this crate's own reader rejects as a duplicate key. Emitting it is not a style
/// loss but an invalid document, so the pair is refused where it is written, exactly as null and
/// alias values already are.
///
/// This is the rare path. The emission loops ask [`CustomNode::is_identity_clean`] of the keys they
/// are already walking and reach here only once one of them is decorated - an undecorated `IndexMap`
/// already distinguishes its keys by exactly the text TOML writes. Clearing a whole mapping with a
/// second pass over its keys instead cost +5.27% on `to_toml_medium`, which is the floor's job.
fn reject_colliding_texts(pairs: &NodeMap<CustomNode, CustomNode>) -> Result<(), SerializeError> {
    let mut seen: Vec<&str> = Vec::with_capacity(pairs.len());
    for key in pairs.keys() {
        if let CustomNode::Scalar { value, .. } = key {
            if seen.contains(&value.as_ref()) {
                return Err(SerializeError::UnsupportedValue(
                    "toml-keys-collide-without-metadata",
                ));
            }
            seen.push(value.as_ref());
        }
    }
    Ok(())
}

/// Whether an array element owns a note the TOML spelling has to show.
///
/// `has_notes` first: it answers from two inline discriminants and never dereferences the boxed
/// decor, which is the whole point for the common case of an undecorated array - the compact form
/// then costs one such test per element instead of two view lookups.
fn element_has_note(item: &CustomNode) -> bool {
    item.has_notes()
        && (!item.leading_comments().is_empty() || item.comment().is_some_and(|c| !c.standalone))
}

/// The container node's own leading notes - the fifth slot, and the one no member carries.
///
/// `nested:` with a note above its first key, or `arr:` with one above its first item, reaches
/// [`write_value`] with that note on the *container* and on no member, so a predicate that asked only
/// the members called the container undecorated, kept it on one line, and the note vanished rather
/// than moved.
///
/// The answer comes from [`CustomNode::leading_comments`], which is already the pair this writer
/// needs - the leading list, else the legacy standalone `comment` slot (#114 reads the same pair for
/// a section header) - so one lookup per *non-empty* container is all the question costs; the two
/// arms ask nothing of an empty one, whose note [`unplaced_value_notes`] hands up to the line its
/// caller owns. Prefixing it with
/// [`CustomNode::has_notes`] was the first version, and the floor priced that: two calls out of the
/// crate per container, +1.30 % on `to_toml_medium` on this host (28,068,579 against the 27,708,605
/// floor this change replaced, about eighteen instructions per container) — the reading this gate
/// exists to catch. The shipped shape costs +1.256 % where the gate measures it, on the enforcing
/// image.
fn container_leading_notes(node: &CustomNode) -> &[pyrs_ast::ast::Comment] {
    node.leading_comments()
}

/// Append a noted array as one element per line.
///
/// Its own fn because it is the rare shape of a hot branch: [`write_value`] already carries the
/// scalar, inline-table and compact-array arms, and a forty-line note layout does not belong in the
/// one recursive writer every node passes through.
fn write_notated_array(
    out: &mut String,
    items: &[CustomNode],
    leading: &[pyrs_ast::ast::Comment],
) -> Result<(), SerializeError> {
    out.push_str("[\n");
    // Inside the brackets is where a `# ` line can live at all, and where this crate's reader reports
    // a note carried by the array back from - so the second emission finds it in the slot its own
    // first emission chose.
    for c in leading {
        out.push_str("  # ");
        push_note_text(out, &c.text);
        out.push('\n');
    }
    for (i, it) in items.iter().enumerate() {
        for c in it.leading_comments() {
            out.push_str("  # ");
            push_note_text(out, &c.text);
            out.push('\n');
        }
        out.push_str("  ");
        write_value_inner(out, it, false)?;
        // The note that finished the element's line stays on it; the separator moves down instead,
        // because `1 # x,` is not TOML. Writing the note after the comma kept the text stable but
        // handed it to the *next* element: the reader reports a `# ` line above an element as that
        // element's leading note, so the note changed owner on the first round (measured over the
        // corpus, `p[2]` -> `p[3]`). A leading comma on its own line is accepted by this reader.
        match it.comment().filter(|c| !c.standalone) {
            Some(c) => {
                out.push_str(" # ");
                push_note_text(out, &c.text);
                if i + 1 != items.len() {
                    out.push_str("\n  ,");
                }
            }
            None => {
                if i + 1 != items.len() {
                    out.push(',');
                }
            }
        }
        out.push('\n');
    }
    out.push(']');
    Ok(())
}

/// Append a noted table as one member per line.
///
/// Its own fn for the reason [`write_notated_array`] gives: [`write_value`] is the one recursive
/// writer every node passes through, and a note layout does not belong inside it.
fn write_notated_table(
    out: &mut String,
    pairs: &NodeMap<CustomNode, CustomNode>,
    leading: &[pyrs_ast::ast::Comment],
) -> Result<(), SerializeError> {
    // A note's own line inside the braces is where this crate's reader reports a table-interior
    // leading note from - the same answer #146 gave for a member's key-line note.
    out.push_str("{\n");
    for c in leading {
        out.push_str("  # ");
        push_note_text(out, &c.text);
        out.push('\n');
    }
    let count = pairs.len();
    let mut unscanned = true;
    for (idx, (k, v)) in pairs.iter().enumerate() {
        if unscanned && !k.is_identity_clean() {
            unscanned = false;
            reject_colliding_texts(pairs)?;
        }
        for c in k.leading_comments() {
            out.push_str("  # ");
            push_note_text(out, &c.text);
            out.push('\n');
        }
        // A note that ended its key's line reaches this writer on the key's *inline* slot - that is
        // how the hub hands it over, because there a note finishing the key's line belongs to the
        // key. TOML has no slot that reports a key's inline note back, so the note takes its own line
        // above the member: the position the TOML reader reports a note from. Measured, the second
        // emission is identical.
        if let Some(c) = k.comment().filter(|c| !c.standalone) {
            out.push_str("  # ");
            push_note_text(out, &c.text);
            out.push('\n');
        }
        // A member whose value is an empty container has no line of its own for the note the
        // container carries, so the note takes the member's line and the braces hold `{}`.
        for c in unplaced_value_notes(v) {
            out.push_str("  # ");
            push_note_text(out, &c.text);
            out.push('\n');
        }
        let last = idx + 1 == count;
        out.push_str("  ");
        push_scalar_key(out, k)?;
        out.push_str(" = ");
        write_value(out, v)?;
        // A `#` runs to end of line, so the note stays on the member's line and the separator moves
        // down: `a = 1 # n,` is not TOML, but `a = 1 # n\n  ,` is. Writing the note after the comma
        // instead kept the text stable while handing it to the next key's leading slot (the array
        // arm's defect, one level in).
        match v.comment().filter(|c| !c.standalone) {
            Some(c) => {
                out.push_str(" # ");
                push_note_text(out, &c.text);
                if !last {
                    out.push_str("\n  ,");
                }
            }
            None => {
                if !last {
                    out.push(',');
                }
            }
        }
        out.push('\n');
    }
    out.push('}');
    Ok(())
}

/// Append a node's TOML spelling to `out`.
///
/// Writing into the caller's buffer rather than returning a `String` is the second half of the
/// pair-emission change: every key and every value used to materialise a temporary of its own, and
/// an array or inline table nested a `Vec` of those on top of it before joining and copying the
/// result again. The allocation, not the scan, is what cost - the same lesson `write_basic_body`
/// records.
fn write_value(out: &mut String, node: &CustomNode) -> Result<(), SerializeError> {
    write_value_inner(out, node, true)
}

/// [`write_value`], with the container's own leading slot optionally withheld from the layout.
///
/// The slot is not only the container's: an array element carries its leading notes on the same
/// list, because the reader has one place to report them from (a `#` above the element). So
/// [`write_notated_array`] writes that list above the element and then called the full writer, which
/// found the same list through [`container_leading_notes`] and wrote it again inside the braces -
/// every re-read added one more copy, and the text never settled (libFuzzer `toml_roundtrip`
/// crash-3e95a4cf). The element's caller passes `false`; every other caller keeps `true`, which is
/// why this is a parameter rather than a field: a per-container flag would have to be reset on each
/// nesting level, and the answer is known at the call site.
fn write_value_inner(
    out: &mut String,
    node: &CustomNode,
    emit_container_leading: bool,
) -> Result<(), SerializeError> {
    match node {
        CustomNode::Scalar {
            value, style, meta, ..
        } => {
            // Tagged timestamps round-trip through strict RFC 3339 validation
            // so a malformed text never silently becomes a TOML string.
            if meta.tag().is_some_and(|t| {
                t.suffix.contains("timestamp")
                    || t.suffix.contains("datetime")
                    || t.suffix.contains("localDate")
                    || t.suffix.contains("localTime")
                    || t.suffix.contains("localDatetime")
                    || t.suffix.contains("date")
                    || t.suffix.contains("time")
            }) {
                match Schema::Core.resolve(value) {
                    YamlType::Str(_) => {
                        // Only accept when it truly parses as a TOML datetime.
                        if !is_valid_toml_datetime(value) {
                            return Err(SerializeError::UnsupportedValue(
                                "toml-timestamp-malformed",
                            ));
                        }
                        out.push_str(value);
                        return Ok(());
                    }
                    _ => return Err(SerializeError::UnsupportedValue("toml-timestamp-malformed")),
                }
            }
            let tag_kind = meta
                .tag()
                .and_then(|t| pyrs_schema::schema::standard_tag_kind(&t.handle, &t.suffix));
            // A standard tag states the type, so it decides before the text is consulted - the
            // loader has honoured it since #335 and this bridge reading only the text made
            // `!!bool yes` and `!!str 1.20` arrive in TOML as something other than what the
            // document said. A tag the text cannot satisfy is refused, not re-typed.
            let resolved = match tag_kind {
                Some(kind) => kind
                    .resolve(value)
                    .ok_or(SerializeError::UnsupportedValue("toml-tag-text-mismatch"))?,
                None => Schema::Core.resolve(value),
            };
            match (style, resolved) {
                (ScalarStyle::Plain, YamlType::Null) => Err(SerializeError::UnsupportedValue(
                    "toml-cannot-represent-null",
                )),
                (ScalarStyle::Plain, YamlType::Bool(b)) => {
                    out.push_str(if b { "true" } else { "false" });
                    Ok(())
                }
                // Fidelity pass-through: when the plain scalar's textual
                // form is already a valid TOML integer literal (`0xDEAD`,
                // plain decimal), emit it verbatim. Otherwise fall
                // back to the canonical `i64` rendering.
                //
                // A signed zero is the exception inside the literal set: TOML has no negative zero,
                // so `a = -0` re-reads as the integer `0` and the second emission moved
                // (libFuzzer `edit_yaml` crash-917e103b). Radix spellings survive a read because the
                // reader keeps their text; a redundant sign on zero is not one of them, and a fixed
                // point has to be spelled the way the reader spells it.
                // A tagged integer is an integer whatever quotes the YAML emitter
                // needed: the projection tags `-1_000` because Core cannot read it,
                // and a leading `-` makes the emitter quote the text. An untagged
                // quoted scalar stays a string - quoting is how YAML says "this is
                // text", so `"42"` must not become an int here.
                (_, YamlType::Int(i))
                    if tag_kind.is_some() || matches!(style, ScalarStyle::Plain) =>
                {
                    if is_toml_int_literal(value) {
                        out.push_str(value);
                    } else {
                        let _ = write!(out, "{i}");
                    }
                    Ok(())
                }
                // Same rule for floats: an exponent spelling (`1e10`) or
                // an `inf`/`nan` form the source produced is passed
                // through; everything else is normalised via
                // `fmt_toml_float`.
                (ScalarStyle::Plain, YamlType::Float(f)) => {
                    if is_toml_float_literal(value) {
                        out.push_str(value);
                    } else {
                        out.push_str(&fmt_toml_float(f));
                    }
                    Ok(())
                }
                // PR #132: a multi-line string (projected as a YAML literal
                // block) is re-emitted as a TOML `"""` basic block so the
                // multi-line shape survives the hub instead of degrading to
                // an escaped single line. The block value already carries its
                // trailing newlines, so reconstruction needs only the value.
                (ScalarStyle::Literal, _) => {
                    push_multiline(out, value);
                    Ok(())
                }
                // Everything else is text: quoted scalars verbatim, plain
                // strings resolved-to-Str.
                _ => {
                    push_quoted(out, value);
                    Ok(())
                }
            }
        }
        CustomNode::Sequence { items, .. } => {
            // An element carrying a note forces the array onto several lines, for the reason #119
            // recorded for inline tables: `#` runs to end of line, so a comment cannot live inside
            // `[1, 2]`. The array's own note joins that test through the same fifth slot the inline
            // table reads. Undecorated arrays keep the compact form, so 1.0 output is unchanged.
            // An empty array is asked nothing at all: its own note would have no element to sit
            // beside, and a `# ` line inside `[]` re-reads as no note (measured), which moved the
            // text on the second write. The note is not lost — [`unplaced_value_notes`] hands it to
            // the line the caller already owns, above the key.
            if !items.is_empty() {
                let leading: &[pyrs_ast::ast::Comment] = if emit_container_leading {
                    container_leading_notes(node)
                } else {
                    &[]
                };
                if !leading.is_empty() || items.iter().any(element_has_note) {
                    return write_notated_array(out, items, leading);
                }
            }
            out.push('[');
            for (i, it) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_value(out, it)?;
            }
            out.push(']');
            Ok(())
        }
        CustomNode::Mapping { pairs, .. } => {
            // PR #119: an inline table whose members carry interior
            // comments (a key leading note or a value trailing note)
            // must be rendered multi-line, because a `# ...` comment
            // runs to end-of-line and cannot live inside a single-line
            // `{ a = 1, b = 2 }`. Undecorated inline tables keep the
            // compact single-line form so 1.0-compatible output is
            // unchanged. The table's own note reads through the same
            // fifth slot the array arm uses, and the layout lives in
            // `write_notated_table`. An empty table is asked nothing, for
            // the array arm's reason: `# a` inside `{ }` reaches no member
            // and this crate's reader hands back no note for it, so the
            // demoted text moved on the second write. Such a note is still
            // carried — the layout test above asks [`unplaced_value_notes`]
            // of every member value so the table demotes, and the member loop
            // writes the note on the member's own line.
            if !pairs.is_empty() {
                let leading: &[pyrs_ast::ast::Comment] = if emit_container_leading {
                    container_leading_notes(node)
                } else {
                    &[]
                };
                if !leading.is_empty()
                    || pairs.iter().any(|(k, v)| {
                        !k.leading_comments().is_empty()
                            || k.comment().is_some_and(|c| !c.standalone)
                            || v.comment().is_some_and(|c| !c.standalone)
                            || !unplaced_value_notes(v).is_empty()
                    })
                {
                    return write_notated_table(out, pairs, leading);
                }
            }
            let mut unscanned = true;
            out.push('{');
            for (i, (k, v)) in pairs.iter().enumerate() {
                if unscanned && !k.is_identity_clean() {
                    unscanned = false;
                    reject_colliding_texts(pairs)?;
                }
                if i > 0 {
                    out.push_str(", ");
                }
                push_scalar_key(out, k)?;
                out.push_str(" = ");
                write_value(out, v)?;
            }
            out.push('}');
            Ok(())
        }
        CustomNode::Null { .. } => Err(SerializeError::UnsupportedValue(
            "toml-cannot-represent-null",
        )),
        CustomNode::Alias { .. } => Err(SerializeError::UnsupportedValue("toml-unsupported-node")),
    }
}

fn fmt_toml_float(f: f64) -> String {
    // Reuse the YAML float formatter (which already produces TOML-valid
    // `.inf`/`-.inf`/`.nan` and decimal spelling) then normalise the
    // leading `.` back to `inf`/`nan` for TOML.
    let s = fmt_yaml_float(f);
    match s.as_str() {
        ".inf" => "inf".to_string(),
        "-.inf" => "-inf".to_string(),
        ".nan" => "nan".to_string(),
        _ => s,
    }
}

/// Append a key to `out`: bare when every byte allows it, quoted otherwise. The byte scan and the
/// character scan agree because a multi-byte sequence is made of bytes >= 0x80, none of which is
/// alphanumeric, `_` or `-`.
fn push_key(out: &mut String, s: &str) {
    let bare = !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if bare {
        out.push_str(s);
    } else {
        push_quoted(out, s);
    }
}

/// Bytes a single-line basic string may not contain raw: the C0 codes and DEL (which
/// `parser::forbidden_control` refuses on the way in as well), plus the two characters that would
/// close or corrupt the string. Everything else - including every byte of a multi-byte UTF-8 sequence
/// - is legal literal content, so one byte scan decides whether the whole value can be copied at once.
const fn forbidden_single_line(b: u8) -> bool {
    matches!(b, 0x00..=0x1f | 0x7f | b'"' | b'\\')
}

/// The same for a multi-line basic string, where a tab and a newline are legal content. The ranges
/// leave exactly those two out: `..=0x08` stops before the tab, and `0x0b..` starts after `\n`.
const fn forbidden_multi_line(b: u8) -> bool {
    matches!(b, 0x00..=0x08 | 0x0b..=0x1f | 0x7f | b'"' | b'\\')
}

/// Index of the first byte at or after `pos` that `forbidden_single_line` rejects, or
/// `bytes.len()` when the run is all literal. The set is all ASCII - a multi-byte sequence has every
/// byte >= 0x80 and can never match - so the answer is an ASCII byte index and therefore a `char`
/// boundary, and the readers' sixteen-byte scan applies here too. SSE2 is part of the x86_64
/// baseline: no dependency, no runtime detection, no `std`.
#[inline]
fn forbidden_start(bytes: &[u8], pos: usize) -> usize {
    #[cfg(target_arch = "x86_64")]
    {
        forbidden_start_sse2(bytes, pos)
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        forbidden_start_scalar(bytes, pos)
    }
}

fn forbidden_start_scalar(bytes: &[u8], mut pos: usize) -> usize {
    while pos < bytes.len() {
        if forbidden_single_line(bytes[pos]) {
            break;
        }
        pos += 1;
    }
    pos
}

/// Sixteen bytes per iteration; the last partial vector falls back to the scalar loop, so a value
/// that ends near a vector boundary keeps the old answer exactly.
#[cfg(target_arch = "x86_64")]
#[inline]
fn forbidden_start_sse2(bytes: &[u8], mut pos: usize) -> usize {
    use core::arch::x86_64::*;
    let len = bytes.len();
    // SAFETY: SSE2 is in the x86_64 baseline, and the loop only loads when `pos + 16 <= len`, so
    // every 16-byte vector lies inside the slice.
    unsafe {
        let quote = _mm_set1_epi8(b'"' as i8);
        let slash = _mm_set1_epi8(b'\\' as i8);
        // DEL is the one stop byte outside the C0 range, so it gets its own equality mask rather
        // than a wider comparison that would also catch the bytes of a multi-byte sequence.
        let del = _mm_set1_epi8(0x7f);
        let ctl = _mm_set1_epi8(0x1f);
        let zero = _mm_setzero_si128();
        while pos + 16 <= len {
            let v = _mm_loadu_si128(bytes.as_ptr().add(pos) as *const __m128i);
            // Saturating subtract makes `v <= 0x1f` the only zero, i.e. `v < 0x20` unsigned.
            let mut m = _mm_or_si128(
                _mm_or_si128(_mm_cmpeq_epi8(v, quote), _mm_cmpeq_epi8(v, slash)),
                _mm_cmpeq_epi8(_mm_subs_epu8(v, ctl), zero),
            );
            m = _mm_or_si128(m, _mm_cmpeq_epi8(v, del));
            let mask = _mm_movemask_epi8(m) as u32;
            if mask != 0 {
                return pos + mask.trailing_zeros() as usize;
            }
            pos += 16;
        }
    }
    forbidden_start_scalar(bytes, pos)
}

/// Append `"s"` as a single-line basic string to `out`.
fn push_quoted(out: &mut String, s: &str) {
    out.push('"');
    write_basic_body(s, out);
    out.push('"');
}

/// Append `s` to `out` as the body of a single-line basic string.
///
/// The bulk branch exists because most values need no escaping at all, and one scan plus one copy
/// beats a loop that encodes a code point at a time. It allocates nothing: an earlier attempt returned
/// `format!("\"{s}\"")` from here, which allocated and copied the whole string again and measured
/// worse than the loop it replaced - the mistake was the allocation, not the scan. The scan itself is
/// the cost on a long value (69.01% of `to_toml_long_strings`, `docs/dev/quality-ledger.md` (fi)), so
/// it runs sixteen bytes at a time and the clean prefix is copied; the char loop below starts at the
/// first forbidden byte and is the answer the scalar scan would have given.
fn write_basic_body(s: &str, out: &mut String) {
    let cut = forbidden_start(s.as_bytes(), 0);
    if cut == s.len() {
        out.push_str(s);
        return;
    }
    out.push_str(&s[..cut]);
    let mut it = s[cut..].chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\t' => out.push_str("\\t"),
            '\n' => {
                // Every newline is escaped, including the rest of a run. A single-line basic string
                // may not contain a raw newline at all: the old branch wrote `\n` once and then the
                // remaining newlines literally, so `"a\n\nb"` came back out as `"a\n<LF>b"` - text
                // that `tomllib` and this crate's own reader both reject (toml-test encoder corpus).
                // The CRLF argument in the removed comment never applied: `\r` has its own arm below,
                // so a run reaching here is nothing but newlines.
                out.push_str("\\n");
                while it.peek() == Some(&'\n') {
                    it.next();
                    out.push_str("\\n");
                }
            }
            '\r' => out.push_str("\\r"),
            '\u{c}' => out.push_str("\\f"),
            // TOML forbids the C0 codes *and* DEL raw in a basic string; `parser::forbidden_control`
            // refuses the same set on the way in, so escaping only `< 0x20` left the writer emitting
            // text this crate's own reader rejects (toml-test encoder corpus, issue-tracked here).
            c if (c as u32) < 0x20 || c == '\u{7f}' => {
                let _ = write!(out, "\\u{:04X}", c as u32);
            }
            c => out.push(c),
        }
    }
}

/// Emit a TOML multi-line basic string (`"""…"""`) whose parsed content is
/// exactly `value` (PR #132). Two TOML rules shape the encoding: a newline
/// immediately after the opening delimiter is trimmed, so a value that starts
/// with a newline gets a spare one emitted first; and every `"` is escaped so a
/// run of quotes can never prematurely close the block. Real newlines and tabs
/// are kept literal; `\r` and other control chars are escaped.
/// Append `value` to `out` as a multi-line basic string.
fn push_multiline(out: &mut String, value: &str) {
    out.push_str("\"\"\"");
    if value.starts_with('\n') {
        out.push('\n');
    }
    if !value.bytes().any(forbidden_multi_line) {
        out.push_str(value);
    } else {
        for c in value.chars() {
            match c {
                '\\' => out.push_str("\\\\"),
                '"' => out.push_str("\\\""),
                '\n' => out.push('\n'),
                '\t' => out.push('\t'),
                '\r' => out.push_str("\\r"),
                c if (c as u32) < 0x20 || c == '\u{7f}' => {
                    // Same set as `push_quoted`: a multi-line basic string is still a basic string, so
                    // DEL is forbidden raw there too.
                    let _ = write!(out, "\\u{:04X}", c as u32);
                }
                c => out.push(c),
            }
        }
    }
    out.push_str("\"\"\"");
}

fn is_valid_toml_datetime(s: &str) -> bool {
    // Reuse the parser's strict validator via a probe. The parser module
    // owns the grammar so date-time rules live in one place.
    crate::parser::DateTimeProbe.check_all(s)
}

/// Whether the plain scalar text is a legal TOML integer literal: decimal
/// with an optional `+`/`-`, or an unsigned `0x` hex / `0o` octal / `0b`
/// binary form, with `_` allowed only between digits. Used by the writer to
/// decide whether to pass through verbatim instead of re-rendering from
/// `i64`. A signed zero is not a literal here: TOML has no negative zero, so
/// `-0`/`+0` re-read as `0` and the fixed point has to be spelled the way
/// the reader spells it.
fn is_toml_int_literal(text: &str) -> bool {
    let bytes = text.as_bytes();
    let (signed, body) = match bytes {
        [b'+' | b'-', rest @ ..] => (true, rest),
        _ => (false, bytes),
    };
    let Some(&first) = body.first() else {
        return false;
    };
    // A radix prefix is unsigned in TOML: `signed-int` only ever wraps a
    // decimal, so `-0x1f` is not an integer.
    if body.len() > 2 && first == b'0' {
        let radix: Option<fn(u8) -> bool> = match body[1] {
            b'x' => Some(|b: u8| b.is_ascii_hexdigit()),
            b'o' => Some(|b: u8| matches!(b, b'0'..=b'7')),
            b'b' => Some(|b: u8| matches!(b, b'0' | b'1')),
            _ => None,
        };
        if let Some(is_digit) = radix {
            return !signed && digits_with_underscores(&body[2..], is_digit);
        }
    }
    // Plain decimal: no leading zero unless the integer part is exactly `0`
    // (`0_1` cleans to `01`, which TOML refuses).
    digits_with_underscores(body, |b| b.is_ascii_digit())
        && (body.len() == 1 || first != b'0')
        && !(signed && body.iter().all(|&b| b == b'0'))
}

/// TOML's `underscore` rule: `_` may separate digits but may not lead,
/// trail or double up, because each `_` must sit between two digits.
fn digits_with_underscores(bytes: &[u8], is_digit: fn(u8) -> bool) -> bool {
    let mut last_was_digit = false;
    for &b in bytes {
        if b == b'_' {
            if !last_was_digit {
                return false;
            }
            last_was_digit = false;
        } else if is_digit(b) {
            last_was_digit = true;
        } else {
            return false;
        }
    }
    last_was_digit
}

/// Whether the plain scalar text is a legal TOML float spelling that we
/// want to preserve verbatim: an exponent form, whose canonical `f64`
/// rendering can drift from source. The whole grammar is checked rather than
/// just the presence of an exponent: the hub can hand this writer a spelling
/// YAML accepts and TOML does not. Core YAML floats allow leading zeros in
/// the integer part (`083e6`), while TOML's `float-int-part` is a `dec-int`;
/// passing it through wrote text the TOML reader rejects (libFuzzer
/// `edit_yaml` crash-71feb9d9). Underscore forms, `.inf`/`nan` keywords and
/// fraction-only spellings fall through to `fmt_toml_float`.
fn is_toml_float_literal(text: &str) -> bool {
    if text.contains('_') {
        return false;
    }
    let bytes = text.as_bytes();
    let mut i = 0;
    if matches!(bytes.first(), Some(b'+' | b'-')) {
        i += 1;
    }
    let int_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    let int = &bytes[int_start..i];
    // TOML has no leading zeros in `float-int-part` unless it is exactly `0`.
    if int.is_empty() || (int.len() > 1 && int[0] == b'0') {
        return false;
    }
    if bytes.get(i) == Some(&b'.') {
        i += 1;
        let frac_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == frac_start {
            return false;
        }
    }
    if !matches!(bytes.get(i), Some(b'e' | b'E')) {
        // A fraction-only spelling would return from the hub as the
        // canonical rendering (the TOML reader keeps a float's source text
        // only for exponent forms), so the first emission is not the fixed
        // point and the export does not settle.
        return false;
    }
    i += 1;
    if matches!(bytes.get(i), Some(b'+' | b'-')) {
        i += 1;
    }
    let exp_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    i > exp_start && i == bytes.len()
}

// Silence "unused import" for ParseError under non-test builds.
#[allow(dead_code)]
fn _unused_parse_error(e: ParseError) -> String {
    e.to_string()
}

#[cfg(test)]
mod tests;
