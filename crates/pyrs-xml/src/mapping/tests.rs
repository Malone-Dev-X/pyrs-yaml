use super::{XmlOptions, from_xml, from_xml_with_options};
use crate::error::XmlError;
use alloc::vec::Vec;
use pyrs_ast::ast::{CustomNode, ScalarStyle};

fn root(node: &CustomNode) -> &CustomNode {
    match node {
        CustomNode::Mapping { pairs, .. } => pairs.values().next().expect("one root"),
        _ => panic!("document is a mapping"),
    }
}

fn scalar_text(node: &CustomNode) -> &str {
    match node {
        CustomNode::Scalar { value, .. } => value,
        _ => panic!("expected scalar, got {node:?}"),
    }
}

#[test]
fn a_text_only_element_is_a_plain_scalar() {
    let doc = from_xml("<name>Ada</name>").unwrap();
    assert!(matches!(
        root(&doc),
        CustomNode::Scalar {
            style: ScalarStyle::Plain,
            ..
        }
    ));
    assert_eq!(scalar_text(root(&doc)), "Ada");
}

#[test]
fn typed_looking_text_stays_a_string() {
    for text in ["007", "true", "null", "+7", "yes", "~", "1e3"] {
        let doc = from_xml(&alloc::format!("<n>{text}</n>")).unwrap();
        assert!(
            matches!(
                root(&doc),
                CustomNode::Scalar {
                    style: ScalarStyle::DoubleQuoted,
                    ..
                }
            ),
            "{text} was emitted plain"
        );
    }
    assert_eq!(scalar_text(root(&from_xml("<n>007</n>").unwrap())), "007");
}

#[test]
fn empty_elements_are_null_and_attrs_are_reserved_keys() {
    let doc = from_xml("<a id='7'/>").unwrap();
    let CustomNode::Mapping { pairs, .. } = root(&doc) else {
        panic!("expected mapping")
    };
    assert_eq!(pairs.len(), 1);
    let key = pairs.keys().next().unwrap();
    assert_eq!(scalar_text(key), "+@id");
    assert_eq!(scalar_text(pairs.values().next().unwrap()), "7");
    assert!(
        matches!(from_xml("<a/>").unwrap(), CustomNode::Mapping { ref pairs, .. } if matches!(pairs.values().next(), Some(CustomNode::Null { .. })))
    );
}

#[test]
fn attrs_plus_text_uses_content_reserved_key() {
    let doc = from_xml("<a id='7'>hi</a>").unwrap();
    let CustomNode::Mapping { pairs, .. } = root(&doc) else {
        panic!("expected mapping")
    };
    let content = pairs
        .iter()
        .find(|(k, _)| scalar_text(k) == "+content")
        .map(|(_, v)| v)
        .expect("+content present");
    assert_eq!(scalar_text(content), "hi");
}

#[test]
fn repeated_siblings_become_one_sequence_key() {
    let doc = from_xml("<r><item>a</item><item>b</item></r>").unwrap();
    let CustomNode::Mapping { pairs, .. } = root(&doc) else {
        panic!("expected mapping")
    };
    assert_eq!(pairs.len(), 1);
    assert_eq!(scalar_text(pairs.keys().next().unwrap()), "item");
    assert!(
        matches!(pairs.values().next(), Some(CustomNode::Sequence { items, .. }) if items.len() == 2)
    );
}

#[test]
fn pretty_print_whitespace_does_not_force_mixed_content() {
    let doc = from_xml("<r>\n  <a>1</a>\n  <b>2</b>\n</r>").unwrap();
    let CustomNode::Mapping { pairs, .. } = root(&doc) else {
        panic!("expected mapping")
    };
    assert!(!pairs.keys().any(|k| scalar_text(k) == "+content"));
    assert_eq!(pairs.len(), 2);
}

#[test]
fn significant_whitespace_without_element_children_is_kept() {
    let doc = from_xml("<a> </a>").unwrap();
    assert_eq!(scalar_text(root(&doc)), " ");
    assert!(matches!(
        root(&doc),
        CustomNode::Scalar {
            style: ScalarStyle::DoubleQuoted,
            ..
        }
    ));
}

