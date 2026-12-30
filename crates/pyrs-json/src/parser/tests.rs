use super::*;
use crate::to_jsonc_text;
use pyrs_ast::ast::ScalarStyle;
use pyrs_schema::types::Schema;

fn scalar_text(node: &CustomNode) -> String {
    match node {
        CustomNode::Scalar { value, .. } => value.to_string(),
        other => panic!("expected scalar, got {other:?}"),
    }
}

/// libFuzzer find (fuzz/artifacts/parse_json/crash-e039bcb…): the
/// unterminated-block-comment scanner stepped byte-wise and stopped inside
/// the trailing U+FEFF, so the next `&self.text[pos..]` slice panicked with
/// "start byte index is not a char boundary". All three dialects must now
/// return a typed error instead.
#[test]
fn truncated_comment_before_multibyte_errors_not_panics() {
    let block = "\r\r{aMNaN/*0\u{feff}";
    let line = "//\u{feff}";
    for src in [block, line] {
        assert!(from_json(src).is_err(), "strict accepted {src:?}");
        let _ = from_jsonc(src);
        let _ = from_json5(src);
    }
}

#[test]
fn escape_followed_by_multibyte_char_errors_not_panics() {
    // Regression for the char-boundary panic `hex4` used to hit: a `\u`
    // escape followed by a multibyte char made `&self.text[pos..pos+4]`
    // slice across a char boundary and abort the process (surfaced by the
    // dialect no-panic fuzz). Must now be a clean parse error. Two U+FEFF
    // (3 bytes each) after `\u` put the 4-byte read window inside the second
    // FEFF.
    let tricky = "\"\\u\u{feff}\u{feff}";
    assert!(matches!(from_json(tricky), Err(ParseError::Syntax { .. })));
}

