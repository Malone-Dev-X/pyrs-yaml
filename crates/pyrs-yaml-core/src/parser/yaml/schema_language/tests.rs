use super::*;

fn resolve<'a>(r: &'a RuleResolver, v: &'a str) -> YamlType<'a> {
    r.resolve(v)
}

#[test]
fn test_hex_int_rule() {
    let yaml = r#"
name: hex
extends: core
rules:
  - pattern: "^0x[0-9a-fA-F]+$"
    type: int
"#;
    let resolver = parse_schema_yaml(yaml).expect("parse schema");
    assert_eq!(resolve(&resolver, "0x1F"), YamlType::Int(31));
    assert_eq!(resolve(&resolver, "0xFF"), YamlType::Int(255));
    // non-matching falls back to core
    assert_eq!(resolve(&resolver, "42"), YamlType::Int(42));
    assert_eq!(resolve(&resolver, "hello"), YamlType::Str("hello".into()));
}

#[test]
fn test_date_str_rule_overrides_core() {
    let yaml = r#"
name: dates
extends: core
rules:
  - pattern: "^\\d{4}-\\d{2}-\\d{2}$"
    type: str
"#;
    let resolver = parse_schema_yaml(yaml).expect("parse schema");
    // 2026-08-11 would be int under core (starts with digit), but matches str rule
    assert_eq!(
        resolve(&resolver, "2026-08-11"),
        YamlType::Str("2026-08-11".into())
    );
}

#[test]
fn test_bool_lexemes() {
    let yaml = r#"
name: bools
extends: failsafe
rules:
  - pattern: "^(yes|no|Yes|No|YES|NO)$"
    type: bool
"#;
    let resolver = parse_schema_yaml(yaml).expect("parse schema");
    assert_eq!(resolve(&resolver, "yes"), YamlType::Bool(true));
    assert_eq!(resolve(&resolver, "no"), YamlType::Bool(false));
    assert_eq!(resolve(&resolver, "YES"), YamlType::Bool(true));
    // non-matching under failsafe stays a string
    assert_eq!(resolve(&resolver, "42"), YamlType::Str("42".into()));
}

#[test]
fn test_first_rule_wins() {
    let yaml = r#"
name: order
extends: core
rules:
  - pattern: "^0x[0-9a-fA-F]+$"
    type: int
  - pattern: "^0x.*$"
    type: str
"#;
    let resolver = parse_schema_yaml(yaml).expect("parse schema");
    // First rule matches 0x1F -> int
    assert_eq!(resolve(&resolver, "0x1F"), YamlType::Int(31));
}

#[test]
fn test_invalid_type_rejected() {
    let yaml = r#"
name: bad
rules:
  - pattern: "^x$"
    type: datetime
"#;
    assert!(parse_schema_yaml(yaml).is_err());
}

#[test]
fn test_invalid_regex_rejected() {
    let yaml = r#"
name: bad
rules:
  - pattern: "[unclosed"
    type: int
"#;
    assert!(parse_schema_yaml(yaml).is_err());
}

#[test]
fn an_empty_or_absent_rules_list_is_refused_like_the_dict_door() {
    // The inline-dict door answers `ValueError: schema dict must contain a non-empty 'rules'
    // list`; the text door reads what that door would have written, so it owes the same
    // refusal. A misspelled `rule:` leaves no rules at all and used to register silently.
    for yaml in [
        "name: empty\nextends: core\nrules: []\n",
        "name: absent\nextends: core\n",
        "name: typo\nextends: core\nrule:\n  - pattern: ^x$\n    type: int\n",
    ] {
        let message = parse_schema_yaml(yaml)
            .err()
            .expect("an empty or absent rules list is refused")
            .to_string();
        assert_eq!(message, "schema must contain a non-empty 'rules' list");
    }
}

#[test]
fn test_invalid_yaml_syntax() {
    assert!(parse_schema_yaml("not: valid: yaml: [[[}").is_err());
    assert!(parse_schema_yaml("rules: [broken").is_err());
}

#[test]
fn an_absent_extends_resolves_under_the_documented_default() {
    let yaml = "name: plain\nrules:\n  - pattern: ^x$\n    type: int\n";
    let resolver = parse_schema_yaml(yaml).expect("parse schema");
    // `extends` is optional and documented as defaulting to Core. It used to fall through to no
    // fallback at all, which typed every scalar as its own text, so a `type: int` rule refused
    // the integers it named - visible in the error this made: `expected int but got Str("5")`.
    assert_eq!(
        resolve(&resolver, "hello"),
        YamlType::Str(Cow::Borrowed("hello"))
    );
    assert!(matches!(resolve(&resolver, "80"), YamlType::Int(80)));
}

#[test]
fn an_extends_name_nobody_knows_is_refused_with_the_known_set() {
    let yaml = "name: typo\nextends: cored\nrules:\n  - pattern: ^x$\n    type: int\n";
    let message = parse_schema_yaml(yaml)
        .err()
        .expect("an unknown extends name is refused")
        .to_string();
    assert!(
        message.contains("unknown schema 'cored' in extends"),
        "{message}"
    );
    // The registry preloads the four built-ins; the message names them so the author can see
    // the typo against the valid set. Checked one by one because other tests in this binary
    // register custom names into the same global registry, and the sorted list carries them.
    assert!(message.contains("known schemas: "), "{message}");
    for name in ["core", "failsafe", "json", "yaml1.1"] {
        assert!(message.contains(name), "{message}");
    }
}

#[test]
fn a_registered_custom_name_is_a_valid_extends() {
    crate::parser::yaml::registry::register(
        "extends_base_probe",
        crate::parser::yaml::registry::CoreResolver,
    );
    let yaml = "extends: extends_base_probe\nrules:\n  - pattern: ^x$\n    type: int\n";
    let resolver = parse_schema_yaml(yaml).expect("a registered name extends");
    assert_eq!(resolve(&resolver, "80"), YamlType::Int(80));
}

#[test]
fn a_pattern_still_resolves_only_scalar_text() {
    // `rules:` patterns match the text of a scalar, so container names are not
    // offered there.
    let yaml = "name: shape\nrules:\n  - pattern: ^x$\n    type: map\n";
    let message = parse_schema_yaml(yaml)
        .err()
        .expect("a container name is not a scalar type")
        .to_string();
    assert!(
        message.contains("Valid: null, bool, int, float, str"),
        "{message}"
    );
}

#[test]
fn the_type_refusal_names_every_spelling_it_accepts() {
    // `from_name` answers to nine spellings, not five. A refusal that lists only the canonical
    // five sends an author who typed `type: integer` searching for a synonym that was never
    // missing, so the message and the accepted set are pinned to each other here.
    let message = parse_schema_yaml("rules:\n  - pattern: x\n    type: number\n")
        .err()
        .expect("an unknown type name is refused")
        .to_string();
    assert!(
        message.contains("boolean, integer, double, string"),
        "{message}"
    );
    for alias in ["boolean", "integer", "double", "string"] {
        let yaml = format!("rules:\n  - pattern: x\n    type: {alias}\n");
        assert!(parse_schema_yaml(&yaml).is_ok(), "{alias} must be accepted");
    }
}
