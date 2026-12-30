use super::*;

// The fast path of `needs_quotes` reads bytes and its authoritative path reads
// characters, so the two are checked against the character rule itself - over
// every code point in the Unicode space (0x0000..=0x10FFFF, 1,114,112 of them;
// the 2,048 surrogates no `char` can hold are skipped by construction), each
// wrapped in `q…q` so the core resolver is content to leave the text plain and
// neither early exit can decide the answer for the wrong reason.
#[test]
fn needs_quotes_agrees_with_the_char_rule_for_every_code_point() {
    let rule =
        |c: char| c.is_control() || is_yaml_noncharacter(c) || c == '\u{00a0}' || c == '\u{feff}';
    let mut disagreements = 0usize;
    let mut first = None;
    for cp in 0..=0x10FFFF_u32 {
        let Some(c) = char::from_u32(cp) else {
            continue;
        };
        let text = alloc::format!("q{c}q");
        let (got, want) = (needs_quotes(&text), rule(c));
        if got != want {
            disagreements += 1;
            if first.is_none() {
                first = Some((cp, got, want));
            }
        }
    }
    assert_eq!(disagreements, 0, "code points disagree, first: {first:?}");
}

// The same question from the other side. `resolve_json_type` trims with Unicode rules, so a
// plain scalar whose first or last code point is whitespace resolves to something other than
// its text, and a text that is *nothing but* such a character resolves to null. Measured as
// `load_json5` answering `{None: 1}` for a quoted U+2028 key while strict JSON and JSONC kept
// the string. Every whitespace code point is asked in three positions: alone, at the front
// and at the back, because only the ends are what trimming can reach.
#[test]
fn needs_quotes_covers_every_whitespace_code_point_at_both_ends() {
    let mut checked = 0usize;
    for cp in 0..=0x10FFFF_u32 {
        let Some(c) = char::from_u32(cp) else {
            continue;
        };
        if !c.is_whitespace() {
            continue;
        }
        checked += 1;
        for text in [
            alloc::string::String::from(c),
            alloc::format!("{c}a"),
            alloc::format!("a{c}"),
        ] {
            assert!(
                needs_quotes(&text),
                "{text:?} would be trimmed by the reader"
            );
        }
    }
    assert_eq!(
        checked, 25,
        "the Unicode White_Space set the rule has to cover changed"
    );
}

// The 1.1 half of the guard. Each row is measured against PyYAML's default loader and
// ruamel's safe loader in `tests/test_yaml_writer_suite.py`; this pins the predicate that
// answers for them, and pins that the core schema alone leaves all of them plain — which is
// exactly the fact the clause exists to override. A text that core already resolves would
// pass the test for the wrong reason.
#[test]
fn a_1_1_reader_resolves_these_while_core_leaves_them_plain() {
    for text in [
        "y",
        "Y",
        "yes",
        "Yes",
        "YES",
        "n",
        "N",
        "no",
        "No",
        "NO",
        "on",
        "On",
        "ON",
        "off",
        "Off",
        "OFF",
        "1_000",
        "0_0",
        "1_",
        "1__0",
        "8_0",
        "1_0.0",
        ".5_",
        "-1_0",
        "+1_0",
        "0b101",
        "0b1",
        "0B101",
        "+0b1",
        "-0b1",
        "+0x1f",
        "-0x1f",
        "+0o17",
        "-0o17",
        "2026-10-18",
        "1990-06-23",
        "0001-01-01",
        "9999-12-31",
    ] {
        assert!(
            resolved_by_a_yaml_1_1_reader(text),
            "{text:?} is typed by a 1.1 reader"
        );
        assert!(needs_quotes(text), "{text:?} must not be emitted plain");
    }
}

