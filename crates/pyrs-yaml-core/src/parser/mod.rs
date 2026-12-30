pub mod stream;
pub mod yaml;

pub use crate::error::{DepthError, ParseError};
pub use crate::parser::stream::{
    EventSink, NoteOwner, StreamEvent, StreamEventType, parse_stream, parse_stream_with_options,
};

use crate::ast::{Comment, CustomNode, NodeMap, NodeMeta, ScalarStyle, Tag};
use crate::error::DuplicateKeyInfo;
use crate::parser::yaml::Schema;
use alloc::borrow::Cow;
use alloc::boxed::Box;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ops::Range;
use granit_parser::{
    Event, Parser as SaphyrParser, ScalarStyle as SaphyrScalarStyle, Span, SpannedEventReceiver,
};
use yaml::{
    BlockHeader, anchor_name_within, compute_line_offsets, detect_block_header, resolve_merge_keys,
};

/// Return true if a mapping key *resolves to null*: a `Null` node, or an
/// untagged **plain** scalar spelled `~`, `null` (any case) or empty.
///
/// Style and tag are what decide it — YAML resolves implicit types on plain
/// scalars only, so a quoted `"NULL"` / `"~"` key or a `!!str null` key is an
/// ordinary string key. Testing the text alone made every quoted null spelling
/// look like a null key, which cost the duplicate-key exemption its precision and
/// would cost the fold below two distinct string keys: `{"": None, "NULL": None}`
/// lost its empty key through the JSON5 / TOML round trips in
/// `tests/test_property_dialects.py`.
///
/// The yaml-test-suite allows duplicate null keys (e.g. `: a\n: b`, see 2JQS),
/// so duplicate-key detection must not reject them.
///
/// Merge expansion asks the same question (`yaml::merge::same_emitted_key`): a
/// mapping holds one null key, so a merge must not contribute a second spelling of it.
pub(crate) fn is_null_key(key: &CustomNode) -> bool {
    match key {
        CustomNode::Null { meta, .. } if meta.tag().is_none() => true,
        CustomNode::Scalar {
            value,
            style: ScalarStyle::Plain,
            meta,
            ..
        } if meta.tag().is_none() => {
            value.is_empty() || value.as_ref() == "~" || value.eq_ignore_ascii_case("null")
        }
        _ => false,
    }
}

/// Return true if a mapping key is the `<<` merge key.
///
/// YAML explicitly permits a mapping to repeat `<<` (`<<: *a` plus `<<: *b`),
/// so the value-key duplicate check must exempt it — collapsing two merge keys
/// would reject well-formed documents (`nested_self_anchor_merge_terminates`).
///
/// The identity is the merge pass's own (`yaml::merge::is_merge_key`), not the text:
/// a quoted `"<<"` or a tagged `!x <<` is a data key, so folding it against a real
/// merge key silently dropped the earlier pair — `! <<: ~` above `!G <<: ~` came
/// back as one pair, and the writer's emission of both re-read as one (libFuzzer
/// `yaml_roundtrip` crash-85764e37, minimised to 21 bytes).
fn is_merge_key(key: &CustomNode) -> bool {
    yaml::merge::is_merge_key(key)
}
/// What the reader does when one mapping holds two keys that YAML counts as one key.
///
/// The ambiguity is real rather than hypothetical: the same shape answers three different ways
/// today, split by the identity class of the colliding keys, and a caller could only choose
/// between two of those behaviours with a boolean. `AsIs` is that boolean's `false`, `LastWins`
/// is its `true`, and the two new values name what no spelling of the boolean could ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DuplicateKeys {
    /// Answer class by class, which is what this reader has always done: two scalar keys of one
    /// value are refused, a second null or merge key folds onto the first, and spellings YAML
    /// counts as distinct keys (`!base 0set` beside `0set`) stay separate pairs.
    #[default]
    AsIs,
    /// Refuse every class, including the null and merge keys the default exempts. A document
    /// that parses under `AsIs` without a duplicate still parses here; only the collisions differ.
    Error,
    /// Keep the last pair and refuse nothing. This is `allow_duplicate_keys = true`.
    LastWins,
    /// Keep the first pair's value and refuse nothing. The dropped pair keeps travelling: its
    /// notes are re-homed onto the surviving key and any anchor it defined is collected for the
    /// orphan repair, so a fold cannot silently delete content.
    FirstWins,
}

impl DuplicateKeys {
    /// Whether a collision is reported at all. The two quiet spellings differ in direction:
    /// `LastWins` lets the incoming pair take the slot, `FirstWins` keeps the one already in it.
    pub fn refuses(self) -> bool {
        matches!(self, Self::AsIs | Self::Error)
    }

    /// Whether the pair already in the map keeps its value and the incoming one is folded away.
    pub fn keeps_first(self) -> bool {
        matches!(self, Self::FirstWins)
    }
}

/// Inline the nodes that defined anchors the duplicate-key fold removed.
///
/// A fold may only drop a pair, but a pair can *define* an anchor that aliases elsewhere
/// in the same document still name. YAML resolves an alias against definitions inside
/// the document, so a dropped definition turns every surviving `*name` into an
/// unresolvable reference — the writer emits `<: *b` with no `&b` anywhere, and the
/// text fails our own reader ("found unknown anchor"), which the engine promises never
/// to produce. This AST is a value tree (an alias carries no identity beyond the node
/// it names), so replacing each use with the anchored node preserves the value and puts
/// the definition before it.
///
/// Only a definition that **precedes** the alias saves it, which is what YAML's
/// nearest-preceding binding means. A name still defined somewhere later in the tree does not
/// answer an alias placed before it: the fold that dropped the earlier definition left
/// `s: *x` above every `&x` (libFuzzer `edit_yaml` crash-b7e16929), and a "no remaining
/// definition" test called that tree self-consistent while its emission was unreadable.
/// Ordinary shared aliases keep their reference. Both callers test the collection before entering,
/// because entering this walk per document cost +0.18% on the `parse_small` instruction floor -
/// measured against a document (`key: value`) that holds no anchor, no alias and no fold, so the
/// walk itself never ran and the price sat in the call.
///
/// The merge pass owns the same obligation (`crate::parser::yaml::merge`): consuming a
/// `<<` entry drops the anchor its value node defined, while the pairs the merge
/// contributes can still hold `*name`. The replacement keeps the anchor metadata, so the
/// first use it lands on re-defines the name and a self-referential definition (whose
/// inlined `*name` would otherwise dangle) emits a valid nested anchor.
pub(crate) fn repair_orphaned_anchors(root: &mut CustomNode, orphans: Vec<(String, CustomNode)>) {
    let mut dropped: NodeMap<String, CustomNode> = NodeMap::default();
    let mut pending = orphans;
    while !pending.is_empty() {
        for (name, node) in pending.drain(..) {
            if !dropped.contains_key(&name) {
                dropped.insert(name, node);
            }
        }
        // `defined` is rebuilt every round because a rewrite can displace a further pair (see
        // `fold_rewritten_key`) and take back a definition this walk had already counted. Each
        // round turns at least one alias into the node it named, so the alias count falls and
        // this ends.
        let mut defined = Vec::new();
        pending = inline_dropped_uses(root, &dropped, &mut defined);
    }
}

/// Every anchored node in `node`'s subtree with the name it defines, keys included.
///
/// The duplicate-key fold holds these rather than only the dropped entry's own anchor: a
/// definition can sit *inside* the subtree that leaves the tree (`: abase: &x 1` beside
/// `use: *x`), and YAML resolves an alias against any definition in the document. Registering
/// only the outer node left such a name undefined while its uses survived, so the writer emitted
/// text this library's own reader refused.
pub(crate) fn collect_anchored_nodes(node: &CustomNode, out: &mut Vec<(String, CustomNode)>) {
    if let Some(name) = node.anchor() {
        out.push((name.to_string(), node.clone()));
    }
    match node {
        CustomNode::Mapping { pairs, .. } => {
            for (key, value) in pairs.iter() {
                collect_anchored_nodes(key, out);
                collect_anchored_nodes(value, out);
            }
        }
        CustomNode::Sequence { items, .. } => {
            for item in items {
                collect_anchored_nodes(item, out);
            }
        }
        CustomNode::Scalar { .. } | CustomNode::Null { .. } | CustomNode::Alias { .. } => {}
    }
}

/// Replace each `*name` the tree can no longer reach in document order with the node that
/// defined it before the fold took it away.
///
/// `defined` is the run of anchor names already met in document order - keys before their
/// values, pairs in insertion order - because an alias binds the nearest *preceding*
/// definition, not merely any definition. Key position is rewritten too, and it costs a rebuild
/// of every mapping in the subtree: `IndexMap` hands keys out immutably, so an alias standing
/// where the fold left it (`? *b`) or one nested inside a container used as a key is
/// unreachable through `iter_mut`. The rebuild re-inserts in iteration order and folds every
/// key it inserts against the keys already placed, because a replacement collides both with a
/// key that came before it and with a plain key that comes after: `? &a` / `? *a` / `? &b ~`
/// folds `&a` and `&b ~` into one null key on the re-read, so emitting the rewritten pair and
/// then the plain one wrote `&a ~:` beside `&b ~:` and the entry vanished a round later
/// (libFuzzer `yaml_roundtrip` crash-fce042d0). That is what keeps this cold: the walk runs
/// only for a document whose fold dropped an anchor definition, and the shape that reached it
/// (libFuzzer `yaml_roundtrip` crash-a7b68980) emitted `? *b` with no `&b` anywhere, which its
/// own reader refused.
fn inline_dropped_uses(
    node: &mut CustomNode,
    dropped: &NodeMap<String, CustomNode>,
    defined: &mut Vec<String>,
) -> Vec<(String, CustomNode)> {
    if let CustomNode::Alias { name, .. } = node {
        let Some(replacement) = dropped.get(name).cloned() else {
            return Vec::new();
        };
        if defined.iter().any(|seen| seen == name) {
            return Vec::new();
        }
        *node = replacement;
        // The inlined copy can name anchors of its own, and those definitions may have left the
        // tree in the same document's fold: `<<: &b` over a body whose own `&c` folded against a
        // plain null key drops both definitions, and the body only re-enters the tree here. A
        // single pass over the tree cannot see inside it, so the copy is walked as if it had
        // stood in this position from the start — that registers its own anchor in document
        // order and inlines what it still names (libFuzzer `yaml_roundtrip` crash-e1e921af,
        // whose emission defined neither name and was refused by this library's own reader).
        return inline_dropped_uses(node, dropped, defined);
    }
    if let Some(name) = node.anchor() {
        defined.push(name.to_string());
    }
    let mut displaced = Vec::new();
    match node {
        CustomNode::Mapping { pairs, .. } => {
            let old = core::mem::take(pairs);
            for (mut key, mut value) in old {
                displaced.append(&mut inline_dropped_uses(&mut key, dropped, defined));
                displaced.append(&mut inline_dropped_uses(&mut value, dropped, defined));
                fold_rewritten_key(pairs, &mut key, &mut displaced);
                pairs.insert(key, value);
            }
        }
        CustomNode::Sequence { items, .. } => {
            for item in items.iter_mut() {
                displaced.append(&mut inline_dropped_uses(item, dropped, defined));
            }
        }
        _ => {}
    }
    displaced
}

/// Fold the sibling a key rewritten from an alias now duplicates.
///
/// The receiver folds a mapping's null key and merge key as the pairs are inserted, because the
/// writer spells both spellings alike and a re-read keeps only the last of them. A key only becomes
/// one of those *after* the rewrite, and the rebuild in `inline_aliases` re-inserts it without that
/// fold: `? *b` inlined into an anchored null then stood beside the mapping's own `:` key, the
/// writer emitted both as `~:`, and the `~: ~` line vanished on the next read (libFuzzer
/// `yaml_roundtrip` crash-49f44d18). Notes and the dropped pair's definitions are handled the way
/// the receiver handles them, so folding here loses neither.
fn fold_rewritten_key(
    pairs: &mut NodeMap<CustomNode, CustomNode>,
    key: &mut CustomNode,
    displaced: &mut Vec<(String, CustomNode)>,
) {
    let is_merge = is_merge_key(key);
    // A rewritten key can also become the text twin of a sibling the map already
    // holds. A merge expansion or the receiver's null-key fold drops the pair whose
    // node collides with an own key, but an alias that still named that node is
    // inlined HERE as a key, and the inlined copy carries the identity the filter
    // never saw: the reader refuses the emission those two pairs spell. GitHub
    // issue #810 bug A was the tagged spelling (`! "": ~` beside `&.?- ! "": ~`);
    // GitHub issue #865 is its untagged sibling, where `: &b k` is folded away by
    // a second null key and `? *b` comes back as `&b k` beside the map's own `k`.
    // Both use the merge filter's identity (`same_emitted_key`), so this fold, the
    // merge filter, the null fold and the receiver's duplicate checks keep answering
    // one question. Container keys stay on the whole-node path, which the map's own
    // insert already folds.
    let tagged = matches!(
        key,
        CustomNode::Scalar { meta, .. } | CustomNode::Null { meta }
            if meta.tag().is_some()
    );
    let untagged_scalar = matches!(
        key,
        CustomNode::Scalar { meta, .. } if meta.tag().is_none()
    );
    if !is_merge && !is_null_key(key) && !tagged && !untagged_scalar {
        return;
    }
    let duplicate = pairs.keys().position(|k| {
        if is_merge {
            is_merge_key(k)
        } else if tagged || untagged_scalar {
            yaml::merge::same_emitted_key(k, key)
        } else {
            is_null_key(k)
        }
    });
    let Some(index) = duplicate else {
        return;
    };
    let mut notes: Vec<Comment> = Vec::new();
    if let Some((dropped_key, dropped_value)) = pairs.shift_remove_index(index) {
        for carried in [dropped_key, dropped_value] {
            notes.extend(carried.leading_comments().iter().cloned());
            collect_anchored_nodes(&carried, displaced);
            if let Some(inline) = carried.comment().filter(|c| !c.standalone) {
                notes.push(inline.clone());
            }
        }
    }
    for note in notes {
        key.push_leading_comment(note);
    }
}

