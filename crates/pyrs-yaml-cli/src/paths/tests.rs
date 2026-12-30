use super::*;
use pyrs_yaml_core::parser::{parse, yaml::Schema};

fn doc() -> CustomNode {
    parse(
        "servers:\n  - host: a\n    port: 1\n  - host: b\nempty: {}\n",
        Schema::Core,
    )
    .unwrap()
}

#[test]
fn a_slice_bracket_is_refused_not_read_as_a_key() {
    // The fall-through this replaces made `[0:2]` a key named "0:2", so a
    // selector miss and an unsupported construct answered the same way.
    for slice in [".list[0:2]", ".list[1:]", ".list[:2]", ".list[-1:]"] {
        let err = parse_path(slice)
            .err()
            .unwrap_or_else(|| panic!("{slice} parsed"));
        assert!(err.contains("slice"), "{slice}: {err}");
    }
    // A colon inside a quoted bracket is still a key: that is how `a."x:y"`
    // and `["x:y"]` spell a name that contains one.
    assert_eq!(
        parse_path(".a[\"k:v\"]").unwrap().segments(),
        &[Seg::Key("a".into()), Seg::Key("k:v".into())]
    );
}

#[test]
fn dot_and_bracket_paths() {
    let d = doc();
    assert_eq!(
        parse_path("$.servers[1].host")
            .unwrap()
            .select(&d)
            .unwrap()
            .map(node_text),
        Some("b".to_string())
    );
    assert_eq!(
        parse_path(".servers[-2].port")
            .unwrap()
            .select(&d)
            .unwrap()
            .map(node_text),
        Some("1".to_string())
    );
    assert_eq!(
        parse_path("$['servers'][0]['host']")
            .unwrap()
            .select(&d)
            .unwrap()
            .map(node_text),
        Some("a".to_string())
    );
}

#[test]
fn root_and_misses() {
    let d = doc();
    assert!(parse_path("$").unwrap().select(&d).unwrap().is_some());
    assert!(parse_path("$.nope").unwrap().select(&d).is_err());
    assert!(parse_path("$.empty.x").unwrap().select(&d).is_err());
}

#[test]
fn bare_path_without_leading_dot() {
    let d = doc();
    assert_eq!(
        parse_path("servers[0].host")
            .unwrap()
            .select(&d)
            .unwrap()
            .map(node_text),
        Some("a".to_string())
    );
}

#[test]
fn single_dot_is_the_root() {
    // The dot-strip helper must not break jq's `.` idiom.
    let d = doc();
    assert!(matches!(
        parse_path(".").unwrap().select(&d).unwrap(),
        Some(CustomNode::Mapping { .. })
    ));
    assert_eq!(parse_path(".").unwrap().segments_len(), 0);
}

#[test]
fn wildcard_expands_to_all_children() {
    let d = doc();
    let hosts = parse_path(".servers[*].host")
        .unwrap()
        .select_all(&d)
        .iter()
        .map(|n| node_text(n))
        .collect::<Vec<_>>();
    assert_eq!(hosts, vec!["a", "b"]);
    assert_eq!(
        parse_path(".a.*").unwrap().select_all(&d).len(),
        0,
        "missing key yields an empty stream"
    );
}

fn node_text(n: &CustomNode) -> String {
    match n {
        CustomNode::Scalar { value, .. } => value.to_string(),
        _ => "<node>".to_string(),
    }
}