/// The numeric families the 1.1 profile added, each row measured against PyYAML's default loader
/// on this tree (`1_000` 1000, `5__2` 52, `1__` 1, `1000_` 1000, `1_0.5` 10.5, `.5_` 0.5, `0b101`
/// 5, `0b1_0` 2, `+0b11` 3, `-0b101` -5, `0x_1f` 31, `+0x1f` 31, `-0x1f` -31, `+017` 15,
/// `01_7` 15, `0_07` 7, `+.inf` inf). `017` is left to the answer the core chain already gives,
/// so the sign row asserts the *pair* rather than a second number: this profile types a signed
/// body exactly when it types the unsigned one.
#[test]
fn the_1_1_profile_resolves_the_numeric_families_a_1_1_reader_types() {
    for (text, want) in [
        ("1_000", YamlType::Int(1_000)),
        ("5__2", YamlType::Int(52)),
        ("1__", YamlType::Int(1)),
        ("1000_", YamlType::Int(1000)),
        ("0_0", YamlType::Int(0)),
        ("-1_0", YamlType::Int(-10)),
        ("+1_0", YamlType::Int(10)),
        ("1_0.0", YamlType::Float(10.0)),
        (".5_", YamlType::Float(0.5)),
        ("0b101", YamlType::Int(5)),
        ("0b1", YamlType::Int(1)),
        ("0b1_0", YamlType::Int(2)),
        ("+0b11", YamlType::Int(3)),
        ("-0b101", YamlType::Int(-5)),
        ("0x_1f", YamlType::Int(31)),
        ("+0x1f", YamlType::Int(31)),
        ("-0x1f", YamlType::Int(-31)),
        ("+0o17", YamlType::Int(15)),
        ("-0o17", YamlType::Int(-15)),
        ("017", YamlType::Int(15)),
        ("-017", YamlType::Int(-15)),
        ("01_7", YamlType::Int(15)),
        ("+.inf", YamlType::Float(f64::INFINITY)),
    ] {
        assert_eq!(resolve_yaml11_type(text), want, "{text:?}");
    }
    // A sign does not decide the question twice: the profile types `+017` exactly when it types
    // `017`, whatever the core chain's leading-zero rule answers.
    for (plain, plus) in [
        ("017", "+017"),
        ("007", "+007"),
        ("0", "+0"),
        ("1_0", "+1_0"),
        ("0x1f", "+0x1f"),
    ] {
        assert_eq!(
            matches!(resolve_yaml11_type(plus), YamlType::Str(_)),
            matches!(resolve_yaml11_type(plain), YamlType::Str(_)),
            "{plus} and {plain} resolve the same way"
        );
    }
}

/// The families this profile deliberately does not take: the shapes PyYAML leaves as text, and
/// the two families the rulings put elsewhere (sexagesimal, timestamps).
#[test]
fn the_1_1_profile_leaves_the_families_it_does_not_claim_as_text() {
    for text in [
        "_1000", // a token may not open with an underscore
        "1_0e5", // no underscore inside an exponent
        "1e5_",
        "1_f",  // `f` is not a decimal digit
        "0B11", // binary is spelled with a lower-case b
        "-0B11",
        "0b",
        "0b2",
        "+",
        "-",
        "_",
        "._",
        "+yes",
        "+no",
        "+inf", // 1.1's row is `[-+]?\.(inf|Inf|INF)`: the dot is part of it
        "+nan",
        "+.nan",                         // a not-a-number has no direction, signed or not
        "190:20:30",                     // sexagesimal: its colon forces quoting one layer below
        "1990-06-23", // timestamps: untagged text stays text, per the temporal-tag ruling
        "1_000_000_000_000_000_000_000", // past the i64 bound the core chain uses
    ] {
        assert!(
            matches!(resolve_yaml11_type(text), YamlType::Str(_)),
            "{text:?} must stay text under 1.1"
        );
    }
}

/// The direction that is not safe: text the profile types but the writer emits plain. Every row
/// of the resolver's own table has to answer this, or `schema="1.1"` would read back a number
/// where the document said a string (the #106 class, one layer closer to home).
#[test]
fn whatever_the_1_1_profile_types_is_never_emitted_plain() {
    for text in [
        "1_000", "5__2", "1__", "1000_", "-1_0", "+1_0", "1_0.0", ".5_", "0b101", "0b1_0", "+0b11",
        "-0b101", "0x_1f", "+0x1f", "-0x1f", "+0o17", "+.inf", "y", "off",
    ] {
        assert!(
            !matches!(resolve_yaml11_type(text), YamlType::Str(_)),
            "{text:?} is typed by this profile"
        );
        assert!(
            needs_quotes(text),
            "{text:?} would be re-typed by a 1.1 reader"
        );
    }
}

