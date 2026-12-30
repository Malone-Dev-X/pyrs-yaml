use crate::ast::{Comment, CustomNode, NodeMap, ScalarStyle, Tag};
use crate::parser::{collect_anchored_nodes, is_null_key, read_back_key, repair_orphaned_anchors};
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Recursion budget for merge/alias expansion. The `path` cycle guard bounds
/// re-entry into an *already-expanding* anchor, but a pathological input can
/// still keep producing fresh expansion depth (nested self-anchors feeding the
/// tail walk). This hard cap turns any runaway expansion into a graceful stop —
/// leaving an unresolved `<<` as an ordinary key — instead of a native-stack
/// SIGSEGV, mirroring the parser's container-depth and serializer `max_depth`
/// guards. 256 is orders of magnitude above any real merge nesting.
const MAX_MERGE_DEPTH: usize = 256;

/// Resolve merge keys (<<) in a YAML AST
/// This replaces <<: *alias entries with the actual values from the referenced mapping
pub fn resolve_merge_keys(node: &mut CustomNode) {
    // Fast path: no merge key present anywhere, skip anchor collection entirely
    if !has_merge_key(node) {
        return;
    }
    // First, collect all anchor names and their mappings
    let mut anchors: NodeMap<String, AnchorBody> = NodeMap::default();
    collect_anchor_mappings(node, &mut anchors);

    // Then, resolve merge keys. `path` carries the anchor names whose expansion
    // is currently being walked, so a merge that resolves back to an ancestor on
    // this path is recognised as a cycle and left alone instead of recursing
    // until the stack is exhausted.
    let mut path: Vec<String> = Vec::new();
    // Consuming a `<<` entry removes the node that carried its anchor, while the
    // pairs the merge contributes can still hold `*name` (a merge value anchored
    // `&b` whose own body says `*b` is the shape libFuzzer `yaml_roundtrip` kept
    // finding). Those definitions are collected here and inlined once every merge
    // has run — the duplicate-key fold's repair happens in `finish_document`,
    // which is upstream of this pass and cannot see it.
    let mut orphaned: Vec<(String, CustomNode)> = Vec::new();
    resolve_merges_recursive(node, &anchors, &mut path, 0, &mut orphaned);
    if !orphaned.is_empty() {
        repair_orphaned_anchors(node, orphaned);
    }
}

/// Return true if any mapping in the tree has a `<<` merge key.
fn has_merge_key(node: &CustomNode) -> bool {
    match node {
        CustomNode::Mapping { pairs, .. } => {
            if pairs.keys().any(is_merge_key) {
                return true;
            }
            pairs.values().any(has_merge_key)
        }
        CustomNode::Sequence { items, .. } => items.iter().any(has_merge_key),
        _ => false,
    }
}

/// Whether an inline merge source carries a `<<` anywhere in its subtree - the
/// shape whose body the orphan repair below would otherwise inline unresolved.
/// The check used to stop at the source's own keys, on the argument that a `<<`
/// nested deeper is resolved by the ordinary recursive walk anyway. That walk
/// never reaches the value of a *consumed* merge entry - `own_indices` excludes
/// the merge entry itself - so the repair then inlined the raw clone with its
/// nested `<<` intact, and the next read resolved what this read had left: the
/// first emission kept a `<<:` line the second dropped (libFuzzer
/// `yaml_roundtrip` crash-ec31f2ea, minimised to 21 bytes: `<<: &b` LF
/// ` : <<: *b` LF `: *b`; its sequence-source twin crash-b3c57280 already
/// resolved, because a sequence source checked its items' keys). Scanning the
/// subtree is what makes the repair's `resolved_source` arm apply to mapping
/// sources too, and it doubles as the precedence the reference libraries agree
/// on: the source's own keys override what its nested merge brings, one level
/// at a time, before its pairs travel up. The walk runs only where a container
/// merge source actually exists, and the `depth` budget keeps the resolution
/// it triggers honest.
fn source_carries_merge_key(merge_value: &CustomNode) -> bool {
    match merge_value {
        CustomNode::Mapping { pairs, .. } => {
            pairs.keys().any(is_merge_key) || pairs.values().any(source_carries_merge_key)
        }
        CustomNode::Sequence { items, .. } => items.iter().any(source_carries_merge_key),
        _ => false,
    }
}

/// True when a key IS the merge key: an untagged plain scalar holding `<<`.
///
/// Identity is what YAML resolves, not the whole node — a comment or an anchor is
/// metadata. Comparing full `CustomNode`s (the old `== plain_scalar("<<")`) made a
/// `<<` that carries a note invisible to this pass, so the *same document* meant two
/// different things depending on where its note sat: `<<: #*<LF>  y:` kept a literal
/// `<<` key, while the spelling the writer emits for it (`<<:<LF>  y: ~  # *`) consumed
/// the merge and the pair vanished between rounds (libFuzzer `yaml_roundtrip`
/// crash-69931a77, minimised to 10 bytes). Style and tag still decide identity, exactly
/// as the null-key rule does: a quoted `"<<"` or a tagged `!x <<` is not a merge key.
pub(crate) fn is_merge_key(key: &CustomNode) -> bool {
    // The serializer's `write_pair` asks this too (through `merge::is_merge_key`): a
    // comment written on a `<<:` line turns the merge into a literal key, so a merge
    // key's note may never ride that line, and two copies of the style/tag rule could
    // drift apart.
    matches!(
        key,
        CustomNode::Scalar {
            value,
            style: ScalarStyle::Plain,
            meta,
            ..
        } if meta.tag().is_none() && value.as_ref() == "<<"
    )
}

