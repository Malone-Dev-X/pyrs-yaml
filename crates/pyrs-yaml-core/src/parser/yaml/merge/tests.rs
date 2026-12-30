use super::*;
use crate::parser::{parse, yaml::YamlSchema};

fn make_scalar(value: &str) -> CustomNode {
    CustomNode::plain_scalar(value)
}

fn get_mapping(node: &CustomNode) -> &NodeMap<CustomNode, CustomNode> {
    match node {
        CustomNode::Mapping { pairs, .. } => pairs,
        _ => panic!("expected Mapping"),
    }
}

fn get_scalar_value(node: &CustomNode) -> &str {
    match node {
        CustomNode::Scalar { value, .. } => value,
        _ => panic!("expected Scalar"),
    }
}

#[test]
fn test_single_merge() {
    let yaml = "defaults: &defaults\n  timeout: 30\nprod:\n  <<: *defaults\n  host: x";
    let mut root = parse(yaml, YamlSchema::Core).unwrap();
    resolve_merge_keys(&mut root);

    let pairs = get_mapping(&root);
    let prod = pairs.get(&make_scalar("prod")).unwrap();
    let prod_pairs = get_mapping(prod);

    assert_eq!(
        get_scalar_value(prod_pairs.get(&make_scalar("timeout")).unwrap()),
        "30"
    );
    assert_eq!(
        get_scalar_value(prod_pairs.get(&make_scalar("host")).unwrap()),
        "x"
    );
}

#[test]
fn merged_pairs_take_the_merge_keys_own_slot() {
    // `crash-9b77aea4` (78 bytes, minimised to 15). An *own* key defines the
    // anchor that a later merge contributes, and the expansion inserted the
    // merged pair at the front of the map -- so the emission used `*b` before
    // `&b` was defined and our own reader rejected its own output
    // ("found unknown anchor"), breaking the contract that `to_yaml` never
    // emits unparseable text. The merged pair belongs in the slot the `<<:`
    // occupied: that is where the source put it, and it keeps every anchor
    // definition ahead of the aliases that came after it.
    let yaml = "a: &b 1\n<<:\n <: *b\n";
    let mut root = parse(yaml, YamlSchema::Core).unwrap();
    resolve_merge_keys(&mut root);

    let text = crate::serializer::to_yaml(&root);
    assert_eq!(text, "a: &b 1\n<: *b\n");
    crate::parser::parse(&text, YamlSchema::Core)
        .unwrap_or_else(|e| panic!("emission failed to re-parse: {e}\ntext={text:?}"));
}

#[test]
fn merge_expansion_never_emits_an_alias_before_its_anchor() {
    // The general invariant, over both the readable shape and the exact bytes
    // the fuzzer minimised. A valid source defines every anchor before any use
    // of it, so preserving authored order is enough to keep that true after
    // expansion -- prepending was the one operation that could invert it.
    for yaml in [
        "a: &b 1\n<<:\n <: *b\n",
        ": &b\n<<:\n <: *b\n",
        "k: &b 2\nn: &c 3\n<<:\n p: *b\n q: *c\n",
    ] {
        let mut root = parse(yaml, YamlSchema::Core).unwrap();
        resolve_merge_keys(&mut root);
        let text = crate::serializer::to_yaml(&root);
        crate::parser::parse(&text, YamlSchema::Core)
            .unwrap_or_else(|e| panic!("source {yaml:?} expanded to unparseable {text:?}: {e}"));
        let again =
            crate::serializer::to_yaml(&crate::parser::parse(&text, YamlSchema::Core).unwrap());
        assert_eq!(again, text, "expansion is not a fixed point for {yaml:?}");
    }
}

#[test]
fn an_orphan_repaired_definition_speaks_the_resolved_body() {
    // libFuzzer `yaml_roundtrip` crash-91652883, minimised to 19 bytes. The merge
    // consumes its own value node, while the pair it contributes still aliases the
    // anchor that node defined -- so the orphan repair inlines the definition. It
    // inlined the *raw* body, still carrying the nested `<<` the expansion had just
    // resolved, and the next read resolved it: the first emission kept a `<<:` line
    // the second dropped, so the round never settled.
    let yaml = "<<: &b\n <<:\n  : *b\n";
    let once = crate::serializer::to_yaml(&parse(yaml, YamlSchema::Core).unwrap());
    assert_eq!(once, "~: &b\n  ~: *b\n");
    let twice = crate::serializer::to_yaml(
        &crate::parser::parse(&once, YamlSchema::Core)
            .unwrap_or_else(|e| panic!("emission failed to re-parse: {e}\ntext={once:?}")),
    );
    assert_eq!(twice, once, "the repaired definition is not a fixed point");
}

#[test]
fn a_repaired_definition_does_not_re_merge_on_the_next_read() {
    // libFuzzer `yaml_roundtrip` crash-b3c57280, minimised to 20 bytes. The same raw
    // body as crash-91652883, reached through a sequence item that merges the very
    // anchor the consumed entry defined. Inlining the unresolved copy left `- <<:` in
    // the emission, the next read consumed that key, and the item came back `{}` --
    // `~: &b` LF `  - <<: *b` LF against `~: &b` LF `  - {}` LF.
    let yaml = "<<: &b\n- <<: *b\n: *b";
    let once = crate::serializer::to_yaml(&parse(yaml, YamlSchema::Core).unwrap());
    assert_eq!(once, "~: &b\n  - {}\n");
    let twice = crate::serializer::to_yaml(
        &crate::parser::parse(&once, YamlSchema::Core)
            .unwrap_or_else(|e| panic!("emission failed to re-parse: {e}\ntext={once:?}")),
    );
    assert_eq!(
        twice, once,
        "the repaired definition re-merges on the next read"
    );
}