/// 使用 granit-parser 解析 YAML 字符串为 `CustomNode` AST。
///
/// # Arguments
/// * `yaml` - YAML 内容字符串。
///
/// # Returns
/// 成功时返回解析后的 AST 根节点，空内容返回 `Null` 节点。
///
/// # Errors
/// 返回 `Err(String)` 格式为 `"YAML parse error: <行号>:<列号>: <消息>"`。
///
/// # Examples
/// ```rust
/// use pyrs_yaml_core::parser::parse;
/// use pyrs_yaml_core::parser::yaml::Schema;
/// let ast = parse("key: value", Schema::Core).unwrap();
/// ```
///
/// Parse a YAML string into a CustomNode AST using granit-parser
pub fn parse(yaml: &str, schema: impl Into<Schema>) -> Result<CustomNode, ParseError> {
    parse_with_options(yaml, true, schema, 1000, DuplicateKeys::default())
}

/// granit `Options` for every parse this crate performs — the reader side of
/// the writer↔reader contract in one place.
///
/// `max_buffered_comment_events` leaves granit's default (96) for an
/// effectively unbounded value. While a collection entry's value is still
/// unresolved the reader buffers consecutive comment events and refuses past
/// the ceiling — but this engine's writer legally emits stacks of unbounded
/// length there: a note stack rides its node, and a block body's stack cannot
/// move above its entry without changing the owner the reader reports it on,
/// so for those shapes *no* stable spelling exists under a finite ceiling.
/// libFuzzer crossed the default in the first wall it built past the 100-line
/// hoist of crash-c5f32014 (crash-b1e3bb70 / crash-dc3ade22: 104 buffered
/// comments), and every larger wall would follow. The buffer is transient and
/// linear in the input the parse already holds in memory, so the ceiling buys
/// this embedded use nothing the contract doesn't pay for.
pub(crate) fn granit_parse_options() -> granit_parser::Options {
    // Field assignment, not struct syntax: granit's `Options` is `#[non_exhaustive]`
    // and refuses literal construction from outside its crate, but a `default()`
    // instance's public fields stay writable.
    let mut options = granit_parser::Options::default();
    options.max_buffered_comment_events = usize::MAX;
    options
}

/// Whether a granit comment placement denotes a standalone (own-line)
/// comment, as opposed to an inline trailing one. Shared by the AST and
/// stream receivers so the placement taxonomy lives in exactly one place.
pub(crate) fn is_standalone_placement(p: &granit_parser::Placement) -> bool {
    matches!(
        p,
        granit_parser::Placement::Above
            | granit_parser::Placement::Free
            | granit_parser::Placement::Last
    )
}

/// True when a line break separates the candidate node's end from the comment,
/// i.e. the comment is on a strictly later line.
///
/// Only the gap between the two is scanned, so this stays `O(distance)`;
/// building a whole-document line table here would put an `O(len)` pass on
/// the first comment of every document, on the parse hot path. A comment
/// that starts at or before the candidate's real end - notably a note on a
/// block scalar's header line, while granit spans that node at its
/// *content* - is never reported as separated, so it keeps binding inline.
///
/// Shared by the tree and the stream: both ask the same question of the same
/// text, and the answer decides whether a same-line note trails the node
/// before it or leads the node after it.
pub(crate) fn line_break_between(text: &str, node_end: usize, comment_byte: usize) -> bool {
    let bytes = text.as_bytes();
    // A block collection's span runs through the line break that ends its own
    // line, so `node_end` can already sit on the *next* line and the gap it
    // produces holds no break even though the note is on later text. Back over
    // the blanks the span swallowed before looking for the break: `b:` /
    // ` ?` (span `4..6`) / `? #i` otherwise looked same-line, the note landed
    // as the nested mapping's trailing comment, the writer spilled it inside
    // that mapping, the re-read gave it to the shallower next entry, and
    // ownership climbed a level every round (libFuzzer `yaml_roundtrip`
    // crash-0e1c4378, minimised to `b:\n ?\n? #i`).
    let mut end = node_end.min(bytes.len());
    while end > 0 && matches!(bytes[end - 1], b' ' | b'\t' | b'\r' | b'\n') {
        end -= 1;
    }
    // The break is `\n`, `\r\n` or a lone `\r` - the set granit splits lines on,
    // which the blank trim above already knows. Reading only `\n` called
    // `- :\r- #-` same-line, so its note bound back onto the mapping instead of
    // carrying to the item that follows; the writer then placed a container note by
    // its own rule, the re-read handed the same note to the pair's value, and the
    // document needed two rounds to settle.
    comment_byte > end
        && bytes
            .get(end..comment_byte.min(bytes.len()))
            .is_some_and(|gap| gap.iter().any(|b| *b == b'\n' || *b == b'\r'))
}

/// Drive `AstReceiver` over `yaml` with the shared error contract:
/// parse failure, duplicate-key rejection, max-depth rejection and — on the
/// single-document route — the second document's arrival are all mapped here, so
/// the single-document and multi-document entry points can never drift. The
/// receiver is returned so callers can pick `result` (single) or `documents`
/// (stream) as they need.
fn load_ast<'a>(
    yaml: &'a str,
    max_depth: usize,
    duplicate_keys: DuplicateKeys,
    collect_documents: bool,
) -> Result<AstReceiver<'a>, ParseError> {
    let mut receiver = AstReceiver::new(yaml, max_depth, duplicate_keys);
    receiver.collect_documents = collect_documents;
    let mut parser = SaphyrParser::new_from_str_with_options(yaml, granit_parse_options());
    parser
        .load(&mut receiver, true)
        .map_err(|e| ParseError::Syntax {
            message: format!("YAML parse error: {}", e),
            line: 0,
            col: 0,
        })?;
    if let Some(err) = receiver.duplicate_key_error {
        return Err(err);
    }
    if let Some(err) = receiver.flow_indent_error {
        return Err(err);
    }
    if receiver.max_depth_exceeded {
        return Err(ParseError::MaxDepthExceeded(DepthError(max_depth)));
    }
    if let Some((line, col)) = receiver.single_document_conflict {
        return Err(ParseError::SingleDocumentExpected { line, col });
    }
    Ok(receiver)
}

/// 使用选项解析 YAML 字符串。
///
/// # Arguments
/// * `yaml` - YAML 内容字符串。
/// * `resolve_merges` - 是否在解析后解析合并键（`<<`）。
///   合并键会将源映射的键值对合并到目标映射中。
///
/// # Returns
/// 成功时返回解析后的 AST 根节点。
///
/// # Errors
/// 返回 `Err(String)` 格式为 `"YAML parse error: <行号>:<列号>: <消息>"`。
///
/// Parse a YAML string with options
pub fn parse_with_options(
    yaml: &str,
    resolve_merges: bool,
    schema: impl Into<Schema>,
    max_depth: usize,
    duplicate_keys: DuplicateKeys,
) -> Result<CustomNode, ParseError> {
    Ok(parse_document(yaml, resolve_merges, schema, max_depth, duplicate_keys)?.node)
}

/// A parsed document together with the version its `%YAML` directive declared.
#[derive(Debug, Clone)]
pub struct ParsedDocument {
    /// The document tree, exactly as [`parse_with_options`] returns it.
    pub node: CustomNode,
    /// What a `%YAML` directive declared, e.g. `"1.1"`, or `None` when the document carries none.
    /// Reporting is the whole contract: the reader resolves a document the same way whatever its
    /// directive says, and the writer does not re-emit the directive.
    pub version: Option<String>,
}

/// Parse one document and report the directive that arrived with it.
///
/// One is the whole contract: input carrying a second document is refused with
/// [`ParseError::SingleDocumentExpected`] rather than resolved to some document of the stream,
/// because whichever one this route picked, the caller lost the rest without asking to. Use
/// [`parse_all_documents`] for a stream.
///
/// The layer above [`parse`] answers "which version is this document" with the reader's own
/// version, hardcoded, so a stream declaring `%YAML 1.1` and one declaring nothing both answered
/// `1.2`. granit hands the declared version over in `Event::DocumentStart`; this is the seam that
/// carries it out.
pub fn parse_document(
    yaml: &str,
    resolve_merges: bool,
    schema: impl Into<Schema>,
    max_depth: usize,
    duplicate_keys: DuplicateKeys,
) -> Result<ParsedDocument, ParseError> {
    let _schema = schema.into();
    // Handle empty YAML - by YAML's own vocabulary. `str::trim` is Unicode-based
    // and also strips NBSP, which the reader treats as an ordinary scalar
    // character, so trimming with it turned a NBSP-only document into `null`
    // (libFuzzer `yaml_roundtrip` crash-512814).
    if pyrs_schema::is_yaml_blank_only(yaml) {
        return Ok(ParsedDocument {
            node: CustomNode::plain_null(),
            version: None,
        });
    }

    let mut receiver = load_ast(yaml, max_depth, duplicate_keys, false)?;
    let has_merge_key = receiver.has_merge_key;
    let version = receiver.document_version.take();

    // Get the parsed node (handle empty documents, and a document that carried
    // nothing but comments).
    let mut node = receiver.finish_document();

    // Resolve merge keys (<<) after parsing (if enabled and any were detected)
    if resolve_merges && has_merge_key {
        resolve_merge_keys(&mut node);
    }

    Ok(ParsedDocument { node, version })
}

/// 解析包含多个 YAML 文档的字符串（以 `---` 分隔），支持 `resolve_merges` 选项。
///
/// # Arguments
/// * `yaml` - 包含一个或多个 YAML 文档的字符串。
/// * `resolve_merges` - 是否在解析后解析合并键（`<<`）。
///
/// # Returns
/// `CustomNode` 列表，每个文档对应一个元素。
/// 空内容返回空列表，单文档也返回单元素列表。
///
/// # Errors
/// 返回 `Err(String)`，格式为 `"YAML parse error: document #{doc_index} at <行号>:<列号>: <消息>"`。
///
/// Parse multiple YAML documents from a single string using saphyr document events
pub fn parse_all(yaml: &str, schema: impl Into<Schema>) -> Result<Vec<CustomNode>, ParseError> {
    parse_all_with_options(yaml, true, schema, 1000, DuplicateKeys::default())
}

/// 解析包含多个 YAML 文档的字符串，支持选项。
pub fn parse_all_with_options(
    yaml: &str,
    resolve_merges: bool,
    _schema: impl Into<Schema>,
    max_depth: usize,
    duplicate_keys: DuplicateKeys,
) -> Result<Vec<CustomNode>, ParseError> {
    Ok(
        parse_all_documents(yaml, resolve_merges, _schema, max_depth, duplicate_keys)?
            .into_iter()
            .map(|doc| doc.node)
            .collect(),
    )
}

/// 解析多文档流，并报告每个文档各自的 `%YAML` 指令。
///
/// A stream may declare a different version per document, so the answer travels with each
/// document rather than collapsing to the first one.
pub fn parse_all_documents(
    yaml: &str,
    resolve_merges: bool,
    schema: impl Into<Schema>,
    max_depth: usize,
    duplicate_keys: DuplicateKeys,
) -> Result<Vec<ParsedDocument>, ParseError> {
    let _schema = schema.into();
    // Handle empty YAML (same YAML-blank rule as `parse`; see crash-512814).
    if pyrs_schema::is_yaml_blank_only(yaml) {
        return Ok(Vec::new());
    }

    let mut receiver = load_ast(yaml, max_depth, duplicate_keys, true)?;
    let has_merge_key = receiver.has_merge_key;

    if receiver.documents.is_empty() {
        // Single document — return as-is, notes included.
        let version = receiver.document_version.take();
        let mut node = receiver.finish_document();
        if resolve_merges && has_merge_key {
            resolve_merge_keys(&mut node);
        }
        return Ok(vec![ParsedDocument { node, version }]);
    }

    let results = core::mem::take(&mut receiver.documents);
    let versions = core::mem::take(&mut receiver.document_versions);
    let mut docs: Vec<ParsedDocument> = results
        .into_iter()
        .enumerate()
        .map(|(index, node)| ParsedDocument {
            node,
            version: versions.get(index).cloned().flatten(),
        })
        .collect();
    if resolve_merges && has_merge_key {
        for doc in &mut docs {
            resolve_merge_keys(&mut doc.node);
        }
    }
    Ok(docs)
}

