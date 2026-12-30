//! CustomNode -> JSON text.
//!
//! Projection rules mirror the historical `to_json` behaviour so the engine
//! swap is behaviour-compatible, with one improvement: plain numbers that
//! carry source spelling (`1e3`) emit verbatim.
//!
//! - plain scalars resolve through the core schema: `true`/`false`/`null`
//!   and finite numbers pass as JSON literals; anything resolving to a
//!   string quotes; non-finite floats emit their text quoted (JSON has no
//!   NaN/Infinity spelling, same as the previous `serde_json` path) - under
//!   JSON5 the dialect's own bare token is emitted instead, derived from the
//!   *value*, never from a word that a YAML string could also spell;
//! - quoted scalars are always JSON strings (never re-typed);
//! - mapping keys are scalar text (resolved scalars stringify); non-scalar
//!   keys are a stable error;
//! - aliases/tags of collection nodes and typed collections are stable
//!   errors: JSON cannot represent them (the caller decides how to report).

use crate::parser::DEFAULT_MAX_DEPTH;
use alloc::{
    string::{String, ToString},
    vec::Vec,
};
use core::fmt::Write as _;
use pyrs_ast::ast::{CustomNode, ScalarStyle};
use pyrs_ast::error::{DepthError, SerializeError};
use pyrs_schema::types::{Schema, YamlType};

/// Initial capacity for a writer's output buffer.
///
/// `String::new()` reaches 512 bytes through seven reallocations (8, 16, 32, 64, 128, 256,
/// 512), and on a config-sized document those copies and their malloc/free pairs are most of
/// what the write does. Measured in counted instructions on this tree's host, with the gate's
/// pinned `rustc 1.97.1` (the same host read `to_json_medium` to within 0.002% of the
/// committed floor without this change, so the deltas are the change):
///
/// - `to_json_medium` (a 300-byte document) 22,884,635 → 17,718,056, −22.6%
/// - `to_jsonc_notes` 18,005,160 → 13,405,914, −25.5%
/// - `to_json_long_strings` 23,213,076 → 21,599,724, −6.9%
///
/// One number rather than a size estimate: measuring the tree first would cost a second walk,
/// more than the growth it removes on exactly the documents where the chain is long. Every
/// document up to this size now takes a single allocation, and a larger one starts here and
/// grows geometrically, so it loses the same seven reallocations and pays nothing extra.
const OUT_CAPACITY: usize = 512;

/// Which JSON-family dialect `write_value` targets. `Json5` is a superset
/// of `Jsonc` (comments) that additionally restores JSON5-only spellings:
/// single-quoted strings and the `0x…` / `.5` / `+7` numeric forms (PR #121),
/// plus the bare `Infinity` / `NaN` tokens of a non-finite float. The quote
/// style and the hex / dot / plus forms come straight off the AST (single-quoted
/// strings carry `ScalarStyle::SingleQuoted`, JSON5 numbers keep their source text
/// as plain scalars), but the infinities are derived from the resolved *value*: the
/// hub spells them `.inf` / `-.inf` / `.nan` so YAML reads them back as numbers
/// (#312), and those words would otherwise be indistinguishable from a string that
/// happens to spell them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Strict RFC 8259: no comments ever emitted.
    Json,
    /// JSONC: emit `//` comments, everything else RFC 8259.
    Jsonc,
    /// JSON5: emit comments plus single-quoted strings and JSON5 numbers.
    Json5,
}

impl Mode {
    fn comments(self) -> bool {
        !matches!(self, Mode::Json)
    }
    fn json5(self) -> bool {
        matches!(self, Mode::Json5)
    }
}

/// Compact JSON.
pub fn to_json_text(node: &CustomNode) -> Result<String, SerializeError> {
    let mut out = String::with_capacity(OUT_CAPACITY);
    write_value(node, false, 0, &mut Vec::new(), &mut out, Mode::Json)?;
    Ok(out)
}

/// JSON pretty-printed with `indent` spaces per level (0 = compact).
pub fn to_json_text_pretty(node: &CustomNode, indent: usize) -> Result<String, SerializeError> {
    if indent == 0 {
        return to_json_text(node);
    }
    let mut out = String::with_capacity(OUT_CAPACITY);
    write_value(node, true, indent, &mut Vec::new(), &mut out, Mode::Json)?;
    Ok(out)
}