#[test]
fn a_sequence_item_anchor_the_merge_splices_away_is_inlined() {
    // libFuzzer `yaml_roundtrip` crash-0fae03be, minimised to 15 bytes. The merge
    // source here is a sequence, so the anchor sits on the item mapping the
    // expansion splices apart: its pairs travel as content, the node does not.
    // Registering only the merge entry's own anchor left the emitted `*b` with no
    // `&b` anywhere, which this reader refuses outright.
    let yaml = "<<:\n- &b\n : *b\n";
    let once = crate::serializer::to_yaml(&parse(yaml, YamlSchema::Core).unwrap());
    let twice = crate::serializer::to_yaml(
        &crate::parser::parse(&once, YamlSchema::Core)
            .unwrap_or_else(|e| panic!("emission failed to re-parse: {e}\ntext={once:?}")),
    );
    assert_eq!(
        twice, once,
        "the spliced item's definition is not a fixed point"
    );
}

#[test]
fn an_invalidated_sequence_source_takes_its_anchors_through_the_repair() {
    // libFuzzer `yaml_roundtrip` crash-8baf41a3, minimised to 21 bytes. One item
    // that is not a mapping or an alias invalidates the whole merge source, so the
    // sequence leaves the tree entire — the `&b` inside it included. The document's
    // own `: *b` then emitted an alias with no definition, which this reader refuses.
    let yaml = "<<:\n-\n- &b : *b\n: *b\n";
    let once = crate::serializer::to_yaml(&parse(yaml, YamlSchema::Core).unwrap());
    let twice = crate::serializer::to_yaml(
        &crate::parser::parse(&once, YamlSchema::Core)
            .unwrap_or_else(|e| panic!("emission failed to re-parse: {e}\ntext={once:?}")),
    );
    assert_eq!(
        twice, once,
        "the invalidated source's definition is not a fixed point"
    );
}

#[test]
fn a_tagged_merge_key_is_data_and_stays_so() {
    // libFuzzer `yaml_roundtrip` crash-85764e37, minimised to 21 bytes. A merge
    // whose source contributes `! <<` and `!G <<` keys emits both as data pairs.
    // The reader folded those two against each other by the text alone, so the
    // document came back as one pair — and the pair the writer had already emitted
    // was gone. Both spellings are data keys: only an untagged plain `<<` merges.
    let yaml = "<<:
- ! <<:
- !G <<:
";
    let once = crate::serializer::to_yaml(&parse(yaml, YamlSchema::Core).unwrap());
    assert_eq!(
        once,
        "! <<: ~
!G <<: ~
"
    );
    let twice = crate::serializer::to_yaml(
        &crate::parser::parse(&once, YamlSchema::Core).unwrap_or_else(|e| {
            panic!(
                "emission failed to re-parse: {e}
text={once:?}"
            )
        }),
    );
    assert_eq!(twice, once, "a tagged merge key did not survive the round");
}

#[test]
fn a_merge_does_not_contribute_a_second_spelling_of_a_tagged_key() {
    // The duplicate detector folds tagged keys by `(tag, text)`, so a merge that kept a
    // second spelling of one tagged key wrote a pair the re-read refuses as `duplicate key`
    // (libFuzzer `yaml_roundtrip` crash-4bf6ee37's merge shape). Each source here has one
    // key written twice: a quoted twin, a re-anchored twin, a block-styled twin, and a
    // tagged null beside a tagged scalar spelled `null`.
    for yaml in [
        "base: &b {!E k: 1}\nm:\n  <<: *b\n  !E 'k': 2\n",
        "base: &b {&x !E null: 1}\nm:\n  <<: *b\n  &y !E null: 2\n",
        "base: &b {!? \"abc\": 1}\nm:\n  <<: *b\n  ? !? |-\n    abc\n  : 2\n",
        "base: &b {!E null: 1}\nm:\n  <<: *b\n  !E \"null\": 2\n",
    ] {
        let mut root = parse(yaml, YamlSchema::Core).unwrap();
        resolve_merge_keys(&mut root);
        let merged = get_mapping(get_mapping(&root).get(&make_scalar("m")).unwrap());
        assert_eq!(merged.len(), 1, "a merged twin survived in {yaml:?}");
        let text = crate::serializer::to_yaml(&root);
        let reread = crate::parser::parse(&text, YamlSchema::Core)
            .unwrap_or_else(|e| panic!("source {yaml:?} expanded to unparseable {text:?}: {e}"));
        assert_eq!(
            crate::serializer::to_yaml(&reread),
            text,
            "expansion is not a fixed point for {yaml:?}"
        );
    }
}

#[test]
fn a_merge_keeps_two_tagged_keys_whose_tags_differ() {
    // The other half of the rule: a different tag is a different key, and folding it would
    // lose a pair the writer spells apart without any help.
    let yaml = "base: &b {!a k: 1}\nm:\n  <<: *b\n  !b k: 2\n";
    let mut root = parse(yaml, YamlSchema::Core).unwrap();
    resolve_merge_keys(&mut root);
    let merged = get_mapping(get_mapping(&root).get(&make_scalar("m")).unwrap());
    assert_eq!(merged.len(), 2, "a key under a different tag was folded");
    let text = crate::serializer::to_yaml(&root);
    let reread = crate::parser::parse(&text, YamlSchema::Core)
        .unwrap_or_else(|e| panic!("emission failed to re-parse: {e}\ntext={text:?}"));
    assert_eq!(crate::serializer::to_yaml(&reread), text);
}

