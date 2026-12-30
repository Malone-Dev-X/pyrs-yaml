use super::*;

#[test]
fn parse_duplicate_keys_is_the_single_input_translation_point() {
    assert_eq!(parse_duplicate_keys("as_is"), Ok(JsonDuplicateKeys::AsIs));
    assert_eq!(parse_duplicate_keys("error"), Ok(JsonDuplicateKeys::Error));
    assert_eq!(
        parse_duplicate_keys("last_wins"),
        Ok(JsonDuplicateKeys::LastWins)
    );
    assert_eq!(
        parse_duplicate_keys("first_wins"),
        Ok(JsonDuplicateKeys::FirstWins)
    );
    assert_eq!(
        parse_duplicate_keys("bogus"),
        Err(
            "unknown duplicate_keys \"bogus\"; expected as_is, error, last_wins or first_wins"
                .to_string()
        )
    );
}

#[test]
fn dialect_presets_default_to_as_is_and_the_policy_path_matches_the_default() {
    for preset in [
        JsonParseOptions::STRICT,
        JsonParseOptions::JSONC,
        JsonParseOptions::JSON5,
    ] {
        assert_eq!(preset.duplicate_keys, JsonDuplicateKeys::AsIs);
    }
    let text = r#"{"a":1,"a":2}"#;
    let default = json_to_node(text).expect("default parse");
    let explicit =
        json_to_node_with_policy(text, JsonDuplicateKeys::AsIs).expect("explicit AsIs parse");
    assert_eq!(
        node_to_json(&default).expect("default emit"),
        node_to_json(&explicit).expect("explicit emit")
    );
}

#[test]
fn policy_entries_apply_the_engine_semantics() {
    let text = r#"{"a":1,"a":2}"#;
    for (policy, expected) in [
        (JsonDuplicateKeys::AsIs, "\"a\":2"),
        (JsonDuplicateKeys::LastWins, "\"a\":2"),
        (JsonDuplicateKeys::FirstWins, "\"a\":1"),
    ] {
        let node = json_to_node_with_policy(text, policy).expect("accepted parse");
        let emitted = node_to_json(&node).expect("emit");
        assert!(emitted.contains(expected), "{policy:?}: {emitted}");
    }
    let err = json_to_node_with_policy(text, JsonDuplicateKeys::Error).unwrap_err();
    assert!(err.contains("duplicate key: a at $.a"), "{err}");
    assert!(err.contains("0-indexed"), "{err}");
}