/// Convert saphyr tag to our Tag format
pub(crate) fn convert_tag(tag: &granit_parser::Tag) -> Tag {
    // granit-parser uses full URIs like "tag:yaml.org,2002:str"
    // We need to convert back to short form like "!!str"
    let handle = tag.handle();
    let suffix = tag.suffix();

    if handle == "tag:yaml.org,2002:" {
        // Core schema tag - use !! prefix
        Tag {
            handle: "!!".to_string(),
            suffix: suffix.to_string(),
        }
    } else if handle == "!" {
        // Local tag
        Tag {
            handle: "!".to_string(),
            suffix: suffix.to_string(),
        }
    } else {
        // Other tags
        Tag {
            handle: handle.to_string(),
            suffix: suffix.to_string(),
        }
    }
}

/// A document is splice-eligible when every block container's direct children
/// sit at the default serializer's indentation (layout parameters read from
/// `SerializeOptions::default()`, not hardcoded). Flow containers are skipped:
/// the gate is doc-wide, so flow docs stay eligible — only flow *regions* fall
/// back (Task 4 P4). CRLF/BOM docs and docs whose layout can't be verified
/// (missing source ranges: merged keys, programmatic AST) always fall
/// back (P1). Alias keys and alias items are excluded explicitly rather
/// than through the missing-range accident, because aliases now carry
/// ranges; an alias used as a mapping *value* never affected eligibility
/// and still does not.
pub fn check_default_layout(node: &CustomNode, text: &str) -> bool {
    if text.contains('\r') || text.starts_with('\u{FEFF}') {
        return false;
    }
    let def = crate::serializer::SerializeOptions::default();
    let line_offsets = compute_line_offsets(text);
    let mut cursor = LineCursor::new(&line_offsets);
    check_node_layout(node, text, &mut cursor, &def, def.indent_offset)
}

/// Linear line-cursor over precomputed line offsets. Children of a container
/// appear in source order, so their offsets are monotonically increasing —
/// a single forward pass replaces per-node binary search.
pub struct LineCursor<'a> {
    offsets: &'a [usize],
    idx: usize,
}

impl<'a> LineCursor<'a> {
    fn new(offsets: &'a [usize]) -> Self {
        Self { offsets, idx: 0 }
    }

    /// Advance to the line containing `byte_offset`; returns its start.
    fn line_start_of(&mut self, byte_offset: usize) -> usize {
        while self.idx + 1 < self.offsets.len() && self.offsets[self.idx + 1] <= byte_offset {
            self.idx += 1;
        }
        self.offsets[self.idx]
    }

    /// Column of `byte_offset` on its line.
    fn column_of(&mut self, byte_offset: usize) -> usize {
        byte_offset - self.line_start_of(byte_offset)
    }
}

/// Recursive layout walk: verifies each block container's direct children sit
/// at `content_indent` (the indent its children must occupy).
pub fn check_node_layout(
    node: &CustomNode,
    text: &str,
    cursor: &mut LineCursor<'_>,
    def: &crate::serializer::SerializeOptions,
    content_indent: usize,
) -> bool {
    match node {
        CustomNode::Scalar { .. } | CustomNode::Null { .. } | CustomNode::Alias { .. } => true,
        CustomNode::Mapping {
            pairs, flow_style, ..
        } => {
            if *flow_style {
                return true;
            }
            for (key, value) in pairs {
                // Aliases now carry source ranges, but splice eligibility for a
                // document that uses one as a key is kept excluded explicitly:
                // the exclusion used to be an accident of aliases having no
                // range at all, and the ruling keeps splice qualification
                // unchanged (an alias-valued document is separate behaviour).
                if matches!(key, CustomNode::Alias { .. }) {
                    return false;
                }
                let Some(key_range) = key.source_range() else {
                    return false; // merged keys / programmatic nodes: not verifiable
                };
                if cursor.column_of(key_range.start) != content_indent {
                    return false;
                }
                // Complex block container keys sit after "? " (content_indent + 2)
                if !check_node_layout(key, text, cursor, def, content_indent + 2) {
                    return false;
                }
                match value {
                    CustomNode::Mapping {
                        flow_style: false, ..
                    } if !check_node_layout(
                        value,
                        text,
                        cursor,
                        def,
                        content_indent + def.indent_mapping,
                    ) =>
                    {
                        return false;
                    }
                    CustomNode::Sequence {
                        flow_style: false, ..
                    } if !check_node_layout(
                        value,
                        text,
                        cursor,
                        def,
                        content_indent + def.indent_sequence,
                    ) =>
                    {
                        return false;
                    }
                    _ => {} // flow container, scalar, null, alias: nothing to check
                }
            }
            true
        }
        CustomNode::Sequence {
            items, flow_style, ..
        } => {
            if *flow_style {
                return true;
            }
            for item in items {
                // Same explicit exclusion as alias keys above: alias items used
                // to fail here for lack of a range, and the ruling keeps that
                // fallback now that they carry one.
                if matches!(item, CustomNode::Alias { .. }) {
                    return false;
                }
                let Some(item_range) = item.source_range() else {
                    return false;
                };
                // The item's line must start with `<content_indent>- `
                let line_start = cursor.line_start_of(item_range.start);
                let bytes = text.as_bytes();
                if bytes.get(line_start + content_indent) != Some(&b'-') {
                    return false;
                }
                match bytes.get(line_start + content_indent + 1) {
                    None | Some(b' ' | b'#') => {}
                    _ => return false,
                }
                // Block container items are emitted compact ("- key: value"), so
                // their content sits at content_indent + 2 (after the dash)
                match item {
                    CustomNode::Mapping {
                        flow_style: false, ..
                    }
                    | CustomNode::Sequence {
                        flow_style: false, ..
                    } if !check_node_layout(item, text, cursor, def, content_indent + 2) => {
                        return false;
                    }
                    _ => {}
                }
            }
            true
        }
    }
}

/// Build a char-index → byte-offset table. `offsets[char_idx]` is the byte
/// offset of the `char_idx`-th char. saphyr `Marker::index()` is a char index.
pub(crate) fn char_to_byte_offsets(text: &str) -> Vec<usize> {
    let mut out = Vec::with_capacity(text.chars().count() + 1);
    out.push(0);
    for (i, c) in text.char_indices() {
        out.push(i + c.len_utf8());
    }
    out.push(text.len());
    out
}

/// Event receiver that builds CustomNode AST
struct AstReceiver<'a> {
    yaml_text: &'a str,
    /// Pre-computed byte offsets for each line start (O(1) line access)
    char_offsets: Option<Vec<usize>>,
    /// Standalone/inline comments per in-progress container, parallel to
    /// `stack`. A single shared slot was clobbered by nested container starts
    /// (a block mapping's header comment vanished when its first value was
    /// itself a container), and a single `Option` per container kept only the
    /// last of any stacked notes — so the slot is a list.
    comment_stack: Vec<Vec<Comment>>,
    /// Set once any scalar in the document carries a tag. A tag-free document -
    /// the shape both Ir fixtures have - then never walks a finished mapping for
    /// tagged keys, and pays one bool.
    saw_tag: bool,
    /// Set once a container stands in mapping-key position. A document whose keys are all
    /// scalars - both Ir fixtures among them - then never enters the complex-key probe,
    /// which asks the writer and re-reads its text (see `duplicate_complex_key`).
    saw_container_key: bool,
    stack: Vec<ParseState>,
    result: Option<CustomNode>,
    /// Whether to collect completed documents for multi-doc parsing. When
    /// false (single-document parse), `DocumentEnd` skips the full AST clone.
    collect_documents: bool,
    /// Completed documents (for multi-doc parsing)
    documents: Vec<CustomNode>,
    /// The version the current document's `%YAML` directive declared, `None` when it declared
    /// none. granit hands this in `Event::DocumentStart` and it used to be dropped there, which
    /// left every caller to answer the same question with the reader's own version.
    document_version: Option<String>,
    /// `document_version` for each finished document, parallel to `documents`. A stream may
    /// declare a different version per document, so the pairing is kept, not collapsed.
    document_versions: Vec<Option<String>>,
    /// Current anchor ID to name mapping
    anchors: NodeMap<usize, String>,
    /// Standalone notes seen so far that have not met a node yet, in source
    /// order, each paired with the byte offset of its `#`. A list, not a slot:
    /// stacking any number of comment lines above one key is ordinary, and
    /// overwriting here kept only the last of them. The offset lets a scalar
    /// drain only the notes that sit *above* it: granit defers an empty scalar's
    /// event past the comment line that follows it, so without the position test
    /// the scalar slurps a note that belongs to the next item (crash-12c96086).
    pending_standalone_comment: Vec<(Comment, usize)>,
    /// Set once `DocumentEnd` has fired for the current document, and cleared by the
    /// next `DocumentStart`. A note reported after that point cannot be any node's
    /// trailing note — there is no node left to trail — so it must travel through the
    /// pending slot to `finish_document` instead of being attached back onto the
    /// finished root.
    document_ended: bool,
    /// Maximum allowed nesting depth for mapping/sequence containers
    max_depth: usize,
    /// Set to true when the maximum nesting depth is exceeded
    max_depth_exceeded: bool,
    /// What the reader does with two keys that YAML counts as one.
    duplicate_keys: DuplicateKeys,
    /// Stored duplicate key error (since on_event can't return Result)
    duplicate_key_error: Option<ParseError>,
    /// Anchors defined by entries the duplicate-key fold removed, paired with the node
    /// that carried them. An alias may still name one of these, and a definition that
    /// left the tree cannot be re-added by the writer — `finish_document` inlines the
    /// node at each remaining use so the emission never references an undefined anchor
    /// (libFuzzer `yaml_roundtrip` crash-43eca7a3).
    orphaned_anchors: Vec<(String, CustomNode)>,
    /// Whether any `<<` merge key was detected during parsing
    has_merge_key: bool,
    /// Set when a multi-line flow collection has a continuation line indented
    /// no further than its enclosing block collection (yaml-test-suite `9C9N`).
    /// granit-parser 1.3 wrongly accepts these; this in-tree guard restores the
    /// strictness the v0.11.5 audit pinned. Stored because `on_event` cannot
    /// return a `Result`, mirroring `duplicate_key_error`.
    flow_indent_error: Option<ParseError>,
    /// `DocumentStart` events seen so far in this stream.
    document_starts: usize,
    /// Position of the second `DocumentStart`, recorded only on the single-document route.
    ///
    /// Before this existed, a stream reached through `parse` overwrote `result` once per
    /// document and the caller received the last one: `a: 1\n---\nb: 2\n` answered `b: 2`, and
    /// `a: 1\n---\n` answered null. Both readings discard data the caller never asked to
    /// discard, so the route now reports the seam instead of choosing a document for them.
    single_document_conflict: Option<(usize, usize)>,
}

/// Scalar keys already seen in one mapping, keyed by content.
///
/// The std build keeps `HashSet`, the one-table-per-mapping structure
/// `tests/alloc_gate.rs` prices. `alloc` carries no hasher, so the `no_std`
/// build uses the crate's `NodeMap` instead, whose `FxHasher` needs no
/// entropy; the ordered map's entries vector is the one extra allocation per
/// mapping that the no_std ceiling records.
#[cfg(feature = "std")]
type SeenValueKeys = std::collections::HashSet<Arc<str>>;
#[cfg(not(feature = "std"))]
type SeenValueKeys = NodeMap<Arc<str>, ()>;

#[cfg(feature = "std")]
fn new_seen_value_keys() -> SeenValueKeys {
    SeenValueKeys::new()
}
#[cfg(not(feature = "std"))]
fn new_seen_value_keys() -> SeenValueKeys {
    NodeMap::default()
}

/// Record `key` and report whether it was new to this mapping.
#[cfg(feature = "std")]
fn note_scalar_key(seen: &mut SeenValueKeys, key: &Arc<str>) -> bool {
    seen.insert(Arc::clone(key))
}
#[cfg(not(feature = "std"))]
fn note_scalar_key(seen: &mut SeenValueKeys, key: &Arc<str>) -> bool {
    seen.insert(Arc::clone(key), ()).is_none()
}

/// The name a duplicate is reported under: a scalar by its value, anything else by its debug form.
fn shown_key(key: &CustomNode) -> String {
    match key {
        CustomNode::Scalar { value, .. } => value.to_string(),
        k => format!("{k:?}"),
    }
}

