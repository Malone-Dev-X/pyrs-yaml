use super::*;
use crate::ast::Chomping;
use alloc::string::ToString;

#[test]
fn test_with_metadata_from_copies_anchor() {
    let target = CustomNode::plain_scalar("val");
    let src = CustomNode::Scalar {
        value: "".into(),
        style: ScalarStyle::Plain,
        chomping: Chomping::Clip,
        block_indent: None,
        meta: NodeMeta::with_anchor("myanchor"),
    };
    let result = with_metadata_from(&target, &src);
    match result {
        CustomNode::Scalar { value, meta, .. } => {
            assert_eq!(value.as_ref(), "val");
            assert_eq!(meta.anchor(), Some("myanchor"));
        }
        _ => panic!("expected Scalar"),
    }
}

#[test]
fn test_with_metadata_from_copies_tag() {
    let target = CustomNode::plain_scalar("val");
    let src = CustomNode::Scalar {
        value: "".into(),
        style: ScalarStyle::Plain,
        chomping: Chomping::Clip,
        block_indent: None,
        meta: NodeMeta::with_tag(crate::ast::Tag::local("custom")),
    };
    let result = with_metadata_from(&target, &src);
    match result {
        CustomNode::Scalar { meta, .. } => {
            assert_eq!(meta.tag(), Some(&crate::ast::Tag::local("custom")));
        }
        _ => panic!("expected Scalar"),
    }
}

#[test]
fn test_with_metadata_from_preserves_target_value() {
    let target = CustomNode::plain_scalar("newval");
    let src = CustomNode::plain_scalar("oldval");
    let result = with_metadata_from(&target, &src);
    match result {
        CustomNode::Scalar { value, .. } => {
            assert_eq!(value.as_ref(), "newval");
        }
        _ => panic!("expected Scalar"),
    }
}

#[test]
fn test_needs_quoting_empty() {
    assert!(needs_quoting(""));
}

#[test]
fn test_needs_quoting_whitespace() {
    assert!(needs_quoting("hello world"));
}

#[test]
fn test_needs_quoting_special_chars() {
    assert!(needs_quoting("a:b"));
    assert!(needs_quoting("{a}"));
}

#[test]
fn test_needs_quoting_plain() {
    assert!(!needs_quoting("hello"));
    assert!(!needs_quoting("42"));
}

/// A tag states the type of the value sitting there now, and the value is exactly what the edit
/// replaces. Taking the old node's tag unconditionally dropped the incoming one, so assigning bytes
/// through `YamlDocument.set` emitted `d: aGk=` - the base64 text of a `!!binary` value, written as
/// a plain string, re-read as a string.
#[test]
fn an_incoming_tag_survives_the_replacement() {
    let mut incoming = CustomNode::plain_scalar("aGk=");
    incoming.set_tag(crate::ast::Tag::primary("binary"));
    let replaced = CustomNode::plain_scalar("x");
    let result = with_metadata_from(&incoming, &replaced);
    assert_eq!(
        result.tag().map(|tag| tag.to_string()),
        Some("!!binary".to_string()),
        "the tag the caller assigned has to be the tag that is emitted"
    );
}

/// The other direction stays as it was: a document that spells its type out is not re-typed because
/// the caller handed over an untagged node. `port: !!int 8080` set to `9090` keeps `!!int`.
#[test]
fn a_replacement_carrying_no_tag_keeps_the_documents_spelling() {
    let mut replaced = CustomNode::plain_scalar("8080");
    replaced.set_tag(crate::ast::Tag::primary("int"));
    let incoming = CustomNode::plain_scalar("9090");
    let result = with_metadata_from(&incoming, &replaced);
    assert_eq!(
        result.tag().map(|tag| tag.to_string()),
        Some("!!int".to_string()),
        "an incoming value without a tag must not delete the author's"
    );
}

/// An anchor is a name the rest of the document already refers to. Dropping it would leave a
/// `*defaults` pointing at nothing, so the document's name wins over the incoming node's.
#[test]
fn the_anchor_the_document_aliases_names_is_kept() {
    let mut incoming = CustomNode::plain_scalar("v");
    incoming.set_anchor("fresh");
    let mut replaced = CustomNode::plain_scalar("old");
    replaced.set_anchor("defaults");
    let result = with_metadata_from(&incoming, &replaced);
    assert_eq!(result.anchor(), Some("defaults"));
}

/// A note is the line's, not the value's - the same direction as the anchor, for the same reason:
/// replacing a value says nothing about the comment beside it.
#[test]
fn a_note_stays_with_the_line() {
    let mut incoming = CustomNode::plain_scalar("v");
    incoming.set_comment(crate::ast::Comment {
        text: "incoming".into(),
        standalone: false,
    });
    let mut replaced = CustomNode::plain_scalar("old");
    replaced.set_comment(crate::ast::Comment {
        text: "the line's own note".into(),
        standalone: false,
    });
    let result = with_metadata_from(&incoming, &replaced);
    assert_eq!(
        result.comment().map(|c| c.text.to_string()).as_deref(),
        Some("the line's own note")
    );
}

/// Containers inherit the same way, or the rule would only cover half the assignments: a tagged
/// mapping written into an untagged slot has to arrive tagged.
#[test]
fn a_tagged_container_keeps_its_tag_through_the_inheritance() {
    let mut incoming = CustomNode::plain_mapping(Default::default());
    incoming.set_tag(crate::ast::Tag::local("settings"));
    let replaced = CustomNode::plain_mapping(Default::default());
    let result = with_metadata_from(&incoming, &replaced);
    assert_eq!(
        result.tag().map(|tag| tag.to_string()),
        Some("!settings".to_string())
    );
}