/// Recursively resolve merge keys in a node
fn resolve_merges_recursive(
    node: &mut CustomNode,
    anchors: &NodeMap<String, AnchorBody>,
    path: &mut Vec<String>,
    depth: usize,
    orphaned: &mut Vec<(String, CustomNode)>,
) {
    if depth >= MAX_MERGE_DEPTH {
        return;
    }
    match node {
        CustomNode::Mapping {
            pairs,
            flow_style,
            meta,
        } => {
            resolve_mapping_merges(
                pairs,
                *flow_style,
                anchors,
                path,
                depth,
                orphaned,
                meta.anchor(),
            );
        }
        CustomNode::Sequence { items, .. } => {
            for item in items.iter_mut() {
                resolve_merges_recursive(item, anchors, path, depth + 1, orphaned);
            }
        }
        _ => {}
    }
}

/// One anchored mapping body, held with the flow spelling it was written in. The flow
/// decides how the writer lays a container key down, so a merge inside this body asks its
/// duplicate question in the same context the document itself would.
struct AnchorBody {
    pairs: NodeMap<CustomNode, CustomNode>,
    flow: bool,
}

/// Collect all anchor names and their mapping pairs from the AST.
/// Used for resolving merge keys (`<<`).
fn collect_anchor_mappings(node: &CustomNode, anchors: &mut NodeMap<String, AnchorBody>) {
    match node {
        CustomNode::Mapping {
            pairs,
            flow_style,
            meta,
            ..
        } => {
            if let Some(anchor_name) = meta.anchor() {
                anchors.insert(
                    anchor_name.to_string(),
                    AnchorBody {
                        pairs: pairs.clone(),
                        flow: *flow_style,
                    },
                );
            }
            for (_key, value) in pairs {
                collect_anchor_mappings(value, anchors);
            }
        }
        CustomNode::Sequence { items, .. } => {
            for item in items {
                collect_anchor_mappings(item, anchors);
            }
        }
        _ => {}
    }
}

/// True if `node`'s subtree contains an `Alias`. A merge value that references
/// an anchor is unsafe to keep as a literal key: object conversion would follow
/// the alias and could re-enter the #166 self-referential expansion even when
/// the cycle guard produced an empty merge here.
fn references_alias(node: &CustomNode) -> bool {
    match node {
        CustomNode::Alias { .. } => true,
        CustomNode::Sequence { items, .. } => items.iter().any(references_alias),
        CustomNode::Mapping { pairs, .. } => pairs
            .iter()
            .any(|(k, v)| references_alias(k) || references_alias(v)),
        CustomNode::Null { .. } | CustomNode::Scalar { .. } => false,
    }
}

/// True if `node`'s subtree spells the alias `name`.
fn references_name(node: &CustomNode, name: &str) -> bool {
    match node {
        CustomNode::Alias { name: spelled, .. } => spelled == name,
        CustomNode::Sequence { items, .. } => items.iter().any(|item| references_name(item, name)),
        CustomNode::Mapping { pairs, .. } => pairs
            .iter()
            .any(|(k, v)| references_name(k, name) || references_name(v, name)),
        CustomNode::Null { .. } | CustomNode::Scalar { .. } => false,
    }
}

/// Anchor name carried alongside each merged-in key so the expansion it came
/// from can be told apart from an independent merge elsewhere in the document.
/// An empty name marks an inline mapping used directly as a merge value.
type AnchoredPairs = Vec<(String, CustomNode, CustomNode)>;