#[test]
fn the_merge_key_projection_agrees_with_the_reader_identity() {
    use crate::ast::KeyIdentity;

    // The fold reads a tagged key as `(tag, text)`; the duplicate detector's model is
    // `CustomNode::key_identity`. They are written apart on purpose (see
    // `tagged_keys_collide`), so this pins them together: a shape one calls tagged the other
    // must too, and two shapes the fold calls one key must be one key for the reader.
    let shapes = [
        "!E k: 1\n",
        "!E 'k': 1\n",
        "!E \"null\": 1\n",
        "!E null: 1\n",
        "!E ~: 1\n",
        "!F k: 1\n",
        "k: 1\n",
        "~: 1\n",
    ];
    let roots: Vec<CustomNode> = shapes
        .iter()
        .map(|yaml| parse(yaml, YamlSchema::Core).unwrap())
        .collect();
    let keys: Vec<&CustomNode> = roots
        .iter()
        .map(|root| get_mapping(root).keys().next().unwrap())
        .collect();
    for key in &keys {
        assert_eq!(
            tagged_key_parts(key).is_some(),
            matches!(key.key_identity(), KeyIdentity::Tagged { .. }),
            "one model calls {key:?} tagged and the other does not"
        );
    }
    for (position, a) in keys.iter().enumerate() {
        for b in &keys[position..] {
            if tagged_key_parts(a).is_some() && tagged_key_parts(b).is_some() {
                assert_eq!(
                    tagged_key_parts(a) == tagged_key_parts(b),
                    a.key_identity() == b.key_identity(),
                    "{a:?} and {b:?} fold one way in the merge and the other in the reader"
                );
            }
        }
    }
}

#[test]
fn test_literal_merge_key_with_non_merge_value_is_kept() {
    // A `<<` that is not an effective merge stays an ordinary key so it
    // round-trips: Null / plain-scalar values, and inline Mapping/Sequence
    // values that yield nothing to merge (`<<: []`, `<<: [1, 2]`). Surfaced
    // by the round-trip property fuzz (`{'<<': None}` and `{'<<': []}` were
    // silently dropped). Alias-valued `<<` (even resolving to nothing) is
    // still consumed -- the #166 guard tests cover that.
    for yaml in [
        "<<: null\n",
        "<<: 1\n",
        "k: 1\n<<: 2\n",
        "<<: []\n",
        "a: 1\n<<: [1, 2]\n",
        "<<: {}\n",
    ] {
        let mut root = parse(yaml, YamlSchema::Core).unwrap();
        resolve_merge_keys(&mut root);
        let pairs = get_mapping(&root);
        assert!(
            pairs.contains_key(&make_scalar("<<")),
            "`<<` with a non-merge value must remain a key in {yaml:?}"
        );
    }
}

/// A note riding the merge key is metadata, not identity. Whole-node comparison
/// made `<<` invisible to the merge pass whenever a comment sat on the key, so the
/// same document meant two different things depending on where the note was:
/// `<<: #*<LF>  y:` kept a literal `<<`, while the spelling the writer emits for it
/// (`<<:<LF>  y: ~  # *`) consumed the merge instead — and the pair then vanished
/// between rounds (libFuzzer `yaml_roundtrip` crash-69931a77, minimised to 10
/// bytes; crash-0a6fe677, crash-2d3dab18 and crash-f88c2382 replay CRASH→CLEAN with
/// it, and all four redden together when identity goes back to whole-node
/// equality — that is the attribution, not the shared assertion).
#[test]
fn a_merge_key_carrying_a_note_is_still_a_merge_key() {
    let src = "<<: #*\n  y:";
    let mut root = parse(src, YamlSchema::Core).unwrap();
    resolve_merge_keys(&mut root);
    let pairs = get_mapping(&root);
    assert!(
        !pairs.keys().any(is_merge_key),
        "the merge entry is consumed, note and all: {root:?}"
    );
    assert_eq!(pairs.len(), 1, "only the merged pair survives: {root:?}");
    assert_eq!(get_scalar_value(pairs.iter().next().unwrap().0), "y");

    // And one emission step is already the fixed point.
    let one = crate::serializer::to_yaml(&root);
    let again = parse(&one, YamlSchema::Core).unwrap();
    assert_eq!(
        crate::serializer::to_yaml(&again),
        one,
        "{src:?} must settle in one step: {one:?}"
    );
}

/// The other half of the identity rule: style and tag still decide. A quoted
/// `"<<"` and a tagged `!x <<` are not merge keys, so they keep their nested
/// mapping as an ordinary value — pinned so the metadata fix cannot widen into
/// re-merging what YAML does not resolve as a merge.
#[test]
fn a_quoted_or_tagged_merge_lookalike_stays_an_ordinary_key() {
    for src in ["\"<<\": #*\n  y: 1\n", "!x <<:\n  y: 1\n"] {
        let mut root = parse(src, YamlSchema::Core).unwrap();
        resolve_merge_keys(&mut root);
        let pairs = get_mapping(&root);
        assert_eq!(pairs.len(), 1, "{src:?} keeps its single entry: {root:?}");
        assert!(
            matches!(pairs.iter().next().unwrap().1, CustomNode::Mapping { .. }),
            "{src:?} keeps the nested mapping as its value: {root:?}"
        );
        let one = crate::serializer::to_yaml(&root);
        let again = parse(&one, YamlSchema::Core).unwrap();
        assert_eq!(
            crate::serializer::to_yaml(&again),
            one,
            "{src:?} must settle in one step: {one:?}"
        );
    }
}

/// Every note text attached anywhere in `node`.
fn gathered_notes(node: &CustomNode, out: &mut Vec<String>) {
    if let Some(c) = node.comment() {
        out.push(c.text.to_string());
    }
    for c in node.leading_comments() {
        out.push(c.text.to_string());
    }
    match node {
        CustomNode::Mapping { pairs, .. } => {
            for (k, v) in pairs.iter() {
                gathered_notes(k, out);
                gathered_notes(v, out);
            }
        }
        CustomNode::Sequence { items, .. } => {
            for item in items {
                gathered_notes(item, out);
            }
        }
        _ => {}
    }
}