#[test]
fn the_clause_fires_only_on_the_families_it_knows() {
    for text in [
        "",
        "a",
        "plain",
        "database",
        "a_b",
        "_1",
        "1x",
        "0x",
        "0b",
        "0o",
        "2026-10",
        "20261018",
        "2026-1-2",
        "2026-10-18x",
        "1990-06-2",
        "1-2",
        "-",
        "--",
        "y_",
        "no1",
        "often",
        "off-color",
        "2026-10-18 09:30",
    ] {
        assert!(
            !resolved_by_a_yaml_1_1_reader(text),
            "{text:?} is not one of the 1.1 families"
        );
    }
    // The sexagesimal rows are a 1.1 family this clause does not cover: `12:00` is the
    // integer 720 to PyYAML. They are absent because a plain scalar carrying a colon is
    // refused one layer below — asserted on the emitted document, not here, because
    // `needs_quotes` itself has no colon rule.
    for text in ["12:00", "190:20:30", "1:30"] {
        assert!(!resolved_by_a_yaml_1_1_reader(text), "{text:?}");
    }
    // Where core already answers, it quotes — the new clause is not what carries these,
    // and the assertion records that the two halves do not overlap by accident. The
    // base-prefixed forms do overlap (`0x1f` is a hex int to core and a signed-prefix hex
    // to 1.1), which is harmless: both say "quote", and quoting is idempotent.
    for text in ["true", "42", "null", ".inf"] {
        assert!(
            !resolved_by_a_yaml_1_1_reader(text) && core_type_is_non_string(text),
            "{text:?} belongs to the core half"
        );
    }
}

// The guard that skips `trim_matches` reads the first and last *byte*, so it is checked
// at both ends of every code point. Stack buffers, not `format!`: 2.2M allocations would
// make the sweep a test of the allocator. `…42` puts the code point where a leading blank
// could hide, `42…` where a trailing one could, and the `42` keeps the core resolver
// interested in the text either way.
#[test]
fn trim_yaml_blank_agrees_with_str_trim_for_every_code_point_at_either_end() {
    let mut disagreements = 0usize;
    let mut first = None;
    for cp in 0..=0x10FFFF_u32 {
        let Some(c) = char::from_u32(cp) else {
            continue;
        };
        for leading_end in [true, false] {
            let mut buf = [0u8; 6];
            let bytes = if leading_end {
                let width = c.encode_utf8(&mut buf).len();
                buf[width..width + 2].copy_from_slice(b"42");
                &buf[..width + 2]
            } else {
                buf[..2].copy_from_slice(b"42");
                let width = c.encode_utf8(&mut buf[2..]).len();
                &buf[..2 + width]
            };
            let text = core::str::from_utf8(bytes).unwrap();
            let (got, want) = (
                crate::trim_yaml_blank(text),
                text.trim_matches(crate::is_yaml_blank),
            );
            if got != want {
                disagreements += 1;
                if first.is_none() {
                    first = Some((cp, alloc::string::ToString::to_string(text)));
                }
            }
        }
    }
    assert_eq!(disagreements, 0, "code points disagree, first: {first:?}");
}

// A byte the table calls blank has to be one the predicate calls blank, at both ends of
// the ASCII range and in the gap where a UTF-8 continuation byte could be mistaken for
// separation. This is the tripwire for the table being edited instead of derived.
#[test]
fn the_blank_table_covers_exactly_the_predicate() {
    for byte in 0u8..=0xff {
        assert_eq!(
            crate::is_blank_byte(byte),
            crate::is_yaml_blank(byte as char),
            "byte {byte:#04x}"
        );
    }
}

#[test]
fn trim_yaml_blank_removes_only_yaml_separation() {
    for (text, want) in [
        ("", ""),
        (" ", ""),
        ("\u{0}", ""),
        ("\t\r\n", ""),
        (" 42 ", "42"),
        ("  name", "name"),
        ("name ", "name"),
        ("  a  b  ", "a  b"),
        ("\u{a0}42", "\u{a0}42"),
        ("42\u{a0}", "42\u{a0}"),
        ("\u{a0}", "\u{a0}"),
        ("\u{85}42", "\u{85}42"),
        ("é", "é"),
        ("42é", "42é"),
        ("\u{1f600}42", "\u{1f600}42"),
        ("42\u{1f600}", "42\u{1f600}"),
        (" \u{a0} ", "\u{a0}"),
    ] {
        assert_eq!(
            crate::trim_yaml_blank(text),
            text.trim_matches(crate::is_yaml_blank),
            "{text:?}"
        );
        assert_eq!(crate::trim_yaml_blank(text), want, "{text:?}");
    }
}

// ---- failsafe ----

