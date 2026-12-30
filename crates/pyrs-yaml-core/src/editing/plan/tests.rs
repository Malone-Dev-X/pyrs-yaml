use super::*;
use crate::parser::parse;
use crate::parser::yaml::Schema;
use crate::serializer::to_yaml;

fn segments(key: &str) -> Vec<Segment<'static>> {
    vec![Segment::Key(Cow::Owned(key.to_string()))]
}

/// A destination named `<<` is a data key, not the merge operator. Written plain, the pair an
/// edit lands there (`<<: *x`) is consumed by the next read and the moved entry is gone
/// (libFuzzer `edit_yaml` crash-32aeadbf). A key the document already holds is refused instead:
/// requoting it would hand the caller a different key than the `<<:` the document spells.
#[test]
fn a_destination_named_like_the_merge_operator_stays_a_data_key() {
    let source = "list:\n  - 1:\n  - &x 0\nuse: *x\n";
    let mut node = parse(source, Schema::Core).expect("the fixture parses");
    move_path(&mut node, &segments("use"), &segments("<<"), source, None)
        .expect("moving onto a key named << is representable");
    let emitted = to_yaml(&node);
    assert!(
        emitted.ends_with("\"<<\": *x\n"),
        "the destination is the quoted key: {emitted:?}"
    );
    let again = parse(&emitted, Schema::Core).expect("the emission parses");
    assert_eq!(to_yaml(&again), emitted, "not a fixed point: {emitted:?}");
    assert!(
        crate::editing::navigate(&again, &segments("<<")).is_ok(),
        "the key survives the re-read: {emitted:?}"
    );

    // The same destination with a `<<:` pair already in the document: that pair is a data key
    // while its value is a null, and writing a merge source into it would drop the key on the
    // next read, so the edit is refused and nothing moves.
    let source = "list:\n  - 1:\n  - &x 0\nuse: *x\n<<:\n";
    let mut node = parse(source, Schema::Core).expect("the fixture parses");
    let before = to_yaml(&node);
    let error = move_path(&mut node, &segments("use"), &segments("<<"), source, None)
        .expect_err("a merge source under `<<` is not a pair the reader keeps");
    assert_eq!(error, "cannot-edit-merge-key");
    assert_eq!(to_yaml(&node), before, "refusing changes nothing");
}

/// The shape `edit_yaml` found: the verb succeeded, and the text it wrote named an anchor that
/// was no longer defined. A `set` that produces an unreadable document is not a partial success,
/// so the refusal happens before the tree is touched and the document is left exactly as it was.
#[test]
fn renaming_an_anchor_an_alias_names_is_refused_and_changes_nothing() {
    let source = "base: &x 1\nuse: *x\n";
    let mut node = parse(source, Schema::Core).expect("the fixture parses");
    let error = set_anchor_path(&mut node, &segments("base"), "a0", source, None)
        .expect_err("a rename nothing refers to must still be refused");
    assert_eq!(error, "anchor-is-referenced");
    assert_eq!(to_yaml(&node), source, "a refusal must not touch the tree");
}

/// Removal breaks the same reference in the same way, so it asks the same question.
#[test]
fn removing_an_anchor_an_alias_names_is_refused() {
    let source = "base: &x 1\nuse: *x\n";
    let mut node = parse(source, Schema::Core).expect("the fixture parses");
    let error = remove_anchor_path(&mut node, &segments("base"), source, None)
        .expect_err("an anchored name the document points at cannot be taken away");
    assert_eq!(error, "anchor-is-referenced");
    assert_eq!(to_yaml(&node), source);
}

/// An alias is a reference whatever position it sits in: `? *x` reads the anchor as a key, and a
/// rename would orphan it just as surely as the value case. The spelling is the explicit-key
/// marker, which is what the engine's own alias-key tests use (`a: &x [1, 2]\n? *x\n: v`).
#[test]
fn an_alias_in_key_position_counts_as_a_reference() {
    let source = "a: &x [1, 2]\n? *x\n: v\n";
    let mut node = parse(source, Schema::Core).expect("the fixture parses");
    let error = set_anchor_path(&mut node, &segments("a"), "z", source, None)
        .expect_err("a key alias is still a reference");
    assert_eq!(error, "anchor-is-referenced");
}