/// Compact JSONC: same as [`to_json_text`] but emits `//` comments at the
/// positions the parser recorded them (`NodeMeta::comment`). Comments
/// that live on scalars or collection nodes are rendered as a trailing
/// `// …` after the value; a note that has no line to share (standalone, or
/// carried by a pair key) gets a line of its own before the member, because
/// `//` runs to end of line and the only alternative is dropping it. The root
/// node's leading notes were always written this way — a comment the parser
/// put one member deeper was not, which made the compact form lose notes that
/// the same document kept at the top level.
pub fn to_jsonc_text(node: &CustomNode) -> Result<String, SerializeError> {
    let mut out = String::with_capacity(OUT_CAPACITY);
    emit_root_leading(node, &mut out);
    write_value(node, false, 0, &mut Vec::new(), &mut out, Mode::Jsonc)?;
    emit_inline_comment(node, &mut out);
    Ok(out)
}

/// JSONC pretty-printed. Standalone comments occupy their own line above
/// the pair they annotate; trailing inline comments sit after the value
/// and before the `,` that closes the pair.
pub fn to_jsonc_text_pretty(node: &CustomNode, indent: usize) -> Result<String, SerializeError> {
    if indent == 0 {
        return to_jsonc_text(node);
    }
    let mut out = String::with_capacity(OUT_CAPACITY);
    emit_root_leading(node, &mut out);
    write_value(node, true, indent, &mut Vec::new(), &mut out, Mode::Jsonc)?;
    emit_inline_comment(node, &mut out);
    Ok(out)
}

/// Compact JSON5: emits `//` comments, restores single-quoted strings
/// (any string the parser tagged `ScalarStyle::SingleQuoted`) and writes
/// the JSON5 numeric forms (`0x…`, `.5`, `5.`, `+7`, `Infinity`, `NaN`)
/// verbatim. Object keys are always quoted (JSON5 permits bare keys but
/// quoting is lossless and simpler). Round-trips `from_json5` output.
pub fn to_json5_text(node: &CustomNode) -> Result<String, SerializeError> {
    let mut out = String::with_capacity(OUT_CAPACITY);
    emit_root_leading(node, &mut out);
    write_value(node, false, 0, &mut Vec::new(), &mut out, Mode::Json5)?;
    emit_inline_comment(node, &mut out);
    Ok(out)
}

/// JSON5 pretty-printed. See [`to_json5_text`] for the JSON5-only rules.
pub fn to_json5_text_pretty(node: &CustomNode, indent: usize) -> Result<String, SerializeError> {
    if indent == 0 {
        return to_json5_text(node);
    }
    let mut out = String::with_capacity(OUT_CAPACITY);
    emit_root_leading(node, &mut out);
    write_value(node, true, indent, &mut Vec::new(), &mut out, Mode::Json5)?;
    emit_inline_comment(node, &mut out);
    Ok(out)
}

/// Emit a root container's own leading (standalone) comments before the
/// top-level value. Nested members get theirs via the pair-loop
/// `emit_standalone_comment`; the outermost node has no preceding key
/// slot, so a document-leading `#`/`//` comment would otherwise drop. The
/// root's other slot — a `// …` after the closing bracket — has no member
/// loop either, so each entry point calls `emit_inline_comment` on the root
/// once the value is written.
fn emit_root_leading(node: &CustomNode, out: &mut String) {
    if !node.has_notes() {
        return;
    }
    for c in node.leading_comments() {
        let _ = writeln!(out, "// {}", c.text.replace(['\n', '\r'], " ").trim());
    }
}

/// The textual form of a mapping key (resolved scalars stringify; the JSON
/// object domain has no other legal keys).
pub fn key_text(key: &CustomNode) -> Result<String, SerializeError> {
    match key {
        CustomNode::Scalar { value, .. } => Ok(value.to_string()),
        CustomNode::Null { .. } => Ok("null".to_string()),
        _ => Err(SerializeError::UnsupportedValue("json-object-key")),
    }
}

/// Write a JSON object key directly into `out`, avoiding the intermediate
/// `String` that [`key_text`] allocates per key (the hot path of `to_json`
/// on documents with many small keys). Produces byte-identical output to
/// `write_json_string(&key_text(k)?, out)`.
fn write_json_key(key: &CustomNode, out: &mut String) -> Result<(), SerializeError> {
    match key {
        CustomNode::Scalar { value, .. } => write_json_string(value, out),
        CustomNode::Null { .. } => write_json_string("null", out),
        _ => return Err(SerializeError::UnsupportedValue("json-object-key")),
    }
    Ok(())
}