#[test]
fn parses_all_value_kinds() {
    let n = from_json(r#"{"a":[1, -2.5, true, false, null, "s"], "e":{}, "f":[]}"#).unwrap();
    let CustomNode::Mapping { pairs, .. } = &n else {
        panic!("object")
    };
    assert_eq!(pairs.len(), 3);
    let (_, root_v) = pairs.get_index(0).unwrap();
    let CustomNode::Sequence { items, .. } = root_v else {
        unreachable!()
    };
    assert_eq!(items.len(), 6);
    assert_eq!(scalar_text(&items[0]), "1");
    assert_eq!(scalar_text(&items[1]), "-2.5");
    assert_eq!(scalar_text(&items[2]), "true");
    assert!(matches!(items[4], CustomNode::Null { .. }));
    assert_eq!(scalar_text(&items[5]), "s");
}

#[test]
fn string_styling_prevents_reinterpretation() {
    let n = from_json(r#"{"k": ["plain", "123", "true", ""]}"#).unwrap();
    let CustomNode::Mapping { pairs, .. } = &n else {
        unreachable!()
    };
    let (_, root_v) = pairs.get_index(0).unwrap();
    let CustomNode::Sequence { items, .. } = root_v else {
        unreachable!()
    };
    assert!(matches!(
        &items[0],
        CustomNode::Scalar {
            style: ScalarStyle::Plain,
            ..
        }
    ));
    // "123" and "true" must come back out as strings, never re-typed
    for item in &items[1..3] {
        assert!(matches!(
            item,
            CustomNode::Scalar {
                style: ScalarStyle::DoubleQuoted,
                ..
            }
        ));
    }
    assert!(matches!(
        &items[3],
        CustomNode::Scalar {
            style: ScalarStyle::DoubleQuoted,
            value,
            ..
        } if value.is_empty()
    ));
}

#[test]
fn numbers_keep_source_spelling() {
    for text in [
        "1e3",
        "1.0",
        "-0",
        "0E0",
        "1234567890123456789012345678901234567890123456789",
    ] {
        let n = from_json(&format!("{{\"v\": {text}}}")).unwrap();
        let CustomNode::Mapping { pairs, .. } = &n else {
            unreachable!()
        };
        let (_, v) = pairs.get_index(0).unwrap();
        assert_eq!(scalar_text(v), text);
    }
}

#[test]
fn number_grammar_is_exact() {
    for bad in [
        "01", "+1", ".5", "1.", "1e", "1e+", "-", "1.5e2.5", "00", "0x1", "1_000",
    ] {
        assert!(
            from_json(bad).is_err(),
            "must reject {bad:?} (with trailing-char or grammar error)"
        );
    }
    // single valid check to keep the failure message useful
    from_json("0").unwrap();
    from_json("-0.5e-3").unwrap();
}

#[test]
fn surrogate_pairs_combine_and_lone_surrogates_reject() {
    let n = from_json(r#""😀""#).unwrap();
    assert_eq!(scalar_text(&n), "😀");
    let n = from_json(r#""\ud83d\ude00""#).unwrap();
    assert_eq!(scalar_text(&n), "😀");
    for bad in [r#""\ud83d""#, r#""\udc00""#, r#""\ud83dA""#] {
        assert!(
            from_json(bad).is_err(),
            "must reject lone surrogate {bad:?}"
        );
    }
}

#[test]
fn structure_errors_carry_positions() {
    let e = from_json("{\n  \"a\": 1,\n  \"b\"\n}").unwrap_err();
    let ParseError::Syntax { message, line, col } = &e else {
        panic!("{e:?}")
    };
    // Error fires when `:` is expected: `ws()` has advanced past the
    // newline after `"b"`, so the failure is reported at `}` (line 4
    // 1-indexed, 0-indexed line=3, 0-indexed col=0 — `}` sits at the
    // start of its line with no leading spaces).
    assert_eq!(*line, 3);
    assert_eq!(*col, 0);
    assert!(message.contains("line 4 column 1"), "{message}");
    assert!(message.contains("`:`"), "{message}");
}

#[test]
fn duplicate_keys_last_wins_first_position() {
    let n = from_json(r#"{"a": 1, "b": 2, "a": 3}"#).unwrap();
    let CustomNode::Mapping { pairs, .. } = &n else {
        unreachable!()
    };
    assert_eq!(pairs.len(), 2);
    let (_, v0) = pairs.get_index(0).unwrap();
    assert_eq!(scalar_text(v0), "3");
    let (k1, _) = pairs.get_index(1).unwrap();
    assert!(k1.source_range().is_none()); // keys carry no ranges
}

#[test]
fn a_duplicate_key_keeps_the_notes_its_own_nodes_carried() {
    // Found by `fuzz/fuzz_targets/json_events_replay.rs`: the collapse keeps the first key node
    // and the last value, so the incoming key and the value it replaced are both dropped, and
    // every note either owned used to be dropped with it. `first` rode the replaced value and
    // `before the repeat` the incoming key; both must still reach the text.
    let text = "{\n  \"a\": 1 // first\n,\n  // before the repeat\n  \"a\": 2\n}";
    let tree = from_jsonc(text).expect("valid JSONC");
    let written = to_jsonc_text(&tree).expect("writable");
    assert!(written.contains("first"), "{written}");
    assert!(written.contains("before the repeat"), "{written}");
    // and the second round writes the same text, which is what every writer in this crate owes
    let again =
        to_jsonc_text(&from_jsonc(&written).expect("its own output re-parses")).expect("writable");
    assert_eq!(written, again);
}

#[test]
fn a_duplicate_key_keeps_the_notes_inside_the_value_it_replaces() {
    // Found by `fuzz/fuzz_targets/json_events_replay.rs` (crash-e294755f): the collapse drops
    // the earlier value outright, and a note stored anywhere inside that value went with it -
    // `notes_of` reads the node it is handed, never its children. The stream still reported
    // the notes, so the two walks disagreed about a document neither writer had to change.
    for text in [
        "{\"a\": {\"x\": 0 /* inner */}, \"a\": 1}",
        "{\"a\": [0 /* inner */], \"a\": 1}",
    ] {
        let tree = from_jsonc(text).expect("valid JSONC");
        let written = to_jsonc_text(&tree).expect("writable");
        assert!(written.contains("inner"), "{written} for {text:?}");
        let again = to_jsonc_text(&from_jsonc(&written).expect("its own output re-parses"))
            .expect("writable");
        assert_eq!(written, again, "not a fixed point for {text:?}");
    }
}

#[test]
fn a_duplicate_name_collapses_even_when_a_key_note_made_the_nodes_unequal() {
    // Found by `fuzz/fuzz_targets/json_events_replay.rs` and `json_roundtrip.rs`: a same-line
    // note on one key made the repeated name's nodes unequal, so both pairs survived - and the
    // strict writer then emitted the name twice, which a re-read folds into one. The output was
    // not a fixed point and the replay tree disagreed with the walk's.
    for text in [
        // the note introduces the second `a` (the artifact's shape)
        "{\"a\": 0, // on the key\n  \"a\": 1,\n  \"b\": 2}",
        // the note introduces the first `a`, and the repeat is clean
        "{/* on the key */ \"a\": 0, \"a\": 1, \"b\": 2}",
    ] {
        let tree = from_jsonc(text).expect("valid JSONC");
        let CustomNode::Mapping { pairs, .. } = &tree else {
            unreachable!()
        };
        assert_eq!(pairs.len(), 2, "one `a` and one `b` for {text:?}");
        let (key, value) = pairs.get_index(0).expect("first pair");
        assert_eq!(scalar_text(key), "a");
        assert_eq!(scalar_text(value), "1", "last value wins for {text:?}");
        let written = to_jsonc_text(&tree).expect("writable");
        assert!(written.contains("on the key"), "{written}");
        let strict = crate::to_json_text(&tree).expect("writable");
        assert_eq!(strict, r#"{"a":1,"b":2}"#, "{text:?}");
        assert_eq!(
            crate::to_json_text(&from_json(&strict).expect("its own output re-parses"))
                .expect("writable"),
            strict
        );
    }
}

#[test]
fn a_noted_key_between_repeats_keeps_the_last_value() {
    // Found by `fuzz/fuzz_targets/json_events_replay.rs`: the note made the two `a` keys
    // unequal, so both entries lived side by side. The next clean `a` then matched the first
    // entry and replaced its value, and the close-time fold moved the noted entry's older value
    // over it - the second-to-last value won. The newest value has to end on the name's last
    // entry, which is the one the fold ends at.
    for (text, last, len) in [
        (r#"{"a": 1, /* n */ "a": 2, "a": 3}"#, "3", 1),
        ("{\"a\": 1, \"a\": 2, /* n */ \"a\": 3, \"a\": 4}", "4", 1),
        ("{/* n */ \"a\": 1, \"a\": 2}", "2", 1),
        ("{\"a\": 1, /* n */ \"a\": 2, \"b\": 0, \"a\": 3}", "3", 2),
    ] {
        let tree = from_jsonc(text).expect("valid JSONC");
        let CustomNode::Mapping { pairs, .. } = &tree else {
            unreachable!()
        };
        assert_eq!(pairs.len(), len, "{text:?}");
        let (key, value) = pairs.get_index(0).expect("first pair");
        assert_eq!(scalar_text(key), "a", "{text:?}");
        assert_eq!(scalar_text(value), last, "last value wins for {text:?}");
        let written = to_jsonc_text(&tree).expect("writable");
        assert!(
            written.contains("n"),
            "the note survives {text:?}: {written}"
        );
        assert_eq!(
            to_jsonc_text(&from_jsonc(&written).expect("its own output re-parses"))
                .expect("writable"),
            written
        );
    }
}

#[test]
fn a_note_written_before_a_nested_map_still_collapses_its_repeat() {
    // The note sits between the colon and the `{`, so the outer `ws()` consumes it and this
    // map's first key inherits it through the pending slot instead of its own `ws()`. The
    // collapse trigger has to fire for that route too.
    let text = "{\"outer\": /* on the key */ {\"a\": 0, \"a\": 1, \"b\": 2}}";
    let tree = from_jsonc(text).expect("valid JSONC");
    let CustomNode::Mapping { pairs, .. } = &tree else {
        unreachable!()
    };
    let CustomNode::Mapping { pairs: inner, .. } = pairs.get_index(0).expect("outer pair").1 else {
        unreachable!()
    };
    assert_eq!(inner.len(), 2, "one `a` and one `b`");
    assert_eq!(scalar_text(inner.get_index(0).expect("first pair").1), "1");
    assert!(
        to_jsonc_text(&tree)
            .expect("writable")
            .contains("on the key")
    );
    assert_eq!(
        crate::to_json_text(&tree).expect("writable"),
        r#"{"outer":{"a":1,"b":2}}"#
    );
}

#[test]
fn strict_rejections() {
    for bad in [
        "",         // empty document
        "1 2",      // two top-level values
        "[1,]",     // trailing comma
        "{'a': 1}", // single quotes
        "\"a\tb\"", // raw control char in string
        "NaN",
        "Infinity",
        "{\"a\" 1}", // missing colon
        "[1 2]",     // missing comma
        "\"unterminated",
        r#"{"k":"\x41"}"#, // invalid escape
    ] {
        assert!(from_json(bad).is_err(), "must reject {bad:?}");
    }
}

/// A document whose only content is comments has no value to read, in any dialect.
///
/// `strict_rejections` asks the empty document under strict JSON alone, and nothing else asked
/// this rule when the shape was registered: the corpus input for it was a comment and nothing
/// beside it, which every dialect refuses before the target reaches its round-trip assertion.
/// That seed now carries the second half of this pairing - a comment *before* a value, which
/// reads - so the corpus reaches the target and this test is what keeps the comment-only refusal
/// asked. The dialects that carry comments are the ones where skipping whitespace and comments
/// can be confused with having found a value, so the claim is paired: skipping must not
/// manufacture a value, while a comment before a value must still read. The second half is what
/// keeps the first half from passing by rejecting comments outright.
#[test]
fn comment_only_documents_are_refused_by_every_dialect() {
    for bad in ["// nothing here", "// c", "/* x */", "# hash\n// c\n"] {
        for (dialect, result) in [
            ("json", from_json(bad)),
            ("jsonc", from_jsonc(bad)),
            ("json5", from_json5(bad)),
        ] {
            assert!(
                result.is_err(),
                "{dialect} must not read a value from {bad:?}"
            );
        }
    }
    for good in ["// c\nnull", "/* c */ null", "// c\n{\"a\": 1}"] {
        assert!(from_jsonc(good).is_ok(), "jsonc must read {good:?}");
        assert!(from_json5(good).is_ok(), "json5 must read {good:?}");
        assert!(
            from_json(good).is_err(),
            "strict JSON has no comments, so {good:?} must be refused"
        );
    }
}

#[test]
fn json5_double_quoted_line_continuation_and_quote_escape() {
    // PR #127: JSON5 allows a backslash-newline line continuation and
    // an escaped single quote inside double-quoted strings.
    let CustomNode::Scalar { value, .. } = &from_json5("\"ab\\\ncd\"").unwrap() else {
        unreachable!()
    };
    assert_eq!(&**value, "abcd");
    let CustomNode::Scalar { value, .. } = &from_json5("\"it\\'s\"").unwrap() else {
        unreachable!()
    };
    assert_eq!(&**value, "it's");
    // Strict JSON still rejects both.
    assert!(from_json("\"ab\\\ncd\"").is_err());
    assert!(from_json("\"it\\'s\"").is_err());
}

// The two spellings of a JSON5 string disagreed about a raw control byte: the single-quoted
// scanner copied through everything except CR and LF, while the double-quoted one stopped on
// every byte below 0x20 and refused it. JSON5's rule is the single-quoted one, and `pyjson5`
// answers the same way for either spelling, so this table asks all 32 C0 bytes in both quotes
// and names the two that stay refused. Strict JSON and JSONC keep RFC 8259 §7 for the same
// byte in the same place.
#[test]
fn a_json5_quoted_string_keeps_every_c0_byte_that_is_not_a_line_break() {
    for cp in 0x00..0x20_u8 {
        let raw = cp as char;
        let is_break = cp == b'\n' || cp == b'\r';
        for quote in ['"', '\''] {
            let text = format!("{quote}a{raw}b{quote}");
            match from_json5(&text) {
                Ok(CustomNode::Scalar { value, .. }) => {
                    assert!(!is_break, "{text:?} is not one line");
                    assert_eq!(&*value, format!("a{raw}b"), "{text:?}");
                }
                Ok(_) => unreachable!(),
                Err(_) => assert!(is_break, "{text:?} is content in JSON5"),
            }
        }
        let strict = format!("\"a{raw}b\"");
        assert!(from_json(&strict).is_err(), "{strict:?} must stay refused");
        assert!(from_jsonc(&strict).is_err(), "{strict:?} must stay refused");
    }

    // What the JSON5 reader takes in it can write back: the JSON5 writer escapes the control
    // byte, so the document that comes out is one line and holds the same text.
    let node = from_json5("\"a\tb\"").expect("a raw tab is content in JSON5");
    let written = crate::to_json5_text(&node).expect("writable");
    let again = from_json5(&written).expect("its own output re-parses");
    assert_eq!(scalar_text(&again), "a\tb");
}

#[test]
fn json5_accepts_unicode_whitespace() {
    // PR #128: JSON5 treats VT, FF, NBSP, the Unicode Zs separators,
    // the LS/PS line terminators and ZWNBSP (U+FEFF) as structural
    // whitespace between tokens (unquoted keys `a` / `b` are JSON5).
    let node = from_json5("{\u{a0}a\u{2007}:\u{3000}1,\u{2028}b: 2\u{feff}}").unwrap();
    let CustomNode::Mapping { pairs, .. } = &node else {
        unreachable!()
    };
    assert_eq!(pairs.len(), 2);
    let node = from_json5("{a: 1\u{0b},\u{0c}b: 2}").unwrap();
    let CustomNode::Mapping { pairs, .. } = &node else {
        unreachable!()
    };
    assert_eq!(pairs.len(), 2);
    // STRICT / JSONC keep rejecting every exotic whitespace form.
    assert!(from_json("{\u{a0}a: 1}").is_err());
    assert!(from_json("\u{0b}{}").is_err());
    assert!(from_json("\u{0c}{}").is_err());
    assert!(from_json("\u{feff}{}").is_err());
    assert!(from_jsonc("{\u{2028}\"a\": 1}").is_err());
}

#[test]
fn json5_supports_vertical_tab_and_nul_escapes() {
    // JSON5 adds `\v` (U+000B) and `\0` (U+0000) to the string
    // escape set; they must parse under JSON5 and stay rejected
    // under strict JSON.
    let CustomNode::Scalar {
        value: s,
        style: ScalarStyle::DoubleQuoted,
        ..
    } = &from_json5(r#""a\vb\0c""#).unwrap()
    else {
        unreachable!()
    };
    assert_eq!(&**s, "a\u{b}b\0c");
    // Single-quoted twin.
    let CustomNode::Scalar { value: s, .. } = &from_json5(r#"'x\vy\0z'"#).unwrap() else {
        unreachable!()
    };
    assert_eq!(&**s, "x\u{b}y\0z");
    // Strict JSON rejects both.
    assert!(from_json(r#""a\vb""#).is_err());
    assert!(from_json(r#""a\0b""#).is_err());
}

#[test]
fn json5_line_continuation_covers_every_line_terminator_in_both_quote_styles() {
    // The spec's LineTerminator set is LF, CR, CRLF, LS and PS, and a continuation removes the
    // backslash plus the whole terminator. Reading only the terminator's first byte left the
    // single-quoted path rejecting `\<CRLF>` that the double-quoted path accepted - the two
    // scanners of one dialect disagreeing is the defect this closes.
    const TERMINATORS: [(&str, &str); 5] = [
        ("LF", "\n"),
        ("CR", "\r"),
        ("CRLF", "\r\n"),
        ("LS", "\u{2028}"),
        ("PS", "\u{2029}"),
    ];
    for (name, terminator) in TERMINATORS {
        let single = format!("'x\\{terminator}y'");
        let double = format!("\"x\\{terminator}y\"");
        assert_eq!(
            scalar_text(&from_json5(&single).unwrap()),
            "xy",
            "{name} continuation, single-quoted"
        );
        assert_eq!(
            scalar_text(&from_json5(&double).unwrap()),
            "xy",
            "{name} continuation, double-quoted"
        );
    }
    // Strict JSON has no line continuation: the backslash-terminator pair stays a rejection, and
    // the guard that removed the byte-level arm must not have widened it.
    assert!(from_json("\"x\\\ny\"").is_err());
    assert!(from_jsonc("\"x\\\r\ny\"").is_err());
    // A terminator still ends the document's string when it is not escaped.
    assert!(from_json5("'x\ny'").is_err());
}

/// A JSON string spelled like an integer past the resolvers' parse keeps its quotes.
///
/// Core answers `Str` for a digit run too long to fit an `i64`, and JSON puts no bound on an
/// integer literal, so a projection that wrote it plain turned a `str` into a number on the way
/// back out (libFuzzer `json_roundtrip` crash-09341b75).
#[test]
fn a_string_too_long_for_the_resolver_still_leaves_as_a_string() {
    let big = "\"9999999999999999999\"";
    let node = from_json(big).expect("a quoted digit run is a JSON string");
    let CustomNode::Scalar { style, .. } = &node else {
        unreachable!()
    };
    assert_eq!(*style, ScalarStyle::DoubleQuoted, "quoted in, quoted out");
    assert_eq!(
        crate::to_json_text(&node).expect("a string root writes"),
        big,
        "and it leaves as the string it was"
    );
    // The predicate claims JSON's number grammar, so it is asked of that grammar's edges.
    for (text, is_number) in [
        ("0", true),
        ("00", false),
        ("-1", true),
        ("+1", false),
        ("1e5", true),
        ("1.5e-3", true),
        ("1.", false),
        ("9999999999999999999", true),
        ("1_0", false),
    ] {
        assert_eq!(json_number_text(text), is_number, "{text}");
    }
}

#[test]
fn json5_does_not_hand_the_reader_a_string_it_would_trim_away() {
    // The JSON5 projection resolves a plain scalar through `resolve_json_type`, which trims
    // with Unicode rules, so a string whose text starts or ends with a non-ASCII space went
    // out plain and came back as something else - `load_json5` answered `{None: 1}` for a
    // quoted U+2028 key. The character is built from its code point, and the escape from two
    // pieces, so no tool rewrites the sequence under test.
    let space = char::from_u32(0x2028).unwrap();
    let esc = concat!("\\", "u");
    let doc = alloc::format!("{{ a: \"{esc}2028{esc}0041\" }}");
    let CustomNode::Mapping { pairs, .. } = &from_json5(&doc).unwrap() else {
        unreachable!()
    };
    let (_, value) = pairs.iter().next().unwrap();
    let CustomNode::Scalar {
        value: text, style, ..
    } = value
    else {
        unreachable!()
    };
    assert_eq!(*style, ScalarStyle::DoubleQuoted, "quoted in, quoted out");
    let chars: alloc::vec::Vec<char> = text.chars().collect();
    assert_eq!(chars, alloc::vec![space, 'A']);

    // The value that is nothing but such a character is the shape that became null.
    let only = alloc::format!("{{ a: \"{esc}2028\" }}");
    let CustomNode::Mapping { pairs, .. } = &from_json5(&only).unwrap() else {
        unreachable!()
    };
    let (_, value) = pairs.iter().next().unwrap();
    let CustomNode::Scalar {
        value: text, style, ..
    } = value
    else {
        unreachable!()
    };
    assert!(
        !matches!(style, ScalarStyle::Plain),
        "{text:?} went out plain"
    );
    assert_eq!(text.chars().count(), 1);
    assert_eq!(text.chars().next().unwrap(), space);
}

#[test]
fn json5_accepts_escaped_characters_in_an_unquoted_key() {
    // JSON5's Identifier is ES5 `IdentifierName`, which allows a UnicodeEscapeSequence in any
    // identifier position and does not re-validate what it decodes to. The reference agrees:
    // the escaped forms of a digit, a dollar sign and a dot are all legal keys, even though the
    // literal characters could not start an identifier.
    //
    // The escape is spelled in two pieces because `ESC` plus four digits is the very sequence
    // under test, and a source file that writes it directly is hard to tell apart from the
    // document the reader must accept.
    const ESC: &str = concat!("\\", "u");
    let keys = |node: &CustomNode| -> Vec<String> {
        match node {
            CustomNode::Mapping { pairs, .. } => pairs.keys().map(scalar_text).collect(),
            other => panic!("expected a mapping, got {other:?}"),
        }
    };
    let escaped_key = |digits: &str| format!("{{{ESC}{digits}: 1}}");

    assert_eq!(keys(&from_json5(&escaped_key("0061")).unwrap()), vec!["a"]);
    assert_eq!(keys(&from_json5(&escaped_key("0031")).unwrap()), vec!["1"]);
    assert_eq!(keys(&from_json5(&escaped_key("0024")).unwrap()), vec!["$"]);
    assert_eq!(keys(&from_json5(&escaped_key("002E")).unwrap()), vec!["."]);
    // An escape mid-name, and a name that mixes literal and escaped characters.
    assert_eq!(
        keys(&from_json5(&format!("{{a{ESC}0062: 1}}")).unwrap()),
        vec!["ab"]
    );
    assert_eq!(
        keys(&from_json5(&format!("{{{ESC}0041b: 1}}")).unwrap()),
        vec!["Ab"]
    );
    // Not a Unicode scalar, fewer than four digits, and escapes that are not identifier escapes.
    assert!(from_json5(&escaped_key("D800")).is_err());
    assert!(from_json5(&escaped_key("00")).is_err());
    assert!(from_json5(&format!("{{{ESC}{{41}}: 1}}")).is_err());
    assert!(from_json5(r"{\x41: 1}").is_err());
    // The narrower dialects have no unquoted keys, so an escaped key is not a way in.
    assert!(from_jsonc(&escaped_key("0061")).is_err());
    assert!(from_json(&escaped_key("0061")).is_err());
    // Whatever the writer makes of a decoded key, the reader reads it back as the same map, and
    // the second emission does not move - the fixed point the round-trip tier insists on.
    let once = crate::to_json5_text(&from_json5(&escaped_key("002E")).unwrap()).unwrap();
    assert_eq!(keys(&from_json5(&once).unwrap()), vec!["."]);
    assert_eq!(
        crate::to_json5_text(&from_json5(&once).unwrap()).unwrap(),
        once
    );
}

#[test]
fn json5_supports_the_two_digit_hex_escape() {
    // The spec's EscapeSequence list includes `\x` followed by exactly two hex digits, so a
    // decoded value never leaves U+0000..=U+00FF. Found by reading the spec against the
    // reference: pyjson5 gives `{'a': 'A'}` for `{a: '\x41'}` while this reader reported
    // "invalid escape sequence" - although `\v`, `\0` and the line continuation were here.
    assert_eq!(scalar_text(&from_json5(r#""A\x7eZ""#).unwrap()), "A~Z");
    assert_eq!(scalar_text(&from_json5(r#"'caf\xE9'"#).unwrap()), "café");
    // Exactly two digits: a third hex-looking character is ordinary text, not part of it.
    assert_eq!(scalar_text(&from_json5(r#""\x410""#).unwrap()), "A0");
    // Control characters arrive as characters, not as the line break they spell.
    assert_eq!(scalar_text(&from_json5(r#""a\x0Ab""#).unwrap()), "a\nb");
    assert_eq!(scalar_text(&from_json5(r#""a\x00b""#).unwrap()), "a\0b");
    // The digits are accumulated one byte at a time because `from_str_radix` accepts a leading
    // sign, which would make `\x+1` a valid escape; and the tail cases are typed rejections.
    assert!(from_json5(r#""\x+1""#).is_err());
    assert!(from_json5(r#""\x4""#).is_err());
    assert!(from_json5(r#""\xZZ""#).is_err());
    assert!(from_json5("\"\\x").is_err());
    // A malformed escape straddling a multibyte character must not reach a char-boundary
    // slice - the sibling of the #153 crashes that `hex4` documents.
    assert!(from_json5("\"\\xé").is_err());
    // Neither strict JSON nor JSONC unlocks it.
    assert!(from_json(r#""\x41""#).is_err());
    assert!(from_jsonc(r#""\x41""#).is_err());
    // The decoded value writes back as JSON5 that this reader accepts, and it settles.
    let once = crate::to_json5_text(&from_json5(r#""A\x7eZ""#).unwrap()).unwrap();
    assert_eq!(scalar_text(&from_json5(&once).unwrap()), "A~Z");
    assert_eq!(
        crate::to_json5_text(&from_json5(&once).unwrap()).unwrap(),
        once
    );
}

#[test]
fn json5_trailing_commas() {
    // JSON5 unlocks trailing commas in both arrays and objects.
    let arr = from_json5("[1, 2, 3,]").unwrap();
    assert!(matches!(arr, CustomNode::Sequence { .. }));
    let obj = from_json5(r#"{"a": 1, "b": 2,}"#).unwrap();
    let CustomNode::Mapping { pairs, .. } = &obj else {
        unreachable!()
    };
    assert_eq!(pairs.len(), 2);
}

#[test]
fn the_whitespace_guard_never_declines_what_the_loop_would() {
    // `ws` answers "nothing to skip" without calling `ws_extended`. That is sound only while
    // the loop's byte set stays inside the guard's, so ask both the same question over every
    // byte a token boundary can present, in every dialect that changes the answer, and require
    // the same position and the same number of pending notes afterwards.
    let mut cases: Vec<(JsonParseOptions, String)> = Vec::new();
    for opts in [
        JsonParseOptions::STRICT,
        JsonParseOptions::JSONC,
        JsonParseOptions::JSON5,
    ] {
        for byte in 0u8..=0x7f {
            cases.push((opts, format!("{}1", char::from(byte))));
        }
        // JSON5's high-byte separation - NBSP, a U+2000 separator, LS/PS, the BOM - and one
        // high character that is not separation at all, which the loop declines and the guard
        // over-calls for. Over-calling is the safe direction: it cannot move a position.
        for ch in [
            '\u{a0}', '\u{2000}', '\u{2028}', '\u{2029}', '\u{feff}', 'é',
        ] {
            cases.push((opts, format!("{ch}1")));
        }
        // The `/` answer depends on the flag and on what follows it, so both comment forms
        // and the bare slash are here.
        for head in ["//x\n", "/*x*/", "/x"] {
            cases.push((opts, format!("{head}1")));
        }
    }
    for (opts, src) in cases {
        let guarded = {
            let mut p = whitespace_probe(&src, opts);
            p.ws();
            (p.pos, p.pending_comment.len())
        };
        let direct = {
            let mut p = whitespace_probe(&src, opts);
            p.ws_extended();
            (p.pos, p.pending_comment.len())
        };
        assert_eq!(guarded, direct, "{src:?} under {opts:?}");
    }
}

/// The byte-level JSON5 whitespace table restated over whole code points: the 6 ASCII
/// members (tab, LF, VT, FF, CR, space) plus the 18 non-ASCII `White_Space` characters
/// other than NEL and U+FEFF.
fn byte_table_accepts(ch: char) -> bool {
    let mut buf = [0u8; 4];
    matches!(
        ch.encode_utf8(&mut buf).as_bytes(),
        [0x09]
            | [0x0a]
            | [0x0b]
            | [0x0c]
            | [0x0d]
            | [0x20]
            | [0xC2, 0xA0]
            | [0xE1, 0x9A, 0x80]
            | [0xE2, 0x80, 0x80..=0x8A | 0xA8 | 0xA9 | 0xAF]
            | [0xE2, 0x81, 0x9F]
            | [0xE3, 0x80, 0x80]
            | [0xEF, 0xBB, 0xBF]
    )
}

/// The direct reader matches whole UTF-8 byte sequences rather than stepping by code
/// point, so a single missing or extra sequence would silently change which documents
/// are accepted. Ask the byte table and `is_json5_ws` the same question over every
/// Unicode scalar value: 25 code points (6 ASCII + 19 non-ASCII), no NEL, no U+001C..1F.
#[test]
fn the_byte_table_is_exactly_is_json5_ws_for_every_code_point() {
    let mut accepted = 0usize;
    for cp in 0u32..0x110000 {
        let Some(ch) = char::from_u32(cp) else {
            continue;
        };
        assert_eq!(
            byte_table_accepts(ch),
            is_json5_ws(ch),
            "U+{cp:04X} disagrees between the byte table and is_json5_ws"
        );
        accepted += usize::from(byte_table_accepts(ch));
    }
    assert_eq!(accepted, 25);
}

/// A parser positioned at the start of `src`, with nothing read yet - the state both halves of
/// the guard-equivalence test above need.
fn whitespace_probe(src: &str, opts: JsonParseOptions) -> Parser<'_> {
    Parser {
        s: src.as_bytes(),
        text: src,
        pos: 0,
        depth: 0,
        max_depth: DEFAULT_MAX_DEPTH,
        allow_comments: opts.allow_comments,
        allow_trailing_commas: opts.allow_trailing_commas,
        allow_single_quoted: opts.allow_single_quoted,
        allow_unquoted_keys: opts.allow_unquoted_keys,
        allow_json5_numbers: opts.allow_json5_numbers,
        duplicate_keys: opts.duplicate_keys,
        pending_comment: Vec::new(),
        inline_comments: 0,
    }
}

#[test]
fn json5_single_quoted_strings() {
    let v = from_json5("'hi'").unwrap();
    match &v {
        CustomNode::Scalar { value, .. } => assert_eq!(value.as_ref(), "hi"),
        other => panic!("{other:?}"),
    }
    // Escapes still work in single-quoted strings.
    let v = from_json5(r#"'a\nb'"#).unwrap();
    match &v {
        CustomNode::Scalar { value, .. } => assert_eq!(value.as_ref(), "a\nb"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn json5_single_quoted_runs_stop_only_where_the_decoding_loop_stopped() {
    // The scanner bulk-copies up to the next byte that needs a decision. Multi-byte text must
    // arrive as one slice, and the stop set must be the bytes it always was: a control
    // character is legal content in this dialect, so the run copies *through* one, while a
    // line terminator and the end of input still end the string as errors.
    let obj = from_json5("{ 'a\\tb\u{1}c': 'héllo — 名前', 'd': '尾' }").unwrap();
    let CustomNode::Mapping { pairs, .. } = &obj else {
        unreachable!()
    };
    let got: Vec<(String, String)> = pairs
        .iter()
        .map(|(k, v)| match (k, v) {
            (CustomNode::Scalar { value: k, .. }, CustomNode::Scalar { value: v, .. }) => {
                (k.to_string(), v.to_string())
            }
            _ => unreachable!(),
        })
        .collect();
    assert_eq!(
        got,
        vec![
            ("a\tb\u{1}c".to_string(), "héllo — 名前".to_string()),
            ("d".to_string(), "尾".to_string()),
        ]
    );

    for bad in ["{'a': 'é", "{'a': 'é\n'}", "['尾"] {
        assert!(
            matches!(from_json5(bad), Err(ParseError::Syntax { .. })),
            "{bad:?} parsed instead of rejecting"
        );
    }
}

#[test]
fn json5_unquoted_identifier_keys() {
    let obj = from_json5("{a: 1, _b2: 2, $c: 3}").unwrap();
    let CustomNode::Mapping { pairs, .. } = &obj else {
        unreachable!()
    };
    let keys: Vec<String> = pairs
        .iter()
        .map(|(k, _)| match k {
            CustomNode::Scalar { value, .. } => value.to_string(),
            _ => unreachable!(),
        })
        .collect();
    assert_eq!(keys, vec!["a", "_b2", "$c"]);
}

#[test]
fn json5_unicode_identifier_keys() {
    // PR #129: unquoted keys accept the full Unicode ID_Start / ID_Continue
    // set (via unicode-ident), not just ASCII. Devanagari `\u0939` etc.
    // exercise combining marks (ID_Continue) mid-identifier.
    let obj = from_json5("{é: 1, 名: 2, हिन्दी: 3, Ωmega: 4}").unwrap();
    let CustomNode::Mapping { pairs, .. } = &obj else {
        unreachable!()
    };
    let keys: Vec<String> = pairs
        .iter()
        .map(|(k, _)| match k {
            CustomNode::Scalar { value, .. } => value.to_string(),
            _ => unreachable!(),
        })
        .collect();
    assert_eq!(keys, vec!["é", "名", "हिन्दी", "Ωmega"]);
    // STRICT / JSONC still require quoting for a non-ASCII key.
    assert!(from_json("{é: 1}").is_err());
    assert!(from_jsonc("{\"é\": 1, é: 2}").is_err());
}

#[test]
fn the_key_position_error_names_what_the_dialect_accepts() {
    let syntax = |e: ParseError| match e {
        ParseError::Syntax { message, .. } => message,
        other => panic!("expected a syntax error, got {other:?}"),
    };
    // A leading digit is not `ID_Start`, so every dialect refuses `{1: 2}` - but only the
    // narrow ones may say a quote was required, because JSON5's key position also takes a
    // bare identifier. Both walks read the same flags, so both must answer per dialect.
    let json5: Vec<String> = vec![
        syntax(from_json5("{1: 2}").unwrap_err()),
        syntax(parse_stream_with_options("{1: 2}", JsonParseOptions::JSON5).unwrap_err()),
    ];
    for message in &json5 {
        assert!(
            message.contains("bare identifier") && !message.contains("expected a quoted"),
            "JSON5 accepts an unquoted key, so its refusal must not demand quotes: {message}"
        );
    }
    for message in [
        syntax(from_json("{1: 2}").unwrap_err()),
        syntax(from_jsonc("{1: 2}").unwrap_err()),
        syntax(parse_stream_with_options("{1: 2}", JsonParseOptions::STRICT).unwrap_err()),
    ] {
        assert!(
            message.contains("expected a quoted object key"),
            "strict JSON and JSONC do require quoting: {message}"
        );
    }
}

#[test]
fn json5_combines_all_dialect_axes() {
    // Single fixture that would be rejected by every narrower dialect
    // but parses cleanly under JSON5: trailing comma, comments,
    // single-quoted key + value, unquoted key.
    let src = "{
            // leading comment
            a: 'alpha',
            \"b\": 2, // trailing comment
        }";
    let obj = from_json5(src).unwrap();
    let CustomNode::Mapping { pairs, .. } = &obj else {
        unreachable!()
    };
    assert_eq!(pairs.len(), 2);
}

#[test]
fn json5_rejects_are_isolated_to_their_flags() {
    // Turning a specific flag off restores the strict rejection on
    // that axis; the other two JSON5 features still work.
    let opts = JsonParseOptions {
        allow_trailing_commas: false,
        ..JsonParseOptions::JSON5
    };
    assert!(from_json_with_options("[1,]", opts).is_err());
    let opts2 = JsonParseOptions {
        allow_unquoted_keys: false,
        ..JsonParseOptions::JSON5
    };
    assert!(from_json_with_options("{a: 1}", opts2).is_err());
}

#[test]
fn max_depth_is_enforced() {
    let deep = format!("{}{}", "[".repeat(10), "]".repeat(10));
    from_json_with_max_depth(&deep, 5).unwrap_err();
    from_json_with_max_depth(&deep, 20).unwrap();
}

#[test]
fn jsonc_accepts_line_and_block_comments() {
    // Dialect opt-in lets `// ...` and `/* ... */` ride anywhere
    // whitespace is legal. Same AST as the equivalent strict JSON.
    let strict = r#"{"a": 1, "b": [2, 3]}"#;
    let jsonc = r#"{
            // leading note
            "a": 1, /* mid */
            "b": [
                // inside array
                2,
                3  // trailing on same line, no comma
            ]
            /* footer */
        }"#;
    let want = from_json(strict).unwrap();
    let got = from_jsonc(jsonc).unwrap();
    // `want` and `got` differ only in that `strict` never sees the
    // `,` before `]` — but the shape (values, order) is identical.
    // Re-serialize to compare semantically.
    let a = crate::to_json_text(&want).unwrap();
    let b = crate::to_json_text(&got).unwrap();
    assert_eq!(a, b);
}

#[test]
fn jsonc_file_leading_comment_stays_on_the_root() {
    // A standalone note on line 1 belongs to the root container
    // (mirroring the writer's `emit_root_leading`), not to the first
    // member: it must survive re-parse on an empty container and keep
    // the JSONC/JSON5 writer output a fixed point.
    let round = |src: &str| crate::to_jsonc_text(&from_jsonc(src).unwrap()).unwrap();
    assert_eq!(round("// A\n{}"), "// A\n{}");
    let once = round("// A\n{\"k\": 1}");
    assert!(once.starts_with("// A\n"), "{once}");
    assert_eq!(round(&once), once);
    // JSON5 rides the same root-attachment path.
    let round5 = |src: &str| crate::to_json5_text(&from_json5(src).unwrap()).unwrap();
    assert_eq!(round5("// A\n{}"), "// A\n{}");
}

#[test]
fn jsonc_comment_text_is_written_trimmed() {
    // The parser stores comment bodies trimmed; the writer must emit
    // them trimmed too, or `//  spaced  ` would oscillate trailing
    // whitespace across passes (the fixed point demands a stable
    // spelling from the first emit onward).
    let got = crate::to_jsonc_text(&from_jsonc("//   spaced   \n{}").unwrap()).unwrap();
    assert_eq!(got, "// spaced\n{}");
    let again = crate::to_jsonc_text(&from_jsonc(&got).unwrap()).unwrap();
    assert_eq!(again, got);
}

#[test]
fn jsonc_still_rejects_trailing_commas_and_multi_root() {
    // Trailing commas remain a hard error even under JSONC — the
    // accepted language is JSON + comments, not JSON5.
    assert!(from_jsonc(r#"[1, 2,]"#).is_err());
    assert!(from_jsonc("1 2").is_err());
    assert!(from_jsonc("NaN").is_err());
}

#[test]
fn strict_rejects_comments_but_jsonc_accepts_them() {
    let src = "{\"a\": 1 /* note */}";
    assert!(
        from_json(src).is_err(),
        "strict mode must reject block comments"
    );
    assert!(from_jsonc(src).is_ok());
}

#[test]
fn unterminated_block_comment_is_treated_as_trailing_content() {
    // The JSONC scanner bails silently on an unterminated block, so
    // the outer parser falls through to the normal "trailing
    // characters after the JSON value" rejection with a stable
    // position instead of hanging on a slice-out-of-bounds.
    let err = from_jsonc("1 /* unterminated").unwrap_err();
    assert!(format!("{err:?}").contains("trailing"), "{err:?}");
}

#[test]
fn resolved_types_match_json_semantics() {
    // Plain scalars produced by the parser resolve back through the
    // core schema to the same JSON types (round trip in the AST).
    // `null` is the exception: the parser emits a dedicated `Null` AST
    // variant rather than a plain scalar with the text "null".
    let n_null = from_json("null").unwrap();
    assert!(matches!(n_null, CustomNode::Null { .. }));
    let cases = [
        ("42", Schema::Core),
        ("-1.5", Schema::Core),
        ("1e3", Schema::Core),
        ("true", Schema::Core),
        ("false", Schema::Core),
    ];
    for (text, schema) in cases {
        let n = from_json(text).unwrap();
        let CustomNode::Scalar {
            value,
            style: ScalarStyle::Plain,
            ..
        } = &n
        else {
            panic!("{text} should be a plain scalar: {n:?}")
        };
        assert_eq!(value.as_ref(), text);
        // resolves to a non-string JSON primitive
        assert!(!matches!(
            schema.resolve(value),
            pyrs_schema::types::YamlType::Str(_)
        ));
    }
}

// ------ JSON5 numeric forms (PR #120) -------------------------------------

#[test]
fn json5_parses_hexadecimal_leading_plus_and_dots() {
    // Each of these is invalid strict JSON but a legal JSON5 number.
    // The parser keeps the source slice verbatim so #121's writer can
    // reproduce the exact spelling; here we only assert acceptance and
    // the preserved text on the plain scalar.
    for src in ["0xDECAF", "+7", ".5", "5.", "-0x1F", "0XFF", "+.25"] {
        let n = from_json5(src).unwrap_or_else(|e| panic!("{src} should parse as JSON5: {e:?}"));
        let CustomNode::Scalar {
            value,
            style: ScalarStyle::Plain,
            ..
        } = &n
        else {
            panic!("{src} should be a plain scalar: {n:?}")
        };
        assert_eq!(value.as_ref(), src, "{src} spelling not preserved");
    }
}

/// Spellings that decide whether the guard is sound: the ones that made #312, whitespace-padded
/// variants of them, and text that merely looks numeric. Split on `|`, so the empty leading and
/// trailing fields are the empty string - a case that matters, see the scoped assertion below.
const JSON5_CORPUS: &str = "|Infinity|+Infinity|-Infinity|NaN|nan|0x1F|5.|-5.|+7|1e3|-0|.5| Infinity |\tNaN|\u{a0}Infinity|\u{2009}NaN|\u{feff}.5|\u{2028}-5.|port|host|yes|index|nation|2024-01-01|0.1.2|null|true|~|a|-one|.com|N/A|9 lives|12 Orchard Rd|é|Ελλάδα|-|+|.| |";

#[test]
fn json5_guard_is_a_sound_superset() {
    // The filter may skip the resolver only where the resolver would have answered "string" - within
    // the domain it is ever asked about. `quoted_or_plain` short-circuits on `needs_quotes`, so text the
    // core schema already resolves never reaches the guard and needs no cover; asserting the unscoped
    // superset would have been a claim about a function that is never called that way. The empty string
    // is exactly that case: `""` is a null under both profiles and is quoted before the guard runs.
    for text in JSON5_CORPUS.split('|') {
        if needs_quotes(text) {
            continue;
        }
        let guarded = json5_could_be_typed(text);
        let typed = !matches!(Schema::Json5.resolve(text), YamlType::Str(_));
        assert!(
            !typed || guarded,
            "{text:?} resolves to a value but the guard skipped it"
        );
    }
}

#[test]
fn the_guard_changes_no_strings_verdict() {
    // The claim the guard exists to make is not "fewer calls" but "the same output, for fewer calls",
    // so it is asserted against the unguarded expression case by case. Compared as debug text because
    // `CustomNode`'s equality deliberately ignores style and notes (a noted key must still match a plain
    // one) and style is precisely what this function decides.
    for text in JSON5_CORPUS.split('|') {
        let guarded = quoted_or_plain(Cow::Borrowed(text));
        let unguarded =
            if needs_quotes(text) || !matches!(Schema::Json5.resolve(text), YamlType::Str(_)) {
                CustomNode::double_quoted_scalar(text.to_string())
            } else {
                CustomNode::plain_scalar(text.to_string())
            };
        assert_eq!(format!("{guarded:?}"), format!("{unguarded:?}"), "{text:?}");
    }
}

#[test]
fn a_json_string_spelling_a_json5_number_keeps_its_type_in_every_reader() {
    // #312's other direction, and the reason `quoted_or_plain` asks the widest resolver. The core
    // schema reads `Infinity` as a string, so the plain spelling used to survive into the hub - and
    // the JSON5 reader then resolved it as a number, giving one document two types depending on
    // which loader read it. A quoted JSON string is a string in every dialect of the family.
    for word in ["Infinity", "-Infinity", "+Infinity"] {
        let src = format!("[\"{word}\"]");
        for node in [from_json(&src), from_jsonc(&src), from_json5(&src)] {
            let CustomNode::Sequence { items, .. } = node.unwrap() else {
                unreachable!()
            };
            assert!(
                matches!(
                    &items[0],
                    CustomNode::Scalar {
                        style: ScalarStyle::DoubleQuoted,
                        ..
                    }
                ),
                "{word} must land quoted, got {:?}",
                items[0]
            );
            assert_eq!(scalar_text(&items[0]), word);
        }
    }
    // A number spelled the same way is still a number - quoting is what separates them, not a
    // different representation of the same thing.
    let CustomNode::Sequence { items, .. } = &from_json5("[Infinity]").unwrap() else {
        unreachable!()
    };
    assert_eq!(scalar_text(&items[0]), ".inf");
}

#[test]
fn json5_parses_infinity_and_nan_into_a_number_the_hub_can_carry() {
    // #312. The projection this parser feeds is YAML text, and YAML's core schema resolves
    // `.inf` / `-.inf` / `.nan` as floats but the words `Infinity` and `NaN` as strings. Storing
    // the source word therefore changed the value's type for every consumer that re-read the hub,
    // while `load_json5` - which resolves in memory - was right. The two disagreeing paths is the
    // defect; the hub spelling is the fix, and the JSON5 token is restored by the writer from the
    // resolved value (see `writer::tests`).
    for (src, hub, want) in [
        ("Infinity", ".inf", Ok(f64::INFINITY)),
        ("+Infinity", ".inf", Ok(f64::INFINITY)),
        ("-Infinity", "-.inf", Ok(f64::NEG_INFINITY)),
        ("NaN", ".nan", Err("")),
    ] {
        let n = from_json5(src).unwrap_or_else(|e| panic!("{src}: {e:?}"));
        let CustomNode::Scalar {
            value,
            style: ScalarStyle::Plain,
            ..
        } = &n
        else {
            panic!("{src} should be a plain scalar: {n:?}")
        };
        assert_eq!(value.as_ref(), hub, "{src} did not reach the hub spelling");
        match (
            pyrs_schema::types::Schema::Core.resolve(value.as_ref()),
            want,
        ) {
            (pyrs_schema::types::YamlType::Float(f), Ok(want)) => {
                assert_eq!(f, want, "{src} resolved to the wrong float")
            }
            (pyrs_schema::types::YamlType::Float(f), Err(_)) => {
                assert!(f.is_nan(), "{src} should resolve to NaN, got {f}")
            }
            other => panic!("{src} should resolve to a float, got {other:?}"),
        }
    }
}

#[test]
fn json5_rejects_bad_hex_and_bare_dot() {
    // `0x` with no digits, and a lone `.`, are still errors.
    assert!(from_json5("0x").is_err());
    assert!(from_json5(".").is_err());
    assert!(from_json5("+.").is_err());
}

#[test]
fn strict_and_jsonc_still_reject_json5_numbers() {
    // Dialect gate: hex / leading `+` / leading `.` / `Infinity` /
    // `NaN` stay rejected outside JSON5 so the RFC 8259 contract is
    // byte-for-byte unchanged.
    for src in ["0x1F", "+7", ".5", "Infinity", "NaN"] {
        assert!(from_json(src).is_err(), "{src} must be invalid strict JSON");
        assert!(from_jsonc(src).is_err(), "{src} must be invalid JSONC");
    }
}

#[test]
fn a_run_of_same_line_comments_keeps_every_note() {
    // Issue #361. Two comments sharing a line used to compete for the single inline slot and each
    // overwrote the last, so `{/* a *//* b */}` reached the AST with one note - which is how the
    // compact writer lost comments on re-reading its own output. Measured placement after the fix:
    // both notes on the value's leading list in source order, inline slot empty.
    let ast = crate::from_jsonc("{\n\"k\": 1 /* unit */ /* owner */\n}").unwrap();
    let pyrs_ast::ast::CustomNode::Mapping { pairs, .. } = &ast else {
        panic!("an object was expected")
    };
    let (_, value) = pairs.iter().next().expect("one pair");
    let notes: Vec<&str> = value
        .leading_comments()
        .iter()
        .map(|c| c.text.as_ref())
        .collect();
    assert_eq!(
        notes,
        ["unit", "owner"],
        "the run of same-line notes did not survive"
    );
    assert_eq!(value.comment().map(|c| c.text.as_ref()), None);
    // A lone same-line comment is the spelling a human writes, and still owns the inline slot.
    let one = crate::from_jsonc("{\n\"k\": 1 // port\n}").unwrap();
    let pyrs_ast::ast::CustomNode::Mapping { pairs, .. } = &one else {
        panic!("an object was expected")
    };
    let (_, value) = pairs.iter().next().expect("one pair");
    assert_eq!(value.comment().map(|c| c.text.as_ref()), Some("port"));
    assert!(value.leading_comments().is_empty());
}

#[test]
fn json5_rejects_leading_zeros_exactly_like_strict() {
    // The reversal of a decision that was pinned in the wrong direction: JSON5 permits `0x` and
    // `.5` and `5.`, but its decimal integer is `0 | NonZeroDigit DigitalDigits?`. `pyjson5`
    // rejects every case below, and so does the corpus file `n_number_with_leading_zero.json`.
    for src in ["07", "012", "-01", "-012", "+07"] {
        assert!(
            from_json5(src).is_err(),
            "{src} is not a JSON5 number: leading zero"
        );
        assert!(
            from_json(src).is_err(),
            "{src} must stay invalid strict JSON"
        );
    }
    // The two `0`-prefixed forms that ECMAScript has but JSON5's grammar does
    // not: the reference implementation rejects these too, so the only latitude
    // this parser keeps on the zero prefix is hexadecimal.
    for src in ["0o17", "0b101", "-0o17", "0O17"] {
        assert!(
            from_json5(src).is_err(),
            "{src} is not a JSON5 number: no octal or binary prefix in the grammar"
        );
    }
    // What the zero prefix *may* legally do: stand alone, take a fraction or exponent, or be the
    // start of a hexadecimal literal that JSON5 does allow.
    for src in ["0", "-0", "0.5", "0e1", "0E+1", "0x0", "0XFF", "-0x1F"] {
        assert!(
            from_json5(src).is_ok(),
            "{src} must stay valid JSON5: {:?}",
            from_json5(src).err()
        );
    }
}

// --- the tree-free event stream -----------------------------------------

/// One event reduced to what a caller can compare: its kind, its text, and no position.
fn shape(event: &StreamEvent<'_>) -> String {
    match &event.event_type {
        StreamEventType::StreamStart => "stream-start".into(),
        StreamEventType::StreamEnd => "stream-end".into(),
        StreamEventType::DocumentStart => "document-start".into(),
        StreamEventType::DocumentEnd => "document-end".into(),
        StreamEventType::MappingStart {
            anchor,
            tag,
            flow: _,
        } => {
            format!("mapping-start[{anchor:?},{tag:?}]")
        }
        StreamEventType::MappingEnd => "mapping-end".into(),
        StreamEventType::SequenceStart {
            anchor,
            tag,
            flow: _,
        } => {
            format!("sequence-start[{anchor:?},{tag:?}]")
        }
        StreamEventType::SequenceEnd => "sequence-end".into(),
        StreamEventType::Scalar {
            value,
            style,
            anchor,
            tag,
        } => {
            assert!(
                anchor.is_none() && tag.is_none(),
                "a JSON scalar cannot own an anchor or a tag: {value}"
            );
            format!("scalar[{style:?}]={value}")
        }
        StreamEventType::Alias { name } => panic!("JSON has no alias: {name}"),
        StreamEventType::Comment {
            text,
            owns_line,
            owner,
        } => {
            format!("comment[owns_line={owns_line},owner={owner:?}]={text}")
        }
    }
}

/// Replay through the public reader. A stream this crate produced is well-formed by
/// construction, so a refusal here is the defect rather than a case to tolerate; the reader's
/// own refusals are tested by `a_malformed_stream_is_refused_rather_than_guessed`.
fn fold(events: &[StreamEvent<'_>]) -> CustomNode {
    from_events(events).expect("a stream this crate wrote replays")
}

/// The same tree with every note slot emptied.
///
/// `CustomNode`'s equality does compare decorations — only `source_range` is excluded — so a
/// replay that cannot report which node owns a same-line note needs this to be asked about what
/// both routes do settle: structure, order, values and styles.
fn undecorated(node: &CustomNode) -> CustomNode {
    match node {
        CustomNode::Scalar {
            value,
            style,
            chomping,
            block_indent,
            ..
        } => CustomNode::Scalar {
            value: value.clone(),
            style: *style,
            chomping: *chomping,
            block_indent: *block_indent,
            meta: pyrs_ast::ast::NodeMeta::default(),
        },
        CustomNode::Mapping {
            pairs, flow_style, ..
        } => CustomNode::Mapping {
            pairs: pairs
                .iter()
                .map(|(name, value)| (undecorated(name), undecorated(value)))
                .collect(),
            flow_style: *flow_style,
            meta: pyrs_ast::ast::NodeMeta::default(),
        },
        CustomNode::Sequence {
            items, flow_style, ..
        } => CustomNode::Sequence {
            items: items.iter().map(undecorated).collect(),
            flow_style: *flow_style,
            meta: pyrs_ast::ast::NodeMeta::default(),
        },
        other => other.clone(),
    }
}

/// Every note a tree carries, as text and standalone flag, in node order.
///
/// The tree's flag is the placement: `true` means the note rides the node's leading list, and
/// the node's inline slot is the one note that does not.
fn tree_notes(node: &CustomNode, into: &mut Vec<(String, bool)>) {
    if let Some(comment) = node.comment() {
        into.push((comment.text.to_string(), comment.standalone));
    }
    for comment in node.leading_comments() {
        into.push((comment.text.to_string(), comment.standalone));
    }
    match node {
        CustomNode::Mapping { pairs, .. } => {
            for (name, value) in pairs.iter() {
                tree_notes(name, into);
                tree_notes(value, into);
            }
        }
        CustomNode::Sequence { items, .. } => {
            for item in items {
                tree_notes(item, into);
            }
        }
        _ => {}
    }
}

/// Every note a stream reports, as text, the source fact and the owner.
fn stream_notes(events: &[StreamEvent<'_>]) -> Vec<(String, bool, NoteOwner)> {
    events
        .iter()
        .filter_map(|event| match &event.event_type {
            StreamEventType::Comment {
                text,
                owns_line,
                owner,
            } => Some((text.to_string(), *owns_line, *owner)),
            _ => None,
        })
        .collect()
}

#[test]
fn the_stream_reports_the_document_in_order() {
    let text = "{\n \"a\": [1],\n \"b\": null\n}";
    let events = parse_stream(text).expect("valid strict JSON");
    let read: Vec<String> = events
        .iter()
        .map(|event| format!("{}@{}:{}", shape(event), event.line, event.column,))
        .collect();
    // Positions are the granit convention the crate's own diagnostics use: 0-indexed line,
    // column counted in characters from the start of that line.
    assert_eq!(
        read,
        [
            "stream-start@0:0",
            "document-start@0:0",
            "mapping-start[None,None]@0:0",
            "scalar[DoubleQuoted]=a@1:1",
            "sequence-start[None,None]@1:6",
            "scalar[Plain]=1@1:7",
            "sequence-end@1:8",
            "scalar[DoubleQuoted]=b@2:1",
            "scalar[Plain]=null@2:6",
            "mapping-end@3:0",
            "document-end@3:1",
            "stream-end@3:1",
        ]
    );
}

#[test]
fn a_number_and_an_unescaped_string_borrow_while_a_decoded_string_owns_its_text() {
    let text = r#"{"n": 12345, "s": "a\u0062", "t": true, "b": "plain"}"#;
    let events = parse_stream(text).expect("valid strict JSON");
    // The scalar that follows a given name, reported the way the stream reports it.
    let value_of = |name: &str| -> StreamEventType<'_> {
        events
            .iter()
            .zip(events.iter().skip(1))
            .find(|(key, _)| match &key.event_type {
                StreamEventType::Scalar { value, .. } => **value == *name,
                _ => false,
            })
            .map(|(_, value)| value.event_type.clone())
            .unwrap_or_else(|| panic!("no member named {name} in the stream"))
    };
    let StreamEventType::Scalar {
        value,
        style: ScalarStyle::Plain,
        ..
    } = value_of("n")
    else {
        panic!("12345 must arrive as a plain scalar");
    };
    let Cow::Borrowed(number) = value else {
        panic!("a number is the source's own bytes, not a decoded copy");
    };
    assert_eq!(number, "12345");
    let StreamEventType::Scalar {
        value,
        style: ScalarStyle::Plain,
        ..
    } = value_of("t")
    else {
        panic!("true must arrive as a plain scalar");
    };
    let Cow::Borrowed(word) = value else {
        panic!("a keyword is the source's own bytes");
    };
    assert_eq!(word, "true");
    let StreamEventType::Scalar {
        value,
        style: ScalarStyle::DoubleQuoted,
        ..
    } = value_of("s")
    else {
        panic!("\"a\\u0062\" must arrive as a double-quoted scalar");
    };
    let Cow::Owned(decoded) = value else {
        panic!("an escaped string has no single source slice to borrow");
    };
    assert_eq!(decoded, "ab");
    let StreamEventType::Scalar {
        value,
        style: ScalarStyle::DoubleQuoted,
        ..
    } = value_of("b")
    else {
        panic!("\"plain\" must arrive as a double-quoted scalar");
    };
    let Cow::Borrowed(plain) = value else {
        panic!("a string with no escape is the source's own bytes");
    };
    assert_eq!(plain, "plain");
}

#[test]
fn a_json_stream_carries_no_anchor_tag_or_alias_and_reports_every_dialect_shape() {
    // JSON5 with each axis on, so no scalar form is left unasked.
    let text =
        "{a: 'k', /*note*/ b: [0x1F, .5, Infinity, -Infinity, NaN, +7, 5.], \"c\": {'d': 'e'}}";
    let events = parse_stream_with_options(text, JsonParseOptions::JSON5).expect("valid JSON5");
    let shapes: Vec<String> = events.iter().map(shape).collect();
    assert!(
        shapes
            .iter()
            .all(|line| !line.contains("Alias") && !line.contains("Some(")),
        "the vocabulary's YAML-only fields must stay empty: {shapes:?}"
    );
    // The token is what the stream reports; `.inf` is the tree's projection of it.
    assert!(shapes.contains(&"scalar[Plain]=Infinity".to_string()));
    assert!(shapes.contains(&"scalar[Plain]=-Infinity".to_string()));
    assert!(shapes.contains(&"scalar[Plain]=NaN".to_string()));
    assert!(shapes.contains(&"scalar[Plain]=0x1F".to_string()));
    // A key written as an identifier or in single quotes keeps its own spelling in the stream,
    // which is the fact the hub discards.
    assert!(shapes.contains(&"scalar[Plain]=a".to_string()));
    assert!(shapes.contains(&"scalar[SingleQuoted]=k".to_string()));
    assert!(shapes.contains(&"scalar[SingleQuoted]=d".to_string()));
    assert!(shapes.contains(&"comment[owns_line=false,owner=FollowingInline]=note".to_string()));
}

#[test]
fn the_stream_replays_the_tree_the_direct_parser_builds() {
    // Documents with no note in them: the replay is exact, decorations included.
    let plain: &[(JsonParseOptions, &str)] = &[
        (JsonParseOptions::STRICT, "{}"),
        (JsonParseOptions::STRICT, "[]"),
        (JsonParseOptions::STRICT, "null"),
        (JsonParseOptions::STRICT, "  1e3  "),
        (
            JsonParseOptions::STRICT,
            r#"{"a":-0,"b":[1,2,{"c":"x"}],"d":null}"#,
        ),
        (JsonParseOptions::STRICT, r#"{"k":1,"k":2,"k":3}"#),
        (
            JsonParseOptions::STRICT,
            r#"{"true":1,"1":"x","Infinity":2}"#,
        ),
        (
            JsonParseOptions::STRICT,
            r#"{"n":[0.5e-3,-1.0E+2],"s":"A","t":true}"#,
        ),
        (
            JsonParseOptions::JSON5,
            "{a: 'b', c: [Infinity, -0x1, .5, 5.]}",
        ),
        (JsonParseOptions::JSON5, "{'k':'v','k':'w'}"),
        (JsonParseOptions::JSON5, "[1,2,]"),
        (JsonParseOptions::JSON5, "{\"深\": \"刻\", é: 1}"),
    ];
    for (opts, text) in plain {
        let tree = from_json_with_options(text, *opts)
            .unwrap_or_else(|e| panic!("{text} must parse: {e}"));
        let events = parse_stream_with_options(text, *opts)
            .unwrap_or_else(|e| panic!("{text} must stream: {e}"));
        assert_eq!(
            fold(&events),
            tree,
            "the stream and the tree disagree about {text}"
        );
    }
    // Documents carrying notes: the two routes agree on everything a stream can report — the
    // slot a same-line note rides is the one thing it cannot.
    let noted: &[(JsonParseOptions, &str)] = &[
        (JsonParseOptions::JSONC, "{/*a*/}"),
        (JsonParseOptions::JSONC, "{\"a\": /*b*/ 1}"),
        (JsonParseOptions::JSONC, "[1 /* trailing */, 2]"),
        (
            JsonParseOptions::JSON5,
            "{/*k*/ a: /*v*/ 'b' /*t*/, c: 1 // end\n}",
        ),
    ];
    for (opts, text) in noted {
        let tree = from_json_with_options(text, *opts)
            .unwrap_or_else(|e| panic!("{text} must parse: {e}"));
        let events = parse_stream_with_options(text, *opts)
            .unwrap_or_else(|e| panic!("{text} must stream: {e}"));
        assert_eq!(
            undecorated(&fold(&events)),
            undecorated(&tree),
            "the stream and the tree disagree about {text}"
        );
    }
}

#[test]
fn both_walks_refuse_the_same_input_at_the_same_place() {
    let rejected: &[(JsonParseOptions, &str)] = &[
        (JsonParseOptions::STRICT, ""),
        (JsonParseOptions::STRICT, "   "),
        (JsonParseOptions::STRICT, "{"),
        (JsonParseOptions::STRICT, "}"),
        (JsonParseOptions::STRICT, "["),
        (JsonParseOptions::STRICT, "[,]"),
        (JsonParseOptions::STRICT, "{,}"),
        (JsonParseOptions::STRICT, "{\"a\"}"),
        (JsonParseOptions::STRICT, "{\"a\":}"),
        (JsonParseOptions::STRICT, "{\"a\":1,}"),
        (JsonParseOptions::STRICT, "[1,2,]"),
        (JsonParseOptions::STRICT, "01"),
        (JsonParseOptions::STRICT, "-"),
        (JsonParseOptions::STRICT, "1e"),
        (JsonParseOptions::STRICT, "1 2"),
        (JsonParseOptions::STRICT, "\"unterminated"),
        (JsonParseOptions::STRICT, "\"\\q\""),
        (JsonParseOptions::STRICT, "// line"),
        (JsonParseOptions::STRICT, "/* block"),
        (JsonParseOptions::STRICT, "Infinity"),
        (JsonParseOptions::STRICT, "'single'"),
        (JsonParseOptions::STRICT, "{a: 1}"),
        (JsonParseOptions::JSONC, "{a: 1}"),
        (JsonParseOptions::JSONC, "{'k': 1}"),
        (JsonParseOptions::JSONC, "[1,]"),
        (JsonParseOptions::JSONC, "0x1F"),
        (JsonParseOptions::JSON5, "{\"a\": \"\\ud800\"}"),
        (JsonParseOptions::JSON5, ".5e"),
        (JsonParseOptions::JSON5, "-Infinityx"),
        (JsonParseOptions::JSON5, "{\"a\": }}"),
        (
            JsonParseOptions {
                max_depth: 2,
                ..JsonParseOptions::STRICT
            },
            "[[[1]]]",
        ),
        (
            JsonParseOptions {
                max_depth: 1,
                ..JsonParseOptions::JSON5
            },
            "{a: [1]}",
        ),
    ];
    for (opts, text) in rejected {
        let tree = from_json_with_options(text, *opts);
        let stream = parse_stream_with_options(text, *opts);
        match (tree, stream) {
            (Err(first), Err(second)) => {
                assert_eq!(first, second, "{text} refused differently")
            }
            (Ok(_), Ok(_)) => panic!("{text} was expected to be refused"),
            (tree, stream) => panic!(
                "{text}: the tree route said {:?} and the stream route said {:?}",
                tree.as_ref().map(|_| "ok"),
                stream.as_ref().map(|_| "ok")
            ),
        }
    }
}

#[test]
fn the_incremental_entry_point_hands_the_collecting_entry_point_its_events() {
    // The two entry points are the same walk, so a sink that accepts everything must observe
    // exactly what the collecting route returns - notes, styles and positions included.
    let text: &'static str = "{/*k*/ a: /*v*/ 'b' /*t*/, c: [1, /* between */ 2]}";
    let opts = JsonParseOptions::JSON5;
    let expected = parse_stream_with_options(text, opts).expect("valid JSON5");
    let mut events = Vec::new();
    parse_stream_with_options_to(text, opts, &mut events).expect("valid JSON5");
    assert_eq!(events, expected);
}

#[test]
fn a_sink_that_stops_gets_a_prefix_of_the_collected_stream() {
    // Every stop point lands somewhere different - before a key, after a value, inside a
    // nested container, between two notes of one group - so asking at each one proves the walk
    // stops where the answer says rather than at the end of the level it was in.
    let text: &'static str = "{\"a\": [1, /* between */ {\"b\": \"x\"}], // c\n \"d\": null}";
    let opts = JsonParseOptions::JSONC;
    let full = parse_stream_with_options(text, opts).expect("valid JSONC");
    for k in 1..=full.len() {
        let mut got = Vec::new();
        let mut seen = 0usize;
        let mut sink = |event: StreamEvent<'static>| {
            got.push(event);
            seen += 1;
            if seen == k {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        };
        let outcome = parse_stream_with_options_to(text, opts, &mut sink);
        assert!(
            outcome.is_ok(),
            "stopping after {k} events refused: {outcome:?}"
        );
        assert_eq!(
            got,
            full[..k],
            "stopping after {k} events changed the prefix"
        );
    }
}

#[test]
fn a_stopped_scan_never_reaches_the_error_after_it() {
    // The honest boundary of this entry point: the walk is the scan, so a stop is a stop. The
    // collecting route refuses this document for the syntax error after the first member; a
    // sink that stops at the key never scans it, so it gets no error for bytes it never read.
    let text: &'static str = "{\"a\": 1, \"b\": oops}";
    assert!(parse_stream_with_options(text, JsonParseOptions::STRICT).is_err());
    let mut got = Vec::new();
    let mut seen = 0usize;
    let mut sink = |event: StreamEvent<'static>| {
        got.push(event);
        seen += 1;
        if seen == 4 {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    };
    let outcome = parse_stream_with_options_to(text, JsonParseOptions::STRICT, &mut sink);
    assert!(
        outcome.is_ok(),
        "a stopped scan reported an error it never reached: {outcome:?}"
    );
    assert_eq!(got.len(), 4);
}

#[test]
fn the_stream_loses_and_invents_no_note() {
    let noted: &[(JsonParseOptions, &str)] = &[
        (JsonParseOptions::JSONC, "// above\n{}"),
        (JsonParseOptions::JSONC, "{} // after"),
        (JsonParseOptions::JSONC, "{\"a\": /*x*/ 1 /*y*/}"),
        (
            JsonParseOptions::JSONC,
            "{\"a\": [\n  // line\n  1,\n  /* block */ 2\n] /* tail */}",
        ),
        (JsonParseOptions::JSONC, "[/* one */ /* two */ 1]"),
        (
            JsonParseOptions::JSON5,
            "{/*k*/ a: /*v*/ 'b' /*t*/, c: 1 // end\n}",
        ),
        (JsonParseOptions::JSON5, "[1, /* between */ 2]"),
        (JsonParseOptions::JSONC, "[1, /* b */ 2 /* c */, 3]"),
    ];
    for (opts, text) in noted {
        let tree = from_json_with_options(text, *opts)
            .unwrap_or_else(|e| panic!("{text} must parse: {e}"));
        let mut kept = Vec::new();
        tree_notes(&tree, &mut kept);
        let mut from_tree: Vec<String> = kept.into_iter().map(|(text, _alone)| text).collect();
        let mut from_stream: Vec<String> = parse_stream_with_options(text, *opts)
            .unwrap_or_else(|e| panic!("{text} must stream: {e}"))
            .iter()
            .filter_map(|event| match &event.event_type {
                StreamEventType::Comment { text, .. } => Some(text.to_string()),
                _ => None,
            })
            .collect();
        from_tree.sort();
        from_stream.sort();
        assert_eq!(
            from_tree, from_stream,
            "the notes the tree keeps and the notes the stream reports must be the same set of {text}"
        );
    }
}

#[test]
fn a_note_reports_whether_it_began_on_a_line_of_its_own() {
    // The flag is what the scanner saw, which is not always the flag the tree ends up recording:
    // two same-line notes on one node are re-filed as leading notes (issue #361), and the stream
    // keeps the reading the bytes gave. The owner says the other half - which node the note
    // rides and in which slot - so the two facts travel together instead of over each other.
    let text = "{\n  // own line\n  \"a\": 1, /* same line */ \"b\": 2\n}";
    let stream = parse_stream_with_options(text, JsonParseOptions::JSONC).expect("valid JSONC");
    let notes = stream_notes(&stream);
    assert_eq!(
        notes,
        [
            ("own line".to_string(), true, NoteOwner::FollowingLeading),
            ("same line".to_string(), false, NoteOwner::FollowingInline)
        ]
    );
}

#[test]
fn a_same_line_note_around_a_comma_names_the_side_it_sat_on() {
    // The comma that ends a pair is not an event, so a note's own position cannot say which
    // node it belongs to: one note before the comma is the value's, the same note after it is
    // the next key's. The producer files both by its own rule and now says so - the value's
    // note is `Preceding`, the key's is `Following` - so the two documents no longer look
    // alike, and a consumer can put each note back where the tree had it.
    let before_comma = r#"{"a": 1 /* x */, "b": 2}"#;
    let after_comma = r#"{"a": 1, /* x */ "b": 2}"#;
    let notes_of = |text: &str| -> Vec<(String, bool, NoteOwner)> {
        stream_notes(
            &parse_stream_with_options(text, JsonParseOptions::JSONC).expect("valid JSONC"),
        )
    };
    assert_eq!(
        notes_of(before_comma),
        vec![("x".to_string(), false, NoteOwner::PrecedingInline)]
    );
    assert_eq!(
        notes_of(after_comma),
        vec![("x".to_string(), false, NoteOwner::FollowingInline)]
    );

    // Which node each note landed on, as (owner, text, standalone).
    let owners_of = |text: &str| -> Vec<(String, String, bool)> {
        let tree = from_json_with_options(text, JsonParseOptions::JSONC).expect("valid JSONC");
        let CustomNode::Mapping { pairs, .. } = tree else {
            panic!("{text} is not a mapping");
        };
        let mut owners = Vec::new();
        for (name, value) in pairs.iter() {
            for (owner, node) in [("name", name), ("value", value)] {
                let mut kept = Vec::new();
                tree_notes(node, &mut kept);
                for (note, alone) in kept {
                    owners.push((owner.to_string(), note, alone));
                }
            }
        }
        owners
    };
    let only = |owner: &str| vec![(owner.to_string(), "x".to_string(), false)];
    assert_eq!(owners_of(before_comma), only("value"));
    assert_eq!(owners_of(after_comma), only("name"));

    // The owner is the tree's own answer, so the fold puts the note back where the tree had
    // it - the whole document, decorations included, not only its structure.
    for text in [before_comma, after_comma] {
        let tree = from_json_with_options(text, JsonParseOptions::JSONC).expect("valid JSONC");
        let events = parse_stream_with_options(text, JsonParseOptions::JSONC).expect("valid JSONC");
        assert_eq!(fold(&events), tree, "the fold lost the note in {text}");
    }
}

#[test]
fn the_two_walks_answer_the_same_two_questions() {
    // Two same-line notes introduce one value. The single inline slot cannot hold both, so
    // #361 moves them to the node's leading list - and a leading-list note carries
    // `standalone: true`, so in the tree the flag means "this note rides the leading list".
    // The stream reported the same boolean as "the source gave this note a line of its own",
    // which the source did not: one boolean, two questions.
    //
    // The split answers them separately. `owner` is the tree's own placement - which node and
    // which slot - and `owns_line` is the source fact, so the two walks now answer the same
    // two questions and a consumer can rebuild the decorations.
    let text = r#"{"a" /* on the key */: /* on the value */ 1}"#;
    let tree = from_json_with_options(text, JsonParseOptions::JSONC).expect("valid JSONC");
    let mut kept = Vec::new();
    tree_notes(&tree, &mut kept);
    kept.sort();
    assert_eq!(
        kept,
        vec![
            ("on the key".to_string(), true),
            ("on the value".to_string(), true)
        ]
    );
    let mut reported = stream_notes(
        &parse_stream_with_options(text, JsonParseOptions::JSONC).expect("valid JSONC"),
    );
    reported.sort();
    assert_eq!(
        reported,
        vec![
            ("on the key".to_string(), false, NoteOwner::PrecedingLeading),
            (
                "on the value".to_string(),
                false,
                NoteOwner::PrecedingLeading
            )
        ]
    );
}

#[test]
fn every_note_the_tree_files_is_reported_with_the_same_owner() {
    // The per-dialect invariant of decision 6: for every note the tree files on a node, the
    // stream reports the same `owns_line` and the same `owner`. The tree's slot is its
    // `standalone` flag - the leading list against the one inline slot - and the stream's is
    // the owner's, so the two must agree note for note.
    let cases: &[(JsonParseOptions, &str)] = &[
        (JsonParseOptions::JSONC, "// above\n{}"),
        (JsonParseOptions::JSONC, "{} // after"),
        (JsonParseOptions::JSONC, "{\"a\": /*b*/ 1}"),
        (JsonParseOptions::JSONC, "[1 /* trailing */, 2]"),
        (
            JsonParseOptions::JSONC,
            "{\"a\": [\n  // line\n  1,\n  /* block */ 2\n] /* tail */}",
        ),
        (JsonParseOptions::JSONC, "[/* one */ /* two */ 1]"),
        (JsonParseOptions::JSONC, "{\"a\": 1 /* x */, \"b\": 2}"),
        (JsonParseOptions::JSONC, "{\"a\": 1, /* x */ \"b\": 2}"),
        (JsonParseOptions::JSONC, "{\"a\": /* c */ {\"k\": 1}}"),
        (JsonParseOptions::JSONC, "{\"a\": /* c */ [1]}"),
        (JsonParseOptions::JSONC, "{\"a\": /* c */ {}}"),
        (
            JsonParseOptions::JSON5,
            "{/*k*/ a: /*v*/ 'b' /*t*/, c: 1 // end\n}",
        ),
        (JsonParseOptions::JSON5, "[1, /* between */ 2]"),
        (JsonParseOptions::JSONC, "[1, /* b */ 2 /* c */, 3]"),
    ];
    for (opts, text) in cases {
        let tree = from_json_with_options(text, *opts)
            .unwrap_or_else(|e| panic!("{text} must parse: {e}"));
        let events = parse_stream_with_options(text, *opts)
            .unwrap_or_else(|e| panic!("{text} must stream: {e}"));
        let mut from_tree = Vec::new();
        tree_notes(&tree, &mut from_tree);
        let from_stream = stream_notes(&events);
        assert_eq!(
            from_tree.len(),
            from_stream.len(),
            "{text}: the tree keeps {} notes and the stream reports {}",
            from_tree.len(),
            from_stream.len()
        );
        // The slot has to agree note for note; the texts are matched as a multiset because
        // the two walks meet the notes in different orders.
        let mut tree_slots: Vec<(String, bool)> = from_tree.clone();
        let mut stream_slots: Vec<(String, bool)> = from_stream
            .iter()
            .map(|(text, _, owner)| (text.clone(), owner.is_leading()))
            .collect();
        tree_slots.sort();
        stream_slots.sort();
        assert_eq!(
            tree_slots, stream_slots,
            "{text}: the tree's slots and the stream's owners disagree"
        );
        // The source fact has to agree with the placement: a note the source gave a line of
        // its own always leads, and a note in the inline slot never had a line of its own.
        for (note, owns_line, owner) in &from_stream {
            assert!(
                !*owns_line || owner.is_leading(),
                "{text}: {note} had a line of its own but does not lead"
            );
            assert!(
                !owner.is_inline() || !*owns_line,
                "{text}: {note} takes the inline slot but had a line of its own"
            );
        }
        // The owner is the tree's own answer, so the fold puts every note back where the
        // tree had it - the whole document, decorations included. Node equality is blind to
        // the comment slots, so the notes are compared on their own as well.
        let folded = fold(&events);
        assert_eq!(folded, tree, "{text}: the fold is not the scanned tree");
        let mut from_fold = Vec::new();
        tree_notes(&folded, &mut from_fold);
        from_fold.sort();
        assert_eq!(
            from_fold, tree_slots,
            "{text}: the fold dropped a note the tree keeps"
        );
    }
}

#[test]
fn the_fold_files_an_elements_second_note_group_where_the_tree_does() {
    // A sequence element's notes reach the tree in two calls - the ones above it, then the
    // ones after it - and both ride its one inline slot. `from_events` used to let the later
    // group's note overwrite the earlier one, so a stream folded back to a tree without a note
    // the stream itself had reported. The fold now moves the earlier note to the leading list
    // exactly where the tree walk puts it. The JSONC input that found this:
    // `[1 /* a */, /* b */ 1 /* a */, /* b */ 22]`.
    let text = "[1, /* b */ 2 /* c */, 3]";
    let tree = from_json_with_options(text, JsonParseOptions::JSONC).expect("valid JSONC");
    let mut kept = Vec::new();
    tree_notes(&tree, &mut kept);
    kept.sort();
    assert_eq!(
        kept,
        vec![("b".to_string(), false), ("c".to_string(), false)],
        "the tree keeps both notes, and neither had a line of its own"
    );
    let events = parse_stream_with_options(text, JsonParseOptions::JSONC).expect("streams");
    let mut reported = stream_notes(&events);
    reported.sort();
    assert_eq!(
        reported,
        vec![
            ("b".to_string(), false, NoteOwner::FollowingInline),
            ("c".to_string(), false, NoteOwner::PrecedingInline),
        ],
        "the stream says both notes ride the element"
    );
    let folded = fold(&events);
    let mut back = Vec::new();
    tree_notes(&folded, &mut back);
    back.sort();
    assert_eq!(back, kept, "the fold dropped the earlier note");
}

#[test]
fn a_malformed_stream_is_refused_rather_than_guessed() {
    // `from_events` is a public reader of a caller-supplied list, so the shapes no producer of
    // this crate can emit are refusals and not panics or silent repairs.
    use pyrs_event::{StreamEvent, StreamEventType};

    fn event(event_type: StreamEventType<'static>) -> StreamEvent<'static> {
        StreamEvent {
            event_type,
            line: 0,
            column: 0,
            offset: 0,
            end: 0,
        }
    }
    let scalar = |text: &str, style| {
        event(StreamEventType::Scalar {
            value: alloc::borrow::Cow::Owned(text.into()),
            style,
            anchor: None,
            tag: None,
        })
    };
    let mapping = |anchor: bool| {
        event(StreamEventType::MappingStart {
            anchor: anchor.then(|| "a".to_string()),
            tag: None,
            flow: false,
        })
    };
    let plain = |text: &str| scalar(text, ScalarStyle::Plain);
    let cases: Vec<(Vec<StreamEvent<'static>>, &str)> = vec![
        (vec![], "no document"),
        (vec![plain("1"), plain("2")], "a second root value"),
        (
            vec![event(StreamEventType::MappingEnd)],
            "closed with nothing open",
        ),
        (
            vec![
                mapping(false),
                event(StreamEventType::SequenceEnd),
                event(StreamEventType::MappingEnd),
            ],
            "closed against the wrong kind",
        ),
        (
            vec![mapping(false), plain("k"), plain("v")],
            "left open at the end",
        ),
        (
            vec![scalar("x", ScalarStyle::Literal)],
            "a block style JSON never writes",
        ),
        (
            vec![event(StreamEventType::Alias { name: "a".into() })],
            "an alias",
        ),
        (
            vec![mapping(true), event(StreamEventType::MappingEnd)],
            "an anchored mapping",
        ),
    ];
    for (events, why) in cases {
        let outcome = from_events(&events);
        assert!(
            matches!(outcome, Err(ParseError::Syntax { .. })),
            "{why} was accepted as {outcome:?}"
        );
    }
    // A well-formed stream of scalars, mappings and sequences round-trips through the reader,
    // and a note in the middle of one is placed where its owner says it rides.
    let ok = vec![
        event(StreamEventType::StreamStart),
        event(StreamEventType::DocumentStart),
        mapping(false),
        plain("k"),
        plain("1"),
        event(StreamEventType::Comment {
            text: alloc::sync::Arc::from("note"),
            owns_line: true,
            owner: NoteOwner::PrecedingLeading,
        }),
        event(StreamEventType::MappingEnd),
        event(StreamEventType::DocumentEnd),
        event(StreamEventType::StreamEnd),
    ];
    let mut value = CustomNode::plain_scalar("1");
    value.push_leading_comment(pyrs_ast::ast::Comment {
        text: alloc::sync::Arc::from("note"),
        standalone: true,
    });
    assert_eq!(
        fold(&ok),
        CustomNode::plain_mapping(
            vec![(quoted_or_plain("k".into()), value,)]
                .into_iter()
                .collect()
        ),
    );
}

#[cfg(feature = "std")]
#[test]
fn the_seed_corpus_and_the_stream_agree_on_what_is_valid() {
    // The same inputs the writer fixed point runs over, asked of the second walk: whatever the
    // corpus holds, both routes must accept it together, refuse it together with the same
    // diagnostic, and — when it parses — replay to the tree the direct parser built.
    let dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/seeds/json_roundtrip");
    let mut paths: Vec<_> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("seed corpus missing at {}: {e}", dir.display()))
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "seed"))
        .collect();
    paths.sort();
    assert!(!paths.is_empty(), "the JSON seed corpus is empty");
    let mut replayed = 0usize;
    for path in paths {
        let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let text = String::from_utf8_lossy(&bytes).into_owned();
        for opts in [
            JsonParseOptions::STRICT,
            JsonParseOptions::JSONC,
            JsonParseOptions::JSON5,
        ] {
            let tree = from_json_with_options(&text, opts);
            let stream = parse_stream_with_options(&text, opts);
            match (tree, stream) {
                (Ok(node), Ok(events)) => {
                    assert_eq!(
                        fold(&events),
                        node,
                        "{} [{opts:?}]: the stream replays a different document",
                        path.display()
                    );
                    replayed += 1;
                }
                (Err(first), Err(second)) => assert_eq!(
                    first,
                    second,
                    "{} [{opts:?}]: the two routes refused differently",
                    path.display()
                ),
                (tree, stream) => panic!(
                    "{} [{opts:?}]: one route accepted and the other refused ({:?} / {:?})",
                    path.display(),
                    tree.is_ok(),
                    stream.is_ok()
                ),
            }
        }
    }
    assert!(
        replayed >= 25,
        "the corpus only replayed {replayed} documents; it used to carry at least 25"
    );
}

/// The bulk scan replaced a byte-at-a-time loop, so the two must not diverge at any offset: a
/// stop byte the vector misses would silently widen what a string body accepts, and one it
/// invents would refuse legal content.
///
/// The oracle restates each dialect's rule inline instead of calling the scan's own fallback,
/// so a change that breaks both halves of one scanner still fails here. The corpus is every
/// byte value followed by multi-byte code points, asked from every start position, so each stop
/// byte lands in a different slot of a 16-byte vector and the tail is walked from both sides.
#[test]
fn the_bulk_scan_answers_where_the_byte_scan_would() {
    let mut source: Vec<u8> = (0..=0xffu8).collect();
    source.extend_from_slice("一二三😀".as_bytes());
    source.extend_from_slice(&[b'x'; 40]);

    let double = |bytes: &[u8], pos: usize| {
        let mut i = pos;
        while i < bytes.len() {
            if bytes[i] == b'"' || bytes[i] == b'\\' || bytes[i] < 0x20 {
                return i;
            }
            i += 1;
        }
        bytes.len()
    };
    let single = |bytes: &[u8], pos: usize| {
        let mut i = pos;
        while i < bytes.len() {
            if bytes[i] == b'\'' || bytes[i] == b'\\' || bytes[i] == b'\n' || bytes[i] == b'\r' {
                return i;
            }
            i += 1;
        }
        bytes.len()
    };

    for pos in 0..=source.len() {
        assert_eq!(
            body_end::<false>(&source, pos),
            double(&source, pos),
            "the double-quoted scan differs at offset {pos}"
        );
        assert_eq!(
            body_end::<true>(&source, pos),
            single(&source, pos),
            "the single-quoted scan differs at offset {pos}"
        );
    }
}

/// The scanner is only a means to a decoded string, so the reader's own answers are pinned on
/// bodies longer than one vector: an escaped quote that ends and then resumes a run, a raw
/// control byte that must still be refused at its own position, and the tab that JSON5 keeps as
/// content while strict JSON refuses.
#[test]
fn a_long_body_ending_or_refusing_at_every_vector_slot_decodes_as_before() {
    for pad in 0..40usize {
        let filler = "y".repeat(pad);

        let doc = format!("\"{filler}a\\\"b{filler}\"");
        assert_eq!(
            scalar_text(&from_json(&doc).unwrap()),
            format!("{filler}a\"b{filler}"),
            "pad {pad}: an escaped quote inside a long body moved the text"
        );

        let raw = format!("\"{filler}\u{1}{filler}\"");
        let err = from_json(&raw).unwrap_err().to_string();
        // The refusal points at the control byte itself - one past the opening quote and the
        // filler - not at the boundary of the vector that happened to contain it.
        let expected = format!(
            "unescaped control character U+0001 in string at line 1 column {}",
            pad + 2
        );
        assert!(err.contains(&expected), "pad {pad}: {err}");

        let json5 = format!("'{filler}\t{filler}'");
        assert_eq!(
            scalar_text(&from_json5(&json5).unwrap()),
            format!("{filler}\t{filler}"),
            "pad {pad}: JSON5 lost a tab the single-quoted scan must copy through"
        );
    }
}

/// The dispatch decides by `target_arch`, so on an x86 CI the scalar loop only ever sees the
/// last partial vector - yet that loop is the whole answer the aarch64 wheels ship. Ask both
/// the same questions over a body that crosses the boundary, with a stop byte at every value
/// and at offsets where a vector starts, ends and straddles it, and require the same index.
#[test]
#[cfg(target_arch = "x86_64")]
fn the_scalar_body_scan_answer_what_the_vector_answers() {
    fn agree<const SINGLE: bool>(bytes: &[u8], what: &str) {
        for pos in [0usize, 1, 7, 15, 16, 17, 31, 33, 63, 64, 79, 80] {
            let pos = pos.min(bytes.len());
            assert_eq!(
                body_end_scalar::<SINGLE>(bytes, pos),
                body_end_sse2::<SINGLE>(bytes, pos),
                "{what} from {pos}: {bytes:?}"
            );
        }
    }
    // 'a' is content in both dialects, so a stop is only ever caused by the byte placed.
    let mut body = vec![b'a'; 80];
    agree::<false>(&body, "unbroken run");
    agree::<true>(&body, "unbroken run");
    for offset in [0usize, 1, 7, 14, 15, 16, 17, 31, 32, 47, 63, 64, 79] {
        for value in 0u8..=255 {
            body[offset] = value;
            let what = format!("stop byte {value:#04x} at {offset}");
            agree::<false>(&body, &what);
            agree::<true>(&body, &what);
            body[offset] = b'a';
        }
    }
    // A three-byte character the scan must never stop on, straddling every boundary.
    for offset in 0..=77 {
        body[offset] = 0xE2;
        body[offset + 1] = 0x82;
        body[offset + 2] = 0xAC;
        let what = format!("multi-byte run at {offset}");
        agree::<false>(&body, &what);
        agree::<true>(&body, &what);
        body[offset..offset + 3].fill(b'a');
    }
}

/// The (key, value) shape of a flat mapping with scalar values, in source order.
fn flat_pairs(node: &CustomNode) -> Vec<(String, String)> {
    let CustomNode::Mapping { pairs, .. } = node else {
        panic!("expected mapping, got {node:?}");
    };
    pairs
        .iter()
        .map(|(key, value)| match (key, value) {
            (CustomNode::Scalar { value: key, .. }, CustomNode::Scalar { value, .. }) => {
                (key.to_string(), value.to_string())
            }
            _ => unreachable!("expected a scalar key and value"),
        })
        .collect()
}

fn with_policy(dialect: JsonParseOptions, duplicate_keys: JsonDuplicateKeys) -> JsonParseOptions {
    JsonParseOptions {
        duplicate_keys,
        ..dialect
    }
}

#[test]
fn tree_route_rejects_duplicate_keys_by_decoded_name() {
    let opts = with_policy(JsonParseOptions::STRICT, JsonDuplicateKeys::Error);
    for doc in ["{\"key\":1,\"key\":2}", "{\"key\":1,\"\\u006bey\":2}"] {
        match from_json_with_options(doc, opts) {
            Err(ParseError::DuplicateKey(key)) => assert_eq!(key, "key", "{doc}"),
            other => panic!("expected DuplicateKey(\"key\"), got {other:?} for {doc}"),
        }
    }
    // JSON5's unquoted and `\xNN` spellings decode to the same name.
    let json5 = with_policy(JsonParseOptions::JSON5, JsonDuplicateKeys::Error);
    match from_json_with_options("{key:1,'\\x6bey':2}", json5) {
        Err(ParseError::DuplicateKey(key)) => assert_eq!(key, "key"),
        other => panic!("expected DuplicateKey(\"key\"), got {other:?}"),
    }
    // Nested objects are checked; siblings never are.
    match from_json_with_options("{\"a\":1,\"outer\":{\"k\":1,\"k\":2}}", opts) {
        Err(ParseError::DuplicateKey(key)) => assert_eq!(key, "k"),
        other => panic!("expected DuplicateKey(\"k\"), got {other:?}"),
    }
    from_json_with_options("{\"a\":{\"k\":1},\"b\":{\"k\":2}}", opts).unwrap();
    // The default stays last-wins even when the same name repeats.
    assert_eq!(
        flat_pairs(&from_json("{\"key\":1,\"key\":2}").unwrap()),
        vec![("key".to_string(), "2".to_string())]
    );
}

#[test]
fn duplicate_key_diagnostics_carry_path_and_position() {
    let opts = with_policy(JsonParseOptions::STRICT, JsonDuplicateKeys::Error);
    let doc = "{\n  \"outer\": [\n    {\"k\": 1, \"k\": 2}\n  ]\n}";
    match from_json_with_options(doc, opts) {
        Err(ParseError::DuplicateKey(info)) => {
            assert_eq!(info.as_str(), "k");
            assert_eq!(info.path.as_deref(), Some("$.outer[0].k"));
            assert_eq!(info.line, Some(2), "{info:?}");
            assert_eq!(info.col, Some(13), "{info:?}");
        }
        other => panic!("expected a duplicated k with diagnostics, got {other:?}"),
    }

    let json5 = with_policy(JsonParseOptions::JSON5, JsonDuplicateKeys::Error);
    match from_json_with_options("{key:1,'\\x6bey':2}", json5) {
        Err(ParseError::DuplicateKey(info)) => {
            assert_eq!(info.as_str(), "key");
            assert_eq!(info.path.as_deref(), Some("$.key"));
            assert_eq!(info.line, Some(0));
            assert!(info.col.is_some());
        }
        other => panic!("expected a decoded duplicate, got {other:?}"),
    }

    // The comment-fold route points at the object's closing brace.
    let jsonc = with_policy(JsonParseOptions::JSONC, JsonDuplicateKeys::Error);
    match from_json_with_options("{\"outer\":{\"a\":1, /*c*/ \"a\":2}}", jsonc) {
        Err(ParseError::DuplicateKey(info)) => {
            assert_eq!(info.as_str(), "a");
            assert_eq!(info.path.as_deref(), Some("$.outer.a"));
            assert_eq!(info.line, Some(0));
            assert_eq!(info.col, Some(28), "{info:?}");
        }
        other => panic!("expected a noted duplicate, got {other:?}"),
    }
}

#[test]
fn tree_route_first_wins_keeps_the_first_value_and_first_position() {
    let opts = with_policy(JsonParseOptions::STRICT, JsonDuplicateKeys::FirstWins);
    let tree = from_json_with_options("{\"a\":1,\"b\":2,\"a\":3}", opts).unwrap();
    assert_eq!(
        flat_pairs(&tree),
        vec![
            ("a".to_string(), "1".to_string()),
            ("b".to_string(), "2".to_string()),
        ]
    );
    let tree = from_json_with_options("{\"key\":1,\"\\u006bey\":2}", opts).unwrap();
    assert_eq!(
        flat_pairs(&tree),
        vec![("key".to_string(), "1".to_string())]
    );
}

#[test]
fn as_is_and_last_wins_keep_last_wins_without_refusing() {
    for policy in [JsonDuplicateKeys::AsIs, JsonDuplicateKeys::LastWins] {
        let opts = with_policy(JsonParseOptions::STRICT, policy);
        let tree = from_json_with_options("{\"a\":1,\"b\":2,\"a\":3}", opts).unwrap();
        assert_eq!(
            flat_pairs(&tree),
            vec![
                ("a".to_string(), "3".to_string()),
                ("b".to_string(), "2".to_string()),
            ],
            "{policy:?}"
        );
    }
}

#[test]
fn noted_key_split_is_seen_by_error_and_first_wins() {
    // The comment makes the two key nodes unequal, so `insert_full` cannot
    // see the repeat and the close-time fold is the only place to catch it.
    let doc = "{\"a\":1, /*c*/ \"a\":2}";
    let error = with_policy(JsonParseOptions::JSONC, JsonDuplicateKeys::Error);
    match from_json_with_options(doc, error) {
        Err(ParseError::DuplicateKey(key)) => assert_eq!(key, "a"),
        other => panic!("expected DuplicateKey(\"a\"), got {other:?}"),
    }
    let first = with_policy(JsonParseOptions::JSONC, JsonDuplicateKeys::FirstWins);
    let tree = from_json_with_options(doc, first).unwrap();
    assert_eq!(flat_pairs(&tree), vec![("a".to_string(), "1".to_string())]);
    // The dialect default still folds to the last value, quietly.
    assert_eq!(
        flat_pairs(&from_jsonc(doc).unwrap()),
        vec![("a".to_string(), "2".to_string())]
    );
}

#[test]
fn stream_route_still_folds_duplicate_keys() {
    // `file_member` is shared with the stream route, so this flag is
    // deliberately not consulted there. Pin the public stream contract:
    // accepting repeats is not an accident of today's implementation.
    let opts = with_policy(JsonParseOptions::STRICT, JsonDuplicateKeys::Error);
    let events = parse_stream_with_options("{\"k\":1,\"k\":2}", opts).unwrap();
    assert!(!events.is_empty());
}