/// Resolve merge keys in a mapping
fn resolve_mapping_merges(
    pairs: &mut NodeMap<CustomNode, CustomNode>,
    flow: bool,
    anchors: &NodeMap<String, AnchorBody>,
    path: &mut Vec<String>,
    depth: usize,
    orphaned: &mut Vec<(String, CustomNode)>,
    own: Option<&str>,
) {
    // The merge entry is addressed by position, never by value: `IndexMap` compares
    // whole nodes, and a note or an anchor on the key is metadata, not identity. See
    // [`is_merge_key`].
    let merge_index = pairs.keys().position(is_merge_key);

    // Snapshot the mapping's own children (minus the merge entry) before the merge
    // expansion inserts cloned anchor pairs into `pairs`. The tail walk below must
    // re-walk only these original children: the freshly merged-in values are
    // clones of an anchor body that was already resolved under the path guard in
    // the expansion loop. Re-walking them here (with the guard context gone)
    // re-expands nested self-anchors and grows the walk without bound — the
    // libFuzzer `parse_yaml` stack-overflow (path-identical frames cycling
    // resolve_mapping_merges -> resolve_merges_recursive forever).
    //
    // Positions, not key clones, because `insert_merged_pairs` shift-inserts into the
    // middle of the map and would invalidate every index after it — which is why this
    // walk now runs *before* the insertion. (Looking the children up by key after the
    // insertion, as this used to, could also hand back a merged-in clone whenever that
    // clone compared equal to an own key and sat earlier in the map.)
    let own_indices: Vec<usize> = (0..pairs.len())
        .filter(|index| Some(*index) != merge_index)
        .collect();

    // Decide whether `<<` is consumed as a merge or kept as an ordinary key.
    // The safety-critical line is any ALIAS in the value's subtree, not just a
    // top-level alias: a surviving `<<: *a` or `<<: [*a, *a]` node (even when
    // the cycle guard resolves it to nothing) re-expands during object
    // conversion and re-triggers the #166 recursion. So an `<<` is kept as a
    // literal key ONLY when it is alias-free AND yields nothing to merge
    // (Null / scalar / `<<: []` / `<<: [1, 2]` / `<<: {}`); then `{'<<': []}`
    // etc. round-trip instead of being silently dropped. Anything alias-bearing
    // or producing real merged pairs is consumed.
    // The resolved clone a nested-`<<` source is collected from, kept so the orphan
    // repair below can inline the body as the expansion produced it rather than the
    // raw node it started from. See the push site.
    let mut resolved_source: Option<CustomNode> = None;
    let merge_data = merge_index
        .and_then(|index| pairs.get_index(index))
        .and_then(|(_, merge_value)| match merge_value {
            CustomNode::Null { .. } | CustomNode::Scalar { .. } => None,
            // `<<: *b` inside `&b` merges the mapping with itself: every pair it could
            // bring is one this mapping already owns, so the expansion is empty by
            // construction, not by the cycle guard. Consuming it still deleted the entry,
            // and the definition the orphan repair inlines one step later (`&b {<<: *b}`
            // spelled beside a plain `*b`) carries the merge key unresolved — so the
            // emitted text had the `<<` line and the re-read dropped it, and the round
            // never settled (libFuzzer `yaml_roundtrip` crash-b8fa5a3a). Keeping the
            // pair spells it back exactly as written, which is its own fixed point.
            CustomNode::Alias { name, .. } if own == Some(name.as_str()) => None,
            CustomNode::Alias { .. } => Some(collect_merge_data(
                merge_value,
                pairs,
                anchors,
                path,
                depth,
                orphaned,
            )),
            CustomNode::Mapping { .. } | CustomNode::Sequence { .. } => {
                // Resolve the source before collecting from it. A `<<` inside a merge
                // source is a merge key *of that source*, and the pairs it brings are
                // content the document holds; collecting first handed that key to the
                // ownership test below, whose `contains_key` compares whole nodes
                // against a map that still contains this mapping's own `<<` entry - so
                // the nested `<<` matched, was skipped, and the source contributed
                // nothing. `<<: {<<: {x: 1}}` then kept two literal `<<` levels while
                // PyYAML and ruamel both resolve it to `x: 1`, and
                // `<<: {<<: {x: 1, y: 1}, y: 2}` dropped `x` outright: not a different
                // spelling of the same data, but data missing from the object view.
                // Resolving in place also gives the precedence the reference libraries
                // agree on: the source's own keys override what its nested merge brings
                // (`<<: {<<: {x: 1}, x: 9}` is `x: 9`), because that override happens
                // inside the source, one level at a time, before its pairs travel up.
                // The clone is paid only where a nested `<<` actually exists, and only
                // one level needs looking at: a `<<` deeper inside a value is already
                // reached by the recursive walk below (`resolve_merges_recursive` visits
                // every mapping in the tree, and the merged values are re-walked at
                // their own level), so it cannot be lost the way a top-level one can.
                let source = if source_carries_merge_key(merge_value) {
                    let mut resolved = merge_value.clone();
                    resolve_merges_recursive(&mut resolved, anchors, path, depth + 1, orphaned);
                    resolved_source = Some(resolved);
                    resolved_source.as_ref().unwrap_or(merge_value)
                } else {
                    merge_value
                };
                let merged = collect_merge_data(source, pairs, anchors, path, depth, orphaned);
                // A container merge source that names this mapping (`&b {<<: [*b]}`,
                // `&b {<<: {<<: *b}}`) has the same property as the alias spelling above:
                // it can only bring back what the mapping owns. Keeping it literal is what
                // makes that spelling its own fixed point.
                if merged.is_empty() && own.is_some_and(|own| references_name(merge_value, own)) {
                    None
                } else if !merged.is_empty() || references_alias(merge_value) {
                    Some(merged)
                } else {
                    None
                }
            }
        });

    let mut expanded = None;
    // Comments carried by the merge entry — on its key, or on the value node the
    // merge consumes — are content of this mapping either way, so they re-home onto
    // the entry the merge contributes. Both halves were silent data loss behind a
    // stable text, and both were caught by the fuzz tier's note-survival oracle
    // (libFuzzer `yaml_roundtrip` crash-953bf87a, crash-f453c4e5).
    let merge_orphans: Vec<Comment> = merge_index
        .and_then(|index| pairs.get_index(index))
        .map(|(key, value)| {
            let mut notes = Vec::new();
            for carried in [key, value] {
                notes.extend(carried.leading_comments().iter().cloned());
                notes.extend(carried.comment().filter(|c| !c.standalone).cloned());
            }
            notes
        })
        .unwrap_or_default();
    // Notes of merged pairs that a mapping's own key overrides, collected while the
    // pairs are dropped below. They are content of this mapping too, so they join
    // the same re-homing as the merge entry's own notes.
    let mut overridden_notes: Vec<Comment> = Vec::new();
    // The consumed entry's own nodes leave the tree — the value node is replaced by the
    // pairs it supplies — so an anchor either of them defines has nothing left to sit on.
    // The contributing pairs can still hold `*name` (the merge value anchored `&b` whose
    // own body says `*b` is the shape libFuzzer `yaml_roundtrip` kept finding), so the
    // definitions are held for the repair pass that runs once every merge is resolved.
    // Only the entry's own anchor is read here: a definition nested inside the value
    // rides along in the pairs it contributes, and the two places that then drop a
    // contributed pair collect from it instead. Walking the whole value up front is the
    // same answer at a price the `Ir` gate read as `parse_inline_merge` +0.95%, on a
    // fixture whose merges define no anchor at all.
    if merge_data.is_some()
        && let Some((key, value)) = merge_index.and_then(|index| pairs.get_index(index))
    {
        if let Some(name) = key.anchor() {
            orphaned.push((name.to_string(), key.clone()));
        }
        // The value may have carried a `<<` of its own, which the expansion resolved on
        // the clone the pairs were collected from. Inlining the raw node spelled that
        // unresolved key into the output and the next read consumed it, so the two
        // emissions differed and the round never settled (libFuzzer `yaml_roundtrip`
        // crash-91652883, minimised to 19 bytes: `<<: &b` LF ` <<:` LF `  : *b`).
        // Cloned lazily: an unresolved value is cloned only when it names a definition,
        // which is what this site paid before the resolved body existed.
        match resolved_source {
            Some(body) => {
                if let Some(name) = body.anchor() {
                    orphaned.push((name.to_string(), body));
                }
            }
            None => {
                if let Some(name) = value.anchor() {
                    orphaned.push((name.to_string(), value.clone()));
                }
            }
        }
    }
    if let Some(merged_pairs) = merge_data {
        // Expansions resolve against the *original* mapping, so an anchor that
        // transitively merges another still sees the latter's own merge keys.
        // `<<` survives in the expansion and is stripped on the way in.
        //
        // The first anchor to supply a key wins, both for a key repeated inside
        // one anchor and for a collision across the merge value: YAML 1.1 gives
        // each anchor its own precedence among the merge sources and lets the
        // mapping's own keys override all of them.
        let mut pending: NodeMap<CustomNode, (String, CustomNode)> =
            NodeMap::with_capacity_and_hasher(pairs.len(), Default::default());
        for (source, key, value) in merged_pairs {
            match pending.entry(key) {
                indexmap::map::Entry::Occupied(_) => {
                    // Two sources do not get to name the same key twice; the value that
                    // loses never reaches the tree, so a definition it carries leaves
                    // with it. The key needs no collection: node equality includes the
                    // anchor, so the stored key that stays behind names the same
                    // definition the discarded one carried.
                    collect_anchored_nodes(&value, orphaned);
                }
                indexmap::map::Entry::Vacant(slot) => {
                    slot.insert((source, value));
                }
            }
        }

        // The anchor name stays on the path while its expansion is walked, so a
        // merge key inside the expansion that points back at its own ancestor is
        // recognised and left alone. An inline mapping (empty source) pulls in no
        // anchor, so there is nothing to guard against.
        for value in pending.values_mut() {
            if value.0.is_empty() {
                resolve_merges_recursive(&mut value.1, anchors, path, depth + 1, orphaned);
            } else {
                path.push(value.0.clone());
                resolve_merges_recursive(&mut value.1, anchors, path, depth + 1, orphaned);
                path.pop();
            }
        }

        // A mapping's own key always wins over a merged one (YAML 1.1), and two merge
        // sources do not get to name the same key twice: the first to supply it wins.
        // Deciding that by whole-node equality alone was not enough — keeping both was
        // not merely wrong precedence: `IndexMap` keys whole nodes, so a merged `y` and an
        // own `y # :` sat side by side and the writer emitted the same key twice at one
        // level — text our own parser then rejected as a duplicate key, breaking the
        // contract that `to_yaml` never emits unparseable output (libFuzzer
        // `yaml_roundtrip` crash-3495cc86, minimised to 19 bytes: `:` LF `# &` LF `y: #:`
        // LF `<<:` LF `  y:`). Identity here is the same one `push_node`'s duplicate check
        // and null-key fold use — the emitted value of an untagged scalar key, and one
        // null key for every spelling of null — so the three rules cannot drift apart. A
        // dropped pair's notes are content, so they re-home instead of disappearing with
        // it.
        let mut kept: NodeMap<CustomNode, CustomNode> =
            NodeMap::with_capacity_and_hasher(pending.len(), Default::default());
        for (key, (_source, value)) in pending {
            let key_is_container = is_container_key(&key);
            let overridden = owns_owning_key(pairs, merge_index, &key, key_is_container, flow)
                || kept.keys().any(|own| {
                    same_emitted_key(own, &key)
                        || (key_is_container && container_keys_collide(own, &key, flow))
                });
            if overridden {
                // The pair is dropped whole, so any definition inside it leaves the tree
                // while a contributed alias may still spell the name.
                collect_anchored_nodes(&key, orphaned);
                collect_anchored_nodes(&value, orphaned);
                for carried in [&key, &value] {
                    overridden_notes.extend(carried.leading_comments().iter().cloned());
                    overridden_notes.extend(carried.comment().filter(|c| !c.standalone).cloned());
                }
            } else {
                kept.insert(key, value);
            }
        }
        expanded = Some(kept);
    }

    // Recursively resolve in the mapping's own nested children (never the
    // merged-in clones, already resolved above under the guard) while their
    // snapshot positions still address them.
    for index in own_indices {
        if let Some((_, value)) = pairs.get_index_mut(index) {
            resolve_merges_recursive(value, anchors, path, depth + 1, orphaned);
        }
    }

    if let Some(expanded) = expanded {
        let mut orphans = merge_orphans;
        orphans.extend(overridden_notes);
        insert_merged_pairs(pairs, merge_index, expanded, orphans);
    }
}