#[test]
fn test_failsafe_returns_str() {
    assert_eq!(resolve_failsafe("42"), YamlType::Str(Cow::from("42")));
    assert_eq!(resolve_failsafe("null"), YamlType::Str("null".into()));
    assert_eq!(resolve_failsafe("true"), YamlType::Str("true".into()));
    assert_eq!(resolve_failsafe("3.14"), YamlType::Str("3.14".into()));
    assert_eq!(resolve_failsafe(".inf"), YamlType::Str(".inf".into()));
    assert_eq!(resolve_failsafe("0x1F"), YamlType::Str("0x1F".into()));
}

// ---- core ----

#[test]
fn test_core_null() {
    assert_eq!(resolve_core_type(""), YamlType::Null);
    assert_eq!(resolve_core_type("null"), YamlType::Null);
    assert_eq!(resolve_core_type("~"), YamlType::Null);
}

// ---- cross-format key guard ----

#[test]
fn plain_text_is_typed_covers_both_schemas() {
    // Resolved under the 1.2 core profile, so a bridge must quote them as keys.
    for text in [
        "", "~", "null", "Null", "1", "-2", "3.5", "true", "0x1F", ".inf", "inf", "1.5e3",
    ] {
        assert!(plain_text_is_typed(text), "{text:?} resolves under core");
    }
    // Only YAML 1.1 types these, and the engine offers that profile, so they quote
    // too - that is the point of checking both schemas rather than the default.
    for text in ["yes", "no", "on", "off", "y", "n", "0755"] {
        assert!(
            plain_text_is_typed(text),
            "{text:?} resolves under YAML 1.1"
        );
    }
    for text in ["port", "host", "text", "a", "v1", "2024-01-01", "0.1.2"] {
        assert!(
            !plain_text_is_typed(text),
            "{text:?} is a string under both"
        );
    }
}

/// The pair is what `plain_text_is_typed` answers, and it asks it as "core, then the lexemes 1.1
/// adds" rather than "core, then 1.1" — because 1.1's chain ends in core, so the second form ran
/// core's whole chain twice for every scalar core already called a string. This sweeps every short
/// token over an alphabet that reaches both chains and asserts the decomposition answers the pair:
/// a family added to `resolve_yaml11_type` without adding it to `yaml11_lexemes` reddens here.
#[test]
fn the_pair_and_its_decomposition_answer_the_same_for_every_short_token() {
    const ALPHA: &[u8] = b"01789._+-bxoeyn ";
    let mut buf = [b'0'; 4];
    for len in 0..=buf.len() {
        for idx in 0..ALPHA.len().pow(len as u32) {
            let mut rest = idx;
            for slot in buf[..len].iter_mut() {
                *slot = ALPHA[rest % ALPHA.len()];
                rest /= ALPHA.len();
            }
            let text = core::str::from_utf8(&buf[..len]).unwrap();
            let pair = !matches!(resolve_core_type(text), YamlType::Str(_))
                || !matches!(resolve_yaml11_type(text), YamlType::Str(_));
            assert_eq!(plain_text_is_typed(text), pair, "{text:?}");
        }
    }
}

#[test]
fn test_core_bool() {
    assert_eq!(resolve_core_type("true"), YamlType::Bool(true));
    assert_eq!(resolve_core_type("TRUE"), YamlType::Bool(true));
    assert_eq!(resolve_core_type("false"), YamlType::Bool(false));
}

#[test]
fn test_core_numbers() {
    assert_eq!(resolve_core_type("42"), YamlType::Int(42));
    assert_eq!(resolve_core_type("-10"), YamlType::Int(-10));
    assert_eq!(resolve_core_type("0x1F"), YamlType::Int(31));
    assert_eq!(resolve_core_type("0o17"), YamlType::Int(15));
    match resolve_core_type("3.14") {
        // Tests parsing the string "3.14"; the expected value IS 3.14, not PI
        #[allow(clippy::approx_constant)]
        YamlType::Float(v) => assert!((v - 3.14).abs() < 1e-10),
        other => panic!("expected Float, got {:?}", other),
    }
    assert_eq!(resolve_core_type(".inf"), YamlType::Float(f64::INFINITY));
    assert_eq!(
        resolve_core_type("-.inf"),
        YamlType::Float(f64::NEG_INFINITY)
    );
    assert!(resolve_core_type(".nan").is_nan_value());
}

#[test]
fn test_core_string() {
    assert_eq!(resolve_core_type("hello"), YamlType::Str("hello".into()));
}