/// The 19-byte minimisation of libFuzzer `yaml_roundtrip` crash-3495cc86: an
/// untagged key carrying a note, a `<<` entry, and a merged key with the same
/// emitted text. `IndexMap` compares whole nodes, so the merged pair sat beside
/// the own pair instead of being overridden, and `to_yaml` printed the key twice
/// at one level — text our own parser then refused as a duplicate key, breaking
/// the engine's "we never emit unparseable output" contract. The mapping's own
/// key wins (YAML 1.1), the merged pair is dropped, and its notes are re-homed
/// rather than lost with it.
#[test]
fn a_merge_never_repeats_a_key_the_mapping_owns() {
    let src = std::str::from_utf8(include_bytes!(
        "../../../../../../fuzz/seeds/yaml_roundtrip/former-crash-3495cc86.seed"
    ))
    .expect("seed is utf-8");
    let parsed = parse(src, YamlSchema::Core).expect("input parses");

    let mut wanted = Vec::new();
    gathered_notes(&parsed, &mut wanted);

    let one = crate::serializer::to_yaml(&parsed);
    assert_eq!(
        one.matches("\ny:").count(),
        1,
        "the key `y` may appear once at this level: {one:?}"
    );
    let again = parse(&one, YamlSchema::Core)
        .unwrap_or_else(|e| panic!("our own emission must re-parse: {e}\n---\n{one}\n---"));
    let twice = crate::serializer::to_yaml(&again);
    assert_eq!(twice, one, "one emission is the fixed point: {one:?}");

    let mut kept = Vec::new();
    gathered_notes(&again, &mut kept);
    for text in &wanted {
        assert!(
            one.contains(text.as_str()),
            "note {text:?} was lost; wanted {wanted:?}, got {kept:?} in {one:?}"
        );
    }
}

/// A `<<` that the first read keeps literal must be decided by what the emission
/// says, not by how the source's nodes happened to compare: both minimisations
/// below keep the entry on one read and lose it on the next. In a3dded4d the
/// source's own `<<` marker was lifted as a pair, and the parent's null key then
/// overrode the pair it carried; in 860ec5b7 the source's `_<<` was dropped at
/// collect time by whole-node equality but survived the override filter's emitted
/// identity, so the entry the notes hung on left only on the second read.
#[test]
fn a_kept_merge_entry_is_a_fixed_point_whatever_its_source_compares_like() {
    for (name, seed) in [
        (
            "a3dded4d",
            &include_bytes!(
                "../../../../../../fuzz/seeds/yaml_roundtrip/former-crash-a3dded4d.seed"
            )[..],
        ),
        (
            "860ec5b7",
            &include_bytes!(
                "../../../../../../fuzz/seeds/yaml_roundtrip/former-crash-860ec5b7.seed"
            )[..],
        ),
    ] {
        let src = std::str::from_utf8(seed).expect("seed is utf-8");
        let parsed = parse(src, YamlSchema::Core).expect("input parses");

        let mut wanted = Vec::new();
        gathered_notes(&parsed, &mut wanted);

        let one = crate::serializer::to_yaml(&parsed);
        let again = parse(&one, YamlSchema::Core)
            .unwrap_or_else(|e| panic!("{name}: emission must re-parse: {e}\n---\n{one}\n---"));
        let twice = crate::serializer::to_yaml(&again);
        assert_eq!(
            twice, one,
            "{name}: one emission is the fixed point: {one:?}"
        );

        for text in &wanted {
            assert!(
                one.contains(text.as_str()),
                "{name}: note {text:?} left the emission; wanted {wanted:?} in {one:?}"
            );
        }
        let mut kept = Vec::new();
        gathered_notes(&again, &mut kept);
        for text in &wanted {
            assert!(
                kept.iter().any(|k| k == text),
                "{name}: note {text:?} did not survive the re-read; got {kept:?} from {one:?}"
            );
        }
    }
}

/// Every spelling of null is one key, so a merge may not bring a second one into a
/// mapping that owns a null key, and two sources may not both name it. Whole-node and
/// text comparison both kept `~` beside `null`: the writer printed two null lines at
/// one level and the reader folded them (the same `is_null_key` rule `push_node`
/// applies), so a pair left the document with its value — and with any anchor it
/// carried. Property tier CI seed `c9ef4fd3…` reached this through a `Null` key with a
/// comment and an anchor on each side, which is why the rule is the fold's predicate
/// rather than a fourth spelling of it; the shapes below are the same rule in the
/// fewest bytes that parse.
#[test]
fn a_merge_never_repeats_a_null_key_the_mapping_owns() {
    for src in [
        "~: 1\n<<:\n  null: 2\n",
        "null: 1\n<<:\n  ~: 2\n",
        ": 1\n<<:\n  null: 2\n",
        "b1: &x {~: 1}\nb2: &y {null: 2}\n<<: [*x, *y]\n",
    ] {
        let root = parse(src, YamlSchema::Core).unwrap_or_else(|e| panic!("{src:?}: {e}"));
        let pairs = get_mapping(&root);
        assert_eq!(
            pairs.keys().filter(|k| is_null_key(k)).count(),
            1,
            "{src:?} resolves to exactly one null key: {pairs:?}"
        );
        let one = crate::serializer::to_yaml(&root);
        let again = crate::parser::parse(&one, YamlSchema::Core)
            .unwrap_or_else(|e| panic!("emission must re-parse: {e}\n{one:?}"));
        assert_eq!(
            get_mapping(&again).len(),
            pairs.len(),
            "the re-read keeps every pair the resolved tree holds: {one:?}"
        );
        let twice = crate::serializer::to_yaml(&again);
        assert_eq!(twice, one, "{one:?} must be a fixed point: {twice:?}");
    }
}

