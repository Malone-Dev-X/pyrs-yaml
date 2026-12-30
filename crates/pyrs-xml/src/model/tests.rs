use super::build;
use crate::scanner::scan;

fn tree(text: &str) -> super::XmlNode {
    build(scan(text).unwrap(), 256, 1_000_000).unwrap()
}

#[test]
fn builds_a_single_root_with_children() {
    let node = tree("<root><a>1</a><a>2</a></root>");
    match node {
        super::XmlNode::Element { name, children, .. } => {
            assert_eq!(name, "root");
            assert_eq!(children.len(), 2);
        }
        other => panic!("expected element, got {other:?}"),
    }
}

#[test]
fn mismatched_and_unclosed_tags_are_refused() {
    let e = build(scan("<a></b>").unwrap(), 256, 100).unwrap_err();
    assert!(
        matches!(e, crate::error::XmlError::MismatchedEndTag { ref expected, ref found, .. } if expected == "a" && found == "b")
    );
    let e = build(scan("<a><b></a>").unwrap(), 256, 100).unwrap_err();
    assert_eq!(e.code(), "E-XML-005");
    let e = build(scan("<a>").unwrap(), 256, 100).unwrap_err();
    assert_eq!(e.code(), "E-XML-004");
}

#[test]
fn multiple_roots_and_document_nodes_are_refused() {
    assert_eq!(
        build(scan("<a/><b/>").unwrap(), 256, 100)
            .unwrap_err()
            .code(),
        "E-XML-006"
    );
    let comment = build(scan("<!--x--><a/>").unwrap(), 256, 100).unwrap_err();
    assert!(
        matches!(comment, crate::error::XmlError::UnsupportedDocumentNode { ref kind, .. } if kind == "comment")
    );
    assert_eq!(
        build(scan("<a/><b/>").unwrap(), 256, 100)
            .unwrap_err()
            .code(),
        "E-XML-006"
    );
}

#[test]
fn whitespace_outside_the_root_is_ignored() {
    assert!(build(scan("  \n<a/>  ").unwrap(), 256, 100).is_ok());
}

#[test]
fn depth_and_node_caps_are_enforced() {
    let deep = "<a><a><a/></a></a>";
    assert_eq!(
        build(scan(deep).unwrap(), 2, 100).unwrap_err().code(),
        "E-XML-011"
    );
    assert!(build(scan(deep).unwrap(), 3, 100).is_ok());
    let wide = "<a><x/><x/><x/></a>";
    assert_eq!(
        build(scan(wide).unwrap(), 10, 3).unwrap_err().code(),
        "E-XML-012"
    );
}

#[test]
fn prefix_scope_is_a_stack() {
    assert!(
        build(
            scan("<p:outer xmlns:p='u'><p:inner/></p:outer>").unwrap(),
            256,
            100
        )
        .is_ok()
    );
    assert_eq!(
        build(scan("<p:a/>").unwrap(), 256, 100).unwrap_err().code(),
        "E-XML-013"
    );
    assert_eq!(
        build(scan("<p:a xmlns:p='u'><q:b/></p:a>").unwrap(), 256, 100)
            .unwrap_err()
            .code(),
        "E-XML-013"
    );
}
