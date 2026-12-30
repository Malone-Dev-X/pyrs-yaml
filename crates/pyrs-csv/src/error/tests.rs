use super::CsvError;
use alloc::string::ToString;

#[test]
fn every_refusal_carries_its_own_code() {
    let cases = [
        (
            CsvError::UnterminatedQuote { line: 1, column: 2 },
            "E-CSV-001",
        ),
        (
            CsvError::RaggedRow {
                line: 3,
                expected: 2,
                found: 3,
            },
            "E-CSV-002",
        ),
        (
            CsvError::DuplicateHeader {
                name: "a".to_string(),
                line: 1,
            },
            "E-CSV-003",
        ),
        (
            CsvError::UnsupportedShape {
                detail: "scalar".to_string(),
            },
            "E-CSV-004",
        ),
        (
            CsvError::UnsupportedCell {
                path: "$[0].a".to_string(),
                detail: "mapping".to_string(),
            },
            "E-CSV-005",
        ),
    ];
    for (error, code) in cases {
        assert_eq!(error.code(), code);
    }
}

#[test]
fn the_reader_and_the_writer_refusals_are_told_apart() {
    assert!(CsvError::UnterminatedQuote { line: 1, column: 1 }.is_parse_error());
    assert!(
        !CsvError::UnsupportedShape {
            detail: "scalar".to_string()
        }
        .is_parse_error()
    );
}

#[test]
fn a_refusal_names_its_position() {
    let error = CsvError::RaggedRow {
        line: 7,
        expected: 2,
        found: 4,
    };
    let text = error.to_string();
    assert!(text.contains('7'), "{text}");
    assert!(text.contains('2'), "{text}");
    assert!(text.contains('4'), "{text}");
}