/// The same rename, one step further: an anchor nothing points at is the caller's to change.
#[test]
fn renaming_an_anchor_nothing_refers_to_still_renames() {
    let source = "key: &old value\n";
    let mut node = parse(source, Schema::Core).expect("the fixture parses");
    set_anchor_path(&mut node, &segments("key"), "new", source, None)
        .expect("no alias names `old`, so the rename is the caller's to make");
    assert_eq!(to_yaml(&node), "key: &new value\n");
}

/// The class is not about one verb. `set_path` with `preserve_metadata: false` drops the replaced
/// node's metadata, and a name the document points at must not go that way quietly either.
#[test]
fn replacing_a_referenced_anchor_without_metadata_is_refused() {
    let source = "base: &x 1\nuse: *x\n";
    let mut node = parse(source, Schema::Core).expect("the fixture parses");
    let error = set_path(
        &mut node,
        &segments("base"),
        CustomNode::plain_scalar("2"),
        false,
        source,
        None,
        false,
    )
    .expect_err("the emitted `use: *x` would name an anchor that no longer exists");
    assert_eq!(error, "anchor-is-referenced");
    assert_eq!(to_yaml(&node), source);
}

/// The other side of the same call: with its metadata carried over, `with_metadata_from` keeps the
/// document's anchor name, the reference stays alive, and the edit is the caller's to make.
#[test]
fn replacing_a_referenced_anchor_with_metadata_keeps_the_name() {
    let source = "base: &x 1\nuse: *x\n";
    let mut node = parse(source, Schema::Core).expect("the fixture parses");
    set_path(
        &mut node,
        &segments("base"),
        CustomNode::plain_scalar("2"),
        true,
        source,
        None,
        false,
    )
    .expect("a replacement that keeps the metadata keeps the anchor with it");
    let emitted = to_yaml(&node);
    assert_eq!(emitted, "base: &x 2\nuse: *x\n");
    parse(&emitted, Schema::Core).expect("the emission still parses");
}

/// A rename changes the key's text, not the entry: the anchor and tag naming that entry stay.
///
/// The key node was synthesized from the new name, so the properties granit attaches to a
/// simple key were lost. Renaming `&x 0se` in `!base: &x 0se: *x` emitted `k7: *x`, whose
/// alias names no anchor at all, and the reader refused what the edit wrote (libFuzzer
/// `edit_yaml` crash-8b6110c5 and crash-b44f7f1c).
#[test]
fn renaming_a_key_keeps_the_anchor_and_tag_that_name_the_entry() {
    let source = "!base: &x 0se: *x\n";
    let mut node = parse(source, Schema::Core).expect("the fixture parses");
    rename_path(&mut node, &segments("0se"), "k7", source, None)
        .expect("renaming the key is the caller's to make");
    let emitted = to_yaml(&node);
    assert_eq!(emitted, "&x !base: k7: *x\n");
    parse(&emitted, Schema::Core).expect("the alias still names the anchor on the key");
}

/// The document holds two keys that spell `0set` and differ only by the tag or anchor the
/// reader keeps them apart by, so a delete that takes one still leaves a pair answering that
/// name (libFuzzer `edit_yaml` crash-46d35d71: `[Key("0set")] still reads
/// Some("-e))))))$) 1")`). `All` is the caller's answer: take every pair the path can reach.
#[test]
fn delete_all_takes_every_pair_the_addressed_path_can_answer_with() {
    let source = "0set: 1\n!base 0set: 2\n";
    let mut node = parse(source, Schema::Core).expect("the fixture parses");
    let units =
        delete_path_with_policy(&mut node, &segments("0set"), source, None, OnDuplicate::All)
            .expect("all is the caller's to ask for");
    assert_eq!(
        units.len(),
        2,
        "one change unit per pair that spells the key"
    );
    let emitted = to_yaml(&node);
    assert!(
        !emitted.contains("0set"),
        "no pair the path could answer with survives: {emitted:?}"
    );
    let again = parse(&emitted, Schema::Core).expect("the emission parses");
    assert!(
        crate::editing::navigate(&again, &segments("0set")).is_err(),
        "the deleted name answers nothing once re-read: {emitted:?}"
    );
}

/// The default is today's answer, kept visible: one pair goes, the sibling stays, and that is
/// precisely the ambiguity the caller now chooses instead of the engine guessing.
#[test]
fn delete_one_leaves_the_sibling_that_still_answers_the_path() {
    let source = "0set: 1\n!base 0set: 2\n";
    let mut node = parse(source, Schema::Core).expect("the fixture parses");
    delete_path_with_policy(&mut node, &segments("0set"), source, None, OnDuplicate::One)
        .expect("one is what a delete has always done");
    let emitted = to_yaml(&node);
    assert_eq!(
        emitted, "!base 0set: 2\n",
        "the tagged sibling is left in place"
    );
    let again = parse(&emitted, Schema::Core).expect("the emission parses");
    assert!(
        crate::editing::navigate(&again, &segments("0set")).is_ok(),
        "the deleted name still resolves after a re-read, which is the ambiguity the flag answers"
    );
}