/// Whether `pairs` already holds `key` as one of its own entries, ignoring the
/// merge entry itself (which is about to be removed).
///
/// Identity is what the serializer prints, not the whole node: two untagged scalar
/// keys with the same text collide whatever their style or carried note, because
/// they emit identically — the same rule `push_node` uses to reject a duplicate
/// key, so the merge filter and the duplicate detector can never disagree about
/// which pairs may coexist.
fn owns_owning_key(
    pairs: &NodeMap<CustomNode, CustomNode>,
    merge_index: Option<usize>,
    key: &CustomNode,
    key_is_container: bool,
    flow: bool,
) -> bool {
    pairs.iter().enumerate().any(|(index, (own, _))| {
        Some(index) != merge_index
            && (same_emitted_key(own, key)
                || (key_is_container && container_keys_collide(own, key, flow)))
    })
}

/// The tag on a scalar or null key, and `None` on every other node: those two are the variants
/// `crate::parser::duplicate_tagged_key` tracks, so they are the only ones whose identity is
/// `(tag, text)` rather than the node itself. This is the whole tag-free cost of
/// [`same_emitted_key`]: one match per comparison.
#[inline]
fn scalar_key_tag(node: &CustomNode) -> Option<&Tag> {
    match node {
        CustomNode::Scalar { meta, .. } | CustomNode::Null { meta } => meta.tag(),
        _ => None,
    }
}