#[test]
fn test_core_first_char_fast_path() {
    // Whitelist-inversion fast path: any first char outside the keep-set is
    // guaranteed Str and must NOT fall through the numeric/bool resolution.
    assert_eq!(resolve_core_type("_foo"), YamlType::Str("_foo".into()));
    assert_eq!(resolve_core_type("-foo"), YamlType::Str("-foo".into()));
    assert_eq!(resolve_core_type("123abc"), YamlType::Str("123abc".into()));
    assert_eq!(resolve_core_type("0b101"), YamlType::Str("0b101".into()));
    assert_eq!(resolve_core_type("~x"), YamlType::Str("~x".into()));
    assert_eq!(resolve_core_type("."), YamlType::Str(".".into()));
    assert_eq!(resolve_core_type("-"), YamlType::Str("-".into()));
    assert_eq!(resolve_core_type("你好"), YamlType::Str("你好".into()));
    assert_eq!(
        resolve_core_type("quote\"d"),
        YamlType::Str("quote\"d".into())
    );
    assert_eq!(resolve_core_type("@tag"), YamlType::Str("@tag".into()));
    assert_eq!(resolve_core_type("a1"), YamlType::Str("a1".into()));
    // Leading whitespace trims first, then the fast path applies.
    assert_eq!(resolve_core_type(" hello"), YamlType::Str(" hello".into()));
    assert_eq!(resolve_core_type(" null"), YamlType::Null);
    assert_eq!(resolve_core_type(" 42"), YamlType::Int(42));
}

#[test]
fn test_core_first_char_keep_set() {
    // Every keep-set first char must still resolve through the full chain.
    assert_eq!(resolve_core_type("+5"), YamlType::Int(5));
    assert_eq!(resolve_core_type("05"), YamlType::Int(5));
    assert_eq!(resolve_core_type("~"), YamlType::Null);
    assert_eq!(resolve_core_type("true"), YamlType::Bool(true));
    assert_eq!(resolve_core_type("false"), YamlType::Bool(false));
    assert_eq!(resolve_core_type("null"), YamlType::Null);
    assert_eq!(resolve_core_type("inf"), YamlType::Float(f64::INFINITY));
    assert!(resolve_core_type(".nan").is_nan_value());
    assert_eq!(resolve_core_type("0x1F"), YamlType::Int(31));
    match resolve_core_type("3.14") {
        // Tests parsing the string "3.14"; the expected value IS 3.14, not PI
        #[allow(clippy::approx_constant)]
        YamlType::Float(v) => assert!((v - 3.14).abs() < 1e-10),
        other => panic!("expected Float, got {:?}", other),
    }
    assert_eq!(resolve_core_type("n"), YamlType::Str("n".into()));
    assert_eq!(resolve_core_type("t"), YamlType::Str("t".into()));
}

// ---- json ----

#[test]
fn test_json_inf_nan_are_strings() {
    assert_eq!(resolve_json_type(".inf"), YamlType::Str(".inf".into()));
    assert_eq!(resolve_json_type(".INF"), YamlType::Str(".INF".into()));
    assert_eq!(resolve_json_type("-inf"), YamlType::Str("-inf".into()));
    assert_eq!(resolve_json_type(".nan"), YamlType::Str(".nan".into()));
    assert_eq!(resolve_json_type(".NaN"), YamlType::Str(".NaN".into()));
}

#[test]
fn test_json_octal_hex_are_strings() {
    assert_eq!(resolve_json_type("0x1F"), YamlType::Str("0x1F".into()));
    assert_eq!(resolve_json_type("0o17"), YamlType::Str("0o17".into()));
}

#[test]
fn test_json_resolves_normal_types() {
    assert_eq!(resolve_json_type("null"), YamlType::Null);
    assert_eq!(resolve_json_type("true"), YamlType::Bool(true));
    assert_eq!(resolve_json_type("false"), YamlType::Bool(false));
    assert_eq!(resolve_json_type("42"), YamlType::Int(42));
    match resolve_json_type("3.14") {
        // Tests parsing the string "3.14"; the expected value IS 3.14, not PI
        #[allow(clippy::approx_constant)]
        YamlType::Float(v) => assert!((v - 3.14).abs() < 1e-10),
        other => panic!("expected Float, got {:?}", other),
    }
    assert_eq!(resolve_json_type("hello"), YamlType::Str("hello".into()));
}

// ---- yaml1.1 ----