/// A caller that will not guess gets a named refusal and an untouched tree - the same shape as
/// the projection refusal `to_dict` raises when two YAML keys collapse into one Python key.
#[test]
fn delete_error_refuses_a_key_the_document_holds_twice() {
    let source = "0set: 1\n!base 0set: 2\n";
    let mut node = parse(source, Schema::Core).expect("the fixture parses");
    let before = to_yaml(&node);
    let error = delete_path_with_policy(
        &mut node,
        &segments("0set"),
        source,
        None,
        OnDuplicate::Error,
    )
    .expect_err("two pairs answer the path, so the target is ambiguous");
    assert_eq!(error, "duplicate-key-target");
    assert_eq!(to_yaml(&node), before, "refusing changes nothing");
}

/// The shape three `edit_yaml` findings reported (`crash-875d4542` and its two siblings), on the
/// smallest document that reaches it. Two pairs spell `0set` and a tag keeps them apart, so the
/// rename moves the pair the lookup's identity pass resolves and the sibling goes on answering
/// the name the rename left - through the spelling pass that same lookup falls back to. That is
/// the asymmetry `delete_one_leaves_the_sibling_that_still_answers_the_path` already pins for a
/// delete, so the tier's rename claim is a count, not an absence.
#[test]
fn rename_moves_one_pair_of_a_name_the_document_spells_twice() {
    let source = "0set: 1\n!base 0set: 2\n";
    let mut node = parse(source, Schema::Core).expect("the fixture parses");
    assert_eq!(duplicate_fold_count(&node, &segments("0set")), 2);
    rename_path(&mut node, &segments("0set"), "k0", source, None)
        .expect("renaming the pair the path resolves to is the caller's to make");
    let emitted = to_yaml(&node);
    assert_eq!(
        emitted, "k0: 1\n!base 0set: 2\n",
        "the sibling keeps its name and its place"
    );
    let again = parse(&emitted, Schema::Core).expect("the emission parses");
    assert_eq!(
        duplicate_fold_count(&again, &segments("0set")),
        1,
        "exactly one pair moved off the name the rename left"
    );
    assert!(
        crate::editing::navigate(&again, &segments("0set")).is_ok(),
        "and the pair that stayed is still reachable by that name"
    );
}

/// The same asymmetry seen from the other verb: `move_path` writes the destination and then
/// performs the one-pair removal, so a document spelling the source name twice keeps a sibling
/// that the source path still resolves to. Measured on the 26-byte `edit_yaml` probe, where
/// moving `$.k` into `$.b[0]` left `[Key("k")]` reading the tagged pair's value.
#[test]
fn move_takes_one_pair_off_a_name_the_document_spells_twice() {
    let source = "0set: 1\n!base 0set: 2\nlist: [9]\n";
    let mut node = parse(source, Schema::Core).expect("the fixture parses");
    assert_eq!(duplicate_fold_count(&node, &segments("0set")), 2);
    let dst = vec![
        Segment::Key(Cow::Owned("list".to_string())),
        Segment::Index(0),
    ];
    move_path(&mut node, &segments("0set"), &dst, source, None)
        .expect("moving the pair the path resolves to is the caller's to make");
    let emitted = to_yaml(&node);
    let again = parse(&emitted, Schema::Core).expect("the emission parses");
    assert_eq!(
        duplicate_fold_count(&again, &segments("0set")),
        1,
        "one pair left the source name: {emitted:?}"
    );
    let moved = crate::editing::navigate(&again, &dst).expect("the destination holds the item");
    assert!(
        matches!(moved, CustomNode::Scalar { value, .. } if value.as_ref() == "1"),
        "and it is the pair that was addressed, not the sibling: {emitted:?}"
    );
}