/// The tag and the text a tagged key is tracked by, which is what
/// `crate::parser::duplicate_tagged_key` keys its table on: a tagged scalar's own text, and the
/// word `null` a tagged `Null` node's line carries.
fn tagged_key_parts(node: &CustomNode) -> Option<(&Tag, &str)> {
    match node {
        CustomNode::Scalar { value, meta, .. } => meta.tag().map(|tag| (tag, value.as_ref())),
        CustomNode::Null { meta } => meta.tag().map(|tag| (tag, "null")),
        _ => None,
    }
}

/// Whether two keys that both carry a tag are one key: YAML's own equality for scalar nodes, the
/// tag and the text. That is [`CustomNode::key_identity`]'s tagged arm written out and kept out of
/// line, and it is the model `crate::parser::duplicate_tagged_key` applies at `MappingEnd`.
///
/// Both halves of that sentence are load-bearing. Written inline it grew the fold enough to move
/// `parse_inline_merge` and `parse_anchors` by another 0.1%; asked through `key_identity` instead
/// of spelling the projection here, its body and `KeyIdentity::eq` joined the edit layer's
/// inlining budget, and `edit_delete_key` — a document with no `<<` in it — read +2.10% for a
/// comparison it never runs. `the_merge_key_projection_agrees_with_the_reader_identity` pins this
/// spelling to the reader's.
#[inline(never)]
fn tagged_keys_collide(a: &CustomNode, b: &CustomNode) -> bool {
    match (tagged_key_parts(a), tagged_key_parts(b)) {
        (Some((tag_a, text_a)), Some((tag_b, text_b))) => tag_a == tag_b && text_a == text_b,
        _ => false,
    }
}