/// Refuse an object whose keys are two keys in YAML but one key in JSON.
///
/// A JSON object keys by text alone, so `c: 0` beside `!A c: "!"` - a document the reader accepts,
/// because a tag is part of a key's identity in YAML - would emit `{"c": 0, "c": "!"}`. Every
/// consumer then resolves the duplicate its own way and the first entry disappears without a sound:
/// measured, `json.loads` of that text gives `{'c': '!'}`. A silent overwrite is the worst outcome
/// the projection can have, so the pair is refused where it is written.
///
/// This is the rare path. Both object loops ask [`CustomNode::is_identity_clean`] of the keys they
/// are already walking and reach here only once one of them is decorated - an undecorated `IndexMap`
/// already distinguishes its keys by exactly the text JSON writes. Clearing a whole object with a
/// second pass over its keys instead cost +5.27% on `to_toml_medium` for the same-shaped check, and
/// `to_json_medium` read +6.42%.
fn reject_colliding_texts(
    pairs: &pyrs_ast::ast::NodeMap<CustomNode, CustomNode>,
) -> Result<(), SerializeError> {
    let mut seen: Vec<&str> = Vec::with_capacity(pairs.len());
    for key in pairs.keys() {
        let text = match key {
            CustomNode::Scalar { value, .. } => value.as_ref(),
            CustomNode::Null { .. } => "null",
            _ => continue,
        };
        if seen.contains(&text) {
            return Err(SerializeError::UnsupportedValue(
                "json-object-keys-collide-without-metadata",
            ));
        }
        seen.push(text);
    }
    Ok(())
}

fn write_value(
    node: &CustomNode,
    pretty: bool,
    step: usize,
    stack: &mut Vec<usize>,
    out: &mut String,
    mode: Mode,
) -> Result<(), SerializeError> {
    stack.push(0);
    if stack.len() > DEFAULT_MAX_DEPTH {
        stack.pop();
        return Err(SerializeError::MaxDepthExceeded(DepthError(
            DEFAULT_MAX_DEPTH,
        )));
    }
    let r = write_value_inner(node, pretty, step, stack, out, mode);
    stack.pop();
    r
}

/// Render a `// comment` suffix at the end of the current line. The comment is
/// newline-terminated (and any newlines inside its body are flattened to spaces)
/// because `//` runs to end-of-line: without the terminator the following `,` or
/// `}` would be commented out, producing output that cannot re-parse.
fn emit_inline_comment(node: &CustomNode, out: &mut String) {
    if !node.has_notes() {
        return;
    }
    if let Some(c) = node.comment()
        && !c.standalone
    {
        let _ = writeln!(out, " // {}", c.text.replace(['\n', '\r'], " ").trim());
    }
}

/// Emit a standalone comment block on its own line, already indented to
/// `step * level` — every note the node carries, in source order.
///
/// PR #115 puts standalone notes onto the dedicated `leading_comments`
/// slot on the parser side; hand-built fixtures and pre-#115 shapes
/// that still write into `comment` (with `standalone = true`) keep
/// rendering thanks to the normalised read in `leading_comments()`.
fn emit_standalone_comment(node: &CustomNode, step: usize, level: usize, out: &mut String) {
    if !node.has_notes() {
        return;
    }
    for c in node.leading_comments() {
        indent(out, step, level);
        let _ = writeln!(out, "// {}", c.text.replace(['\n', '\r'], " ").trim());
    }
}

/// The one pass a block note needs before it can be written: `\n` and `\r` become spaces, both ends
/// are dropped, and an inner `*/` is split so the comment cannot terminate early.
///
/// Written into `out` instead of through a `String`: that note used to cost two intermediate
/// `String`s — one for `replace(['\n', '\r'], " ")`, one for the `*/` split — and the enforcing
/// image named that flattening as the largest self term of `to_jsonc_notes` and `to_json5_notes`.
/// Trimming first is what flatten-then-trim did, because `\n` and `\r` are whitespace and so is the
/// space that replaces them: the same prefix and suffix falls off either way.
///
/// The six line-form sites (`// …`) deliberately still flatten through `replace`/`trim`. Measured on
/// the image, routing them through this pass took `to_jsonc_notes` from −38.27% to −40.80% and moved
/// six note-free writer scenarios past the tolerance the gate enforces (`to_jsonc_medium` +1.63%,
/// `to_json5_medium` +1.59%, `to_jsonc_long_strings` +1.44%, `to_json5_long_strings` +1.42%,
/// `to_json_medium` +1.02%, `to_json_long_strings` +0.96%) — reproduced on two independent runs of
/// that tree, and unaffected by `#[inline(never)]` on this function, which changed none of the six
/// readings. So the cost is the line sites' edit itself, not this pass being inlined: 2.5 points of
/// the drop were not worth 1% on six paths that never reach a note, and those two floors guard it.
fn push_block_flat(text: &str, out: &mut String) {
    let flat = text.trim();
    let bytes = flat.as_bytes();
    let mut written = 0;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        // `\n`, `\r` and `* /` are ASCII, so every slice boundary here is a char boundary.
        let terminator = b == b'*' && bytes.get(i + 1) == Some(&b'/');
        if b == b'\n' || b == b'\r' || terminator {
            out.push_str(&flat[written..i]);
            if terminator {
                out.push_str("* /");
                i += 2;
            } else {
                out.push(' ');
                i += 1;
            }
            written = i;
        } else {
            i += 1;
        }
    }
    out.push_str(&flat[written..]);
}

