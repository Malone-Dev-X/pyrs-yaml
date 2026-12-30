use super::{CsvOptions, Delimiter, from_csv, from_csv_with_options};
use alloc::string::String;
use alloc::vec::Vec;
use pyrs_ast::ast::{CustomNode, ScalarStyle};

/// The cells of the first mapping of a header-mode document.
fn first_row(text: &str) -> Vec<(String, CustomNode)> {
    let node = from_csv(text).expect("the document parses");
    let CustomNode::Sequence { items, .. } = node else {
        panic!("a CSV document is a sequence");
    };
    let CustomNode::Mapping { pairs, .. } = &items[0] else {
        panic!("a header-mode document is a sequence of mappings");
    };
    pairs
        .iter()
        .map(|(key, value)| {
            let CustomNode::Scalar { value: name, .. } = key else {
                panic!("a column name is a scalar");
            };
            (String::from(&**name), value.clone())
        })
        .collect()
}

/// The text of one cell.
fn cell_text(node: &CustomNode) -> &str {
    match node {
        CustomNode::Scalar { value, .. } => value,
        CustomNode::Null { .. } => "",
        other => panic!("a cell is a scalar or null, got {other:?}"),
    }
}

#[test]
fn a_leading_zero_keeps_its_spelling() {
    let rows = first_row("id\n007\n");
    assert_eq!(cell_text(&rows[0].1), "007");
}

#[test]
fn a_quoted_field_may_hold_the_delimiter() {
    let rows = first_row("a\n\"x,y\"\n");
    assert_eq!(cell_text(&rows[0].1), "x,y");
}

#[test]
fn a_doubled_quote_is_one_quote() {
    let rows = first_row("a\n\"x\"\"y\"\n");
    assert_eq!(cell_text(&rows[0].1), "x\"y");
}

#[test]
fn a_quoted_field_may_hold_a_line_break() {
    let rows = first_row("a\n\"x\ny\"\n");
    assert_eq!(cell_text(&rows[0].1), "x\ny");
}

#[test]
fn an_empty_cell_is_null() {
    let rows = first_row("a,b\n,\n");
    assert!(matches!(rows[0].1, CustomNode::Null { .. }));
}

#[test]
fn a_null_spelling_keeps_its_text() {
    let rows = first_row("a\nnull\n");
    assert_eq!(cell_text(&rows[0].1), "null");
}

#[test]
fn a_byte_order_mark_is_stripped() {
    let rows = first_row("\u{feff}a\n1\n");
    assert_eq!(rows[0].0, "a");
}

#[test]
fn a_bom_in_a_column_name_stays_a_name_across_a_round_trip() {
    // The document's own BOM is an encoding artifact and is still stripped.
    let rows = first_row("\u{feff}a\n1\n");
    assert_eq!(rows[0].0, "a");

    // A BOM that is the text of a column name is quoted by the writer, so
    // it is not mistaken for the document mark on the way back in (#863).
    let source = "\"\u{feff}\",\n1,2\n";
    let first = from_csv(source).expect("the document parses");
    let written = crate::writer::to_csv_text(&first).expect("the tree is writable");
    assert_eq!(written, source, "the name's BOM must not reach byte zero");
    let second = from_csv(&written).expect("the writer's output is re-readable");
    assert_eq!(first, second);

    let CustomNode::Sequence { items, .. } = &second else {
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
}

#[test]
fn a_crlf_record_separator_is_accepted() {
    let rows = first_row("a,b\r\n1,2\r\n");
    assert_eq!(rows.len(), 2);
    assert_eq!(cell_text(&rows[1].1), "2");
}

#[test]
fn a_blank_line_is_skipped() {
    // The header is `a`; the blank line between the header and the row is
    // not a record, so the document holds exactly one row.
    let rows = first_row("a\n\n1\n");
    assert_eq!(rows.len(), 1);
    assert_eq!(cell_text(&rows[0].1), "1");
}

#[test]
fn a_ragged_row_is_refused() {
    let error = from_csv("a,b\n1\n").expect_err("a short row is refused");
    assert_eq!(error.code(), "E-CSV-002");
}

#[test]
fn a_duplicate_column_is_refused() {
    let error = from_csv("a,a\n1,2\n").expect_err("a duplicate column is refused");
    assert_eq!(error.code(), "E-CSV-003");
}

#[test]
fn an_unterminated_quote_is_refused() {
    let error = from_csv("a\n\"oops\n").expect_err("an unclosed quote is refused");
    assert_eq!(error.code(), "E-CSV-001");
}

#[test]
fn the_no_header_mode_reads_rows_as_sequences() {
    let node = from_csv_with_options(
        "1,2\n3,4\n",
        &CsvOptions {
            header: false,
            ..CsvOptions::default()
        },
    )
    .expect("the document parses");
    let CustomNode::Sequence { items, .. } = node else {
        panic!("a CSV document is a sequence");
    };
    assert_eq!(items.len(), 2);
    let CustomNode::Sequence { items: cells, .. } = &items[0] else {
        panic!("a no-header row is a sequence");
    };
    assert_eq!(cell_text(&cells[1]), "2");
}

#[test]
fn the_inference_off_mode_quotes_every_cell() {
    let node = from_csv_with_options(
        "a\nhello\n",
        &CsvOptions {
            infer_types: false,
            ..CsvOptions::default()
        },
    )
    .expect("the document parses");
    let CustomNode::Sequence { items, .. } = node else {
        panic!("a CSV document is a sequence");
    };
    let CustomNode::Mapping { pairs, .. } = &items[0] else {
        panic!("a header-mode document is a sequence of mappings");
    };
    let (_, value) = pairs.iter().next().expect("the row has a cell");
    let CustomNode::Scalar { style, .. } = value else {
        panic!("a cell is a scalar");
    };
    assert_eq!(*style, ScalarStyle::DoubleQuoted);
}

#[test]
fn a_tab_delimiter_reads_a_tsv_document() {
    let node = from_csv_with_options(
        "a\tb\n1\t2\n",
        &CsvOptions {
            delimiter: Delimiter::Tab,
            ..CsvOptions::default()
        },
    )
    .expect("the document parses");
    let CustomNode::Sequence { items, .. } = node else {
        panic!("a CSV document is a sequence");
    };
    let CustomNode::Mapping { pairs, .. } = &items[0] else {
        panic!("a header-mode document is a sequence of mappings");
    };
    assert_eq!(pairs.len(), 2);
}

#[test]
fn a_document_with_no_records_is_an_empty_table() {
    let node = from_csv("").expect("an empty document parses");
    let CustomNode::Sequence { items, .. } = node else {
        panic!("a CSV document is a sequence");
    };
    assert!(items.is_empty());
}