/// Move what a folded-away pair holds onto the key that survives the fold, and register every
/// anchor it defined as an orphan.
///
/// Both directions need this: `as_is`, `error` and `last_wins` keep the incoming pair and drop the
/// one already in the map, `first_wins` keeps the slot and drops the incoming pair. A lost note is
/// silent and stable, so only the fuzz tier's note-survival oracle would see it; a lost anchor
/// definition becomes text this library's own reader refuses.
fn carry_folded(
    dropped: &[&CustomNode],
    survivor: &mut CustomNode,
    orphaned: &mut Vec<(String, CustomNode)>,
) {
    for carried in dropped {
        for note in carried.leading_comments() {
            survivor.push_leading_comment(note.clone());
        }
        collect_anchored_nodes(carried, orphaned);
        if let Some(inline) = carried.comment().filter(|c| !c.standalone) {
            survivor.push_leading_comment(inline.clone());
        }
    }
}

/// Return the pair at `index` to the slot it came from after carrying what the folded-away side
/// held onto its key.
///
/// `IndexMap` will not hand out `&mut K`, so the survivor is lifted, carried onto, and put back at the
/// index it came from - the mapping's order is the promise that decides the rebuild.
#[inline(never)]
fn fold_onto_slot(
    pairs: &mut NodeMap<CustomNode, CustomNode>,
    index: usize,
    dropped: &[&CustomNode],
    orphaned: &mut Vec<(String, CustomNode)>,
) {
    if let Some((mut survivor, kept)) = pairs.shift_remove_index(index) {
        carry_folded(dropped, &mut survivor, orphaned);
        pairs.insert_before(index, survivor, kept);
    }
}

/// Fold a repeat of one key onto the pair already in the map, keeping that earlier pair's value.
///
/// The body is deliberately outside `push_node`: the default policy never reaches it, and inlined it
/// every pair of every document paid for the code size.
#[inline(never)]
fn fold_keeping_first(
    pairs: &mut NodeMap<CustomNode, CustomNode>,
    key: CustomNode,
    node: CustomNode,
    seen_value_keys: &mut SeenValueKeys,
    orphaned: &mut Vec<(String, CustomNode)>,
) {
    // The scalar and emitted-value identities are the same tests the collision path runs, with the
    // direction reversed: the pair already in the map keeps its value and this one is carried onto it.
    let mut value_hit = false;
    if let CustomNode::Scalar { value, meta, .. } = &key
        && meta.tag().is_none()
    {
        value_hit = !note_scalar_key(seen_value_keys, value);
    }
    let mut slot = pairs.get_index_of(&key);
    if slot.is_none() && value_hit {
        // Same identity the value set tracks: an untagged scalar of one value.
        if let CustomNode::Scalar { value, .. } = &key {
            slot = pairs.keys().position(|k| {
                matches!(k, CustomNode::Scalar { value: seen, meta, .. }
                    if meta.tag().is_none() && seen == value)
            });
        }
    }
    match slot {
        Some(index) => fold_onto_slot(pairs, index, &[&key, &node], orphaned),
        None => {
            pairs.insert(key, node);
        }
    }
}

/// Tagged scalar keys already seen in one mapping, keyed by the tag *and* the
/// value: YAML's own equality for scalar nodes.
///
/// Kept apart from [`SeenValueKeys`] because an untagged key is identified by its
/// value alone, and composing both identities into one string would let a quoted
/// value equal a composed one. The tag is the whole [`Tag`] rather than its
/// spelling for the same reason - `!<!foo>` and `!foo` spell alike but are
/// different tags.
#[cfg(feature = "std")]
type SeenTaggedKeys = std::collections::HashSet<(Tag, Arc<str>)>;
#[cfg(not(feature = "std"))]
type SeenTaggedKeys = NodeMap<(Tag, Arc<str>), ()>;

/// The first duplicate among `pairs` whose keys carry a tag, or `None`.
///
/// Out of line and asked only once a mapping has closed: the check sat in
/// `push_node` first, and that call site alone - unreachable on a document with
/// no tag, so pure code generation - moved every `parse_*` scenario past the Ir
/// gate's tolerance. The finished pair list holds the same keys, and only a
/// document that carried a tag (`AstReceiver::saw_tag`) reaches the walk.
fn duplicate_tagged_key(pairs: &NodeMap<CustomNode, CustomNode>) -> Option<String> {
    let mut seen = SeenTaggedKeys::default();
    for (key, _) in pairs {
        match key {
            CustomNode::Scalar { value, meta, .. } => {
                let Some(tag) = meta.tag() else { continue };
                if !insert_tagged_key(&mut seen, tag, value) {
                    return Some(format!("{}{} {value}", tag.handle, tag.suffix));
                }
            }
            // A tagged null joins the tagged scalars instead of the null fold - the
            // writer spells it `null`, so `&a !E null` and `&b !E null` are one
            // node however their anchors differ.
            CustomNode::Null { meta } => {
                let Some(tag) = meta.tag() else { continue };
                let text: Arc<str> = Arc::from("null");
                if !insert_tagged_key(&mut seen, tag, &text) {
                    return Some(format!("{}{} null", tag.handle, tag.suffix));
                }
            }
            _ => {}
        }
    }
    None
}

/// Record one tagged key and report whether it was new.
fn insert_tagged_key(seen: &mut SeenTaggedKeys, tag: &Tag, value: &Arc<str>) -> bool {
    let entry = (tag.clone(), Arc::clone(value));
    #[cfg(feature = "std")]
    {
        seen.insert(entry)
    }
    #[cfg(not(feature = "std"))]
    {
        seen.insert(entry, ()).is_none()
    }
}

/// The first pair of container keys whose written lines carry the same node, or `None`.
///
/// Key position is lossy on purpose: a block scalar cannot stand on a key line, so
/// `write_scalar_for_key` quotes it; an empty plain key has to be quoted or it reads back
/// as null; and the plain writer quotes text that would not read back unchanged (`a:b`
/// reaches the page as `"a:b"`). Two keys that differ only in such spellings stay apart in
/// the node map - the reader compares nodes - while the writer lays them down identically
/// and its own reader then refuses the second as a duplicate: libFuzzer `yaml_roundtrip`
/// crash-b88f1b4f emitted `? !? "": ~` twice for a mapping whose keys were
/// `{!? <empty literal>: ~}` and `{!? <empty plain>: ~}`.
///
/// The comparison is not a hand-held model of those rules: each key is emitted as the key
/// of a one-pair mapping and read back, and the nodes are compared - the reader's own
/// verdict on the writer's own text. Reading it back is also what puts a note the writer
/// hoists above the `?` where the reader reports it (at the marker's level, not on the
/// key), which node equality alone would miss. The probe is read with duplicates allowed,
/// so this check cannot recurse into itself.
///
/// A key the writer cannot lay out at all is skipped: that refusal belongs to `to_yaml`,
/// and reporting it as a duplicate would name the wrong failure.
fn duplicate_complex_key(pairs: &NodeMap<CustomNode, CustomNode>, flow: bool) -> Option<String> {
    let mut seen: NodeMap<CustomNode, ()> = NodeMap::default();
    for (key, _) in pairs {
        if !matches!(
            key,
            CustomNode::Mapping { .. } | CustomNode::Sequence { .. }
        ) {
            continue;
        }
        let Some(read_back) = read_back_key(key, flow) else {
            continue;
        };
        if seen.insert(read_back, ()).is_some() {
            return Some(format!("{key:?}"));
        }
    }
    None
}

/// The text the writer lays down for `node` in mapping-key position.
///
/// Wrapping the node in a one-pair mapping is what makes this the writer's own key path
/// rather than a second model of it: the `?` marker, the body indent, the hoisting of a
/// standalone note above the marker, and every key-position normalisation are the same
/// code the document itself runs.
///
/// The entry it calls is the outlined one for a reason. Fat LTO is whole-program: a
/// second caller of `to_yaml_with_options` drawn from here made LLVM stop inlining it
/// where it was inlined before, and the six `serialize_*` scenarios each read +74,000
/// counted instructions (+2.35% on `serialize_small`) while the emitted bytes stayed
/// identical.
fn key_position_text(node: &CustomNode, flow: bool) -> Option<String> {
    let mut pairs = NodeMap::default();
    pairs.insert(node.clone(), CustomNode::plain_null());
    let probe = CustomNode::Mapping {
        pairs,
        flow_style: flow,
        meta: NodeMeta::default(),
    };
    crate::serializer::to_yaml_default_outlined(&probe)
}

/// Read one probe document with duplicates allowed, so the caller's own check cannot
/// recurse into itself.
#[inline(never)]
fn parse_probe(text: &str) -> Result<CustomNode, ParseError> {
    parse_with_options(text, false, Schema::Core, 1000, DuplicateKeys::LastWins)
}

/// The key node the reader builds from `key`'s own written key line.
///
/// The probe entry is reached through a codegen barrier on purpose, and it is this thin
/// wrapper rather than `parse_with_options` itself. Fat LTO otherwise sees this edge as
/// the parser calling itself: `parse_with_options` enters the receiver's recursive SCC,
/// `on_mapping_end` stops being inlined into `on_event`, and `parse_small` read +234
/// instructions per parse on a document holding no container key, where this function
/// never runs. Taking the big entry's address instead only moved the cost - it was
/// outlined and `load_ast` with it, +149 per parse. The barrier costs one indirect call
/// on a path that only runs for a mapping holding at least two container keys.
///
/// The merge fold asks the same question of a contributed container key
/// (`yaml::merge::container_keys_collide`), which is what keeps the two verdicts one.
pub(crate) fn read_back_key(key: &CustomNode, flow: bool) -> Option<CustomNode> {
    let text = key_position_text(key, flow)?;
    type Probe = fn(&str) -> Result<CustomNode, ParseError>;
    let parse: Probe = core::hint::black_box(parse_probe);
    let node = parse(&text).ok()?;
    let CustomNode::Mapping { pairs, .. } = node else {
        return None;
    };
    pairs.into_iter().next().map(|(key, _)| key)
}

#[derive(Debug)]
enum ParseState {
    /// Building a mapping
    Mapping {
        pairs: NodeMap<CustomNode, CustomNode>,
        current_key: Box<Option<CustomNode>>,
        /// Scalar-key values already seen, tracked by content so YAML's
        /// "keys are their value" identity is enforced: `key`, `key # c` and
        /// `"key"` are the same key even though their `CustomNode` (style /
        /// trailing comment / anchor) differ. Without this the `IndexMap`
        /// (keyed by full node) kept both, no duplicate fired, yet the
        /// serializer drops key decor and emitted two colliding `key:` lines
        /// that re-parse rejected (libFuzzer `yaml_roundtrip` crash-3b0a7d1d).
        /// Holds `Arc<str>` so recording a seen key is a refcount bump off the
        /// node's existing allocation, not a fresh `String`.
        seen_value_keys: SeenValueKeys,
        /// Slot of this mapping's null key, once one is inserted — see the fold in
        /// `push_node`. Only one can exist, so remembering where it is keeps a
        /// null-key-heavy document linear instead of rescanning every key.
        null_key: Option<usize>,
        anchor_id: usize,
        tag: Option<Tag>,
        flow_style: bool,
        start_byte: usize,
        /// 0-indexed source column of the container start, cached so the flow
        /// guard can read block indentation in O(1).
        start_col: usize,
        /// `(flow_open_line, block_ancestor_col)` for a multi-line flow
        /// collection used as a block value; `None` for block containers and
        /// for flows with no enclosing block collection (document-root flows).
        guard: Option<(usize, usize)>,
    },
    /// Building a sequence
    Sequence {
        items: Vec<CustomNode>,
        /// Inline note for the container itself, set when the last item is an
        /// alias (which has no metadata slot). Kept apart from `comment_stack`
        /// because that slot surfaces as *leading*; this one is the inline home
        /// the writer prints on the last item's line, mirroring the mapping
        /// case re-homing an alias value's note onto its key.
        inline_note: Option<Comment>,
        anchor_id: usize,
        tag: Option<Tag>,
        flow_style: bool,
        start_byte: usize,
        start_col: usize,
        guard: Option<(usize, usize)>,
    },
}

/// Extract the flow-indent guard of a parse state, or `None` for block
/// containers (a guard only applies while inside a flow collection).
fn container_guard(state: &ParseState) -> Option<(usize, usize)> {
    match state {
        ParseState::Mapping {
            flow_style, guard, ..
        }
        | ParseState::Sequence {
            flow_style, guard, ..
        } => {
            if *flow_style {
                *guard
            } else {
                None
            }
        }
    }
}

