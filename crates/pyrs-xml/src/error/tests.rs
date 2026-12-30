use super::XmlError;
use alloc::string::ToString;

#[test]
fn every_refusal_carries_its_own_code() {
    let cases: [(XmlError, &str); 18] = [
        (XmlError::DtdDeclared { line: 1, column: 1 }, "E-XML-001"),
        (
            XmlError::EntityDeclaration { line: 1, column: 1 },
            "E-XML-002",
        ),
        (
            XmlError::UndeclaredEntity {
                name: "x".to_string(),
                line: 1,
                column: 1,
            },
            "E-XML-003",
        ),
        (
            XmlError::MalformedMarkup {
                line: 1,
                column: 1,
                detail: "x".to_string(),
            },
            "E-XML-004",
        ),
        (
            XmlError::MismatchedEndTag {
                expected: "a".to_string(),
                found: "b".to_string(),
                line: 1,
                column: 1,
            },
            "E-XML-005",
        ),
        (XmlError::MultipleRoots { line: 1, column: 1 }, "E-XML-006"),
        (
            XmlError::UnsupportedDocumentNode {
                kind: "comment".to_string(),
                line: 1,
                column: 1,
            },
            "E-XML-007",
        ),
        (
            XmlError::UnsupportedDeclaration {
                detail: "x".to_string(),
            },
            "E-XML-008",
        ),
        (
            XmlError::DuplicateAttribute {
                name: "x".to_string(),
                line: 1,
                column: 1,
            },
            "E-XML-009",
        ),
        (
            XmlError::InvalidCharacterReference {
                text: "&#xD800;".to_string(),
                line: 1,
                column: 1,
            },
            "E-XML-010",
        ),
        (XmlError::DepthLimitExceeded { limit: 2 }, "E-XML-011"),
        (XmlError::NodeLimitExceeded { limit: 2 }, "E-XML-012"),
        (
            XmlError::UndeclaredPrefix {
                prefix: "p".to_string(),
                line: 1,
                column: 1,
            },
            "E-XML-013",
        ),
        (
            XmlError::InvalidOptions {
                field: "max_depth",
                detail: "x".to_string(),
            },
            "E-XML-014",
        ),
        (
            XmlError::UnsupportedRoot {
                detail: "x".to_string(),
            },
            "E-XML-015",
        ),
        (
            XmlError::UnsupportedShape {
                path: "$.r".to_string(),
                detail: "x".to_string(),
            },
            "E-XML-016",
        ),
        (
            XmlError::InvalidName {
                name: "1x".to_string(),
                detail: "x".to_string(),
            },
            "E-XML-017",
        ),
        (
            XmlError::UnspellableValue {
                path: "$.r".to_string(),
                detail: "x".to_string(),
            },
            "E-XML-018",
        ),
    ];
    for (error, code) in cases {
        assert_eq!(error.code(), code);
    }
}

#[test]
fn read_refusals_are_parse_errors_and_write_refusals_are_not() {
    let read: [XmlError; 14] = [
        XmlError::DtdDeclared { line: 1, column: 1 },
        XmlError::EntityDeclaration { line: 1, column: 1 },
        XmlError::UndeclaredEntity {
            name: "x".to_string(),
            line: 1,
            column: 1,
        },
        XmlError::MalformedMarkup {
            line: 1,
            column: 1,
            detail: "x".to_string(),
        },
        XmlError::MismatchedEndTag {
            expected: "a".to_string(),
            found: "b".to_string(),
            line: 1,
            column: 1,
        },
        XmlError::MultipleRoots { line: 1, column: 1 },
        XmlError::UnsupportedDocumentNode {
            kind: "comment".to_string(),
            line: 1,
            column: 1,
        },
        XmlError::UnsupportedDeclaration {
            detail: "x".to_string(),
        },
        XmlError::DuplicateAttribute {
            name: "x".to_string(),
            line: 1,
            column: 1,
        },
        XmlError::InvalidCharacterReference {
            text: "&#0;".to_string(),
            line: 1,
            column: 1,
        },
        XmlError::DepthLimitExceeded { limit: 1 },
        XmlError::NodeLimitExceeded { limit: 1 },
        XmlError::UndeclaredPrefix {
            prefix: "p".to_string(),
            line: 1,
            column: 1,
        },
        XmlError::InvalidOptions {
            field: "max_depth",
            detail: "x".to_string(),
        },
    ];
    for error in read {
        assert!(error.is_parse_error(), "{error}");
    }
    let write: [XmlError; 4] = [
        XmlError::UnsupportedRoot {
            detail: "x".to_string(),
        },
        XmlError::UnsupportedShape {
            path: "$.r".to_string(),
            detail: "x".to_string(),
        },
        XmlError::InvalidName {
            name: "x".to_string(),
            detail: "x".to_string(),
        },
        XmlError::UnspellableValue {
            path: "$.r".to_string(),
            detail: "x".to_string(),
        },
    ];
    for error in write {
        assert!(!error.is_parse_error(), "{error}");
    }
}

#[test]
fn a_refusal_names_its_position() {
    let error = XmlError::MalformedMarkup {
        line: 7,
        column: 3,
        detail: "bad name".to_string(),
    };
    let text = error.to_string();
    assert!(text.contains('7'), "{text}");
    assert!(text.contains('3'), "{text}");
}