/// The hole `preserve_metadata` cannot cover: the anchor is not on the node being replaced, it is
/// one level *inside* it, so the copy has nothing to carry and the alias is orphaned anyway. Found
/// by `edit_yaml` (crash-fbd364b3) on `: abase: &x 1\nuse: *x`, written here as the plain shape of
/// the same tree: the path names a mapping with no anchor of its own.
#[test]
fn replacing_a_container_that_holds_a_referenced_anchor_is_refused() {
    let source = "a:\n  base: &x 1\nuse: *x\n";
    let mut node = parse(source, Schema::Core).expect("the fixture parses");
    let error = set_path(
        &mut node,
        &segments("a"),
        CustomNode::plain_scalar("2"),
        true,
        source,
        None,
        false,
    )
    .expect_err("`a: 2` would delete the only definition of the anchor `use: *x` names");
    assert_eq!(error, "anchor-is-referenced");
    assert_eq!(to_yaml(&node), source, "a refusal must not touch the tree");
}

/// The guard is about a reference, not about the presence of an anchor: nothing points at the
/// nested name here, so replacing the container is the caller's to make.
#[test]
fn replacing_a_container_whose_anchor_nothing_refers_to_is_allowed() {
    let source = "a:\n  base: &x 1\n";
    let mut node = parse(source, Schema::Core).expect("the fixture parses");
    set_path(
        &mut node,
        &segments("a"),
        CustomNode::plain_scalar("2"),
        true,
        source,
        None,
        false,
    )
    .expect("no alias names `x`, so the nested anchor is not a reference");
    assert_eq!(to_yaml(&node), "a: 2\n");
}

/// `move_path` is one `set_path` call over a cloned subtree, so the guard it inherits is the same.
#[test]
fn moving_onto_a_referenced_anchor_is_refused() {
    let source = "base: &x 1\nuse: *x\n";
    let mut node = parse(source, Schema::Core).expect("the fixture parses");
    let error = move_path(&mut node, &segments("use"), &segments("base"), source, None)
        .expect_err("the move would overwrite the anchor its own payload names");
    assert_eq!(error, "anchor-is-referenced");
    assert_eq!(to_yaml(&node), source);
}

/// The order half of the same invariant, found by `edit_yaml` crash-aaf32b09: the payload carries
/// an alias *use* whose definition stays behind, and the destination sits above it. Moving
/// `use: *x` up to `s:` emitted `s: *x` above the pair defining `&x`, text this library's own
/// reader refuses with `found unknown anchor`. The two guards above ask about a definition the
/// edit *drops*; this asks about a use the edit *lifts* past its definition.
#[test]
fn moving_an_alias_above_its_definition_is_refused() {
    let source = "s: 0\na: &x 1\nuse: *x\n";
    let mut node = parse(source, Schema::Core).expect("the fixture parses");
    let error = move_path(&mut node, &segments("use"), &segments("s"), source, None)
        .expect_err("the move would lift `*x` above the `&x` it names");
    assert_eq!(error, "anchor-is-referenced");
    assert_eq!(to_yaml(&node), source, "a refusal must not touch the tree");
}

/// The guard is about order, not about carrying an alias at all: a destination that still sits
/// below the definition is the caller's to make, and the emission still reads back.
#[test]
fn moving_an_alias_to_a_position_after_its_definition_is_allowed() {
    let source = "a: &x 1\nb: 0\nuse: *x\n";
    let mut node = parse(source, Schema::Core).expect("the fixture parses");
    move_path(&mut node, &segments("use"), &segments("b"), source, None)
        .expect("`b` is below `&x`, so the moved use still follows its definition");
    let emitted = to_yaml(&node);
    parse(&emitted, Schema::Core).expect("the emission still parses");
    assert_eq!(emitted, "a: &x 1\nb: *x\n");
}

/// A definition travelling inside the moved value needs nothing left behind: the use and its
/// anchor keep their order as a unit. Asked through `set_path` directly, so the delete half of
/// `move_path` (which over-refuses a self-contained anchored subtree) does not mask the branch.
#[test]
fn setting_a_value_that_carries_its_own_anchor_definition_is_allowed() {
    let source = "a: 0\n";
    let mut node = parse(source, Schema::Core).expect("the fixture parses");
    let carried = parse("def: &x 1\nuse: *x\n", Schema::Core).expect("the payload parses");
    set_path(
        &mut node,
        &segments("a"),
        carried,
        false,
        source,
        None,
        false,
    )
    .expect("the payload defines `&x` above its own `*x`, so nothing is orphaned");
    let emitted = to_yaml(&node);
    parse(&emitted, Schema::Core).expect("the emission still parses");
}