impl<'a> AstReceiver<'a> {
    fn new(yaml_text: &'a str, max_depth: usize, duplicate_keys: DuplicateKeys) -> Self {
        let is_ascii = yaml_text.is_ascii();
        Self {
            yaml_text,
            char_offsets: (!is_ascii).then(|| char_to_byte_offsets(yaml_text)),
            stack: Vec::new(),
            result: None,
            collect_documents: true,
            documents: Vec::new(),
            document_version: None,
            document_versions: Vec::new(),
            anchors: NodeMap::default(),
            comment_stack: Vec::new(),
            saw_tag: false,
            saw_container_key: false,
            pending_standalone_comment: Vec::new(),
            document_ended: false,
            max_depth,
            max_depth_exceeded: false,
            duplicate_keys,
            duplicate_key_error: None,
            orphaned_anchors: Vec::new(),
            has_merge_key: false,
            flow_indent_error: None,
            document_starts: 0,
            single_document_conflict: None,
        }
    }

    /// Create a scalar node from value, style, and its byte range in the source
    fn create_scalar(
        &mut self,
        value: &str,
        style: &SaphyrScalarStyle,
        range: Range<usize>,
    ) -> CustomNode {
        let scalar_style = match style {
            SaphyrScalarStyle::Plain => ScalarStyle::Plain,
            SaphyrScalarStyle::SingleQuoted => ScalarStyle::SingleQuoted,
            SaphyrScalarStyle::DoubleQuoted => ScalarStyle::DoubleQuoted,
            SaphyrScalarStyle::Literal => ScalarStyle::Literal,
            SaphyrScalarStyle::Folded => ScalarStyle::Folded,
        };

        // Detect the block scalar header (chomping + explicit indent indicator)
        // from the source text, anchored to the scalar's own byte span. Both
        // indicators live only in the header, so a single scan recovers them
        // together; `range.start` is the first content byte (granit points a
        // block scalar's span at its content, not its header line).
        let block_header = if matches!(scalar_style, ScalarStyle::Literal | ScalarStyle::Folded) {
            detect_block_header(self.yaml_text, range.start)
        } else {
            BlockHeader::default()
        };
        let chomping = block_header.chomping;

        // No unescaping here: granit delivers the *decoded* double-quoted
        // value, and running our own unescape on top was a second decode —
        // `"\\n"` (raw backslash-n, meaning the two characters `\` `n`)
        // silently collapsed to LF (libFuzzer `yaml_roundtrip`). The same
        // double decode turned the fuzz repro's `\\f` into FF.
        let scalar_value = Arc::from(value);

        // Inline comment scanning now done by granit-parser natively via Event::Comment
        CustomNode::Scalar {
            value: scalar_value,
            style: scalar_style,
            chomping,
            block_indent: block_header.indent,
            meta: NodeMeta::with_source_range(range),
        }
    }

    /// Record a trailing (`Placement::Right`) note.
    ///
    /// Returns `true` when the note landed on an existing node (or on the
    /// currently-open empty container, which has no child to compare against),
    /// and `false` when the note sits on a *later* line than the backwards
    /// candidate, meaning it annotates a node that has not been produced yet and
    /// the caller must carry it forward as that node's leading note.
    ///
    /// `key: value # note` is on the value's own line and is that value's
    /// trailing note, and a note on a block scalar's header line (`y: |  # n`)
    /// precedes the node's range because granit spans a block scalar at its
    /// *content*, not its header. Only a note separated from the candidate by a
    /// line break annotates something not yet produced. That is exactly `- #e`:
    /// the dash line of a *following* sequence item whose own content is empty.
    /// Binding it backwards mis-homed it on the previous item's value, the writer
    /// spilled it inside that item's block, and the re-read bound it to the next
    /// item instead, so ownership flipped every round (libFuzzer
    /// `yaml_roundtrip` crash-aee06aca, minimized `- :\u{feff}:\n- #e`).
    ///
    /// A note reported after `DocumentEnd` is refused **when the finished root is not
    /// a block container**: the document has ended, so nothing it could trail remains.
    /// `!m` CR `...` SP `# -o` reaches here with the root already finished, and binding
    /// the note back onto that root as an *inline* note made the first emission
    /// `!m   # -o` — a spelling whose own re-read reports the note **before** the node
    /// and homes it as a leading note. Two ingest orders, two slots, and the round trip
    /// never settled (crash-7918272c, 11 bytes). Carrying it forward instead puts both
    /// orders in the same slot.
    ///
    /// A container root keeps the inline home, because there the reader really does
    /// report the note back from the last line of the body: `a: 1\n# trailing note`
    /// ingests inline, emits `…  # note` on that last value line and re-reads
    /// identically — the shape `flush_trailing_comment` was written for
    /// (crash-96fa252c). Refusing there would trade a settled shape for a relocated
    /// one. That stops holding when the body's last value carries no text (`!`, `!-`,
    /// any tag): the scanner leaves that value pending, so a note sitting on the pair
    /// line re-reads as the *value's* leading note — and the writer emits it there
    /// instead of on the line, which is the routed half of
    /// `Serializer::carried_container_note`. Pinned by
    /// `a_containers_inline_note_after_a_text_less_value_settles_at_once` and
    /// `a_quoted_hash_key_settles_the_containers_note_at_once`, whose `"+#"` document is
    /// exactly that case; both tests first recorded the routed form as *round two's*
    /// output, which is how the rule was found.
    fn attach_inline_comment(&mut self, text: Arc<str>, comment_byte: usize) -> bool {
        if self.document_ended
            && !matches!(
                self.result,
                Some(CustomNode::Mapping { .. } | CustomNode::Sequence { .. })
            )
        {
            return false;
        }
        let comment = Comment {
            text,
            standalone: false,
        };

        // Resolve the backwards candidate without mutating anything, so the line
        // test can decide before we commit the note anywhere.
        let candidate: Option<Range<usize>> = match self.stack.last() {
            Some(ParseState::Mapping {
                current_key, pairs, ..
            }) => {
                let current: &Option<CustomNode> = current_key;
                match current {
                    Some(k) => k.source_range().cloned(),
                    None => pairs.last().and_then(|(k, v)| {
                        // An alias carries no range (and no metadata slot), but the
                        // pair line is still the key's line: use it so a note on the
                        // next line is carried forward instead of moving up here.
                        if matches!(v, CustomNode::Alias { .. }) {
                            k.source_range().cloned()
                        } else {
                            v.source_range().cloned()
                        }
                    }),
                }
            }
            Some(ParseState::Sequence { items, .. }) => {
                items.last().and_then(CustomNode::source_range).cloned()
            }
            None => self
                .result
                .as_ref()
                .and_then(CustomNode::source_range)
                .cloned(),
        };

        if candidate
            .as_ref()
            .is_some_and(|range| line_break_between(self.yaml_text, range.end, comment_byte))
        {
            return false;
        }

        // The note still belongs to the candidate (same line, or earlier for a
        // block-scalar header): keep it where it lived before.
        //
        // Reporting success when there was *nothing* to hang the note on is how a
        // note silently vanished. granit delivers the note of a root node that
        // carries only properties (`!x # note`, `&a # note`, and the whole `#` wall of
        // crash-ce106ccc) as a Right-placed comment **before** the `Scalar` event, so
        // at that moment the stack is empty and `result` is `None` — there is no
        // candidate at all. The old code fell through every branch, returned `true`
        // anyway, and the caller trusted it: the note was neither attached nor
        // carried forward, and the loss was invisible to a text-idempotence oracle
        // because a document short of its note is a perfectly stable document. Only a
        // real attachment may report success; anything else goes back to the caller
        // as "carry it forward", which `on_scalar_event` then homes on the node that
        // follows (crash-7918272c's `!m   # -o` is that same note written inline, and
        // is why re-reading our own emission used to lose it).
        let mut attached = false;
        if let Some(top) = self.stack.last_mut() {
            match top {
                ParseState::Mapping {
                    current_key,
                    pairs,
                    flow_style,
                    ..
                } => {
                    // Attach to the last value if complete, or the current key
                    let target = if current_key.is_some() {
                        current_key.as_mut().as_mut()
                    } else {
                        pairs.iter_mut().last().map(|(_, v)| v)
                    };
                    let target_is_alias = target
                        .as_ref()
                        .is_some_and(|n| matches!(n, CustomNode::Alias { .. }));
                    let target_present = target.is_some();
                    if let Some(node) = target {
                        attached = Self::set_scalar_comment(Some(node), &comment);
                    }
                    if !attached
                        && target_present
                        && target_is_alias
                        && current_key.is_none()
                        && !*flow_style
                    {
                        // An alias has no metadata slot, so the note rides the
                        // owning key — the only slot the writer can report it
                        // from, and the one it already re-homes onto the pair
                        // line. The pair is the map's last entry, so popping
                        // and reinserting it preserves order.
                        if let Some((mut key, value)) = pairs.pop() {
                            Self::set_scalar_comment(Some(&mut key), &comment);
                            pairs.insert(key, value);
                            attached = true;
                        }
                    }
                    if !attached
                        && !target_present
                        && let Some(slot) = self.comment_stack.last_mut()
                    {
                        // Empty mapping `{}` — stash in the container's own slot
                        // (on_mapping_end attaches it to the node).
                        slot.push(comment);
                        attached = true;
                    }
                }
                ParseState::Sequence {
                    items, inline_note, ..
                } => {
                    if !items.is_empty() {
                        attached = Self::set_scalar_comment(items.last_mut(), &comment);
                    }
                    if !attached
                        && matches!(items.last(), Some(CustomNode::Alias { .. }))
                        && inline_note.is_none()
                    {
                        // An alias has no metadata slot, so the note rides the
                        // sequence container's inline slot — the position the
                        // writer prints it from (the last item's line) and the
                        // reader hands it back from. Without this home the note
                        // stranded in `pending_standalone_comment` ahead of a
                        // genuine trailing note and displaced it from the root
                        // inline slot, relocating that note every round
                        // (libFuzzer `edit_yaml` crash-e3294ab5). Mirrors the
                        // mapping case re-homing an alias value's note onto its key.
                        *inline_note = Some(comment);
                        attached = true;
                    } else if !attached
                        && items.is_empty()
                        && let Some(slot) = self.comment_stack.last_mut()
                    {
                        // Empty sequence `[]` — stash in the container's slot.
                        slot.push(comment);
                        attached = true;
                    }
                }
            }
        } else if let Some(result) = &mut self.result {
            attached = Self::set_scalar_comment(Some(result), &comment);
        }
        attached
    }

    /// Set the comment on a node if it can hold one and has none. Returns
    /// whether the note was actually attached: an alias has no metadata slot,
    /// and reporting success without one used to drop the note silently.
    fn set_scalar_comment(node: Option<&mut CustomNode>, comment: &Comment) -> bool {
        if let Some(node) = node
            && node.comment().is_none()
            && !matches!(node, CustomNode::Alias { .. })
        {
            node.set_comment(comment.clone());
            true
        } else {
            false
        }
    }

    /// 0-indexed `(line, char column)` of a byte offset, computed with the
    /// same convention granit uses for `ParseError::Syntax`. Only called when
    /// a duplicate has already been refused, so the line table is built once
    /// per refusal rather than once per document.
    #[inline(never)]
    fn byte_position(&self, byte_offset: usize) -> (usize, usize) {
        let offsets = compute_line_offsets(self.yaml_text);
        let mut cut = byte_offset.min(self.yaml_text.len());
        while cut > 0 && !self.yaml_text.is_char_boundary(cut) {
            cut -= 1;
        }
        let line = match offsets.binary_search(&cut) {
            Ok(line) => line,
            Err(next) => next.saturating_sub(1),
        };
        let line_start = offsets[line];
        (line, self.yaml_text[line_start..cut].chars().count())
    }

    /// Build the full diagnostic payload for a refused duplicate key.
    ///
    /// The last frame of `stack` is the mapping that holds the duplicate; its
    /// own pending key is replaced by `name` rather than appended twice. When
    /// the key node has no source range (tagged / complex keys settled at
    /// mapping end), the container's start byte is the documented fallback.
    #[inline(never)]
    fn duplicate_info(&self, name: String, key: Option<&CustomNode>) -> DuplicateKeyInfo {
        let start = key.and_then(|node| node.source_range().map(|range| range.start));
        self.duplicate_info_at(name, start)
    }

    #[inline(never)]
    fn duplicate_info_at(&self, name: String, key_start: Option<usize>) -> DuplicateKeyInfo {
        let mut path = String::from("$");
        let last = self.stack.len().saturating_sub(1);
        for (index, frame) in self.stack.iter().enumerate() {
            if index == last {
                continue;
            }
            match frame {
                ParseState::Mapping { current_key, .. } => {
                    if let Some(key) = current_key.as_ref() {
                        path.push('.');
                        path.push_str(&shown_key(key));
                    }
                }
                ParseState::Sequence { items, .. } => {
                    path.push('[');
                    path.push_str(&items.len().to_string());
                    path.push(']');
                }
            }
        }
        path.push('.');
        path.push_str(&name);

        let start = key_start.or_else(|| {
            self.stack.last().map(|frame| match frame {
                ParseState::Mapping { start_byte, .. }
                | ParseState::Sequence { start_byte, .. } => *start_byte,
            })
        });
        let (line, col) = match start {
            Some(byte) => self.byte_position(byte),
            None => (0, 0),
        };
        DuplicateKeyInfo::at(name, Some(path), Some(line), Some(col))
    }