/// Whether two keys are the *same key as far as a re-read is concerned*.
///
/// Two untagged scalars of one text emit one text, so they collide whatever their
/// style or note. The null family needs the same rule from a different place: `~`,
/// `null` and the empty key are three texts that all resolve to null, and the reader
/// folds two null keys into one entry (`crate::parser::is_null_key`, the rule
/// `push_node` applies), while whole-node equality splits them by anchor and comment.
/// So the fold's predicate is asked here rather than a fourth spelling of it: a
/// mapping holds one null key, and a merge that contributed a second one wrote a pair
/// the re-read then dropped — anchor and value with it (property tier CI seed
/// `c9ef4fd3…`, where `prop_mapping_order_preserved` and `prop_tag_preserved` failed on
/// the same tree for exactly that reason).
///
/// Tagged keys join through [`tagged_keys_collide`], which asks the same model the duplicate
/// detector applies at `MappingEnd`: the tag and the text, with a tagged null spelled `null`.
/// Whole-node equality kept a merge's block-styled, quoted, re-anchored or `"null"`-spelled twin
/// as a second key, and the writer then emitted a pair its own reader refuses (libFuzzer
/// `yaml_roundtrip` crash-4bf6ee37's merge shape). A tag-free merge pays one match per pair for
/// it; asked unconditionally, the comparison read +0.95% on `parse_inline_merge`.
///
/// A *container* key is compared by its written key line, not as a node: key position is lossy
/// (a block scalar becomes a quoted one, an empty plain becomes `""`), so two mapping keys that
/// differ only in an inner style sit apart in the node map while the writer lays them down
/// identically - `{! "": ~}` spelled plain and with an empty literal both reach the page as
/// `? ! "": ~`. The reader already refuses that pair when the document carries both
/// (`duplicate_complex_key`, crash-b88f1b4f); the merge fold missed it and kept both, so the
/// emission repeated the pair and the re-read refused it (libFuzzer `yaml_roundtrip`
/// crash-0810c8b4, minimised to 18 bytes: `? ? !` LF `<<:` LF ` ? ? ! |`). Asking
/// [`read_back_key`] - the reader's own probe, in this mapping's `flow` spelling - keeps the
/// two verdicts from drifting apart, and the caller asks it only when both keys are containers
/// (`container_keys_collide`), so the scalar comparison below stays the whole hot path.
pub(crate) fn same_emitted_key(a: &CustomNode, b: &CustomNode) -> bool {
    if is_null_key(a) && is_null_key(b) {
        return true;
    }
    if scalar_key_tag(a).is_some() && scalar_key_tag(b).is_some() {
        return tagged_keys_collide(a, b);
    }
    match (a, b) {
        (
            CustomNode::Scalar {
                value: va,
                meta: ma,
                ..
            },
            CustomNode::Scalar {
                value: vb,
                meta: mb,
                ..
            },
        ) => ma.tag().is_none() && mb.tag().is_none() && va == vb,
        _ => a == b,
    }
}

/// Whether a key is a container, which is the one condition under which the fold has to ask the
/// reader's key probe. One discriminant test on the contributed key, hoisted out of the comparison
/// loop: measured on `parse_inline_merge`, holding the probe in any form inside
/// [`same_emitted_key`] moved that scenario +0.18% against the parent tree, because the fixture's
/// merges contribute only scalar keys and the added arms are code the hot path never runs.
fn is_container_key(key: &CustomNode) -> bool {
    matches!(
        key,
        CustomNode::Mapping { .. } | CustomNode::Sequence { .. }
    )
}

/// Ask the reader's own key identity of a contributed container key, out of line: `read_back_key`
/// writes the key into a one-pair mapping and parses it back, which costs a document per call and
/// is warranted only where key position is lossy.
#[inline(never)]
fn container_keys_collide(a: &CustomNode, b: &CustomNode, flow: bool) -> bool {
    if !(is_container_key(a) && is_container_key(b)) {
        return false;
    }
    match (read_back_key(a, flow), read_back_key(b, flow)) {
        (Some(left), Some(right)) => left == right,
        _ => a == b,
    }
}

/// Collect merged pairs from a merge key value.
///
/// YAML 1.1 merge types: an alias to a mapping, a sequence of such aliases,
/// or an inline mapping. Nothing else is a merge, so anything else is rejected
/// rather than silently dropped (which used to leave a stray `<<` behind).
///
/// `path` carries the anchors currently being expanded; it is forwarded to the
/// anchor collector, which is what lets a merge inside an expansion detect that
/// it is pulling in its own ancestor.
fn collect_merge_data(
    merge_value: &CustomNode,
    pairs: &NodeMap<CustomNode, CustomNode>,
    anchors: &NodeMap<String, AnchorBody>,
    path: &[String],
    depth: usize,
    orphaned: &mut Vec<(String, CustomNode)>,
) -> AnchoredPairs {
    let mut merged_pairs = AnchoredPairs::new();

    match merge_value {
        CustomNode::Alias { name, .. } => {
            collect_merged_pairs_for_anchor(
                name,
                pairs,
                anchors,
                path,
                depth,
                &mut merged_pairs,
                orphaned,
            );
        }
        CustomNode::Sequence { items, .. } => {
            for item in items {
                match item {
                    CustomNode::Alias { name, .. } => collect_merged_pairs_for_anchor(
                        name,
                        pairs,
                        anchors,
                        path,
                        depth,
                        &mut merged_pairs,
                        orphaned,
                    ),
                    CustomNode::Mapping { pairs: sub, .. } => {
                        if let Some(name) = item.anchor() {
                            orphaned.push((name.to_string(), item.clone()));
                        }
                        // The item mapping is the one container the expansion splices
                        // away: its pairs travel as content, but an anchor on the mapping
                        // itself is left with no node to sit on. A body whose own value
                        // aliases that name (`<<:` LF `- &b` LF ` : *b`) emitted `*b`
                        // with no definition anywhere — text our own reader refused
                        // (libFuzzer `yaml_roundtrip` crash-0fae03be).
                        collect_inline_pairs(sub, pairs, &mut merged_pairs, orphaned);
                    }
                    _ => {
                        // Any other element type invalidates the whole merge
                        // value: a partially applied sequence is not a merge. The
                        // whole node then leaves with the consumed entry — including
                        // every anchor defined anywhere inside it — while the
                        // document's own aliases may still name one, and the
                        // emission carried `*b` with no `&b` left (libFuzzer
                        // `yaml_roundtrip` crash-8baf41a3).
                        collect_anchored_nodes(merge_value, orphaned);
                        return AnchoredPairs::new();
                    }
                }
            }
        }
        CustomNode::Mapping { pairs: sub, .. } => {
            collect_inline_pairs(sub, pairs, &mut merged_pairs, orphaned);
        }
        _ => {}
    }

    merged_pairs
}

