use super::{to_csv_text, to_csv_text_with_options};
use crate::parser::{CsvOptions, Delimiter, LineTerminator};
use alloc::sync::Arc;
use alloc::vec::Vec;
use pyrs_ast::ast::{Chomping, CustomNode, NodeMap, NodeMeta, ScalarStyle};

/// A plain scalar.
fn plain(text: &str) -> CustomNode {
    CustomNode::Scalar {
        value: Arc::from(text),
        style: ScalarStyle::Plain,
        chomping: Chomping::Clip,
        block_indent: None,
        meta: NodeMeta::default(),
    }
}

/// A quoted scalar - a string by declaration.
fn quoted(text: &str) -> CustomNode {
    CustomNode::Scalar {
        value: Arc::from(text),
        style: ScalarStyle::DoubleQuoted,
        chomping: Chomping::Clip,
        block_indent: None,
        meta: NodeMeta::default(),
    }
}

/// A mapping from text to text.
fn mapping(entries: &[(&str, CustomNode)]) -> CustomNode {
    let mut pairs: NodeMap<CustomNode, CustomNode> = NodeMap::default();
    for (key, value) in entries {
        pairs.insert(plain(key), value.clone());
    }
    CustomNode::Mapping {
        pairs,
        flow_style: false,
        meta: NodeMeta::default(),
    }
}

/// A sequence of nodes.
fn sequence(items: Vec<CustomNode>) -> CustomNode {
    CustomNode::Sequence {
        items,
        flow_style: false,
        meta: NodeMeta::default(),
    }
}

#[test]
fn a_table_becomes_a_header_and_rows() {
    let node = sequence(vec![mapping(&[("a", plain("1")), ("b", plain("2"))])]);
    assert_eq!(to_csv_text(&node).unwrap(), "a,b\n1,2\n");
}

#[test]
fn a_first_column_name_holding_a_bom_is_quoted() {
    // A plain U+FEFF at byte zero would be read back as the document's
    // byte-order mark instead of as the column's name (issue #863).
    let node = sequence(vec![mapping(&[("\u{feff}", plain("1")), ("", plain("2"))])]);
    let written = to_csv_text(&node).expect("the table is writable");
    assert_eq!(written, "\"\u{feff}\",\n1,2\n");
    assert!(!written.starts_with('\u{feff}'));

    let reparsed = crate::parser::from_csv(&written).expect("the output is re-readable");
    let CustomNode::Sequence { items, .. } = &reparsed else {
        panic!("a CSV document is a sequence");
    };
    let CustomNode::Mapping { pairs, .. } = &items[0] else {
        panic!("a header-mode document holds mappings");
    };
    assert!(
        pairs.iter().any(|(key, _)| matches!(
            key,
            CustomNode::Scalar { value, .. } if &**value == "\u{feff}"
        )),
        "the column name lost its BOM: {pairs:?}"
    );
    assert_eq!(to_csv_text(&reparsed).unwrap(), written);
}

#[test]
fn a_leading_zero_is_not_re_serialized() {
    let node = sequence(vec![mapping(&[("id", plain("007"))])]);
    assert_eq!(to_csv_text(&node).unwrap(), "id\n007\n");
}

#[test]
fn a_string_that_would_re_infer_is_quoted() {
    let node = sequence(vec![mapping(&[("a", quoted("true"))])]);
    assert_eq!(to_csv_text(&node).unwrap(), "a\n\"true\"\n");
}

#[test]
fn a_plain_value_that_would_re_infer_is_not_quoted() {
    let node = sequence(vec![mapping(&[("a", plain("true"))])]);
    assert_eq!(to_csv_text(&node).unwrap(), "a\ntrue\n");
}

#[test]
fn a_value_holding_the_delimiter_is_quoted() {
    let node = sequence(vec![mapping(&[("a", plain("x,y"))])]);
    assert_eq!(to_csv_text(&node).unwrap(), "a\n\"x,y\"\n");
}

#[test]
fn a_value_holding_a_quote_is_quoted_and_doubled() {
    let node = sequence(vec![mapping(&[("a", plain("x\"y"))])]);
    assert_eq!(to_csv_text(&node).unwrap(), "a\n\"x\"\"y\"\n");
}

#[test]
fn a_value_holding_a_line_break_is_quoted() {
    let node = sequence(vec![mapping(&[("a", plain("x\ny"))])]);
    assert_eq!(to_csv_text(&node).unwrap(), "a\n\"x\ny\"\n");
}

#[test]
fn a_null_is_an_empty_field() {
    let node = sequence(vec![mapping(&[(
        "a",
        CustomNode::Null {
            meta: NodeMeta::default(),
        },
    )])]);
    assert_eq!(to_csv_text(&node).unwrap(), "a\n\n");
}

#[test]
fn a_sequence_of_sequences_has_no_header() {
    let node = sequence(vec![sequence(vec![plain("1"), plain("2")])]);
    assert_eq!(to_csv_text(&node).unwrap(), "1,2\n");
}

#[test]
fn a_mapping_is_a_single_row() {
    let node = mapping(&[("a", plain("1"))]);
    assert_eq!(to_csv_text(&node).unwrap(), "a\n1\n");
}

#[test]
fn the_header_can_be_left_out() {
    let node = sequence(vec![mapping(&[("a", plain("1"))])]);
    let options = CsvOptions {
        header: false,
        ..CsvOptions::default()
    };
    assert_eq!(to_csv_text_with_options(&node, &options).unwrap(), "1\n");
}

#[test]
fn a_crlf_terminator_is_emitted() {
    let node = sequence(vec![mapping(&[("a", plain("1"))])]);
    let options = CsvOptions {
        line_terminator: LineTerminator::CrLf,
        ..CsvOptions::default()
    };
    assert_eq!(
        to_csv_text_with_options(&node, &options).unwrap(),
        "a\r\n1\r\n"
    );
}

#[test]
fn a_tab_delimiter_is_emitted() {
    let node = sequence(vec![mapping(&[("a", plain("1")), ("b", plain("2"))])]);
    let options = CsvOptions {
        delimiter: Delimiter::Tab,
        ..CsvOptions::default()
    };
    assert_eq!(
        to_csv_text_with_options(&node, &options).unwrap(),
        "a\tb\n1\t2\n"
    );
}

#[test]
fn a_cell_holding_a_mapping_is_refused() {
    let node = sequence(vec![mapping(&[("a", mapping(&[("b", plain("1"))]))])]);
    let error = to_csv_text(&node).expect_err("a nested mapping has no cell");
    assert_eq!(error.code(), "E-CSV-005");
}

#[test]
fn a_scalar_document_is_refused() {
    let error = to_csv_text(&plain("x")).expect_err("a scalar is not a table");
    assert_eq!(error.code(), "E-CSV-004");
}

#[test]
fn a_row_with_other_columns_is_refused() {
    let node = sequence(vec![
        mapping(&[("a", plain("1"))]),
        mapping(&[("b", plain("2"))]),
    ]);
    let error = to_csv_text(&node).expect_err("the columns differ");
    assert_eq!(error.code(), "E-CSV-005");
}
