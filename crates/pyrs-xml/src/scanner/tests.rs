use super::{TokenKind, is_name_char, is_name_start, scan};
use crate::error::XmlError;
use alloc::vec::Vec;

fn kinds(text: &str) -> Vec<TokenKind> {
    scan(text).unwrap().into_iter().map(|t| t.kind).collect()
}

#[test]
fn classifies_the_five_markup_forms() {
    let k = kinds("<a x='1'>t<!--c--><?p d?><![CDATA[z]]></a>");
    assert!(matches!(k[0], TokenKind::Start { ref name, self_closing: false, .. } if name == "a"));
    assert!(matches!(k[1], TokenKind::Text(ref t) if t == "t"));
    assert!(matches!(k[2], TokenKind::Comment(ref c) if c == "c"));
    assert!(
        matches!(k[3], TokenKind::ProcessingInstruction { ref target, ref data } if target == "p" && data == "d")
    );
    assert!(matches!(k[4], TokenKind::CData(ref c) if c == "z"));
    assert!(matches!(k[5], TokenKind::End { ref name } if name == "a"));
}

#[test]
fn doctype_and_entity_are_refused_at_the_bang_boundary() {
    let dtd = scan("<!DOCTYPE root [<!ENTITY x 'y'>]><root/>").unwrap_err();
    assert_eq!(dtd.code(), "E-XML-001");
    match dtd {
        XmlError::DtdDeclared { line, column } => assert_eq!((line, column), (1, 1)),
        other => panic!("expected DtdDeclared, got {other:?}"),
    }
    let entity = scan("<root>&x;</root>").unwrap_err();
    assert_eq!(entity.code(), "E-XML-003");
    let standalone = scan("<!ENTITY x 'y'>").unwrap_err();
    assert_eq!(standalone.code(), "E-XML-002");
}

#[test]
fn only_predefined_and_numeric_references_decode() {
    let k = kinds("<a>&amp;&lt;&gt;&quot;&apos;&#65;&#x42;</a>");
    assert!(matches!(k[1], TokenKind::Text(ref t) if t == "&<>\"'AB"));
    let bad = scan("<a>&foo;</a>").unwrap_err();
    assert!(matches!(bad, XmlError::UndeclaredEntity { ref name, .. } if name == "foo"));
}

#[test]
fn numeric_references_outside_xml_ranges_are_refused() {
    assert_eq!(scan("<a>&#xD800;</a>").unwrap_err().code(), "E-XML-010");
    assert_eq!(scan("<a>&#0;</a>").unwrap_err().code(), "E-XML-010");
}

#[test]
fn decoded_markup_is_never_rescanned() {
    let k = kinds("<a>&lt;b&gt;</a>");
    assert!(matches!(k[1], TokenKind::Text(ref t) if t == "<b>"));
    assert_eq!(k.len(), 3, "no Start token for b");
}

#[test]
fn name_productions_and_comments_are_checked() {
    assert!(is_name_start(':'));
    assert!(is_name_start('_'));
    assert!(!is_name_start('1'));
    assert!(is_name_char('-'));
    assert!(is_name_char('1'));
    assert_eq!(scan("<!-- a -- b -->").unwrap_err().code(), "E-XML-004");
    let styles = scan("<?xml-stylesheet?>").unwrap();
    assert!(matches!(
        styles[0].kind,
        TokenKind::ProcessingInstruction { .. }
    ));
    assert_eq!(scan("<?XML?>").unwrap_err().code(), "E-XML-004");
}

#[test]
fn only_1_0_utf8_declarations_are_accepted() {
    assert!(scan("<?xml version='1.0' encoding='UTF-8'?><a/>").is_ok());
    assert!(scan("<?xml version='1.1'?><a/>").is_err());
    assert!(scan("<?xml encoding='ISO-8859-1'?><a/>").is_err());
}

#[test]
fn duplicate_attributes_are_refused() {
    let e = scan("<a x='1' x='2'/>").unwrap_err();
    assert!(matches!(e, XmlError::DuplicateAttribute { ref name, .. } if name == "x"));
}

#[test]
fn a_bom_is_stripped_and_positions_are_tracked() {
    let tokens = scan("\u{feff}<a>\n<b/></a>").unwrap();
    let b = tokens
        .iter()
        .find(|t| matches!(&t.kind, TokenKind::Start { name, .. } if name == "b"))
        .unwrap();
    assert_eq!((b.line, b.column), (2, 1));
}