/// Clear source ranges recursively on a node and its descendants.
/// Merged-in pairs are cloned from an anchor's source location; their byte
/// ranges point into the wrong text, so they must not be treated as layout
/// verifiable or spliceable.
fn clear_source_ranges(node: &mut CustomNode) {
    match node {
        CustomNode::Scalar { meta, .. }
        | CustomNode::Mapping { meta, .. }
        | CustomNode::Sequence { meta, .. }
        | CustomNode::Null { meta, .. } => {
            meta.clear_source_range();
        }
        CustomNode::Alias { .. } => {}
    }
    match node {
        CustomNode::Mapping { pairs, .. } => {
            for v in pairs.values_mut() {
                clear_source_ranges(v);
            }
        }
        CustomNode::Sequence { items, .. } => {
            for item in items.iter_mut() {
                clear_source_ranges(item);
            }
        }
        _ => {}
    }
}

/// Collect merged pairs from an inline mapping used directly as a merge value.
fn collect_inline_pairs(
    source: &NodeMap<CustomNode, CustomNode>,
    pairs: &NodeMap<CustomNode, CustomNode>,
    result: &mut AnchoredPairs,
    orphaned: &mut Vec<(String, CustomNode)>,
) {
    for (key, value) in source {
        // A `<<` inside a merge source is a merge marker *of that source*, never data
        // the destination receives. An empty merge source - a `<<` whose body yields
        // nothing, or no body at all - carries no identity to resolve ((lj): reaching it
        // as merged content made the note's line slot decide whether a spelling kept a
        // level at all; seeds 860ec5b7, a3dded4d, d360e9fd, f3a2f8cf), and one the source
        // kept literal because its own keys override everything the nested merge brings
        // is still a directive, not a pair. Contributing it would put `<<` in the
        // destination's pair list, where the re-read consumes it: `<<: {<<: {x: 1}, x: 9}`
        // emitted `<<: {x: 1}` beside `x: 9` and collapsed to `x: 9` on the next read.
        // The quoted spelling is a data key and stays (`<<: {"<<": {x: 1}}` is PyYAML's
        // and ruamel's `{"<<": {x: 1}}`).
        if is_merge_key(key) {
            // The pair leaves the tree here, so a definition it carries leaves with it
            // while an alias elsewhere may still spell the name: `<<: &b` over a body
            // whose own `<<:` holds the anchor left `":#| <<": *b` with no `&b` in the
            // emission, refused by our own reader (libFuzzer `yaml_roundtrip`
            // crash-87a2073f).
            collect_anchored_nodes(key, orphaned);
            collect_anchored_nodes(value, orphaned);
            continue;
        }
        if pairs
            .keys()
            .any(|own| !is_merge_key(own) && same_emitted_key(own, key))
        {
            // The mapping owns this key, so the pair never reaches the tree and a
            // definition nested in it leaves with it. The identity is the emitted one
            // [`owns_owning_key`] applies at override time, not whole-node equality: a
            // merge whose pairs the mapping all overrides must read as contributing
            // nothing, or the entry is consumed on one read and kept literal on a
            // re-read whose notes/spelling shifted the nodes apart (seeds 860ec5b7,
            // a3dded4d - the same key spelled `_<<` on both sides, kept only because
            // the two nodes' notes happened to compare equal). The merge entry itself is
            // skipped, as `owns_owning_key` skips it by position: it is consumed, not an
            // own data key, and a source's quoted `"<<"` is a pair PyYAML and ruamel keep
            // (`<<: {"<<": {x: 1}}` reads back as `{"<<": {x: 1}}`).
            collect_anchored_nodes(key, orphaned);
            collect_anchored_nodes(value, orphaned);
            continue;
        }
        let mut key = key.clone();
        let mut value = value.clone();
        clear_source_ranges(&mut key);
        clear_source_ranges(&mut value);
        result.push((String::new(), key, value));
    }
}