/// A comment hung on a `<<` line outlives the merge that consumes the key: it
/// moves onto the entry the merge contributes. Losing it is silent data loss in
/// a shape whose text stays stable, so nothing but the fuzz tier's
/// note-survival oracle could see it — which is exactly how it surfaced
/// (libFuzzer `yaml_roundtrip` crash-953bf87a), one step behind the merge-key
/// identity fix that made the key visible to the pass at all.
#[test]
fn a_consumed_merge_key_re_homes_its_comments() {
    let src = "chi:\n  #&ld:\n  <<:\n    y: 2\n";
    let mut root = parse(src, YamlSchema::Core).unwrap();
    resolve_merge_keys(&mut root);
    let one = crate::serializer::to_yaml(&root);
    assert!(
        one.contains("&ld:"),
        "the merge key's note survives: {src:?} -> {one:?}"
    );
    let again = crate::serializer::to_yaml(&parse(&one, YamlSchema::Core).unwrap());
    assert_eq!(again, one, "{one:?} must be a fixed point: {again:?}");

    // The other half: notes riding the lines of the merge VALUE node, which the
    // merge consumes along with that node (crash-f453c4e5).
    let src = "<<: #*&&&:\n#:\n#note-two\n y:\n";
    let mut root = parse(src, YamlSchema::Core).unwrap();
    resolve_merge_keys(&mut root);
    let one = crate::serializer::to_yaml(&root);
    assert!(
        one.contains("*&&&:") && one.contains("note-two"),
        "the merge value's notes survive: {src:?} -> {one:?}"
    );
    let again = crate::serializer::to_yaml(&parse(&one, YamlSchema::Core).unwrap());
    assert_eq!(again, one, "{one:?} must be a fixed point: {again:?}");
}

/// A fold that removes an entry also removes the anchor that entry *defined*, and
/// every alias still pointing at it then names a node the document no longer
/// contains. `<<: &b` — a literal, null-valued `<<`, which per our own rule is an
/// ordinary key — folded against the real merge `<<:` below it, so the emission
/// used `*b` without ever defining `&b`: text our own parser rejects
/// (`found unknown anchor`), breaking the "we never emit unparseable output"
/// contract (libFuzzer `yaml_roundtrip`, crash-43eca7a3, 18 bytes).
#[test]
fn a_folded_merge_entrys_anchor_survives_the_fold() {
    for src in [
        "\n<<: &b\n<<:\n <: *b",
        "<<: &b\n<<: {k: *b}",
        "i: &c 1\n<<: &b\n<<: {j: *b}\nk: *c",
        // The alias can stand in key position, which `IndexMap` hands out immutably:
        // the fold left `? *b` behind, so the repair has to rebuild the mapping to
        // reach it (libFuzzer `yaml_roundtrip` crash-a7b68980, minimised to 15 bytes).
        "<<: &b\n<<:\n? *b\n",
    ] {
        let mut root = parse(src, YamlSchema::Core).unwrap();
        resolve_merge_keys(&mut root);
        let one = crate::serializer::to_yaml(&root);
        let re = parse(&one, YamlSchema::Core)
            .unwrap_or_else(|e| panic!("{src:?} expanded to unparseable {one:?}: {e}"));
        let again = crate::serializer::to_yaml(&re);
        assert_eq!(again, one, "{one:?} must be a fixed point: {again:?}");
    }
}

/// Consuming a merge entry removes the nodes that anchored it: the `<<` pair is
/// replaced by the pairs its value supplied, so an `&name` on that value (or on the
/// key) has nothing left to sit on while a surviving pair still says `*name`. YAML
/// resolves an alias against a definition in the document, so the emission used `*b`
/// with no `&b` anywhere — text our own reader rejects as `found unknown anchor`,
/// breaking the "we never emit unparseable output" contract (libFuzzer
/// `yaml_roundtrip` crash-72afef34, crash-d336d8b9 and crash-e31d0300, minimised to
/// `<<: &b` / `  x: *b`).
///
/// The repair inlines the lost definition at the uses that survive and keeps its
/// anchor metadata, so the first one re-defines the name: a self-referential value
/// emits a nested anchor rather than a dangling alias, and the two spellings unfold
/// to the same infinite tree. The entry is walked as a whole, so a definition nested
/// in a pair that loses the override race joins the same repair. The merge pass runs
/// after `finish_document`, whose duplicate-key repair cannot see any of this.
#[test]
fn a_consumed_merge_entrys_anchor_survives_the_merge() {
    for src in [
        // Self-reference: the definition travels inside the pair it contributes.
        "<<: &b\n  x: *b\n",
        // The alias sits outside the merge value, so the definition is inlined there.
        "<<: &b\n  x: 1\ny: *b\n",
        // The fuzz minimisation, notes on the value's own lines included.
        "<<: &b\n#y?\n  x: *b\n",
        // The merge key can carry the definition too.
        "&k <<: {x: *k}\n",
        // An overridden merge pair drops the definition nested in its value.
        "m:\n  a: 1\n  <<: {a: &c {v: *c}}\nu: *c\n",
    ] {
        let mut root = parse(src, YamlSchema::Core).unwrap_or_else(|e| panic!("{src:?}: {e}"));
        resolve_merge_keys(&mut root);
        let one = crate::serializer::to_yaml(&root);
        let re = parse(&one, YamlSchema::Core)
            .unwrap_or_else(|e| panic!("{src:?} expanded to unparseable {one:?}: {e}"));
        let again = crate::serializer::to_yaml(&re);
        assert_eq!(again, one, "{one:?} must be a fixed point: {again:?}");
    }
}

/// A mapping can spell its merge key twice — once plain, once carrying a note —
/// and `IndexMap` kept both while the merge pass addresses a single entry, so one
/// pair vanished every round. Folding merge keys exactly like null keys is what
/// re-reading the emitted text actually yields. Read from the committed seed so
/// the test cannot drift from the bytes that crashed (libFuzzer `yaml_roundtrip`
/// crash-973bd522).
#[test]
fn duplicate_merge_keys_fold_to_a_fixed_point() {
    let artifact =
        include_bytes!("../../../../../../fuzz/seeds/yaml_roundtrip/former-crash-973bd522.seed");
    let src = String::from_utf8(artifact.to_vec()).expect("seed is valid utf-8");
    let mut root = parse(&src, YamlSchema::Core).unwrap();
    resolve_merge_keys(&mut root);
    let one = crate::serializer::to_yaml(&root);
    let again = crate::serializer::to_yaml(&parse(&one, YamlSchema::Core).unwrap());
    assert_eq!(
        again, one,
        "{src:?} must settle in one step: {one:?} -> {again:?}"
    );
}