    /// `Entry::Occupied` hands us the surviving key; the incoming key has
    /// already been consumed. Locate its next source spelling so the reported
    /// position names the repeat rather than the original.
    #[inline(never)]
    fn repeat_position(&self, name: &str, first_start: usize) -> Option<usize> {
        let tail = self.yaml_text.get(first_start..)?;
        let mut hits = tail.match_indices(name);
        hits.next()?;
        hits.next().map(|(offset, _)| first_start + offset)
    }

    /// Convert a saphyr span (char-indexed markers) to a byte range
    fn span_to_byte_range(&self, span: &Span) -> Range<usize> {
        match &self.char_offsets {
            None => span.start.index()..span.end.index(),
            Some(t) => t[span.start.index()]..t[span.end.index()],
        }
    }

    /// Push a node to the current context
    fn push_node(&mut self, node: CustomNode) {
        // Filled only on a refusal: the key node is consumed by the insert
        // before the diagnostic can be built, so keep its start byte here.
        let mut duplicate_start: Option<usize> = None;
        let mut duplicate_is_second_spelling = false;
        match self.stack.last_mut() {
            Some(ParseState::Mapping {
                current_key,
                pairs,
                seen_value_keys,
                null_key,
                ..
            }) => {
                if current_key.is_none() {
                    self.saw_container_key |= matches!(
                        node,
                        CustomNode::Mapping { .. } | CustomNode::Sequence { .. }
                    );
                    **current_key = Some(node);
                } else if let Some(mut key) = current_key.take() {
                    if self.max_depth_exceeded || self.duplicate_keys == DuplicateKeys::LastWins {
                        pairs.insert(key, node);
                    } else if is_null_key(&key) || is_merge_key(&key) {
                        // A YAML mapping holds exactly one null key — and exactly one
                        // merge key. The exemption that keeps 2JQS (`: a` + `: b`)
                        // parsing used to hand the pair straight to `IndexMap`, which
                        // compares *whole* nodes — and two spellings of null differ in
                        // metadata (style, source range, comment), so an empty key and a
                        // `~` key both stayed, both rendered as `~:`, and the reader
                        // folded them on re-parse: the document lost a line every round
                        // (libFuzzer `yaml_roundtrip` crash-00e31785, 9 bytes
                        // `: &b #*\r:`). Drop the earlier entry of the same identity in
                        // place and keep this one, which is what re-reading the emitted
                        // text actually yields.
                        //
                        // The merge key needs the same fold for the same reason, and did
                        // not become a problem until `<<` was recognised by identity
                        // rather than by whole-node equality: a plain `<<` and a `<<`
                        // carrying a note then sat side by side, the merge pass addresses
                        // one entry per round, and a pair vanished between serialisations
                        // (crash-973bd522).
                        //
                        // The slot is remembered so a document full of null keys
                        // stays linear. Rescanning is not a theory: with 2k distinct
                        // keys followed by 2k null keys, growing to 8k + 8k cost
                        // 12.4x for a 4x input (99 ms vs 8 ms), because every fold
                        // walked the whole map — and an all-null document looks linear
                        // only because its folded entry sits at slot 0. The scan stays
                        // as the fallback whenever the tracked slot does not hold a
                        // null key (appends cannot invalidate it, but the guard makes
                        // the fold correct without relying on that).
                        let is_merge = is_merge_key(&key);
                        let prior = match *null_key {
                            Some(index)
                                if !is_merge
                                    && pairs
                                        .get_index(index)
                                        .is_some_and(|(k, _)| is_null_key(k)) =>
                            {
                                Some(index)
                            }
                            _ => pairs.keys().position(|k| {
                                if is_merge {
                                    is_merge_key(k)
                                } else {
                                    is_null_key(k)
                                }
                            }),
                        };
                        let kept_first = self.duplicate_keys.keeps_first() && prior.is_some();
                        if kept_first {
                            // The pair already in the map keeps its slot, so this one is the
                            // folded-away side.
                            if let Some(index) = prior {
                                fold_onto_slot(
                                    pairs,
                                    index,
                                    &[&key, &node],
                                    &mut self.orphaned_anchors,
                                );
                            }
                        } else if let Some(index) = prior {
                            // The folded entry takes its comments with it unless they
                            // are re-homed: `: &b #*<CR>:` kept its note on the entry
                            // that the fold removed, so the text vanished from the
                            // document (`~: ~` alone) — silently, and stably, so only
                            // the fuzz tier's note-survival oracle sees it. The note is
                            // content of this mapping either way, so it moves onto the
                            // key that survives.
                            let mut orphans: Vec<Comment> = Vec::new();
                            if let Some((dropped_key, dropped_value)) =
                                pairs.shift_remove_index(index)
                            {
                                for carried in [dropped_key, dropped_value] {
                                    orphans.extend(carried.leading_comments().iter().cloned());
                                    // Definitions leave the tree with this entry at any depth,
                                    // so hold every one: an alias that still names them gets
                                    // inlined at `finish_document`. Notes alone were re-homed
                                    // here; an anchor was silently dropped, and the loss only
                                    // shows as text our own reader refuses.
                                    collect_anchored_nodes(&carried, &mut self.orphaned_anchors);
                                    if let Some(inline) =
                                        carried.comment().filter(|c| !c.standalone)
                                    {
                                        orphans.push(inline.clone());
                                    }
                                }
                            }
                            for note in orphans {
                                key.push_leading_comment(note);
                            }
                        }
                        // Removing the tracked entry and appending this one: after
                        // `insert` the fresh key is the last pair, so that is its slot.
                        // Only the null case is tracked; a merge key is rare enough that
                        // the scan above is the whole cost, and tracking it would let a
                        // stale slot mislead the next null fold.
                        let error_name =
                            if self.duplicate_keys == DuplicateKeys::Error && prior.is_some() {
                                // A second null or merge key is the duplicate the default exempts
                                // because YAML holds exactly one of each; `error` was asked to hear
                                // about it as well, and the fold still happens so the tree stays
                                // well-formed for whoever catches the error. Read before the insert,
                                // which consumes the key.
                                duplicate_start = key.source_range().map(|range| range.start);
                                Some(shown_key(&key))
                            } else {
                                None
                            };
                        if !kept_first {
                            pairs.insert(key, node);
                            if !is_merge {
                                *null_key = Some(pairs.len() - 1);
                            }
                        }
                        if let Some(name) = error_name {
                            self.duplicate_key_error =
                                Some(ParseError::DuplicateKey(DuplicateKeyInfo::legacy(name)));
                        }
                    } else if self.duplicate_keys.keeps_first() {
                        fold_keeping_first(
                            pairs,
                            key,
                            node,
                            seen_value_keys,
                            &mut self.orphaned_anchors,
                        );
                    } else {
                        // YAML identifies a key by its *value*: two scalar keys
                        // with the same text collide even when their style,
                        // trailing comment or anchor differ, and the serializer
                        // emits them identically. The `IndexMap` (keyed by the
                        // full node) alone misses those, so track the emitted
                        // value here and reject the collision (crash-3b0a7d1d).
                        // The set's insert does the lookup and the store in a
                        // single hashing pass, so the common no-duplicate key
                        // costs one probe and an `Arc` refcount bump (no
                        // `String` allocation); the `String` is materialized
                        // only when a collision is found.
                        let value_dup: Option<String> = match &key {
                            // A tag replaces the implicit resolution, so `!a null`
                            // and `!A null` are different keys: their emitted lines
                            // carry the tag and re-read apart, which is exactly what
                            // must not be reported as a collision. Two spellings
                            // under *one* tag are one key (`!a k` and `!a 'k'`, or
                            // the plain empty and empty quoted pair the writer emits
                            // as `!? ""` twice), and that identity is checked over
                            // the finished pair list when the mapping closes - see
                            // `duplicate_tagged_key`.
                            CustomNode::Scalar { value, meta, .. } if meta.tag().is_none() => {
                                if note_scalar_key(seen_value_keys, value) {
                                    None
                                } else {
                                    Some(value.to_string())
                                }
                            }
                            _ => None,
                        };
                        let value_dup_start = if value_dup.is_some() {
                            key.source_range().map(|range| range.start)
                        } else {
                            None
                        };
                        use indexmap::map::Entry;
                        match pairs.entry(key) {
                            Entry::Vacant(v) => {
                                v.insert(node);
                            }
                            Entry::Occupied(mut o) => {
                                let key_str = shown_key(o.key());
                                duplicate_start = o.key().source_range().map(|range| range.start);
                                duplicate_is_second_spelling = true;
                                o.insert(node);
                                self.duplicate_key_error = Some(ParseError::DuplicateKey(
                                    DuplicateKeyInfo::legacy(key_str),
                                ));
                            }
                        };
                        if let Some(v) = value_dup
                            && self.duplicate_key_error.is_none()
                        {
                            duplicate_start = value_dup_start;
                            self.duplicate_key_error =
                                Some(ParseError::DuplicateKey(DuplicateKeyInfo::legacy(v)));
                        }
                    }
                }
            }
            Some(ParseState::Sequence { items, .. }) => {
                items.push(node);
            }
            None => {
                self.result = Some(node);
            }
        }
        // The stack borrow has ended, so the diagnostic can now read it.
        if let Some(start) = duplicate_start
            && let Some(ParseError::DuplicateKey(info)) = self.duplicate_key_error.take()
        {
            let start = if duplicate_is_second_spelling {
                self.repeat_position(info.as_str(), start).unwrap_or(start)
            } else {
                start
            };
            let rich = self.duplicate_info_at(info.as_str().to_string(), Some(start));
            self.duplicate_key_error = Some(ParseError::DuplicateKey(rich));
        }
    }

    /// Detect flow style by checking if the byte at the span start matches
    fn detect_flow_style(&self, span: &Span, expected_byte: u8) -> bool {
        let byte_offset = self.span_to_byte_range(span).start;
        byte_offset < self.yaml_text.len()
            && self.yaml_text.as_bytes()[byte_offset] == expected_byte
    }

    /// Column of the nearest enclosing *block* collection (skipping flow ones),
    /// read from its cached `start_col` so it is O(1). `None` when the container
    /// sits directly under the document root, i.e. a document-root flow
    /// collection that carries no block indentation to violate.
    fn nearest_block_ancestor_col(&self) -> Option<usize> {
        self.stack.iter().rev().find_map(|state| match state {
            ParseState::Mapping {
                flow_style: false,
                start_col,
                ..
            }
            | ParseState::Sequence {
                flow_style: false,
                start_col,
                ..
            } => Some(*start_col),
            _ => None,
        })
    }

    /// Guard for a freshly-opened flow collection: `(open_line, ancestor_col)`
    /// when it is a value inside a block collection (so its continuation lines
    /// must out-indent the block), else `None`. Called before the container is
    /// pushed, so `self.stack` holds only its ancestors.
    fn flow_guard(&self, flow_style: bool, span: &Span) -> Option<(usize, usize)> {
        if !flow_style {
            return None;
        }
        self.nearest_block_ancestor_col()
            .map(|anc| (span.start.line(), anc))
    }

    /// Reject a flow token that resumes on a later line at a column no greater
    /// than its enclosing block collection -- the `9C9N` pattern that
    /// granit-parser 1.3 wrongly accepts. Reads only the O(1) line/column granit
    /// already computed per marker, so it adds no per-scalar text scan and no
    /// quadratic parse cost; correctly indented multi-line flows (the valid
    /// majority) and document-root flows are untouched.
    fn check_flow_continuation(&mut self, span: &Span) {
        if self.flow_indent_error.is_some() {
            return;
        }
        let line = span.start.line();
        let col = span.start.col();
        let violated = self.stack.iter().any(|state| match container_guard(state) {
            Some((open_line, anc)) => line > open_line && col <= anc,
            None => false,
        });
        if violated {
            self.flow_indent_error = Some(ParseError::Syntax {
                message: "YAML parse error: wrongly indented flow collection continuation"
                    .to_string(),
                line: 0,
                col: 0,
            });
        }
    }
}

impl<'a> SpannedEventReceiver<'a> for AstReceiver<'a> {
    /// 处理 saphyr 解析器事件，构建 AST 节点并管理解析栈。
    fn on_event(&mut self, event: Event<'a>, span: Span) {
        match event {
            Event::StreamStart | Event::StreamEnd => {}
            Event::DocumentStart(_, version) => {
                self.document_starts += 1;
                if !self.collect_documents && self.document_starts == 2 {
                    // granit counts lines from one and columns from zero; the engine's own
                    // position convention (`ParseError::Syntax`) is zero-based in both, so the
                    // line comes down by one and the column travels unchanged.
                    self.single_document_conflict =
                        Some((span.start.line().saturating_sub(1), span.start.col()));
                }
                self.document_ended = false;
                self.document_version = version.map(|v| format!("{}.{}", v.major, v.minor));
            }
            Event::DocumentEnd => self.on_document_end(),
            Event::Scalar(value, style, anchor_id, tag) => {
                self.on_scalar_event(&value, &style, anchor_id, tag, span);
            }
            Event::MappingStart(_, anchor_id, tag) => {
                self.on_mapping_start(anchor_id, tag, span);
            }
            Event::MappingEnd => self.on_mapping_end(span),
            Event::SequenceStart(_, anchor_id, tag) => {
                self.on_sequence_start(anchor_id, tag, span);
            }
            Event::SequenceEnd => self.on_sequence_end(span),
            Event::Alias(anchor_id) => self.on_alias_event(anchor_id, span),
            Event::Comment(text, placement) => self.on_comment_event(&text, placement, span),
            _ => {} // granit_parser::Event is #[non_exhaustive]
        }
    }
}