/// A comment in the flow (compact) spelling: `/* … */`, terminated in place.
///
/// The compact writer has no line breaks to spend, and `//` would consume everything after it -
/// including the separator that follows. Measured consequence: a `//` note written on its own line
/// inside a flow container is re-read as one *trailing* the element, and a *pair* of notes written
/// that way comes back swapped (`// 1` then `// 0` became `// 0` then `// 1` on the second round),
/// which is the drift `fmt_pbt::prop_json_writers_are_fixed_points` refuses. A block comment belongs
/// to whatever it sits next to and moves nothing.
fn push_block_note(text: &str, out: &mut String) {
    out.push_str("/* ");
    push_block_flat(text, out);
    out.push_str(" */");
}

/// The notes a pair's **key** carries, as block comments ahead of the key.
///
/// The compact loop has no line to spare, so a note the parser recorded on the key would otherwise
/// be dropped entirely (issue #359). Block form is what stays put: measured, a `//` comment written
/// on its own line inside a flow container comes back as one *trailing* the member, and two of them
/// come back swapped - the drift `fmt_pbt::prop_json_writers_are_fixed_points` refuses.
fn emit_key_block_notes(key: &CustomNode, out: &mut String) {
    if !key.has_notes() {
        return;
    }
    for c in key.leading_comments() {
        push_block_note(&c.text, out);
    }
    if let Some(c) = key.comment()
        && !c.standalone
    {
        push_block_note(&c.text, out);
    }
}

/// The notes a value or flow element carries, as block comments right after it - the position the
/// reader reports them from, so the second round writes the same text.
fn emit_value_block_notes(value: &CustomNode, out: &mut String) {
    if !value.has_notes() {
        return;
    }
    for c in value.leading_comments() {
        push_block_note(&c.text, out);
    }
    if let Some(c) = value.comment()
        && !c.standalone
    {
        push_block_note(&c.text, out);
    }
}

/// Every note a pair carries, on either side of it, on the lines above the pair.
///
/// Four slots exist per pair and the loop used to read two: the key's standalone notes
/// (`emit_standalone_comment`) and the value's line-end note (`emit_inline_comment`). A
/// standalone note on the *value* and a line-end note on the *key* were never looked at, and both
/// writers dropped them silently (issue #359) - the text stayed valid JSONC, so nothing reported the
/// loss while `to_yaml` printed the note.
///
/// Cost, measured rather than assumed: the first version of this loop called `has_notes()` four
/// times per pair (two helpers, each testing both nodes) and the gate reported `to_jsonc_medium`
/// +4.77% / `to_json5_medium` +3.78% / `to_json_medium` +0.94% - on a fixture whose hub AST carries no
/// notes at all (bench_inputs.rs records that). Collapsing to one guard per node, the shape below,
/// moved every number by under 100 instructions on re-measurement, so the guard is not the cost and
/// the drift is not avoidable by pruning slot probes. `to_json_medium`, which emits no comments and
/// calls none of these helpers, rising by the same fraction as the dialect writers points at layout
/// and inlining in this function instead. Recorded in the PR rather than re-baselined quietly.
///
/// Placement: notes the source put on the key stay above the pair; the value's notes go above it too,
/// because between the colon and the value is the only alternative and a `//` there forces the value
/// onto a further-indented line - which breaks the closing-bracket indentation invariant for every
/// collection shape.
fn emit_pair_notes(
    key: &CustomNode,
    value: &CustomNode,
    step: usize,
    level: usize,
    out: &mut String,
) {
    if key.has_notes() {
        for c in key.leading_comments() {
            indent(out, step, level);
            let _ = writeln!(out, "// {}", c.text.replace(['\n', '\r'], " ").trim());
        }
        if let Some(c) = key.comment()
            && !c.standalone
        {
            indent(out, step, level);
            let _ = writeln!(out, "// {}", c.text.replace(['\n', '\r'], " ").trim());
        }
    }
    if value.has_notes() {
        for c in value.leading_comments() {
            indent(out, step, level);
            let _ = writeln!(out, "// {}", c.text.replace(['\n', '\r'], " ").trim());
        }
    }
}