/// A merge source that itself carries a `<<` key has a merge key *of that source*,
/// and the pairs it brings are content the document holds. The collectors skip a
/// source key the target already owns by comparing whole nodes - and the target's own
/// `<<` entry is still in the map at that moment, so a nested `<<` was dropped rather
/// than applied: `<<: {<<: {x: 1}}` resolved to two literal `<<` levels, and
/// `<<: {<<: {x: 1, y: 1}, y: 2}` lost `x` outright. Both PyYAML and ruamel resolve
/// the nesting to `x: 1` and to `x: 1` + `y: 2` (measured, not assumed), so this was
/// not a different spelling of the same data - the pair was missing from the object
/// view. `parse` alone, with no explicit second pass: the claim is that ONE parse
/// reaches the answer, which is what a caller and the fuzz tier get.
#[test]
fn a_merge_source_that_itself_merges_contributes_its_nested_pairs() {
    for (src, want) in [
        ("<<: {<<: {x: 1}}", "x: 1\n"),
        ("<<:\n <<:\n   x: 1\n", "x: 1\n"),
        ("<<:\n <<:\n   <<:\n     x: 1\n", "x: 1\n"),
        // The source's own key still overrides what its nested merge contributes.
        ("<<: {<<: {x: 1}, x: 9}\n", "x: 9\n"),
        // A `<<` nested inside a VALUE travels with it: the guard looks one level
        // down because that is the only place a pair can be lost - the recursive
        // walk already visits every mapping deeper in the tree (measured against
        // PyYAML, which reads all four of these the same way).
        ("<<: {a: {<<: {x: 1}}}", "a: {x: 1}\n"),
        ("<<: {<<: {a: {<<: {x: 1}}}}", "a: {x: 1}\n"),
    ] {
        let root = parse(src, YamlSchema::Core).unwrap();
        let one = crate::serializer::to_yaml(&root);
        assert_eq!(one, want, "{src:?} must resolve the nesting in one parse");
        let again = crate::serializer::to_yaml(&parse(&one, YamlSchema::Core).unwrap());
        assert_eq!(again, one, "{one:?} must be a fixed point: {again:?}");
    }
}

/// Precedence inside the nesting, read off both reference libraries: a nested merge
/// contributes the keys the source does not name itself, and the source's own `y`
/// overrides the nested `y` - so the pair set is `x: 1` plus `y: 2`, and the order is
/// the nested pair first because it arrives in the slot the `<<` occupied.
#[test]
fn a_nested_merge_adds_the_keys_the_source_does_not_name() {
    let src = "<<: {<<: {x: 1, y: 1}, y: 2}\n";
    let root = parse(src, YamlSchema::Core).unwrap();
    let one = crate::serializer::to_yaml(&root);
    assert_eq!(one, "x: 1\ny: 2\n", "{src:?} resolves to both keys");
    let again = crate::serializer::to_yaml(&parse(&one, YamlSchema::Core).unwrap());
    assert_eq!(again, one, "{one:?} must be a fixed point: {again:?}");
}

/// The fuzz backlog's shape C (`<<:` / ` <<: #b` / `  :`, minimised from
/// crash-d0745105): the note rode the *nested* merge key, and because the skip test
/// compared whole nodes, the note decided whether a level was consumed at all - the
/// first emission kept two levels, the re-read of its own output collapsed to one.
/// Same document, two meanings, depending on where a comment sat: exactly the class
/// [`is_merge_key`] was rewritten for (crash-69931a77), at its sibling site.
#[test]
fn a_nested_merge_key_carrying_a_note_means_the_same_thing() {
    let src = "<<:\n <<: #b\n  :";
    let root = parse(src, YamlSchema::Core).unwrap();
    let one = crate::serializer::to_yaml(&root);
    assert_eq!(one, "# b\n~: ~\n", "{src:?} collapses both levels at once");
    let again = crate::serializer::to_yaml(&parse(&one, YamlSchema::Core).unwrap());
    assert_eq!(again, one, "{one:?} must settle in one round: {again:?}");
    // The spelling without the note means the same thing, which is the property the
    // whole fix is about: metadata must not decide how a document resolves.
    let plain = crate::serializer::to_yaml(&parse("<<:\n <<:\n  :", YamlSchema::Core).unwrap());
    assert_eq!(
        plain, "~: ~\n",
        "the note-free spelling resolves the same way"
    );
}

/// The same discard at the other collection site, and the one users hit: a template
/// chain. `collect_anchor_mappings` snapshots every anchor body *before* any merge
/// resolution runs, and the collector reads that snapshot, so a `<<` inside the body
/// is handed to the same whole-node ownership test and skipped. Measured against
/// PyYAML: `use` lost the `x: 1` it inherits through `mid`, and a three-level chain
/// lost two keys. The text is stable either way, so the round-trip tier is blind to
/// this - only the object view shows it.
#[test]
fn an_anchor_that_itself_merges_contributes_the_inherited_keys() {
    let src = "base: &b {x: 1}\nmid: &m {<<: *b, y: 2}\nuse:\n  <<: *m\n  z: 3\n";
    let root = parse(src, YamlSchema::Core).unwrap();
    let use_pairs = get_mapping(
        get_mapping(&root)
            .get(&make_scalar("use"))
            .expect("`use` is in the document"),
    );
    for (key, value) in [("x", "1"), ("y", "2"), ("z", "3")] {
        let found = use_pairs
            .get(&make_scalar(key))
            .unwrap_or_else(|| panic!("{src:?} inherits `{key}` through the chain: {use_pairs:?}"));
        assert_eq!(get_scalar_value(found), value, "{key} came from the chain");
    }
    assert!(
        !use_pairs.keys().any(is_merge_key),
        "no stray merge key left behind: {use_pairs:?}"
    );
    let one = crate::serializer::to_yaml(&root);
    let again = crate::serializer::to_yaml(&parse(&one, YamlSchema::Core).unwrap());
    assert_eq!(again, one, "{one:?} must be a fixed point: {again:?}");
}