impl<'a> AstReceiver<'a> {
    /// Handle `DocumentEnd`: flush any trailing note onto the finished
    /// document, then move the document into the multi-doc collection.
    /// Ownership is *moved* (not cloned): the next document rebuilds `result`
    /// from scratch, and `parse_all_with_options` reads the documents list — so
    /// a per-document deep clone would be pure overhead.
    /// When `DocumentEnd` never fires, `result` is untouched and the
    /// empty-`documents` fallback in the callers still applies.
    fn on_document_end(&mut self) {
        self.flush_trailing_comment();
        self.document_ended = true;
        if self.collect_documents
            && let Some(doc) = self.result.take()
        {
            self.documents.push(doc);
            self.document_versions.push(self.document_version.take());
        }
    }

    /// The parsed document, or — when the stream produced no node at all — a null
    /// root that inherits every note the reader reported but never got to hand to
    /// a node.
    ///
    /// A comment-only document is a null document, but `DocumentEnd` never fires
    /// for it, so its notes were stranded in the pending slot and dropped:
    /// `#&l<TAB><TAB>:` serialised to `null`, losing the entire content of the
    /// file. The data is `None` either way, so nothing about the value changes;
    /// the notes now ride the fallback root and come back above it.
    ///
    /// The stranding is not limited to the no-node case. A note that arrives after
    /// `DocumentEnd` (`!m` CR `...` SP `# -o`: the document-end marker cuts the
    /// stream off before the note) also sits in the slot when the document is
    /// finished, and the `Some` arm used to return the node and drop the notes with
    /// it — the emitted document then carried no note at all, silently, and the
    /// survival oracle could not even see the loss because there was no text left to
    /// miss (libFuzzer `yaml_roundtrip` crash-7918272c, 11 bytes). Every pending note
    /// now rides the root as a leading note: that is the position the writer can
    /// print it from and the reader hand it back from, so the emission is a fixed
    /// point rather than merely stable-and-short-a-note. Leading, not inline: a note
    /// in this position re-ingests as the node's *leading* note (probe: `!m   # -o`
    /// arrives as `lead=["-o"]`), so homing it inline would make the very next read
    /// move it and the emission would drift by one round again.
    fn finish_document(mut self) -> CustomNode {
        let notes = core::mem::take(&mut self.pending_standalone_comment);
        let mut node = self.result.unwrap_or_else(CustomNode::plain_null);
        for (note, _) in notes {
            node.push_leading_comment(note);
        }
        // The guard is priced, not stylistic: entering the repair per document read +0.18% on the
        // `parse_small` instruction floor, which is a document holding no anchor at all.
        if !self.orphaned_anchors.is_empty() {
            let orphans = core::mem::take(&mut self.orphaned_anchors);
            repair_orphaned_anchors(&mut node, orphans);
        }
        node
    }

    /// Attach a standalone comment still pending at end-of-document to the
    /// document root as an inline trailing note.
    ///
    /// The writer cannot hang an inline note (`meta.comment`, `standalone =
    /// false`) on the same line as a *block* container — there is no line left
    /// after the last item — so it spills the note onto its own trailing line.
    /// On re-read granit reports that shape as a standalone comment with no
    /// node following it, which the receiver would otherwise strand in
    /// `pending_standalone_comment` and drop, so the second serialize lost the
    /// note and the round trip was not idempotent (libFuzzer `yaml_roundtrip`
    /// crash-96fa252c: `&"\n-\r... #-o` → `&" \n- ~\n# -o\n` → `&" \n- ~\n`).
    /// Storing it back into the very slot the writer read it from restores
    /// stability without changing the AST shape. An existing root note wins.
    fn flush_trailing_comment(&mut self) {
        if self.pending_standalone_comment.is_empty() {
            return;
        }
        let Some(root) = self.result.as_mut() else {
            self.pending_standalone_comment.clear();
            return;
        };
        let notes = core::mem::take(&mut self.pending_standalone_comment);
        // The writer hangs exactly one note on the document's last line; that is the
        // slot a re-read reports this shape from, so the first note goes back there
        // exactly as before (crash-96fa252c). Any *extra* note used to be dropped with
        // the `mem::take`, which lost a genuine trailing note whenever the last line's
        // own inline note could not attach and stranded ahead of it: a sequence ending
        // in an alias (`- *x  # A`) has no metadata slot for `A`, so `A` lands in this
        // pending stack before the column-0 trailing `# B`, and keeping only the first
        // silently deleted `B` (libFuzzer `edit_yaml` crash-e3294ab5). The extras now
        // ride the root as leading notes — the same home `finish_document` gives a
        // pending note, and a position the writer prints and the reader hands back
        // unchanged, so the emission is a fixed point that keeps every note. Leading
        // the *first* note instead of homing it inline is what swapped two positions
        // every round (crash-11ced252), so the inline slot still wins for it.
        let mut notes = notes.into_iter().map(|(note, _)| note);
        if root.comment().is_none()
            && let Some(trailing) = notes.next()
        {
            root.set_comment(Comment {
                text: trailing.text,
                standalone: false,
            });
        }
        for note in notes {
            root.push_leading_comment(note);
        }
    }

    /// Handle `Scalar`: build a scalar node, attach standalone comment, anchor
    /// and tag. Extracted from `on_event`.
    fn on_scalar_event(
        &mut self,
        value: &str,
        style: &SaphyrScalarStyle,
        anchor_id: usize,
        tag: Option<Cow<'a, granit_parser::Tag>>,
        span: Span,
    ) {
        if value == "<<" {
            self.has_merge_key = true;
        }
        let range = self.span_to_byte_range(&span);

        // `9C9N` guard: a flow entry resuming under-indented is invalid.
        self.check_flow_continuation(&span);

        let range_start = range.start;
        // granit defers an empty scalar's event past the comment line that follows
        // it, so the pending stack can hold a note physically *below* the scalar.
        // A note above the scalar always rides it; a note below rides the next
        // sibling only when the scalar's own line is complete and a real node
        // follows before the document ends (see `deferred_note_rides_next_sibling`).
        // The comment-free scalar - every scalar of both Ir fixtures - takes the
        // empty branch and pays one `is_empty`; the scan runs only when a note
        // actually sits below the scalar.
        let standalone = if self.pending_standalone_comment.is_empty() {
            Vec::new()
        } else {
            let mut pending = core::mem::take(&mut self.pending_standalone_comment);
            let above = pending.partition_point(|(_, off)| *off < range_start);
            let keep_below =
                above < pending.len() && self.deferred_note_rides_next_sibling(range_start);
            let split = if keep_below { above } else { pending.len() };
            self.pending_standalone_comment = pending.split_off(split);
            pending.into_iter().map(|(note, _)| note).collect()
        };

        let mut node = self.create_scalar(value, style, range);

        // PR #117b: standalone notes ride onto the dedicated
        // `decor.leading_comments` list rather than the shared
        // `comment` field with `standalone = true`. Hand-built
        // fixtures and pre-#117b tests keep comparing equal thanks to
        // the AST-layer normalisation introduced in #117.
        if !standalone.is_empty()
            && let CustomNode::Scalar { meta: m, .. } = &mut node
            && m.standalone_slot().is_none()
        {
            let decor = m.decor_mut();
            for comment in standalone {
                decor.push_leading_comment(comment);
            }
        }

        if let Some(name) = self.register_anchor(anchor_id, range_start)
            && let CustomNode::Scalar { meta: m, .. } = &mut node
        {
            m.set_anchor(name);
        }

        if let Some(tag) = tag
            && let CustomNode::Scalar { meta: m, .. } = &mut node
        {
            m.set_tag(convert_tag(&tag));
            self.saw_tag = true;
        }

        self.push_node(node);
    }

    /// Whether a note deferred *below* an empty scalar rides the next sibling.
    ///
    /// granit emits an empty scalar's event only after the comment line beneath it,
    /// so that note is already pending when the scalar arrives. It belongs to the
    /// scalar itself unless two things hold: the scalar's own line is complete
    /// (only separation between its span and the break), and a real node follows
    /// before the document ends. A mid-line empty scalar is an explicit-key marker
    /// whose construct continues onto the next line, so its below-note stays with
    /// it and the writer's spine lift hoists it (seeds c9031de4 / f8525a9e). An
    /// end-of-line empty value hands the note to a following sibling
    /// (crash-12c96086), but at doc-end - a col-0 `...`/`---` or EOF - there is no
    /// sibling, so the note is the value's own leading note (crash-7eb273bc /
    /// 9733643a). The break vocabulary is granit's own: CR breaks a line as LF does.
    fn deferred_note_rides_next_sibling(&self, range_start: usize) -> bool {
        let bytes = self.yaml_text.as_bytes();
        let rest = &bytes[range_start..];
        let end_of_line = match rest.iter().position(|&b| b == b'\n' || b == b'\r') {
            Some(i) => rest[..i].iter().all(|&b| b == b' ' || b == b'\t'),
            None => true,
        };
        if !end_of_line {
            return false;
        }
        let mut i = range_start;
        while i < bytes.len() {
            let line_start = i;
            let mut j = i;
            while j < bytes.len() && (bytes[j] == b' ' || bytes[j] == b'\t') {
                j += 1;
            }
            let mut k = j;
            while k < bytes.len() && bytes[k] != b'\n' && bytes[k] != b'\r' {
                k += 1;
            }
            let next = if bytes.get(k) == Some(&b'\r') && bytes.get(k + 1) == Some(&b'\n') {
                k + 2
            } else {
                (k + 1).min(bytes.len())
            };
            let blank = j >= bytes.len() || bytes[j] == b'\n' || bytes[j] == b'\r';
            if !blank && bytes[j] != b'#' {
                let marker = bytes[j..].starts_with(b"...") || bytes[j..].starts_with(b"---");
                let boundary = matches!(
                    bytes.get(j + 3).copied(),
                    None | Some(b' ' | b'\t' | b'\r' | b'\n')
                );
                return !(j == line_start && marker && boundary);
            }
            i = next;
        }
        false
    }

    /// Where the node being anchored can begin: the end of everything the builder has already
    /// placed in its container.
    ///
    /// A mapping's pending key, or its last pair's value, or a sequence's last item - whichever the
    /// parser consumed most recently ends before this node's own text, so an `&` left of that point
    /// belongs to another node, however the line's quoting reads. `byte_start` is the upper bound
    /// granit already gave; this is the lower one.
    fn anchor_window(&self, byte_start: usize) -> usize {
        let previous = match self.stack.last() {
            Some(ParseState::Mapping {
                current_key, pairs, ..
            }) => match current_key.as_ref() {
                Some(key) => Some(key),
                None => pairs.iter().next_back().map(|(_, value)| value),
            },
            Some(ParseState::Sequence { items, .. }) => items.last(),
            None => None,
        };
        previous
            .and_then(CustomNode::source_range)
            .map(|range| range.end.min(byte_start))
            .unwrap_or(0)
    }

    /// Recover the `&name` granit attached to an anchored node by reading it
    /// back at the node's own source location (`byte_start` = byte offset of the
    /// event span start). granit only surfaces the numeric `anchor_id`, not the
    /// name text, and `anchor_id != 0` is its authoritative "this node is
    /// anchored" decision — so the name is resolved per node, position-isolated,
    /// instead of consumed from a whole-text pre-scan paired by a counter. Records
    /// the id->name mapping for later alias resolution; `None` when the node
    /// carries no anchor.
    fn register_anchor(&mut self, anchor_id: usize, byte_start: usize) -> Option<String> {
        if anchor_id == 0 {
            return None;
        }
        let mut name = anchor_name_within(
            self.yaml_text,
            byte_start,
            Some(self.anchor_window(byte_start)),
        )?;
        // Same ingest-side rule already applied to comment text: an anchor is
        // emitted as a bare `&name`, a position with no escape syntax, so a code
        // point that cannot appear inside a document - U+FEFF is restricted to the
        // stream's own leading BOM - would otherwise make our output unparseable
        // (libFuzzer `yaml_roundtrip` crash-2d14c6f6, whose emitted text carried
        // `&eeeeeeeo\u{FEFF}`). Filtering here, rather than at each writer, keeps
        // the anchor and every alias pointing at it in agreement because both read
        // this one stored name; a name with nothing readable left is treated as
        // unanchored instead of storing a name that cannot be written back.
        // The `all` probe keeps the common case allocation-free: rebuilding the
        // string is reserved for text that actually carries a rejected code point.
        if !name.chars().all(pyrs_schema::is_yaml_document_char) {
            name = name
                .chars()
                .filter(|&c| pyrs_schema::is_yaml_document_char(c))
                .collect();
            if name.is_empty() {
                return None;
            }
        }
        self.anchors.insert(anchor_id, name.clone());
        Some(name)
    }