fn write_value_inner(
    node: &CustomNode,
    pretty: bool,
    step: usize,
    stack: &mut Vec<usize>,
    out: &mut String,
    mode: Mode,
) -> Result<(), SerializeError> {
    let comments = mode.comments();
    match node {
        CustomNode::Null { .. } => out.push_str("null"),
        CustomNode::Scalar {
            value,
            style: ScalarStyle::Plain,
            meta,
            ..
        } => write_plain(
            value,
            mode,
            out,
            meta.tag()
                .and_then(|t| pyrs_schema::schema::standard_tag_kind(&t.handle, &t.suffix)),
        )?,
        // PR #121: a single-quoted source string (JSON5-only) round-trips
        // as `'…'`; every other quoted scalar uses `"…"`.
        CustomNode::Scalar {
            value,
            style: ScalarStyle::SingleQuoted,
            ..
        } if mode.json5() => write_single_quoted(value, out),
        CustomNode::Scalar { value, .. } => write_json_string(value, out),
        CustomNode::Sequence { items, .. } => {
            if items.is_empty() {
                out.push_str("[]");
            } else if pretty {
                out.push_str("[\n");
                for (i, item) in items.iter().enumerate() {
                    if comments {
                        emit_standalone_comment(item, step, stack.len(), out);
                    }
                    indent(out, step, stack.len());
                    write_value(item, pretty, step, stack, out, mode)?;
                    if comments {
                        emit_inline_comment(item, out);
                    }
                    if i + 1 < items.len() {
                        out.push_str(",\n");
                    } else {
                        out.push('\n');
                    }
                }
                indent(out, step, stack.len() - 1);
                out.push(']');
            } else {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    // In a flow sequence an element has no key to anchor a note, so a comment on its
                    // own line is re-read as one trailing the element - and the next round then moves
                    // it. The counterexample, from `fmt_pbt::prop_json_writers_are_fixed_points`:
                    // `{"a":[// A\n{"A":"a"}]}` came back as `{"a":[{"A":"a"} // A\n]}`. Writing it
                    // where the reader reports it makes the first round the fixed point.
                    write_value(item, pretty, step, stack, out, mode)?;
                    if comments {
                        emit_value_block_notes(item, out);
                    }
                }
                out.push(']');
            }
        }
        CustomNode::Mapping { pairs, .. } => {
            let mut unscanned = true;
            if pairs.is_empty() {
                out.push_str("{}");
            } else if pretty {
                out.push_str("{\n");
                for (i, (k, v)) in pairs.iter().enumerate() {
                    if unscanned && !k.is_identity_clean() {
                        unscanned = false;
                        reject_colliding_texts(pairs)?;
                    }
                    if comments {
                        emit_pair_notes(k, v, step, stack.len(), out);
                    }
                    indent(out, step, stack.len());
                    write_json_key(k, out)?;
                    out.push_str(": ");
                    write_value(v, pretty, step, stack, out, mode)?;
                    if comments {
                        emit_inline_comment(v, out);
                    }
                    if i + 1 < pairs.len() {
                        out.push_str(",\n");
                    } else {
                        out.push('\n');
                    }
                }
                indent(out, step, stack.len() - 1);
                out.push('}');
            } else {
                out.push('{');
                for (i, (k, v)) in pairs.iter().enumerate() {
                    if unscanned && !k.is_identity_clean() {
                        unscanned = false;
                        reject_colliding_texts(pairs)?;
                    }
                    if i > 0 {
                        out.push(',');
                    }
                    if comments {
                        emit_key_block_notes(k, out);
                    }
                    write_json_key(k, out)?;
                    out.push(':');
                    write_value(v, pretty, step, stack, out, mode)?;
                    if comments {
                        emit_value_block_notes(v, out);
                    }
                }
                out.push('}');
            }
        }
        // JSON cannot carry alias indirection; stable reason keys keep
        // process-level matching possible. (A standard tag is no longer resolved away here:
        // `write_plain` asks it for the type, so a `!!str` value reaches JSON as a string, as the
        // loader reads it too. Only tags this engine cannot name - local and application ones - fall
        // back to the text.)
        CustomNode::Alias { .. } => {
            return Err(SerializeError::UnsupportedValue(
                "json-cannot-represent-alias",
            ));
        }
    }
    Ok(())
}