/// Three levels deep, which is where the staleness compounds: each body's snapshot
/// is one resolution behind, so `c` lost `p` and the document's own merge lost both
/// `p` and `q`. PyYAML resolves the whole chain (`p`, `q`, `r` at the top level).
#[test]
fn a_three_level_anchor_chain_resolves_to_its_deepest_keys() {
    let src = "a: &A {p: 1}\nb: &B {<<: *A, q: 2}\nc: &C {<<: *B, r: 3}\n<<: *C\n";
    let root = parse(src, YamlSchema::Core).unwrap();
    let top = get_mapping(&root);
    for key in ["p", "q", "r"] {
        assert!(
            top.contains_key(&make_scalar(key)),
            "{src:?} must carry {key} at the top level: {top:?}"
        );
    }
    assert!(
        !top.keys().any(is_merge_key),
        "the merge entry is consumed, not left literal: {top:?}"
    );
    let c = get_mapping(top.get(&make_scalar("c")).unwrap());
    assert!(
        c.contains_key(&make_scalar("p")),
        "`c` inherits `p` through two levels: {c:?}"
    );
    let one = crate::serializer::to_yaml(&root);
    let again = crate::serializer::to_yaml(&parse(&one, YamlSchema::Core).unwrap());
    assert_eq!(again, one, "{one:?} must be a fixed point: {again:?}");
}

#[test]
fn test_multiple_merge() {
    let yaml = "base1: &b1\n  a: 1\nbase2: &b2\n  b: 2\ncurrent:\n  <<: [*b1, *b2]\n  c: 3";
    let mut root = parse(yaml, YamlSchema::Core).unwrap();
    resolve_merge_keys(&mut root);

    let pairs = get_mapping(&root);
    let current = pairs.get(&make_scalar("current")).unwrap();
    let current_pairs = get_mapping(current);

    assert_eq!(
        get_scalar_value(current_pairs.get(&make_scalar("a")).unwrap()),
        "1"
    );
    assert_eq!(
        get_scalar_value(current_pairs.get(&make_scalar("b")).unwrap()),
        "2"
    );
    assert_eq!(
        get_scalar_value(current_pairs.get(&make_scalar("c")).unwrap()),
        "3"
    );
}

#[test]
fn test_merge_override_order() {
    let yaml = "base: &base\n  x: 1\n  y: 2\nderived:\n  <<: *base\n  y: 99";
    let mut root = parse(yaml, YamlSchema::Core).unwrap();
    resolve_merge_keys(&mut root);

    let pairs = get_mapping(&root);
    let derived = pairs.get(&make_scalar("derived")).unwrap();
    let derived_pairs = get_mapping(derived);

    // Local key overrides merged key
    assert_eq!(
        get_scalar_value(derived_pairs.get(&make_scalar("x")).unwrap()),
        "1"
    );
    assert_eq!(
        get_scalar_value(derived_pairs.get(&make_scalar("y")).unwrap()),
        "99"
    );

    // Verify order: merged keys first, then overrides
    let keys: Vec<&CustomNode> = derived_pairs.keys().collect();
    assert_eq!(get_scalar_value(keys[0]), "x");
    assert_eq!(get_scalar_value(keys[1]), "y");
}

// Regression: issue #166. A self-referential merge (`<<: *a` inside anchor
// `&a`) used to expand forever and blow the native stack (exit 0xC00000FD),
// taking the whole interpreter process down with it. The path-scoped anchor
// guard must terminate instead. An acyclic AST cannot carry PyYAML's cyclic
// dict, so the expansion bottoms out at an empty mapping -- the assertion is
// "it terminates and resolves the known prefix", not an exact structural tie.
#[test]
fn test_self_referential_merge_terminates() {
    let yaml = "a: &a\n  b:\n    <<: *a\n";
    let mut root = parse(yaml, YamlSchema::Core).unwrap();
    resolve_merge_keys(&mut root);

    let outer = get_mapping(&root).get(&make_scalar("a")).unwrap();
    let b = get_mapping(outer).get(&make_scalar("b")).unwrap();
    let b_pairs = get_mapping(b);
    // `<<` is gone (it resolved to the cycle guard), the known key `b` is
    // expanded once, and its nested `b` terminates at an empty mapping.
    assert!(
        !b_pairs.contains_key(&make_scalar("<<")),
        "stray merge key survived"
    );
    let inner = b_pairs.get(&make_scalar("b")).unwrap();
    assert!(
        get_mapping(inner).is_empty(),
        "cycle should bottom out empty"
    );
}

#[test]
fn test_self_referential_merge_with_siblings_terminates() {
    let yaml = "a: &a\n  b: 1\n  c:\n    <<: *a\n";
    let mut root = parse(yaml, YamlSchema::Core).unwrap();
    resolve_merge_keys(&mut root);

    let a = get_mapping(&root).get(&make_scalar("a")).unwrap();
    let a_pairs = get_mapping(a);
    assert_eq!(
        get_scalar_value(a_pairs.get(&make_scalar("b")).unwrap()),
        "1"
    );
    let c = get_mapping(a_pairs.get(&make_scalar("c")).unwrap());
    // c merged a's non-conflicting keys (b) but its own `c` cycle is guarded.
    assert_eq!(get_scalar_value(c.get(&make_scalar("b")).unwrap()), "1");
    assert!(
        !c.contains_key(&make_scalar("<<")),
        "stray merge key survived"
    );
}

