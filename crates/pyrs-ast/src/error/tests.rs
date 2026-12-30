use super::*;
use alloc::string::ToString;

#[test]
fn duplicate_key_info_keeps_the_legacy_string_contract() {
    let info = DuplicateKeyInfo::at("key", Some(String::from("$.outer.k")), Some(3), Some(7));
    // Historical call sites compare the payload directly to a string literal.
    assert_eq!(info, "key");
    assert_eq!(&info, "key");
    assert_eq!(info.as_str(), "key");
    assert_eq!(info.len(), 3, "Deref<Target = str> must be available");
    // Display deliberately exposes only the key, so the thiserror template
    // and every Python-facing message stay byte-for-byte unchanged.
    assert_eq!(info.to_string(), "key");
    let error = ParseError::DuplicateKey(info.clone());
    assert_eq!(error.to_string(), "duplicate key: key");
    assert_eq!(info.path.as_deref(), Some("$.outer.k"));
    assert_eq!(info.line, Some(3));
    assert_eq!(info.col, Some(7));

    let legacy = DuplicateKeyInfo::legacy("plain");
    assert_eq!(legacy, "plain");
    assert_eq!(legacy.path, None);
    assert_eq!(legacy.line, None);
    assert_eq!(legacy.col, None);
    assert_eq!(
        ParseError::DuplicateKey(legacy).to_string(),
        "duplicate key: plain"
    );
}

#[test]
fn syntax_display_adds_no_format_label() {
    let error = ParseError::Syntax {
        message: String::from("expected a JSON value at line 1 column 10"),
        line: 0,
        col: 0,
    };
    assert_eq!(
        error.to_string(),
        "expected a JSON value at line 1 column 10"
    );
}

#[test]
fn a_message_naming_its_own_format_is_not_relabelled() {
    let error = ParseError::Syntax {
        message: String::from("TOML parse error: unterminated array at line 2 column 1"),
        line: 1,
        col: 0,
    };
    assert_eq!(
        error.to_string(),
        "TOML parse error: unterminated array at line 2 column 1"
    );
}
