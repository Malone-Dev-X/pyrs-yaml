use super::*;
use crate::parser::from_json;

#[test]
fn is_json5_number_truth_table_is_unchanged() {
    for (text, want) in [
        ("0x1F", true),
        ("0Xff", true),
        ("+0x1F", true),
        ("-0x1F", true),
        ("0x", false),
        ("0X", false),
        ("0x1G", false),
        (".5", true),
        ("+.5", true),
        ("-.5", true),
        ("5.", true),
        ("+5.", true),
        ("-5.", true),
        ("+7", true),
        ("+1.5", true),
        ("-7", false),
        ("7", false),
        ("+-1", false),
        ("++1", false),
        ("00.", false),
        ("0.", true),
        (".", false),
        ("+", false),
        ("-", false),
        ("", false),
        ("Infinity", false),
        ("-Infinity", false),
        ("NaN", false),
        ("true", false),
        ("hello", false),
    ] {
        assert_eq!(is_json5_number(text), want, "{text:?}");
    }
}

#[test]
fn round_trips_json_documents_byte_stably() {
    for text in [
        r#"{"a":1,"b":[true,null,"x"],"c":{},"d":[]}"#,
        "1e3",
        "\"escaped \\\" and \u{221a}\"",
        "[1.0,-0,0.5]",
    ] {
        let n = from_json(text).unwrap();
        let out = to_json_text(&n).unwrap();
        assert_eq!(out, text, "identity for {text:?}");
    }
}

// YAML-source projections (`parse -> to_json_text*`) need the YAML parser
// and live in `pyrs-yaml-core` `src/integration/json_family.rs`; this
// crate must not reach back into the YAML parser.