// The direct spelling, `<<: *a` inside `&a` itself. Unlike the two shapes above, its
// expansion is empty by construction - every pair it could bring is one the mapping
// already owns - so there is nothing to resolve and nothing to lose by keeping the
// pair. Consuming it made the round drift instead: the orphan repair inlines the same
// definition with the key still unresolved, so `<<: *a` was in one emission and gone
// from the next (libFuzzer `yaml_roundtrip` crash-b8fa5a3a). Both spellings, and both
// source kinds, stay as written.
#[test]
fn a_merge_naming_its_own_mapping_keeps_its_pair() {
    for yaml in ["a: &a\n  <<: *a\n  x: 1\n", "a: &a {<<: [*a], x: 1}\n"] {
        let mut root = parse(yaml, YamlSchema::Core).unwrap();
        resolve_merge_keys(&mut root);
        let a = get_mapping(get_mapping(&root).get(&make_scalar("a")).unwrap());
        assert!(
            a.keys().any(is_merge_key),
            "the self-naming merge was consumed: {yaml:?}"
        );
        assert_eq!(get_scalar_value(a.get(&make_scalar("x")).unwrap()), "1");
        let one = crate::serializer::to_yaml(&root);
        let again =
            crate::serializer::to_yaml(&crate::parser::parse(&one, YamlSchema::Core).unwrap());
        assert_eq!(
            again, one,
            "{yaml:?} is not a fixed point: {one:?} -> {again:?}"
        );
    }
}

#[test]
fn test_nested_merge_in_anchor_terminates() {
    let yaml = "a: &a\n  x: 1\n  sub:\n    <<: *a\nb:\n  <<: *a\n";
    let mut root = parse(yaml, YamlSchema::Core).unwrap();
    resolve_merge_keys(&mut root);

    let pairs = get_mapping(&root);
    for key in ["a", "b"] {
        let m = get_mapping(pairs.get(&make_scalar(key)).unwrap());
        assert_eq!(get_scalar_value(m.get(&make_scalar("x")).unwrap()), "1");
        assert!(
            !m.contains_key(&make_scalar("<<")),
            "stray merge key in {key}"
        );
    }
}

// Regression: a merge key whose source is not a mapping (null alias, scalar,
// or a block sequence) used to survive as a literal `<<` key in the output.
#[test]
fn test_null_merge_source_leaves_no_residual() {
    let yaml = "a: &a\nb:\n  <<: *a\n  c: 1\n";
    let mut root = parse(yaml, YamlSchema::Core).unwrap();
    resolve_merge_keys(&mut root);

    let b = get_mapping(get_mapping(&root).get(&make_scalar("b")).unwrap());
    assert!(
        !b.contains_key(&make_scalar("<<")),
        "stray merge key survived"
    );
    assert_eq!(get_scalar_value(b.get(&make_scalar("c")).unwrap()), "1");
}

#[test]
fn test_inline_map_merge_value() {
    let yaml = "b:\n  <<: {x: 1}\n  y: 2\n";
    let mut root = parse(yaml, YamlSchema::Core).unwrap();
    resolve_merge_keys(&mut root);

    let b = get_mapping(get_mapping(&root).get(&make_scalar("b")).unwrap());
    assert!(
        !b.contains_key(&make_scalar("<<")),
        "stray merge key survived"
    );
    assert_eq!(get_scalar_value(b.get(&make_scalar("x")).unwrap()), "1");
    assert_eq!(get_scalar_value(b.get(&make_scalar("y")).unwrap()), "2");
}

#[test]
fn test_merge_sequence_of_nonalias_still_merges_inline_map() {
    let yaml = "a: &a\n  x: 1\nb:\n  <<: [*a, {y: 2}]\n  z: 3\n";
    let mut root = parse(yaml, YamlSchema::Core).unwrap();
    resolve_merge_keys(&mut root);

    let b = get_mapping(get_mapping(&root).get(&make_scalar("b")).unwrap());
    assert!(
        !b.contains_key(&make_scalar("<<")),
        "stray merge key survived"
    );
    for key in ["x", "y", "z"] {
        assert!(b.contains_key(&make_scalar(key)), "merge lost key {key}");
    }
}

/// libFuzzer `parse_yaml` stack-overflow (58 bytes): nested self-anchors
/// (`bas: &b` whose body re-`use`s `&b` / `<<: *b`) fed the tail recursion
/// with the path guard already popped, so each walk re-expanded a fresh
/// clone and the descent never bottomed out — ASAN reported a stack-overflow
/// on `resolve_mapping_merges -> resolve_merges_recursive` frames. The tail
/// walk now skips merged-in clones and a depth budget bounds any residual
/// runaway, so this hostile input must resolve (or degrade) without panicking
/// or overflowing the native stack.
#[test]
fn nested_self_anchor_merge_terminates() {
    let yaml = "bas: &b\n l)bas: &b\n l)##d:\n  <<: *b\n #y:##d:\n  <<: *b\n #y:";
    let mut root = parse(yaml, YamlSchema::Core).unwrap();
    resolve_merge_keys(&mut root);
    // Re-parse the resolved tree: serialization output must survive, proving
    // the guard produced a well-formed (if degraded) AST rather than a crash.
    let out = crate::serializer::to_yaml(&root);
    let _ = parse(&out, YamlSchema::Core);
}

/// A note's slot must not decide whether a chained merge key is consumed.
///
/// Two shipped rules used to disagree for a merge source whose only pair is itself a `<<`:
/// `collect_inline_pairs` contributed every pair of an inline source, merge keys included,
/// which consumed the outer entry and yielded one level; the "an alias-free `<<` that yields
/// nothing is an ordinary key" rule keeps both levels. The (lj) ruling chose the second: an
/// empty merge source is an ordinary key, so both spellings keep both levels. Both spellings
/// settle in a single round, so the settlement oracle - and therefore the fuzz tier - cannot
/// see the difference; only the two texts compared here can.
#[test]
fn test_note_slot_no_longer_changes_merge_consumption() {
    let inline = parse("<<: #a\n  <<: \":!\"\n", YamlSchema::Core).unwrap();
    let standalone = parse("# a\n<<:\n  <<: \":!\"\n", YamlSchema::Core).unwrap();
    let inline = crate::serializer::to_yaml(&inline);
    let standalone = crate::serializer::to_yaml(&standalone);
    for output in [&inline, &standalone] {
        assert!(
            output.contains("<<:\n  <<: \":!\"\n") || output.contains("<<:  # a\n  <<: \":!\"\n"),
            "both spellings keep both merge levels: {output}",
        );
        assert_eq!(
            output.matches("<<:").count(),
            2,
            "an empty merge source is an ordinary key: {output}",
        );
    }
}