fn write_plain(
    value: &str,
    mode: Mode,
    out: &mut String,
    tag: Option<pyrs_schema::schema::TagKind>,
) -> Result<(), SerializeError> {
    // A standard tag states the type outright, and that beats every spelling heuristic:
    // `!!str 1.20` is a string however much the text looks like a number, and passing the
    // source text through would emit the number 1.20 - losing both the type and the
    // trailing zero the document took care to write. The loader has honoured the tag since
    // #335; the bridge reading only the text is what made one AST answer two questions.
    // Fidelity first: when the text already spells a number token in this spoke's own grammar -
    // the JSON grammar, and the JSON5 grammar under JSON5 mode - pass it through unchanged so a
    // spelling the resolver refused (outside its parse, e.g. a hex run) survives a `from_json ->
    // to_json` round trip without an f64/i64 detour, and without the reader re-typing it.
    // The JSON grammar is asked first: an ordinary number passes it in one walk, and a JSON5
    // extension (hex, bare dot, leading `+`) fails it within a byte or two - asking `is_json5_number`
    // first charged every strict-JSON scalar a second, discarded walk (+5% Ir, CI on b0dbbb4b).
    if tag.is_none() && (is_json_number(value) || mode.json5() && is_json5_number(value)) {
        out.push_str(value);
        return Ok(());
    }
    let resolved = match tag {
        // A tag the text cannot satisfy is refused rather than quietly re-typed as a
        // string: `!!int hello` has no honest JSON projection, and inventing one is how a
        // bridge comes to disagree with both the loader and the reference libraries.
        Some(kind) => kind
            .resolve(value)
            .ok_or(SerializeError::UnsupportedValue("json-tag-text-mismatch"))?,
        None => Schema::Core.resolve(value),
    };
    match resolved {
        // JSON's literal spellings for null / bool / int are canonical:
        // YAML allows `~`, `Null`, `TRUE`, `0x1F`, `0o17` — a JSON reader
        // would reject any of those, so we always normalise to the JSON
        // form rather than passing the source text through.
        YamlType::Null => out.push_str("null"),
        YamlType::Bool(true) => out.push_str("true"),
        YamlType::Bool(false) => out.push_str("false"),
        YamlType::Int(i) => {
            let _ = write!(out, "{i}");
        }
        // Floats, in the three cases the target dialect can tell apart.
        //
        // A finite float that is not spelled as a JSON number (`0.5e1`, `1_000`, YAML notations the
        // fidelity pass above could not pass through) is canonicalised.
        //
        // A non-finite float depends on the dialect. JSON5 has a bare token, so the number stays a number
        // - and the token is derived from the resolved *value*, never from the word, because a YAML plain
        // scalar `Infinity` is a string under the core schema and must stay one (#312).
        //
        // Strict JSON and JSONC have no literal for infinity or NaN (RFC 8259), so they refuse. Every
        // alternative quietly changes the value: `".inf"` is a string where a number was, `null` - what
        // `JSON.stringify` emits - is a different number, and a bare `Infinity` is text this library's own
        // strict reader rejects on purpose. A stable reason key names the problem and the route that works
        // (`to_json5` spells the value, or convert it before emitting), which is how this writer already
        // treats an unrepresentable alias rather than dropping it silently.
        YamlType::Float(f) => {
            if f.is_finite() {
                out.push_str(&canonical_float(f));
            } else if mode.json5() {
                out.push_str(if f.is_nan() {
                    "NaN"
                } else if f > 0.0 {
                    "Infinity"
                } else {
                    "-Infinity"
                });
            } else {
                return Err(SerializeError::UnsupportedValue(
                    "json-cannot-represent-non-finite",
                ));
            }
        }
        YamlType::Str(_) => write_json_string(value, out),
    }
    Ok(())
}