    /// Shared prologue of `MappingStart`/`SequenceStart`: depth guard, flow
    /// detection against the expected opening bracket, anchor registration
    /// and tag conversion. `None` means max depth was hit (flag already set).
    fn begin_container(
        &mut self,
        anchor_id: usize,
        tag: Option<Cow<'a, granit_parser::Tag>>,
        span: Span,
        expect: u8,
    ) -> Option<(bool, usize, Option<crate::ast::Tag>)> {
        if self.stack.len() >= self.max_depth {
            self.max_depth_exceeded = true;
            return None;
        }
        let flow_style = self.detect_flow_style(&span, expect);
        let start_byte = self.span_to_byte_range(&span).start;

        let standalone = core::mem::take(&mut self.pending_standalone_comment);

        self.register_anchor(anchor_id, start_byte);

        let tag_obj = tag.map(|t| convert_tag(&t));

        // Own slot for this container; popped by the matching End event. A
        // container's opening token is never deferred, so every pending note sits
        // above it and rides along; only the offsets are dropped here.
        self.comment_stack
            .push(standalone.into_iter().map(|(note, _)| note).collect());
        Some((flow_style, start_byte, tag_obj))
    }

    /// Handle `MappingStart`: push a new mapping parse state with flow style,
    /// anchor, tag and pending standalone comment. Extracted from `on_event`.
    fn on_mapping_start(
        &mut self,
        anchor_id: usize,
        tag: Option<Cow<'a, granit_parser::Tag>>,
        span: Span,
    ) {
        let Some((flow_style, start_byte, tag_obj)) =
            self.begin_container(anchor_id, tag, span, b'{')
        else {
            return;
        };
        let guard = self.flow_guard(flow_style, &span);
        self.stack.push(ParseState::Mapping {
            pairs: NodeMap::default(),
            current_key: Box::new(None),
            seen_value_keys: new_seen_value_keys(),
            null_key: None,
            anchor_id,
            tag: tag_obj,
            flow_style,
            start_byte,
            start_col: span.start.col(),
            guard,
        });
    }

    /// Handle `MappingEnd`: finalize the mapping node and push it. Extracted
    /// from `on_event`.
    fn on_mapping_end(&mut self, span: Span) {
        // Both probes settle over the finished pair list, i.e. after the last
        // value has been pushed. Snapshot their diagnostics before `pop()`
        // removes the container whose start position they need.
        let tagged_info = if self.saw_tag
            && self.duplicate_keys.refuses()
            && self.duplicate_key_error.is_none()
        {
            let found = match self.stack.last() {
                Some(ParseState::Mapping { pairs, .. }) => duplicate_tagged_key(pairs),
                _ => None,
            };
            found.map(|key| self.duplicate_info(key, None))
        } else {
            None
        };
        let complex_info = if tagged_info.is_none()
            && self.saw_container_key
            && self.duplicate_keys.refuses()
            && self.duplicate_key_error.is_none()
        {
            let found = match self.stack.last() {
                Some(ParseState::Mapping {
                    pairs, flow_style, ..
                }) if pairs.len() >= 2 => duplicate_complex_key(pairs, *flow_style),
                _ => None,
            };
            found.map(|key| self.duplicate_info(key, None))
        } else {
            None
        };
        if let Some(ParseState::Mapping {
            pairs,
            anchor_id,
            tag,
            flow_style,
            start_byte,
            ..
        }) = self.stack.pop()
        {
            let anchor = self.anchors.get(&anchor_id).cloned();
            let standalone = self.comment_stack.pop().unwrap_or_default();
            // A tagged key's identity - tag plus value - is settled over the
            // finished pair list rather than per key: see `duplicate_tagged_key`.
            // A document with no tag pays the `saw_tag` test and nothing else.
            if let Some(info) = tagged_info {
                self.duplicate_key_error = Some(ParseError::DuplicateKey(info));
            }
            // A container key is what the probe needs to see: a scalars-only document
            // - both Ir fixtures among them - pays the `saw_container_key` test and
            // nothing else, the way a tag-free one skips the tagged-key walk above.
            // Two keys at least are needed for any pair of them to collapse (see
            // `duplicate_complex_key`); the length test keeps a one-pair mapping -
            // the common leaf - from entering the loop at all.
            if let Some(info) = complex_info {
                self.duplicate_key_error = Some(ParseError::DuplicateKey(info));
            }

            let end = if !flow_style {
                pairs
                    .iter()
                    .flat_map(|(k, v)| {
                        k.source_range()
                            .map(|r| r.end)
                            .into_iter()
                            .chain(v.source_range().map(|r| r.end))
                    })
                    .max()
                    .unwrap_or_else(|| self.span_to_byte_range(&span).start)
            } else {
                self.span_to_byte_range(&span).end
            };

            let mut meta = NodeMeta::scanned(anchor, tag, start_byte..end);
            // PR #117b: standalone notes on a container surface through
            // `decor.leading_comments`. The `comment` slot is left for
            // inline trailing notes (currently only set by
            // `attach_inline_comment`).
            //
            // Every note in this stack goes to the leading list regardless of its
            // `standalone` flag, and that is deliberate: granit reports a note
            // trailing a marker line with Right placement while meaning the line
            // above it, so routing by the flag would strand such a note at the end
            // of the block body — where it drifts one level per round again
            // (`marker_note_settles_on_the_marker_line` pins this).
            for comment in standalone {
                let decor = meta.decor_mut();
                decor.push_leading_comment(comment);
            }

            let mapping = CustomNode::Mapping {
                pairs,
                flow_style,
                meta,
            };
            self.push_node(mapping);
        }
    }

    /// Handle `SequenceStart`: push a new sequence parse state with flow style,
    /// anchor, tag and pending standalone comment. Extracted from `on_event`.
    fn on_sequence_start(
        &mut self,
        anchor_id: usize,
        tag: Option<Cow<'a, granit_parser::Tag>>,
        span: Span,
    ) {
        let Some((flow_style, start_byte, tag_obj)) =
            self.begin_container(anchor_id, tag, span, b'[')
        else {
            return;
        };
        let guard = self.flow_guard(flow_style, &span);
        self.stack.push(ParseState::Sequence {
            items: Vec::new(),
            inline_note: None,
            anchor_id,
            tag: tag_obj,
            flow_style,
            start_byte,
            start_col: span.start.col(),
            guard,
        });
    }

    /// Handle `SequenceEnd`: finalize the sequence node and push it. Extracted
    /// from `on_event`.
    fn on_sequence_end(&mut self, span: Span) {
        if let Some(ParseState::Sequence {
            items,
            inline_note,
            anchor_id,
            tag,
            flow_style,
            start_byte,
            ..
        }) = self.stack.pop()
        {
            let anchor = self.anchors.get(&anchor_id).cloned();
            let standalone = self.comment_stack.pop().unwrap_or_default();

            let end = if !flow_style {
                items
                    .iter()
                    .filter_map(|i| i.source_range().map(|r| r.end))
                    .max()
                    .unwrap_or_else(|| self.span_to_byte_range(&span).start)
            } else {
                self.span_to_byte_range(&span).end
            };

            let mut meta = NodeMeta::scanned(anchor, tag, start_byte..end);
            // PR #117b: same slot split as the mapping case above, same
            // flag-blind reason.
            for comment in standalone {
                let decor = meta.decor_mut();
                decor.push_leading_comment(comment);
            }
            // An alias tail's inline note rides the container's inline slot, not
            // the leading list above (crash-e3294ab5).
            if let Some(note) = inline_note {
                meta.set_comment(note);
            }

            let seq = CustomNode::Sequence {
                items,
                flow_style,
                meta,
            };
            self.push_node(seq);
        }
    }

    /// Handle `Alias`: resolve the anchor name, record the `*name` span and
    /// push an alias node. Extracted from `on_event`.
    ///
    /// granit's scanner opens the alias token's span on the `*` and closes it
    /// after the last name character, so the recorded range covers exactly
    /// `*name`. Inline trailing notes stay empty and are still re-homed onto the
    /// owning key below (behaviour-compatibility red line).
    ///
    /// A *standalone* note above an alias that is about to become a mapping key
    /// is taken here: that is the slot `write_mapping_pair` emits a key's leading
    /// notes into for `? *name`. Taking them in any other position (alias value,
    /// sequence item) would silently lose them, because `write_alias_node` has
    /// no leading-note emission point (libFuzzer `yaml_roundtrip`
    /// crash-8fe3f76d: a merge re-homed the `<<` note onto its alias key, and the
    /// re-read dropped it onto the value, so emission never reached a fixed point).
    fn on_alias_event(&mut self, anchor_id: usize, span: Span) {
        let alias_name = self
            .anchors
            .get(&anchor_id)
            .cloned()
            .unwrap_or_else(|| format!("alias_{}", anchor_id));

        let range = self.span_to_byte_range(&span);
        let mut node = CustomNode::Alias {
            name: alias_name,
            meta: NodeMeta::with_source_range(range.clone()),
        };
        // Only a key can write a leading-note stack. `alias` as a value or item
        // must leave the pending notes for the next node that can carry them.
        let is_key = matches!(
            self.stack.last(),
            Some(ParseState::Mapping { current_key, .. }) if current_key.is_none()
        );
        if is_key && !self.pending_standalone_comment.is_empty() {
            let mut pending = core::mem::take(&mut self.pending_standalone_comment);
            // A note physically above the alias belongs to it; a deferred note
            // below it still rides the next sibling, as `on_scalar_event` does.
            let above = pending.partition_point(|(_, off)| *off < range.start);
            self.pending_standalone_comment = pending.split_off(above);
            for (note, _) in pending {
                node.push_leading_comment(note);
            }
        }
        self.push_node(node);
    }

    /// Handle `Comment`: stash standalone comments or attach inline comments.
    /// Extracted from `on_event`.
    fn on_comment_event(&mut self, text: &str, placement: granit_parser::Placement, span: Span) {
        // Trim with YAML's separation set, not `char::is_whitespace`: granit keeps
        // an NBSP as comment content, and `str::trim` would silently eat one at
        // either edge (or delete a comment made of nothing but one).
        let trimmed = text.trim_matches(pyrs_schema::is_yaml_blank);
        // granit does not re-read a comment whose text is empty (a bare `#` or
        // `# `): first parse surfaces an empty `Event::Comment`, the writer emits
        // `# `, and the re-parse then drops it - so the document drifts one stray
        // `# ` line every serialize round (libFuzzer `yaml_roundtrip`
        // crash-0de6be17). A contentless comment carries nothing to preserve, so
        // we do not record it: the AST reflects the re-readable form and
        // serialization is idempotent.
        if trimmed.is_empty() {
            return;
        }
        // Drop code points that cannot sit inside a document at all. A comment has
        // no escape syntax (unlike a double-quoted scalar), so one forbidden
        // character does not cost detail - it makes the *whole* document
        // unparseable: granit hands us decoded text, so a source comment carrying
        // U+FEFF (restricted to the stream's own leading BOM) came back verbatim
        // and our parser then rejected our own output - "a BOM must not appear
        // inside a document" (libFuzzer `yaml_roundtrip` crash-2d14c6f6).
        // Sanitising on ingest keeps the AST the single authoritative, already-safe
        // form, so every serializer site is correct by construction instead of
        // each needing its own filter. Re-trim after filtering: removing a
        // character can expose edge whitespace that granit would strip on re-read,
        // which alone would break idempotence. If nothing readable survives, the
        // note is not recorded at all - the same rule as a contentless comment.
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
        let at = self.span_to_byte_range(&span).start;
        if is_standalone_placement(&placement) {
            // Append, never overwrite: a stack of comment lines above one key is
            // ordinary input, and a single slot here used to keep only the last
            // of them. See `stacked_comments_above_a_key_all_survive`.
            self.pending_standalone_comment.push((
                Comment {
                    text,
                    standalone: true,
                },
                at,
            ));
        } else if placement == granit_parser::Placement::Right
            && !self.attach_inline_comment(Arc::clone(&text), at)
        {
            // The note is not on the previous node's line, so it annotates a
            // node that has not arrived yet: carry it forward as that node's
            // leading note instead of binding it backwards.
            self.pending_standalone_comment.push((
                Comment {
                    text,
                    standalone: true,
                },
                at,
            ));
        }
        // Placement is #[non_exhaustive]: other variants are ignored.
    }
}

#[cfg(test)]
mod tests;