#[test]
fn test_json5_numbers_are_values_not_strings() {
    // The JSON5-only forms that resolve_json_type (strict) keeps as
    // strings must resolve to real numbers here.
    assert_eq!(resolve_json5_type("0x1F"), YamlType::Int(31));
    assert_eq!(resolve_json5_type("0X1f"), YamlType::Int(31));
    assert_eq!(resolve_json5_type("-0x10"), YamlType::Int(-16));
    assert_eq!(resolve_json5_type("+7"), YamlType::Int(7));
    assert_eq!(resolve_json5_type("5."), YamlType::Float(5.0));
    assert!(matches!(
        resolve_json5_type("Infinity"),
        YamlType::Float(f) if f == f64::INFINITY
    ));
    assert!(matches!(
        resolve_json5_type("-Infinity"),
        YamlType::Float(f) if f == f64::NEG_INFINITY
    ));
    assert!(matches!(resolve_json5_type("NaN"), YamlType::Float(f) if f.is_nan()));
}

#[test]
fn test_json5_delegates_shared_forms_to_json() {
    // Forms the two grammars share resolve identically to the JSON
    // schema (and NOT to weird places): decimal, leading-dot,
    // exponent, bools, null, and a real JSON string stays a string.
    assert_eq!(resolve_json5_type("42"), YamlType::Int(42));
    assert_eq!(resolve_json5_type("-1.5"), YamlType::Float(-1.5));
    assert_eq!(resolve_json5_type(".5"), YamlType::Float(0.5));
    assert_eq!(resolve_json5_type("true"), YamlType::Bool(true));
    assert_eq!(resolve_json5_type("null"), YamlType::Null);
    assert_eq!(resolve_json5_type("hello"), YamlType::Str("hello".into()));
}

#[test]
fn test_yaml11_legacy_bool() {
    assert_eq!(resolve_yaml11_type("yes"), YamlType::Bool(true));
    assert_eq!(resolve_yaml11_type("Yes"), YamlType::Bool(true));
    assert_eq!(resolve_yaml11_type("YES"), YamlType::Bool(true));
    assert_eq!(resolve_yaml11_type("y"), YamlType::Bool(true));
    assert_eq!(resolve_yaml11_type("Y"), YamlType::Bool(true));
    assert_eq!(resolve_yaml11_type("on"), YamlType::Bool(true));
    assert_eq!(resolve_yaml11_type("On"), YamlType::Bool(true));
    assert_eq!(resolve_yaml11_type("ON"), YamlType::Bool(true));
    assert_eq!(resolve_yaml11_type("no"), YamlType::Bool(false));
    assert_eq!(resolve_yaml11_type("No"), YamlType::Bool(false));
    assert_eq!(resolve_yaml11_type("NO"), YamlType::Bool(false));
    assert_eq!(resolve_yaml11_type("n"), YamlType::Bool(false));
    assert_eq!(resolve_yaml11_type("N"), YamlType::Bool(false));
    assert_eq!(resolve_yaml11_type("off"), YamlType::Bool(false));
    assert_eq!(resolve_yaml11_type("Off"), YamlType::Bool(false));
    assert_eq!(resolve_yaml11_type("OFF"), YamlType::Bool(false));
}

#[test]
fn test_yaml11_keeps_tilde_as_null() {
    assert_eq!(resolve_yaml11_type("~"), YamlType::Null);
}

#[test]
fn test_yaml11_inherits_core_for_numbers() {
    assert_eq!(resolve_yaml11_type("42"), YamlType::Int(42));
    assert_eq!(resolve_yaml11_type("0x1F"), YamlType::Int(31));
    assert_eq!(resolve_yaml11_type(".inf"), YamlType::Float(f64::INFINITY));
}

// ---- dispatcher ----

#[test]
fn test_resolve_yaml_type_dispatcher() {
    assert_eq!(
        resolve_yaml_type("42", YamlSchema::Failsafe),
        YamlType::Str("42".into())
    );
    assert_eq!(
        resolve_yaml_type("0x1F", YamlSchema::Json),
        YamlType::Str("0x1F".into())
    );
    assert_eq!(
        resolve_yaml_type("0x1F", YamlSchema::Core),
        YamlType::Int(31)
    );
    assert_eq!(
        resolve_yaml_type("yes", YamlSchema::Yaml1_1),
        YamlType::Bool(true)
    );
    assert_eq!(
        resolve_yaml_type("yes", YamlSchema::Core),
        YamlType::Str("yes".into())
    );
}

// is_nan_value() provided by #[cfg(test)] impl YamlType in types.rs