/// Whether `text` is a JSON5-only number spelling the parser stored
/// verbatim: a hexadecimal integer, a leading-dot / trailing-dot decimal, or a
/// leading-`+` form.
///
/// Two callers ask the same question from opposite sides. The writer asks it to decide whether a
/// plain scalar is passed through bare; the reader asks it in `quoted_or_plain` to decide whether a
/// quoted string may be stored plain at all, because storing one plain lets this writer hand the
/// text back as a token the sentence never said. The resolver cannot answer that second question
/// alone: it is integer-bounded, so `0Xeeee…` past `i64` resolves `Str` and looked like an ordinary
/// string until the next round emitted it bare (libFuzzer `edit_yaml` crash-3291d29b).
///
/// `Infinity` and `NaN` are absent on purpose. The hub spells those values `.inf` /
/// `-.inf` / `.nan` (see `crate::parser`), so the words reach this writer only when a document
/// really holds a *string* that happens to be spelled like a JSON5 literal; treating it as a number
/// was the second half of #312, and the bare token for a value is emitted by `write_plain` from the
/// resolved float instead.
pub(crate) fn is_json5_number(text: &str) -> bool {
    let bytes = text.as_bytes();
    // Every JSON5-only number form starts with a sign, a dot or a digit; a
    // single first-byte check rejects ordinary words before any slicing or
    // secondary walk (the `Mode::Json5` path asks this on every plain scalar
    // that failed `is_json_number`).
    let Some(&first) = bytes.first() else {
        return false;
    };
    if !matches!(first, b'+' | b'-' | b'.' | b'0'..=b'9') {
        return false;
    }
    // Strip a single leading sign for the numeric checks below, remembering
    // whether it was `+` so the final branch does not re-scan the whole text.
    let (has_plus, body) = match first {
        b'+' => (true, &text[1..]),
        b'-' => (false, &text[1..]),
        _ => (false, text),
    };
    // hexadecimal integer: 0x / 0X + at least one hex digit.
    if (body.starts_with("0x") || body.starts_with("0X"))
        && body.len() > 2
        && body[2..].bytes().all(|b| b.is_ascii_hexdigit())
    {
        return true;
    }
    // leading-dot `.5` or trailing-dot `5.` (JSON5 permits either).
    if let Some(rest) = body.strip_prefix('.') {
        return !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit());
    }
    if let Some(int) = body.strip_suffix('.') {
        return json5_integer_part(int);
    }
    // leading `+` on an otherwise-strict JSON number (e.g. `+7`, `+1.5`). The body must not carry a
    // sign of its own: the strip above makes `+-1` look like `-1`, which `is_json_number` accepts,
    // but no JSON5 reader takes a second sign (libFuzzer `json_roundtrip` crash-0a929a32).
    has_plus && !body.starts_with(['+', '-']) && is_json_number(body)
}

/// The integer part JSON5's grammar accepts before a trailing dot: a lone `0`, or a digit other
/// than `0` followed by digits. `00.` is what the elevated tier drew in
/// `prop_json5_output_reparses` - a YAML plain scalar can be spelled that way while no JSON5
/// reader accepts it, and asking only "digits, then a dot" emitted text our own reader refused.
fn json5_integer_part(int: &str) -> bool {
    (!int.is_empty() && int.bytes().all(|b| b.is_ascii_digit()))
        && (int.len() == 1 || !int.starts_with('0'))
}