/// Collect merged pairs from a single anchor reference.
fn collect_merged_pairs_for_anchor(
    name: &str,
    pairs: &NodeMap<CustomNode, CustomNode>,
    anchors: &NodeMap<String, AnchorBody>,
    path: &[String],
    depth: usize,
    result: &mut AnchoredPairs,
    orphaned: &mut Vec<(String, CustomNode)>,
) {
    let Some(anchor) = anchors.get(name) else {
        return;
    };
    let merged = &anchor.pairs;
    // Re-entering an anchor whose expansion is already being walked further up
    // this path is a cycle, not a merge. Skipping the expansion leaves the `<<`
    // key resolving to nothing, which is the only terminating answer: the
    // alternative is feeding the expansion back into itself until the stack is
    // exhausted. Because the guard is path-scoped, two sibling references to the
    // same anchor (each starting from an empty path) still expand fully.
    if path.iter().any(|open| open == name) {
        return;
    }
    // The snapshot is taken before any resolution runs, so an anchor body that
    // merges for itself is one step stale here - and a `<<` read from that stale
    // copy hits the same whole-node ownership test below and is skipped, which is
    // the alias-site twin of the inline-source defect: a template chain
    // (`use: {<<: *m}` over `mid: &m {<<: *b, y: 2}`) silently loses the keys it
    // inherits, and the emission is stable, so no round-trip assertion sees it.
    // Resolving the body here puts the nested merge inside the source, where the
    // source's own keys override it, exactly as the inline path now does. The
    // anchor's name joins the path for that walk: an expansion that reaches back
    // into its own body must terminate, and `depth` keeps the hard budget honest.
    let mut resolved;
    let body = if depth < MAX_MERGE_DEPTH && merged.keys().any(is_merge_key) {
        resolved = merged.clone();
        let mut nested = path.to_vec();
        nested.push(name.to_string());
        resolve_mapping_merges(
            &mut resolved,
            anchor.flow,
            anchors,
            &mut nested,
            depth + 1,
            orphaned,
            Some(name),
        );
        &resolved
    } else {
        merged
    };
    for (k, v) in body {
        if is_merge_key(k) {
            // An expansion that kept its own `<<` literal (`&m {<<: {x: 1}, x: 9}`) still
            // carries a marker, not a pair: same drop as the inline path.
            collect_anchored_nodes(k, orphaned);
            collect_anchored_nodes(v, orphaned);
            continue;
        }
        if pairs
            .keys()
            .any(|own| !is_merge_key(own) && same_emitted_key(own, k))
        {
            // Same drop and the same identity as the inline path: the mapping owns the
            // key, so this pair never reaches the tree and a definition it carries
            // leaves with it. The consumed merge entry is not an own data key here
            // either.
            collect_anchored_nodes(k, orphaned);
            collect_anchored_nodes(v, orphaned);
            continue;
        }
        let mut key = k.clone();
        let mut value = v.clone();
        clear_source_ranges(&mut key);
        clear_source_ranges(&mut value);
        result.push((name.to_string(), key, value));
    }
}

/// Remove the merge key, insert the merged pairs in the slot the merge key occupied,
/// and re-home the comments `orphans` carries onto the entry the merge contributed.
fn insert_merged_pairs(
    pairs: &mut NodeMap<CustomNode, CustomNode>,
    merge_index: Option<usize>,
    merged_pairs: NodeMap<CustomNode, CustomNode>,
    orphans: Vec<Comment>,
) {
    // Merged pairs land where the `<<:` stood, not at the front of the map. Removing
    // the merge key shifts every later pair down by one, so reusing that index puts
    // them back at the position the author wrote. Prepending (`shift_insert(0, ..)`)
    // was the one reorder that could invert an anchor against its alias: a source
    // that defines `&b` on an earlier own key and uses `*b` inside the merged map is
    // valid YAML, and prepending moved the use above the definition, so `to_yaml`
    // emitted text its own parser rejected (`crash-9b77aea4`). A mapping whose merge
    // key is already first is unaffected — slot 0 is what prepend already did.
    let slot = merge_index.unwrap_or(0);
    if let Some(index) = merge_index {
        pairs.shift_remove_index(index);
    }

    // `merged_pairs` is filtered against the mapping's own keys by
    // [`owns_owning_key`] in the caller, so `shift_insert` cannot collide — without
    // that filter the emission repeated a key and our own reader rejected it. Each
    // insert grows the map by one, so `slot + offset` stays within range.
    for (offset, (k, v)) in merged_pairs.into_iter().enumerate() {
        pairs.shift_insert(slot + offset, k, v);
    }

    if orphans.is_empty() {
        return;
    }
    // `IndexMap` never hands out `&mut K`, so take the entry out, add the notes to
    // its key, and put it back on top.
    if let Some((mut key, value)) = pairs.shift_remove_index(slot) {
        for note in orphans {
            key.push_leading_comment(note);
        }
        pairs.shift_insert(slot, key, value);
    }
}

#[cfg(test)]
mod tests;
