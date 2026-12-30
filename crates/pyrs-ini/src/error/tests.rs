use super::IniError;

fn sample(code: u8) -> IniError {
    match code {
        1 => IniError::UnsupportedRoot {
            path: "$".to_string(),
            detail: "root".to_string(),
        },
        2 => IniError::UnsupportedKey {
            path: "$.s.k".to_string(),
            detail: "key".to_string(),
        },
        3 => IniError::UnsupportedValue {
            path: "$.s.k".to_string(),
            detail: "value".to_string(),
        },
        _ => IniError::UnsupportedSection {
            path: "$.s".to_string(),
            detail: "section".to_string(),
        },
    }
}

#[test]
fn every_variant_carries_its_own_code() {
    let expected = ["E-INI-001", "E-INI-002", "E-INI-003", "E-INI-004"];
    for (index, code) in expected.iter().enumerate() {
        assert_eq!(sample(index as u8 + 1).code(), *code);
    }
}

#[test]
fn display_starts_with_the_stable_code_and_names_the_path() {
    let error = sample(3);
    let text = error.to_string();
    assert!(text.starts_with("E-INI-003: "), "{text}");
    assert!(text.contains("$.s.k"), "{text}");
    assert_eq!(error.path(), "$.s.k");
}

#[test]
fn all_refusals_are_write_side() {
    for code in 1..=4 {
        assert!(!sample(code).is_parse_error());
    }
}