/// Emit a JSON5 single-quoted string. Only reached under `Mode::Json5`
/// for scalars the parser tagged `ScalarStyle::SingleQuoted`.
fn write_single_quoted(text: &str, out: &mut String) {
    out.push('\'');
    // The same boundary the double-quoted writer uses, with the dialect's own delimiter: the run up
    // to the first byte that needs a decision is copied, and the char loop below it runs verbatim.
    let pos = escape_start::<b'\''>(text.as_bytes(), 0);
    if pos == text.len() {
        out.push_str(text);
        out.push('\'');
        return;
    }
    out.push_str(&text[..pos]);
    for c in text[pos..].chars() {
        match c {
            '\'' => out.push_str("\\'"),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04X}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('\'');
}

fn is_json_number(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut i = usize::from(bytes.first() == Some(&b'-'));
    let start = i;
    match bytes.get(i) {
        Some(b'0') => {
            i += 1;
        }
        Some(b'1'..=b'9') => {
            while matches!(bytes.get(i), Some(b'0'..=b'9')) {
                i += 1;
            }
        }
        _ => return false,
    }
    if i == start {
        return false;
    }
    if bytes.get(i) == Some(&b'.') {
        i += 1;
        let fs = i;
        while matches!(bytes.get(i), Some(b'0'..=b'9')) {
            i += 1;
        }
        if i == fs {
            return false;
        }
    }
    if matches!(bytes.get(i), Some(b'e' | b'E')) {
        i += 1;
        if matches!(bytes.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        let es = i;
        while matches!(bytes.get(i), Some(b'0'..=b'9')) {
            i += 1;
        }
        if i == es {
            return false;
        }
    }
    i == bytes.len()
}

fn canonical_float(f: f64) -> String {
    // `f64::trunc` is an std-only inherent method; under `no_std` the same
    // integral-value test is exact via an integer round-trip: the `1e15` guard
    // keeps `f` under 2^53, so the f64→i64→f64 cast is lossless (and the cast
    // itself is saturating, never UB, even if the guard were removed).
    if f.abs() < 1e15 && (f as i64) as f64 == f {
        format!("{f}.0")
    } else {
        format!("{f}")
    }
}

// ---------------------------------------------------------------------------
// Escape scanning on the way out
//
// Both string writers ask "does this run hold a byte that must be escaped?" before they copy it. On
// a document whose values are long that question is 75.12% of `to_json_long_strings`, and the
// single-quoted path had no bulk copy at all (`docs/dev/quality-ledger.md` (fi) records both
// floors). Every byte it stops on is ASCII - a multi-byte sequence has every byte >= 0x80 and can
// never match - so the readers' sixteen-byte trick applies here too. SSE2 is part of the x86_64
// baseline: no dependency, no runtime detection, no `std`.
// ---------------------------------------------------------------------------

/// Index of the first byte at or after `pos` the char loop must decide about - the dialect's
/// delimiter, an escape introducer, or a control byte - or `bytes.len()` when nothing does.
///
/// `QUOTE` selects the delimiter: `"` for strict JSON and JSONC, `'` for a JSON5 single-quoted
/// string. The answer is an ASCII byte index, so it is always a `char` boundary.
#[inline]
fn escape_start<const QUOTE: u8>(bytes: &[u8], pos: usize) -> usize {
    #[cfg(target_arch = "x86_64")]
    {
        escape_start_sse2::<QUOTE>(bytes, pos)
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        escape_start_scalar::<QUOTE>(bytes, pos)
    }
}

fn escape_start_scalar<const QUOTE: u8>(bytes: &[u8], mut pos: usize) -> usize {
    while pos < bytes.len() {
        let b = bytes[pos];
        if b == QUOTE || b == b'\\' || b < 0x20 {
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
fn escape_start_sse2<const QUOTE: u8>(bytes: &[u8], mut pos: usize) -> usize {
    use core::arch::x86_64::*;
    let len = bytes.len();
    // SAFETY: SSE2 is in the x86_64 baseline, and the loop only loads when `pos + 16 <= len`, so
    // every 16-byte vector lies inside the slice.
    unsafe {
        let quote = _mm_set1_epi8(QUOTE as i8);
        let slash = _mm_set1_epi8(b'\\' as i8);
        let ctl = _mm_set1_epi8(0x1f);
        let zero = _mm_setzero_si128();
        while pos + 16 <= len {
            let v = _mm_loadu_si128(bytes.as_ptr().add(pos) as *const __m128i);
            // Saturating subtract makes `v <= 0x1f` the only zero, i.e. `v < 0x20` unsigned.
            let m = _mm_or_si128(
                _mm_or_si128(_mm_cmpeq_epi8(v, quote), _mm_cmpeq_epi8(v, slash)),
                _mm_cmpeq_epi8(_mm_subs_epu8(v, ctl), zero),
            );
            let mask = _mm_movemask_epi8(m) as u32;
            if mask != 0 {
                return pos + mask.trailing_zeros() as usize;
            }
            pos += 16;
        }
    }
    escape_start_scalar::<QUOTE>(bytes, pos)
}

fn write_json_string(text: &str, out: &mut String) {
    out.push('"');
    // Fast path: when no byte needs escaping (the common case for short ASCII or
    // already-raw-UTF-8 strings), copy the whole slice in one `push_str` instead
    // of a per-char loop that re-encodes UTF-8 and checks capacity every char —
    // the measured hot spot of `to_json`. Byte-identical to the char loop, which
    // still runs verbatim from the first escapable byte. The boundary `pos` is an
    // ASCII byte (< 0x20, `"` or `\`), so it is always a `char` boundary.
    let pos = escape_start::<b'"'>(text.as_bytes(), 0);
    if pos == text.len() {
        out.push_str(text);
    } else {
        out.push_str(&text[..pos]);
        for c in text[pos..].chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                '\u{8}' => out.push_str("\\b"),
                '\u{c}' => out.push_str("\\f"),
                c if (c as u32) < 0x20 => {
                    let _ = write!(out, "\\u{:04x}", c as u32);
                }
                c => out.push(c),
            }
        }
    }
    out.push('"');
}

fn indent(out: &mut String, step: usize, level: usize) {
    out.extend(core::iter::repeat_n(' ', step * level));
}

#[cfg(test)]
mod tests;