#[test]
fn control_characters_and_escaping() {
    let text = to_json_text(&CustomNode::double_quoted_scalar("a\u{1}b")).unwrap();
    assert_eq!(text, "\"a\\u0001b\"");
    // from_json -> to_json keeps \u0001 escapes stable
    let n = from_json(r#""a\u0001b""#).unwrap();
    assert_eq!(to_json_text(&n).unwrap(), r#""a\u0001b""#);
}

#[test]
fn pretty_shape_matches_serde_style() {
    let n = from_json(r#"{"a":[1,{"b":2}]}"#).unwrap();
    let text = to_json_text_pretty(&n, 2).unwrap();
    assert_eq!(
        text,
        "{\n  \"a\": [\n    1,\n    {\n      \"b\": 2\n    }\n  ]\n}"
    );
}

#[test]
fn jsonc_preserves_trailing_line_comment() {
    // A `// ...` right after a value stays on the same line, before
    // the `,`. The parser attaches it to the value node's meta so the
    // writer can place it correctly without positional replay.
    let src = "{\n  \"port\": 8080 // default port\n}\n";
    let n = crate::from_jsonc(&src[..src.len() - 1]).unwrap();
    let out = to_jsonc_text_pretty(&n, 2).unwrap();
    assert!(out.contains("\"port\": 8080 // default port"), "{out}");
}

#[test]
fn jsonc_preserves_standalone_line_comment() {
    // A `// ...` on its own line above a pair rides onto the key
    // node's `standalone` slot, then back to its own line before
    // the `key: value` pair.
    let src = "{\n  // section header\n  \"k\": 1\n}";
    let n = crate::from_jsonc(src).unwrap();
    let out = to_jsonc_text_pretty(&n, 2).unwrap();
    assert!(out.contains("// section header\n  \"k\": 1"), "{out}");
}

#[test]
fn jsonc_member_carries_both_leading_and_trailing_comments() {
    // PR #115: a member with a standalone comment on the line above
    // AND an inline note after its value keeps BOTH slots. The
    // leading note rides onto `NodeMeta::leading_comment`, the
    // trailing on `NodeMeta::comment` — impossible under the
    // single-slot model #112 shipped.
    let src = "{\n  // above\n  \"k\": 1 // after\n}";
    let n = crate::from_jsonc(src).unwrap();
    let out = to_jsonc_text_pretty(&n, 2).unwrap();
    assert!(out.contains("// above"), "missing leading: {out}");
    assert!(out.contains("// after"), "missing trailing: {out}");
    assert!(
        out.contains("// above\n  \"k\": 1 // after"),
        "wrong order: {out}"
    );
}

#[test]
fn jsonc_array_element_carries_both_slots() {
    // Array items get the same treatment as object members: a
    // standalone note on its own line plus a trailing note after
    // the value both survive the round trip.
    let src = "[\n  // lead\n  1 // trail\n]";
    let n = crate::from_jsonc(src).unwrap();
    let out = to_jsonc_text_pretty(&n, 2).unwrap();
    assert!(out.contains("// lead"), "missing leading: {out}");
    assert!(out.contains("// trail"), "missing trailing: {out}");
}

#[test]
fn jsonc_block_comment_renders_as_line_comment() {
    // Block comments collapse to `//` on emit — the AST stores only
    // the body text, matching the YAML receiver's `Comment` model.
    let src = "{\n  /* note */\n  \"a\": 1\n}";
    let n = crate::from_jsonc(src).unwrap();
    let out = to_jsonc_text_pretty(&n, 2).unwrap();
    assert!(out.contains("// note"), "{out}");
    assert!(!out.contains("/*"), "{out}");
}

#[test]
fn strict_writer_ignores_comments() {
    // `to_json_text` stays strict RFC 8259: even if the AST carries
    // comments (from a JSONC parse), the strict writer emits no
    // `//` sequences. Guards the round-trip contract for consumers
    // who pass JSONC ASTs through the plain JSON path.
    let n = crate::from_jsonc("{\"a\": 1 // x\n}").unwrap();
    let s = to_json_text(&n).unwrap();
    assert!(!s.contains("//"), "{s}");
    assert!(!s.contains('x'), "{s}");
}

#[test]
fn pair_notes_on_the_two_slots_the_loop_used_to_skip_are_emitted() {
    // Issue #359. The mapping loop consulted the key's standalone slot and the value's inline
    // slot only, so a note the parser put on the pair's *value* node (`H`) and a line-end note
    // carried by the *key* (`Y`) were dropped while `to_yaml` kept both - silently, because the
    // text stayed valid JSONC either way.
    let value_note = crate::from_jsonc("{\"k\": 1\n/* H */}").unwrap();
    let key_note = crate::from_jsonc("{\"a\": 1, /* Y */ \"b\": [1, 2]}").unwrap();
    let pretty = to_jsonc_text_pretty(&value_note, 2).unwrap();
    assert!(pretty.contains("// H"), "{pretty}");
    let pretty = to_jsonc_text_pretty(&key_note, 2).unwrap();
    assert!(pretty.contains("// Y"), "{pretty}");
    // Same in JSON5, which shares the writer.
    assert!(
        to_json5_text_pretty(&value_note, 2)
            .unwrap()
            .contains("// H")
    );
    assert!(to_json5_text_pretty(&key_note, 2).unwrap().contains("// Y"));
}

#[test]
fn compact_pair_notes_stay_put_across_rounds() {
    // The compact route keeps every note the source carried, in block form, and its own output
    // re-parses to the same tree: a `//` comment on a line of its own would be re-read as
    // trailing the previous member, moving on the next round.
    let ast = crate::from_json5("{a:1, 'b':2, /*c*/ d:3}").unwrap();
    let once = to_json5_text(&ast).unwrap();
    assert!(once.contains("/* c */"), "note dropped: {once}");
    let twice = to_json5_text(&crate::from_json5(&once).unwrap()).unwrap();
    assert_eq!(
        once, twice,
        "compact JSON5 moved its own comment on the second round"
    );
    let ast = crate::from_jsonc("{\"a\":1, /* Y */ \"b\":2}").unwrap();
    let once = to_jsonc_text(&ast).unwrap();
    let twice = to_jsonc_text(&crate::from_jsonc(&once).unwrap()).unwrap();
    assert_eq!(
        once, twice,
        "compact JSONC moved its own comment on the second round"
    );
}

#[test]
fn a_note_on_an_empty_flow_container_stays_put_across_rounds() {
    // Shrunk counterexample from `fmt_pbt::prop_json5_writer_is_fixed_point`: a note on an empty
    // mapping inside a sequence was printed on the line above, and the reader hands that shape
    // back as an inline note, so round two moved it - `left: {"a":[// A\n{}]}` against
    // `right: {"a":[{} // A\n]}`. The writer now emits it where the reader will report it.
    let src = "{\"a\":[{} // A\n]}";
    let once = to_json5_text(&crate::from_json5(src).unwrap()).unwrap();
    assert!(once.contains('A'), "note dropped: {once}");
    let twice = to_json5_text(&crate::from_json5(&once).unwrap()).unwrap();
    assert_eq!(
        once, twice,
        "JSON5 moved the note on an empty container between rounds"
    );
    let once = to_jsonc_text(&crate::from_jsonc(src).unwrap()).unwrap();
    let twice = to_jsonc_text(&crate::from_jsonc(&once).unwrap()).unwrap();
    assert_eq!(
        once, twice,
        "JSONC moved the note on an empty container between rounds"
    );
}

#[test]
fn json5_restores_single_quoted_strings() {
    // PR #121: a JSON5 single-quoted string round-trips back to
    // single quotes; the strict / JSONC writers still emit double
    // quotes for the same AST (JSON has no single-quote form).
    let n = crate::from_json5("{ 'name': 'chen' }").unwrap();
    let j5 = to_json5_text(&n).unwrap();
    assert!(j5.contains("'name'") || j5.contains("'chen'"), "{j5}");
    let strict = to_json_text(&n).unwrap();
    assert!(
        !strict.contains('\''),
        "strict must not emit single quotes: {strict}"
    );
}

#[test]
fn json5_emits_numeric_forms_verbatim() {
    // The JSON5 numeric spellings #120 parses stay verbatim through
    // to_json5_text, whereas the strict writer would quote / canonicalise.
    // `Infinity` / `-Infinity` / `NaN` are in this list because the dialect output is identical
    // either way; they now reach it through the hub's `.inf` / `.nan` spelling and the
    // value-derived token below, not through a preserved word.
    for src in ["0xDECAF", ".5", "5.", "+7", "Infinity", "-Infinity", "NaN"] {
        let n = crate::from_json5(src).unwrap();
        let j5 = to_json5_text(&n).unwrap();
        assert_eq!(j5, src, "json5 should keep {src}");
    }
}

// YAML-source root-comment fidelity (`parse → to_jsonc_text_pretty`) is an
// engine-level scenario and lives in `pyrs-yaml-core`
// `src/integration/json_family.rs`; this crate must not reach back into
// the YAML parser.

#[test]
fn a_second_sign_is_not_a_json5_number() {
    // libFuzzer `json_roundtrip` (crash-0a929a32): the document is one quoted string, and the
    // bare-token test stripped the `+` and then accepted the `-333…` body - the JSON5 writer
    // emitted `+-333…`, which its own reader refuses.
    let src = "+-33337333333373333333733333";
    let node = crate::from_json5(&format!("\t\"{src}\"")).unwrap();
    let text = to_json5_text(&node).unwrap();
    assert_eq!(text, format!("\"{src}\""));
    assert!(crate::from_json5(&text).is_ok(), "{text}");
    // The single-sign neighbours stay bare.
    for bare in ["+7", "-7", "+1.5", "-1.5"] {
        let text = to_json5_text(&CustomNode::plain_scalar(bare)).unwrap();
        assert_eq!(text, bare);
    }
}

#[test]
fn a_string_that_spells_a_bare_json5_token_stays_quoted() {
    // libFuzzer `edit_yaml` (crash-3291d29b): the edit lands a `Literal` scalar, which JSON5 has
    // no spelling for and so writes quoted. The re-read stored the text plain - the JSON5
    // resolver is integer-bounded, so a hex run past `i64` answered `Str` - and the writer's
    // bare-token walk then emitted it as a number the document never said. One round became
    // two spellings. The reader now asks the writer's own token question, so the quoted form is
    // the first round's fixed point while a bare token still survives verbatim.
    for src in [
        "0Xeeeeeeeeeeeeeeeeeeeeeeee4e6",
        "99999999999999999999999999.",
        "+99999999999999999999999999",
    ] {
        let quoted = to_json5_text(&crate::from_json5(&format!("\"{src}\"")).unwrap()).unwrap();
        assert_eq!(quoted, format!("\"{src}\""), "{src}");
        let again = to_json5_text(&crate::from_json5(&quoted).unwrap()).unwrap();
        assert_eq!(again, quoted, "{src}");
        let bare = to_json5_text(&crate::from_json5(src).unwrap()).unwrap();
        assert_eq!(bare, src, "{src}");
    }
}

#[test]
fn a_number_the_json5_reader_refuses_is_not_emitted_bare() {
    // The elevated tier drew `[[00.] …]` in `prop_json5_output_reparses`. The bare-token test
    // asked only "digits, then a dot", but JSON5's integer part is `0` or `[1-9]` followed by
    // digits, so `from_json5` refuses `00.` and the writer had emitted text its own reader
    // rejects. A spelling the dialect cannot hold now resolves through the schema instead:
    // the value survives, only the source form is given up.
    for src in ["00.", "007.", "-00.", "0."] {
        let text = to_json5_text(&CustomNode::plain_scalar(src)).unwrap();
        assert!(
            crate::from_json5(&text).is_ok(),
            "{src} came back as {text}, which the reader refuses"
        );
    }
    // The legal neighbour keeps its source spelling - the fix is about the integer part, not
    // about the trailing dot.
    let node = crate::from_json5("5.").unwrap();
    assert_eq!(to_json5_text(&node).unwrap(), "5.");
}

/// The question #432 answers, asked of a list instead of a draw: whatever a writer emits for a
/// notation a YAML plain scalar can hold must read back in its own dialect.
/// `prop_json5_output_reparses` caught `00.` only because 20 000 cases happened to build it;
/// this corpus asks every spelling of all three dialects on every run, so the next
/// disagreement names itself. A writer may refuse a value - that is a stated reason, not a
/// loss - but it may not emit text its own reader rejects.
#[test]
fn every_dialect_reads_back_what_it_writes_for_the_notation_corpus() {
    const SPELLINGS: &[&str] = &[
        "0",
        "-0",
        "0.",
        "5.",
        "00.",
        "007.",
        "-00.",
        ".5",
        "1e3",
        "1.2e+3",
        "5.e2",
        "0x1F",
        "+0x1F",
        "+7",
        "0o17",
        "08",
        "1_0",
        "~",
        "null",
        "TRUE",
        "false",
        "2024-01-01",
        "1:2",
        "",
    ];
    for spelling in SPELLINGS {
        let node = CustomNode::plain_sequence(vec![CustomNode::plain_scalar(*spelling)]);
        // One dialect's question: what its writer produced, and whether its reader takes it.
        type DialectCheck = (
            &'static str,
            Result<String, SerializeError>,
            fn(&str) -> bool,
        );
        let checks: [DialectCheck; 3] = [
            ("json", to_json_text(&node), |t| from_json(t).is_ok()),
            ("jsonc", to_jsonc_text(&node), |t| {
                crate::from_jsonc(t).is_ok()
            }),
            ("json5", to_json5_text(&node), |t| {
                crate::from_json5(t).is_ok()
            }),
        ];
        for (dialect, written, reads) in checks {
            let Ok(text) = written else { continue };
            assert!(
                reads(&text),
                "{dialect} wrote {text:?} for the spelling {spelling:?}, \
                 which its own reader refuses"
            );
        }
    }
}

#[test]
fn json5_infinity_is_written_from_the_value_not_from_a_word() {
    // #312's writer half. The hub carries YAML's own float spelling, so the dialect's token has to
    // be derived by resolving it: emitting the text would hand a reader `".inf"`, a string in
    // every JSON dialect. These nodes are built directly rather than parsed, because `.inf` is the
    // hub's spelling and not a JSON5 token - the JSON5 reader would be right to reject it.
    for (hub, want) in [
        (".inf", "Infinity"),
        ("-.inf", "-Infinity"),
        (".nan", "NaN"),
    ] {
        let n = CustomNode::plain_scalar(hub);
        let j5 = to_json5_text(&n).unwrap();
        assert_eq!(j5, want, "json5 should spell {hub} as {want}");
        // The dialect's own token reads back to the same hub spelling, which is what makes the
        // pair a round trip rather than a one-way rendering.
        let back = crate::from_json5(&j5).unwrap();
        assert_eq!(
            to_json5_text(&back).unwrap(),
            j5,
            "{j5} must be a fixed point"
        );
        let strict = to_json_text(&n);
        assert!(
            matches!(
                strict,
                Err(SerializeError::UnsupportedValue(
                    "json-cannot-represent-non-finite"
                ))
            ),
            "strict JSON has no spelling for {hub}, so it must refuse rather than reinterpret: {strict:?}"
        );
    }
}

#[test]
fn strict_json_refuses_a_non_finite_float_instead_of_respelling_it() {
    // The ruling `ROADMAP.md` left open once #312 had fixed the hub spelling. Strict JSON and JSONC
    // cannot hold infinity or NaN, and every way of saying it anyway loses the value silently:
    // `".inf"` is a string where a number was (and a reader cannot tell the two apart), `null` - what
    // `JSON.stringify` emits - is a different number, and a bare `Infinity` is text this library's own
    // strict reader rejects on purpose. Refusal is the only option that keeps a document honest about
    // what it did, and it is how this writer already treats an unrepresentable alias.
    for source in ["{a: Infinity}", "{a: -Infinity}", "{a: NaN}", "[Infinity]"] {
        let node = crate::from_json5(source).unwrap();
        for emitted in [to_json_text(&node), to_jsonc_text(&node)] {
            assert!(
                matches!(
                    emitted,
                    Err(SerializeError::UnsupportedValue(
                        "json-cannot-represent-non-finite"
                    ))
                ),
                "{source} emitted {emitted:?}"
            );
        }
        // The dialect that owns the token still emits it, nested as well as at the root, and still
        // reads back to the same text - the pair is a round trip, not a rendering.
        let json5 = to_json5_text(&node).unwrap();
        assert!(
            json5.contains("Infinity") || json5.contains("NaN"),
            "{source} lost its token: {json5}"
        );
        let again = crate::from_json5(&json5).unwrap();
        assert_eq!(
            to_json5_text(&again).unwrap(),
            json5,
            "{json5} is not a fixed point"
        );
    }
}

#[test]
fn a_string_that_spells_infinity_stays_a_string() {
    // The other half of #312, and the reason `is_json5_number` no longer lists these words. Under
    // the core schema `Infinity` is a *string* - the hub's spelling of the number is `.inf` - so
    // emitting the word bare turned text into a number on the way out. This was pinned as a known
    // limitation (`test_json5_ambiguous_spellings_are_bare` in the Python suite); the
    // value-derived writer closes it.
    //
    // `NaN` is deliberately not in this list: the core schema resolves it to a float, so a plain
    // `NaN` *is* a number and the dialect emits it bare. Only the spellings core reads as strings
    // are the ambiguity.
    for word in ["Infinity", "-Infinity", "+Infinity"] {
        let n = CustomNode::plain_scalar(word);
        let j5 = to_json5_text(&n).unwrap();
        assert_eq!(j5, format!("\"{word}\""), "{word} is a string, not a token");
        // And reading that back keeps it a string: the type survives the round trip.
        let back = crate::from_json5(&j5).unwrap();
        assert_eq!(to_json5_text(&back).unwrap(), j5);
    }
}

#[test]
fn json5_round_trip_is_idempotent() {
    // parse -> emit -> parse -> emit reaches a fixed point, and the
    // intermediate AST carries no lost comments or exotic numbers.
    let src = "{ a: 0x1F, b: .5, c: 'str', d: Infinity }";
    let once = to_json5_text(&crate::from_json5(src).unwrap()).unwrap();
    let twice = to_json5_text(&crate::from_json5(&once).unwrap()).unwrap();
    assert_eq!(once, twice, "not a fixed point:\n{once}\n{twice}");
    assert!(once.contains("0x1F"), "{once}");
    assert!(once.contains(".5"), "{once}");
}

#[test]
fn every_comment_position_survives_both_dialect_writers() {
    // Issue #359's eleven positions, asserted on the **Rust route** (`from_jsonc` straight into the
    // hub AST). The Python matrix in `tests/test_json.py` reaches the same shapes through
    // `parse(from_jsonc(..))`, i.e. via a YAML text round trip, which re-attributes the note: the
    // parsed key carries `Y` in `comment(standalone = false)` while the YAML route hands it over as
    // a leading note. Deleting the key's line-end branch therefore left both suites green - found
    // by mutation control, and the reason this test exists.
    const CASES: [(&str, &str); 11] = [
        ("// A\n{\"k\": 1}", "A"),
        ("{\n  // B\n  \"k\": 1\n}", "B"),
        ("{\"k\": 1 // C\n}", "C"),
        ("{\"k\": /* D */ 1}", "D"),
        ("{\"a\": [1, /* E */ 2]}", "E"),
        ("{\"a\": [1, 2] /* T */}", "T"),
        ("{\"a\": {\"b\": 1 /* G */}}", "G"),
        ("{\"a\": 1, /* X */ \"b\": 2}", "X"),
        ("{\"a\": 1, /* Y */ \"b\": [1, 2]}", "Y"),
        ("{\"a\": 1, /* Z */ \"b\": {\"c\": 2}}", "Z"),
        ("{\"k\": 1\n/* H */}", "H"),
    ];
    let mut dropped = Vec::new();
    for (src, marker) in CASES {
        let ast = crate::from_jsonc(src).unwrap_or_else(|e| panic!("{src:?} must parse: {e}"));
        for (label, text) in [
            ("jsonc pretty", to_jsonc_text_pretty(&ast, 2).unwrap()),
            ("jsonc compact", to_jsonc_text(&ast).unwrap()),
            ("json5 pretty", to_json5_text_pretty(&ast, 2).unwrap()),
            ("json5 compact", to_json5_text(&ast).unwrap()),
        ] {
            if !text.contains(marker) {
                dropped.push(format!("{marker:?} lost by {label}: {text:?}"));
            }
        }
    }
    assert!(dropped.is_empty(), "dropped notes:\n{}", dropped.join("\n"));
}

#[test]
fn stacked_leading_notes_survive_both_layouts_and_reach_a_fixed_point() {
    // The generated-tree fixed points in `fmt_pbt` never fill `decor` - `arb_node_meta` leaves it
    // `None` - so a *stack* of leading notes, what `NodeDecor::push_leading_comment` exists for,
    // was pinned only by a hand-written Python case on the YAML route.
    //
    // Four placements, not one: the first version of this test stacked notes only ahead of the
    // document, which the root emission writes, so truncating the pair loop's stack to a single
    // note passed it. Mutation control caught that, and the shapes below are the answer.
    let mut failures = Vec::new();
    for count in 1..=4usize {
        let top: String = (0..count).map(|i| format!("// note {i}\n")).collect();
        let inside: String = (0..count).map(|i| format!("  // note {i}\n")).collect();
        let trailing: String = (0..count).map(|i| format!("// note {i}\n")).collect();
        let flow: String = (0..count).map(|i| format!("// note {i} ")).collect();
        let sources = [
            ("above the document", format!("{top}{{\"k\": 1}}")),
            ("above the key", format!("{{\n{inside}  \"k\": 1\n}}")),
            (
                "above a collection value",
                format!("{{\"a\": 1, {flow}\n  \"b\": [1, 2]\n}}"),
            ),
            ("after the last member", format!("{{\"k\": 1\n{trailing}}}")),
        ];
        for (place, src) in sources {
            let ast = crate::from_jsonc(&src).unwrap_or_else(|e| panic!("{src:?} must parse: {e}"));
            let emitted = [
                (
                    "jsonc pretty",
                    2usize,
                    to_jsonc_text_pretty(&ast, 2).unwrap(),
                ),
                ("jsonc compact", 0, to_jsonc_text(&ast).unwrap()),
                ("json5 pretty", 2, to_json5_text_pretty(&ast, 2).unwrap()),
                ("json5 compact", 0, to_json5_text(&ast).unwrap()),
            ];
            for (label, step, once) in emitted {
                for i in 0..count {
                    if !once.contains(&format!("note {i}")) {
                        failures.push(format!(
                            "{label} lost note {i} of a stack of {count} {place}: {once:?}\nfrom {src:?}"
                        ));
                    }
                }
                let reread = if label.starts_with("jsonc") {
                    crate::from_jsonc(&once)
                } else {
                    crate::from_json5(&once)
                };
                let Ok(reread) = reread else {
                    failures.push(format!(
                        "{label} ({count} notes {place}) wrote text that will not re-read: {once:?}"
                    ));
                    continue;
                };
                // Compact used to fail here for stacks of two or more notes: it writes them on
                // one line, and the parser gave a same-line note the single inline slot, so each
                // overwrote the last and `{/* note 0 *//* note 1 */"k":1}` re-read with one note
                // (issue #361). A run of same-line notes now goes to the leading list, which holds
                // any number in source order, so every layout is checked below.
                let twice = match (step, label.starts_with("jsonc")) {
                    (2, true) => to_jsonc_text_pretty(&reread, 2).unwrap(),
                    (2, false) => to_json5_text_pretty(&reread, 2).unwrap(),
                    (_, true) => to_jsonc_text(&reread).unwrap(),
                    (_, false) => to_json5_text(&reread).unwrap(),
                };
                if once != twice {
                    failures.push(format!(
                        "{label} moved a stack of {count} notes {place}:\n  first:  {once:?}\n  second: {twice:?}"
                    ));
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} stacked-note cases failed:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// What both comment spellings owe a note, pinned as behaviour rather than as one implementation:
/// interior breaks become spaces while the ends drop, and a `*/` inside a block carrier is split
/// before it can close the comment early. Neither shape comes off the JSON reader — a JSONC block
/// comment cannot contain `*/` and a `//` comment cannot span lines — but both come off the hub,
/// where a YAML source note or `set_comment` carries any text. This is what `to_jsonc_notes` and
/// `to_json5_notes` price, and the block half is the part `push_block_flat` now writes in a
/// single pass.
#[test]
fn a_note_is_flattened_and_a_block_carrier_splits_its_own_terminator() {
    let mut root = CustomNode::plain_mapping(
        vec![(CustomNode::plain_scalar("k"), CustomNode::plain_scalar("1"))]
            .into_iter()
            .collect(),
    );
    root.push_leading_comment(pyrs_ast::ast::Comment {
        text: alloc::sync::Arc::from("  first\r\nsecond  "),
        standalone: true,
    });
    let pretty = to_jsonc_text_pretty(&root, 2).unwrap();
    assert!(
        pretty.starts_with("// first  second\n{"),
        "the line spelling did not flatten and trim in place: {pretty:?}"
    );

    let mut value = CustomNode::plain_scalar("1");
    value.push_leading_comment(pyrs_ast::ast::Comment {
        text: alloc::sync::Arc::from("ends */ here"),
        standalone: true,
    });
    let compact = to_jsonc_text(&CustomNode::plain_mapping(
        vec![(CustomNode::plain_scalar("k"), value)]
            .into_iter()
            .collect(),
    ))
    .unwrap();
    assert!(
        compact.contains("/* ends * / here */"),
        "the block spelling wrote a terminator that closes the comment early: {compact:?}"
    );
    let reread =
        crate::from_jsonc(&compact).unwrap_or_else(|e| panic!("{compact:?} will not re-read: {e}"));
    assert_eq!(
        to_jsonc_text(&reread).unwrap(),
        compact,
        "the split terminator moved the note on the second round"
    );
}

/// The vector scan replaces a byte-at-a-time predicate that decides where escaping begins, so a
/// stop set differing by one byte would silently rewrite escapes rather than crash. Every byte
/// value is asked for at every offset of a tail crossing the vector boundary, for both
/// delimiters, against an inline restatement of the set.
#[test]
fn the_escape_scan_stops_where_the_byte_loop_stops_at_every_offset() {
    let mut corpus: Vec<u8> = (0..=255u8).collect();
    corpus.push(0xE2);
    corpus.push(0x82);
    corpus.push(0xAC);
    for start in 0..corpus.len() {
        let tail = &corpus[start..];
        let plain = tail
            .iter()
            .position(|&b| b == b'"' || b == b'\\' || b < 0x20)
            .unwrap_or(tail.len());
        let single = tail
            .iter()
            .position(|&b| b == b'\'' || b == b'\\' || b < 0x20)
            .unwrap_or(tail.len());
        assert_eq!(escape_start::<b'"'>(tail, 0), plain, "offset {start}");
        assert_eq!(escape_start::<b'\''>(tail, 0), single, "offset {start}");
    }
}

/// The fast path must be byte-identical to the char loop at the lengths where a vector boundary
/// falls inside the value, including a stop byte at index 15, 16 and 17. The two writers spell
/// a control byte's escape in different cases, so each keeps its own.
#[test]
fn a_bulk_copied_prefix_writes_what_the_char_loop_would_have_written() {
    fn expected(text: &str, delimiter: char, upper: bool) -> String {
        let mut out = String::new();
        out.push(delimiter);
        for c in text.chars() {
            if c == delimiter || c == '\\' {
                out.push('\\');
                out.push(c);
            } else if c == '\n' {
                out.push_str("\\n");
            } else if c == '\r' {
                out.push_str("\\r");
            } else if c == '\t' {
                out.push_str("\\t");
            } else if (c as u32) < 0x20 {
                let code = c as u32;
                let escape = if upper {
                    format!("\\u{code:04X}")
                } else {
                    format!("\\u{code:04x}")
                };
                out.push_str(&escape);
            } else {
                out.push(c);
            }
        }
        out.push(delimiter);
        out
    }
    for length in [0usize, 1, 15, 16, 17, 31, 33, 256] {
        for stop in ['"', '\\', '\u{1}', '’'] {
            for at in 0..=length {
                let text = format!("{}{}{}", "a".repeat(at), stop, "a".repeat(length - at));
                let mut quoted = String::new();
                write_json_string(&text, &mut quoted);
                let mut single = String::new();
                write_single_quoted(&text, &mut single);
                assert_eq!(
                    quoted,
                    expected(&text, '"', false),
                    "length {length} at {at}"
                );
                assert_eq!(
                    single,
                    expected(&text, '\'', true),
                    "length {length} at {at}"
                );
            }
        }
    }
}

/// The dispatch decides by `target_arch`, so on an x86 CI the scalar loop only ever sees the
/// last partial vector - yet that loop is the whole answer the aarch64 wheels ship. Ask both
/// the same questions over a body that crosses the boundary, with a stop byte at every value
/// and at offsets where a vector starts, ends and straddles it, and require the same index.
#[test]
#[cfg(target_arch = "x86_64")]
fn the_scalar_scan_the_other_architectures_ship_answer_what_the_vector_answers() {
    fn agree<const QUOTE: u8>(bytes: &[u8], what: &str) {
        for pos in [0usize, 1, 7, 15, 16, 17, 31, 33, 63, 64, 79, 80] {
            let pos = pos.min(bytes.len());
            assert_eq!(
                escape_start_scalar::<QUOTE>(bytes, pos),
                escape_start_sse2::<QUOTE>(bytes, pos),
                "{what} from {pos}: {bytes:?}"
            );
        }
    }
    // 'a' is content in both dialects, so a stop is only ever caused by the byte placed.
    let mut body = vec![b'a'; 80];
    agree::<b'"'>(&body, "unbroken run");
    agree::<b'\''>(&body, "unbroken run");
    for offset in [0usize, 1, 7, 14, 15, 16, 17, 31, 32, 47, 63, 64, 79] {
        for value in 0u8..=255 {
            body[offset] = value;
            let what = format!("stop byte {value:#04x} at {offset}");
            agree::<b'"'>(&body, &what);
            agree::<b'\''>(&body, &what);
            body[offset] = b'a';
        }
    }
    // A three-byte character the scan must never stop on, straddling every boundary.
    for offset in 0..=77 {
        body[offset] = 0xE2;
        body[offset + 1] = 0x82;
        body[offset + 2] = 0xAC;
        let what = format!("multi-byte run at {offset}");
        agree::<b'"'>(&body, &what);
        agree::<b'\''>(&body, &what);
        body[offset..offset + 3].fill(b'a');
    }
}
