use super::*;

fn nodes(src: &str) -> Vec<CustomNode> {
    let doc = parser::parse(src, Schema::Core).unwrap();
    let CustomNode::Mapping { pairs, .. } = &doc else {
        panic!("fixture root must be a mapping")
    };
    let CustomNode::Sequence { items, .. } = pairs.values().next().expect("seq value") else {
        panic!("fixture s must be a sequence")
    };
    items.clone()
}

fn refs(v: &[CustomNode]) -> Vec<&CustomNode> {
    v.iter().collect()
}

fn texts(stream: &[&CustomNode]) -> Vec<String> {
    stream.iter().map(|n| node_text(n)).collect()
}

const FIXTURE: &str = "s:\n  - {name: b, port: 900}\n  - {name: a, port: 1500}\n  - {name: c}\n  - {name: a, port: 1500}\n";

#[test]
fn predicate_ops_and_longest_match() {
    let p = parse_predicate("port >= 1000").unwrap();
    assert_eq!(p.op, Op::Ge);
    let doc = parser::parse("port: 1500", Schema::Core).unwrap();
    let CustomNode::Mapping { pairs, .. } = &doc else {
        unreachable!()
    };
    assert!(compare(pairs.values().next().unwrap(), p.op, &p.lit));
    assert!(parse_predicate("port >").is_err());
    assert!(parse_predicate("port => 1").is_err());
}

#[test]
fn select_filters_by_typed_comparison() {
    let items = nodes(FIXTURE);
    let v = Verbs {
        select: Some("port > 1000".into()),
        ..Default::default()
    };
    let out = v.apply(refs(&items), "$").unwrap();
    assert_eq!(out.len(), 2, "both a/1500 items pass; missing port = false");
}

#[test]
fn equality_works_across_kinds_ordering_does_not() {
    let items = nodes("s:\n  - {v: 1}\n  - {v: text}\n  - {v: true}\n");
    let v = Verbs {
        select: Some("v == 1".into()),
        ..Default::default()
    };
    assert_eq!(v.apply(refs(&items), "$").unwrap().len(), 1);
    let v = Verbs {
        select: Some("v > 1".into()),
        ..Default::default()
    };
    assert!(
        v.apply(refs(&items), "$").is_err(),
        "all kinds false -> empty"
    );
}

#[test]
fn sort_by_places_missing_last_and_desc_reverses() {
    let items = nodes(FIXTURE);
    let v = Verbs {
        sort_by: Some(".port".into()),
        ..Default::default()
    };
    let out = texts(&v.apply(refs(&items), "$").unwrap());
    assert!(out[0].contains("900"), "{out:?}");
    assert!(out.last().unwrap().contains("name: c"), "{out:?}");
    let v = Verbs {
        sort_by: Some(".port".into()),
        desc: true,
        ..Default::default()
    };
    let out = texts(&v.apply(refs(&items), "$").unwrap());
    assert!(
        out[0].contains("name: c") || out[0].contains("1500"),
        "{out:?}"
    );
}

#[test]
fn unique_dedups_after_sort() {
    let items = nodes(FIXTURE);
    let v = Verbs {
        sort_by: Some(".name".into()),
        unique: true,
        ..Default::default()
    };
    assert_eq!(v.apply(refs(&items), "$").unwrap().len(), 3);
}

#[test]
fn slice_first_last() {
    let items = nodes(FIXTURE);
    let v = Verbs {
        skip: Some(1),
        take: Some(2),
        ..Default::default()
    };
    assert_eq!(v.apply(refs(&items), "$").unwrap().len(), 2);
    let v = Verbs {
        first: true,
        ..Default::default()
    };
    assert!(node_text(v.apply(refs(&items), "$").unwrap()[0]).contains("name: b"));
    let v = Verbs {
        last: true,
        ..Default::default()
    };
    assert!(node_text(v.apply(refs(&items), "$").unwrap()[0]).contains("a, port: 1500"));
}

#[test]
fn join_requires_scalars() {
    let items = nodes("s:\n  - one\n  - two\n");
    let v = Verbs {
        join: Some(",".into()),
        ..Default::default()
    };
    assert_eq!(
        v.render_join(&refs(&items)).unwrap(),
        Some("one,two".into())
    );
    let items = nodes(FIXTURE);
    assert!(v.render_join(&refs(&items)).is_err());
}

#[test]
fn root_dot_predicate_on_scalar_stream() {
    let items = nodes("s:\n  - 1\n  - 5\n  - 9\n");
    let v = Verbs {
        select: Some(". > 4".into()),
        sort_by: Some(".".into()),
        ..Default::default()
    };
    let out = v.apply(refs(&items), "$").unwrap();
    assert_eq!(texts(&out), vec!["5", "9"]);
}