#[test]
fn comments_and_pis_share_one_occurrence_counter() {
    let doc = from_xml("<r><!--c--><?p d?></r>").unwrap();
    let CustomNode::Mapping { pairs, .. } = root(&doc) else {
        panic!("expected mapping")
    };
    let content = pairs
        .iter()
        .find(|(k, _)| scalar_text(k) == "+content")
        .map(|(_, v)| v)
        .unwrap();
    let CustomNode::Sequence { items, .. } = content else {
        panic!("expected sequence")
    };
    let keys = items
        .iter()
        .map(|item| match item {
            CustomNode::Mapping { pairs, .. } => scalar_text(pairs.keys().next().unwrap()),
            _ => "?",
        })
        .collect::<Vec<_>>();
    assert_eq!(keys, ["+c_0", "+p_1"]);
}

#[test]
fn dropping_comments_renumbers_the_pi() {
    let options = XmlOptions {
        comments: false,
        ..XmlOptions::default()
    };
    let doc = from_xml_with_options("<r><!--c--><?p d?></r>", &options).unwrap();
    let CustomNode::Mapping { pairs, .. } = root(&doc) else {
        panic!("expected mapping")
    };
    let content = pairs
        .iter()
        .find(|(k, _)| scalar_text(k) == "+content")
        .map(|(_, v)| v)
        .unwrap();
    let CustomNode::Sequence { items, .. } = content else {
        panic!("expected sequence")
    };
    let key = match &items[0] {
        CustomNode::Mapping { pairs, .. } => scalar_text(pairs.keys().next().unwrap()),
        _ => "?",
    };
    assert_eq!(key, "+p_0");
}

#[test]
fn the_golden_example_has_seven_content_parts() {
    let doc = from_xml(
        "<root id=\"7\"><name>Ada</name><item>a</item><item>b</item><!--note--><?pi go?><p>Hello <b>x</b>!</p><empty/></root>",
    )
    .unwrap();
    let CustomNode::Mapping { pairs, .. } = root(&doc) else {
        panic!("expected mapping")
    };
    let content = pairs
        .iter()
        .find(|(k, _)| scalar_text(k) == "+content")
        .map(|(_, v)| v)
        .unwrap();
    assert!(matches!(content, CustomNode::Sequence { items, .. } if items.len() == 7));
}

#[test]
fn options_are_validated_before_input() {
    let bad = XmlOptions {
        max_depth: 0,
        ..XmlOptions::default()
    };
    assert!(matches!(
        from_xml_with_options("<a/>", &bad),
        Err(XmlError::InvalidOptions {
            field: "max_depth",
            ..
        })
    ));
    let bad = XmlOptions {
        max_nodes: 0,
        ..XmlOptions::default()
    };
    assert_eq!(
        from_xml_with_options("<a/>", &bad).unwrap_err().code(),
        "E-XML-014"
    );
}

#[test]
fn every_input_family_maps_to_its_code() {
    let cases: [(&str, &str); 13] = [
        ("<!DOCTYPE r [<!ENTITY x 'y'>]><r/>", "E-XML-001"),
        ("<!ENTITY x 'y'>", "E-XML-002"),
        ("<r>&x;</r>", "E-XML-003"),
        ("<r", "E-XML-004"),
        ("<r></s>", "E-XML-005"),
        ("<a/><b/>", "E-XML-006"),
        ("<!--x--><a/>", "E-XML-007"),
        ("<?xml version='1.1'?><a/>", "E-XML-008"),
        ("<a x='1' x='2'/>", "E-XML-009"),
        ("<a>&#0;</a>", "E-XML-010"),
        ("<p:a/>", "E-XML-013"),
        ("<a><b/></a>", "E-XML-011"),
        ("<a><x/><x/><x/></a>", "E-XML-012"),
    ];
    for (input, code) in cases {
        let actual = match code {
            "E-XML-011" => from_xml_with_options(
                input,
                &XmlOptions {
                    max_depth: 1,
                    ..XmlOptions::default()
                },
            )
            .unwrap_err()
            .code(),
            "E-XML-012" => from_xml_with_options(
                input,
                &XmlOptions {
                    max_nodes: 3,
                    ..XmlOptions::default()
                },
            )
            .unwrap_err()
            .code(),
            _ => from_xml(input).unwrap_err().code(),
        };
        assert_eq!(actual, code, "input {input:?}");
    }
}
