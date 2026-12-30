use super::*;
use crate::ast::CustomNode;
use alloc::string::String;
use alloc::vec::Vec;

fn mk_scalar(s: &str) -> CustomNode {
    CustomNode::plain_scalar(s)
}

#[test]
fn a_leaf_key_is_the_key_the_reader_resolves() {
    // Issue #336. `~`, `NULL` and the `Null` node are one key to a reader that folds null
    // spellings, and two scalars carrying different tags are two keys - text-only comparison got
    // both wrong, which is how a path editing `$.null` missed the `~:` entry and appended a line
    // this library then refused as a duplicate key.
    let null_node = CustomNode::Null {
        meta: Default::default(),
    };
    assert!(key_eq(&null_node, &mk_scalar("~")));
    assert!(key_eq(&null_node, &mk_scalar("NULL")));
    assert!(key_eq(&mk_scalar("null"), &mk_scalar("~")));
    assert!(!key_eq(&null_node, &mk_scalar("yes")));
    assert!(!key_eq(&mk_scalar("null"), &mk_scalar("other")));

    let mut tagged_a = mk_scalar("k");
    tagged_a.set_tag(crate::ast::Tag::primary("a"));
    let mut tagged_b = mk_scalar("k");
    tagged_b.set_tag(crate::ast::Tag::primary("b"));
    assert!(!key_eq(&tagged_a, &tagged_b), "a tag is part of the line");
    assert!(key_eq(&tagged_a, &tagged_a));
}

fn doc(text: &str) -> CustomNode {
    crate::parser::parse(text, crate::parser::yaml::Schema::Core).expect("the fixture parses")
}

fn value_at(node: &CustomNode, key: &str) -> String {
    let segs = [Segment::Key(alloc::borrow::Cow::Borrowed(key))];
    match navigate(node, &segs).expect("the path finds an entry") {
        CustomNode::Scalar { value, .. } => value.as_ref().to_string(),
        other => format!("{other:?}"),
    }
}

#[test]
fn a_quoted_key_that_names_a_null_is_still_reachable_by_that_name() {
    // The writer quotes a key exactly when its bare form would fold, so `safe_dump({"NULL": 1})`
    // is `'NULL': 1`. A lookup that asked only the reader's fold would answer Null for the
    // segment `NULL` and refuse the quoted entry - unreachable by any path, which is a behaviour
    // break every caller relied on (tests/test_property_editing.py caught it on CI).
    let d = doc("'NULL': 1");
    assert_eq!(value_at(&d, "NULL"), "1");
    let plain_text = doc("'a b': 3");
    assert_eq!(value_at(&plain_text, "a b"), "3");
}

#[test]
fn the_fold_answers_first_when_a_document_holds_both_spellings() {
    // `~: 1` beside `'null': 2` is two entries the reader keeps apart, and every folded spelling
    // - `null`, `NULL`, `~` - names the folded one. Pass one has to win, or the fold fix would
    // edit the wrong line; the cost is that the quoted twin is then unreachable by text, which
    // is what the fold says a path segment means.
    let d = doc("~: 1\n'null': 2");
    assert_eq!(value_at(&d, "null"), "1");
    assert_eq!(
        value_at(&d, "NULL"),
        "1",
        "a folded spelling never addresses the quoted twin"
    );
}

fn mk_map(pairs: Vec<(&str, &str)>) -> CustomNode {
    CustomNode::Mapping {
        pairs: pairs
            .into_iter()
            .map(|(k, v)| (mk_scalar(k), mk_scalar(v)))
            .collect(),
        flow_style: false,
        meta: Default::default(),
    }
}

fn mk_seq(items: Vec<&str>) -> CustomNode {
    CustomNode::Sequence {
        items: items.into_iter().map(mk_scalar).collect(),
        flow_style: false,
        meta: Default::default(),
    }
}

#[test]
fn test_key_eq_same_mapping() {
    let a = mk_map(vec![("x", "1")]);
    let b = mk_map(vec![("x", "1")]);
    assert!(key_eq(&a, &b));
}

#[test]
fn test_key_eq_different_mapping() {
    let a = mk_map(vec![("x", "1")]);
    let b = mk_map(vec![("y", "2")]);
    assert!(!key_eq(&a, &b));
}

#[test]
fn test_mapping_key_index_found() {
    let pairs = vec![
        (mk_scalar("a"), mk_scalar("1")),
        (mk_scalar("b"), mk_scalar("2")),
    ];
    let map: NodeMap<CustomNode, CustomNode> = pairs.into_iter().collect();
    assert_eq!(mapping_key_index(&map, &mk_scalar("a")), Some(0));
    assert_eq!(mapping_key_index(&map, &mk_scalar("b")), Some(1));
}

#[test]
fn test_mapping_key_index_not_found() {
    let pairs = vec![(mk_scalar("a"), mk_scalar("1"))];
    let map: NodeMap<CustomNode, CustomNode> = pairs.into_iter().collect();
    assert_eq!(mapping_key_index(&map, &mk_scalar("x")), None);
}

#[test]
fn test_navigate_missing_key() {
    let node = mk_map(vec![("a", "1")]);
    let segs = [Segment::Key(Cow::Borrowed("x"))];
    assert!(matches!(
        navigate(&node, &segs),
        Err(NavigateError::Missing(_))
    ));
}

#[test]
fn test_navigate_sequence_index() {
    let node = mk_seq(vec!["a", "b", "c"]);
    let segs = [Segment::Index(1)];
    let result = navigate(&node, &segs).unwrap();
    assert!(key_eq(result, &mk_scalar("b")));
}

#[test]
fn test_navigate_cannot_descend_scalar() {
    let node = mk_scalar("hello");
    let segs = [Segment::Key(Cow::Borrowed("x"))];
    assert!(matches!(
        navigate(&node, &segs),
        Err(NavigateError::CannotDescend(_))
    ));
}