/// The third door: removing the node that *defines* a referenced anchor orphans the alias.
/// Measured on the same fixture, moving `$.base` away emitted `use: *x` alone - a document naming
/// an anchor nothing defines, refused by this library's own reader.
#[test]
fn deleting_the_definition_of_a_referenced_anchor_is_refused() {
    let source = "base: &x 1\nuse: *x\n";
    let mut node = parse(source, Schema::Core).expect("the fixture parses");
    let error = delete_path(&mut node, &segments("base"), source, None)
        .expect_err("the alias would outlive the anchor it names");
    assert_eq!(error, "anchor-is-referenced");
    assert_eq!(to_yaml(&node), source);
}

/// The guard is about the definition, not about every node that mentions the name: deleting the
/// alias leaves the anchor and the document intact.
#[test]
fn deleting_the_alias_itself_is_allowed() {
    let source = "base: &x 1\nuse: *x\n";
    let mut node = parse(source, Schema::Core).expect("the fixture parses");
    delete_path(&mut node, &segments("use"), source, None)
        .expect("nothing refers to the node being removed");
    let emitted = to_yaml(&node);
    assert_eq!(emitted, "base: &x 1\n");
    parse(&emitted, Schema::Core).expect("the emission still parses");
}

/// The fourth door, found by `edit_yaml` crashes 6a9b6538 and 718abefa: the anchor can be on the
/// *key* of the entry rather than on the value the path resolves to, and the key node leaves with
/// the pair. Measured before this arm existed on `&x k: 1\nuse: *x`: deleting `$.k` emitted
/// `use: *x` alone, and this library's own reader refused it with `found unknown anchor`.
#[test]
fn deleting_a_key_that_defines_a_referenced_anchor_is_refused() {
    let source = "&x k: 1\nuse: *x\n";
    let mut node = parse(source, Schema::Core).expect("the fixture parses");
    assert_eq!(
        match &node {
            CustomNode::Mapping { pairs, .. } =>
                pairs.get_index(0).and_then(|(key, _)| key.anchor()),
            _ => None,
        },
        Some("x"),
        "the fixture has to put the anchor on the key, which is the whole point"
    );
    let error = delete_path(&mut node, &segments("k"), source, None)
        .expect_err("the alias would outlive the anchor the key defines");
    assert_eq!(error, "anchor-is-referenced");
    assert_eq!(to_yaml(&node), source);
}

/// The other side of that door: with nothing naming the key's anchor, the entry goes.
#[test]
fn deleting_an_unreferenced_anchored_key_is_allowed() {
    let source = "&x k: 1\nother: 2\n";
    let mut node = parse(source, Schema::Core).expect("the fixture parses");
    delete_path(&mut node, &segments("k"), source, None)
        .expect("no alias names the anchor the key carries");
    let emitted = to_yaml(&node);
    assert_eq!(emitted, "other: 2\n");
    parse(&emitted, Schema::Core).expect("the emission still parses");
}

/// Aliases carry `NodeMeta` now, so the mutate closures would actually
/// stick on an alias — but the writer still emits only `*name`, so a
/// comment written through an edit would be silently dropped on
/// re-serialize. Every alias edit stays refused, root included (the
/// pre-change root behaviour was a silent no-op only because `meta_mut`
/// returned `None` for the variant).
#[test]
fn a_metadata_edit_through_an_alias_is_refused_wherever_it_reaches() {
    let comment = crate::ast::Comment {
        text: "note".into(),
        standalone: false,
    };

    // Root alias, reached with an empty path (programmatic AST shape —
    // a parsed root alias cannot name a defined anchor, so this is the
    // only way the root branch is reachable with an `Alias` node).
    let mut root = crate::ast::CustomNode::Alias {
        name: "x".into(),
        meta: crate::ast::NodeMeta::default(),
    };
    let error = set_comment_path(&mut root, &[], comment.clone(), "", None)
        .expect_err("a root alias cannot carry an emitted comment");
    assert_eq!(error, "cannot-edit-alias");

    // A non-root alias, reached through its mapping path — the guard the
    // ruling requires not to loosen now that `meta()` returns `Some`.
    let source = "a: &x 1\nb: *x\n";
    let mut node = parse(source, Schema::Core).expect("the fixture parses");
    let error = set_comment_path(&mut node, &segments("b"), comment, source, None)
        .expect_err("an alias value cannot carry an emitted comment");
    assert_eq!(error, "cannot-edit-alias");
    assert_eq!(to_yaml(&node), source, "the refused edit changed nothing");
}
