use super::*;
use crate::from_toml;

// The two quotiers asked for as values rather than as appends. Production writes straight into
// the document buffer - that is the whole point of them - so only the assertions need a String
// back, and building it here keeps a test-only path out of the shipped code.
fn quoted(s: &str) -> String {
    let mut out = String::new();
    push_quoted(&mut out, s);
    out
}

fn multiline(value: &str) -> String {
    let mut out = String::new();
    push_multiline(&mut out, value);
    out
}

/// TOML has no signed zero: `a = -0` is legal text whose value is `0`. The integer pass-through
/// kept the spelling it was handed, so a tree read from `-0` wrote `-0` again and a tree whose
/// text came from the hub's `-0` (YAML `-0`, libFuzzer `edit_yaml` crash-917e103b) wrote text that
/// re-read as `0` and moved on the second emission. A fixed point is spelled the way the reader
/// spells it, so a signed zero is written as the plain zero.
#[test]
fn a_signed_zero_is_written_as_the_zero_the_reader_spells_back() {
    for text in ["a = -0\n", "a = +0\n"] {
        let ast = from_toml(text).expect("a signed zero is legal TOML");
        let once = to_toml(&ast).expect("an integer in a root table writes");
        assert_eq!(once, "a = 0\n", "{text} must be written as it reads back");
        let back = from_toml(&once).expect("the emission re-reads");
        let twice = to_toml(&back).expect("and re-writes");
        assert_eq!(once, twice, "not a fixed point: {once:?} -> {twice:?}");
    }
}

#[test]
fn the_bulk_path_and_the_loop_escape_identically_over_every_byte() {
    // A second implementation, written from the TOML grammar rather than from this module, so the
    // bulk branch and the character loop cannot both be wrong in the same way. All 256 byte-values
    // are walked because that is precisely where the two branches disagree in risk: one table
    // decides which strings skip the loop, and the loop decides what escaping means.
    let reference = |s: &str| {
        let mut out = String::from("\"");
        for c in s.chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\u{8}' => out.push_str("\\b"),
                '\t' => out.push_str("\\t"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\u{c}' => out.push_str("\\f"),
                c if (c as u32) < 0x20 || c == '\u{7f}' => {
                    out.push_str(&format!("\\u{:04X}", c as u32));
                }
                c => out.push(c),
            }
        }
        out.push('"');
        out
    };
    for b in 0u32..=0xff {
        let c = char::from_u32(b).expect("every byte is a Unicode scalar when widened");
        let s = c.to_string();
        assert_eq!(quoted(&s), reference(&s), "byte {b:#04x} escaped wrong");
    }

    // Multi-line: the predicate claims a tab and a newline may stay literal. Check that claim
    // against text that exercises it rather than trusting the table - and check the other side too,
    // because a predicate that is too generous emits raw CR, which no reader accepts.
    let literal = "line1\nline2\ttabbed";
    assert!(
        !literal.bytes().any(forbidden_multi_line),
        "predicate rejects legal literal content"
    );
    assert_eq!(multiline(literal), format!("\"\"\"{literal}\"\"\""));
    let needs_crlf = "a\r\nb";
    assert!(
        needs_crlf.bytes().any(forbidden_multi_line),
        "CR must leave the bulk path"
    );
    // The asymmetry is the point: a multi-line body may keep a newline literal, so only the CR is
    // escaped. (An earlier draft of this assertion demanded an escaped newline too, and was wrong
    // - the code was not.)
    assert_eq!(multiline(needs_crlf), "\"\"\"a\\r\nb\"\"\"");
}

/// The scalar text of the single value in a decoded one-key table, for comparing a round trip
/// against the string it started as.
fn text_of(node: &pyrs_ast::ast::CustomNode) -> String {
    let pyrs_ast::ast::CustomNode::Mapping { pairs, .. } = node else {
        panic!("expected a table, got {node:?}");
    };
    let (_, value) = pairs.iter().next().expect("one key-value pair");
    let pyrs_ast::ast::CustomNode::Scalar { value, .. } = value else {
        panic!("expected a scalar string, got {value:?}");
    };
    value.to_string()
}
use pyrs_ast::ast::Comment;

// The YAML-source round-trip (`parse -> to_toml -> from_toml`) needs the
// YAML parser and lives in `pyrs-yaml-core` `src/integration/toml_family.rs`.

#[test]
fn an_undecorated_inline_table_writes_compact_and_loads_as_1_0() {
    // The compact form is what the writer owes a table that carries no note, and this is the arm
    // the property tier reaches only when generation happens to draw a `flow_style` mapping
    // without a note on it. So the shapes are named here: a table read from `{…}` text, an empty
    // table, and a table nested in an array — each written back with no interior line break, and
    // each loadable under the 1.0 reader. Forcing the multi-line branch reddens this test, which
    // is what makes the claim a guard rather than a comment.
    for source in [
        "a = { b = 1 }\n",
        "a = { b = 1, c = 2 }\n",
        "a = {}\n",
        "list = [ { b = 1 }, { c = 2 } ]\n",
        "top = { mid = { deep = 1 } }\n",
    ] {
        let tree = crate::from_toml(source).unwrap_or_else(|e| panic!("{source:?}: {e}"));
        let text = crate::to_toml(&tree).unwrap_or_else(|e| panic!("{source:?}: {e}"));
        assert!(
            !text.contains("{\n"),
            "an undecorated table was written multi-line, which is 1.1 syntax:\n{text}"
        );
        crate::from_toml_v1_0(&text).unwrap_or_else(|e| {
            panic!("1.0 refused the writer's own text for {source:?}: {e}\n{text}")
        });
    }
}

#[test]
fn the_1_0_reader_refuses_the_1_1_inline_table_freedom() {
    // The premise of `prop_toml_undecorated_output_loads_as_1_0`: a newline inside an inline table
    // is what TOML 1.1 added (the release lifted the multi-line-inline-table restriction, so a
    // comment can live inside `{…}`), and our own 1.0 reader must refuse it — otherwise the
    // dialect split is only a name and a 1.1-shaped document would load as 1.0 while nothing in
    // the wild could. Both halves are asserted: 1.0 refuses, 1.1 accepts, and the single-line
    // spelling — the one the writer owes an undecorated tree — loads under both.
    let multiline = "a = {\n  b = 1,\n}\n";
    assert!(
        crate::from_toml_v1_0(multiline).is_err(),
        "1.0 accepted a multi-line inline table, which is 1.1 syntax"
    );
    assert!(
        crate::from_toml(multiline).is_ok(),
        "1.1 refused its own syntax: {multiline}"
    );
    let commented = "a = { b = 1 # note\n }\n";
    assert!(
        crate::from_toml_v1_0(commented).is_err(),
        "1.0 accepted a comment inside an inline table"
    );
    for spelling in ["a = { b = 1 }\n", "a = {}\n"] {
        assert!(
            crate::from_toml_v1_0(spelling).is_ok(),
            "1.0 refused the compact inline table {spelling:?}"
        );
        assert!(
            crate::from_toml(spelling).is_ok(),
            "1.1 refused the compact inline table {spelling:?}"
        );
    }
}

#[test]
fn the_two_quoting_forms_agree_with_their_readers() {
    // Both writers must produce text that reads back as the value it started with, for inputs on
    // both sides of every escaping boundary: quote, backslash, tab, newline, a run of newlines,
    // CR, DEL, a C0 code, non-ASCII text that must survive as UTF-8, and empty. The corpus gate
    // checks the same property against `tomllib`; this checks it per form, where a failure names
    // the value and the spelling instead of a percentage.
    for value in [
        "plain",
        "a b",
        "with \"quote\"",
        "back\\slash",
        "tab\there",
        "nl\nhere",
        "run\n\n\nof them",
        "del\u{7f}here",
        "caf\u{e9}",
        "\u{1}",
        "cr\rhere",
        "mixed \"q\"\ttab\u{7f}",
        "",
    ] {
        let one = quoted(value);
        let back = crate::from_toml(&format!("k = {one}\n"))
            .unwrap_or_else(|e| panic!("{value:?} -> {one:?} rejected: {e}"));
        assert_eq!(
            text_of(&back),
            value,
            "basic round trip broke for {value:?}: {one:?}"
        );
        let multi = multiline(value);
        let back = crate::from_toml(&format!("k = {multi}\n"))
            .unwrap_or_else(|e| panic!("{value:?} -> {multi:?} rejected: {e}"));
        assert_eq!(
            text_of(&back),
            value,
            "multi-line round trip broke for {value:?}: {multi:?}"
        );
    }
}

#[test]
fn a_run_of_newlines_stays_escaped_in_a_single_line_string() {
    // toml-test `valid/string/hex-escape`: the basic-string writer escaped the first newline
    // and then emitted the rest of the run as *raw* newlines, which a single-line basic string
    // may not contain - `tomllib` reports `Illegal character '\n'`. The collapse was written for
    // the line-ending-backslash trick, which only exists inside a multi-line string.
    for src in [
        "k = \"a\\nb\"\n",
        "k = \"a\\n\\nb\"\n",
        "k = \"a\\n\\n\\nb\"\n",
        "k = \"a\\n\\r\\nb\"\n",
    ] {
        let ast = from_toml(src).unwrap_or_else(|e| panic!("fixture must parse {src:?}: {e}"));
        let text = to_toml(&ast).expect("serializes");
        let body = text
            .strip_prefix("k = \"")
            .and_then(|t| t.strip_suffix("\"\n"))
            .unwrap_or_else(|| panic!("expected a single-line basic string: {text:?}"));
        assert!(
            !body.contains('\n'),
            "raw newline inside a single-line string: {text:?}"
        );
        assert!(from_toml(&text).is_ok(), "output must re-parse: {text:?}");
    }
}

#[test]
fn a_del_in_a_basic_string_is_escaped_because_toml_forbids_it_raw() {
    // toml-test's encoder corpus surfaced this: `to_toml` wrote `"x\u{7f}y"` with DEL raw, and
    // TOML forbids DEL in every string and comment form - the rule `parser::forbidden_control`
    // states and enforces. So the writer emitted text that this crate's own reader rejects,
    // let alone a reference one.
    let ast = from_toml("k = \"x\\u007Fy\"\n").expect("fixture parses");
    let text = to_toml(&ast).expect("serializes");
    assert!(!text.contains('\u{7f}'), "raw DEL emitted: {text:?}");
    assert_eq!(
        text, "k = \"x\\u007Fy\"\n",
        "the escaped spelling must be stable"
    );
    assert!(from_toml(&text).is_ok(), "output must re-parse: {text:?}");
}

#[test]
fn a_del_in_a_multiline_string_is_escaped_too() {
    // Same rule, other form: a multi-line basic string may not hold a raw DEL either, so the
    // two escaping paths cannot be fixed independently.
    let ast = from_toml("k = \"\"\"a\\u007Fb\"\"\"\n").expect("fixture parses");
    let text = to_toml(&ast).expect("serializes");
    assert!(!text.contains('\u{7f}'), "raw DEL emitted: {text:?}");
    let again = from_toml(&text).expect("output re-parses");
    assert_eq!(
        to_toml(&again).expect("re-serializes"),
        text,
        "not a fixed point"
    );
}

#[test]
fn to_toml_preserves_multiline_string_shape() {
    // PR #132: a `"""…"""` source is marked multi-line, projected as a
    // Literal block, and re-emitted as a `"""` block with the value intact.
    let src = "x = \"\"\"line1\nline2\"\"\"\n";
    let ast = from_toml(src).unwrap();
    let text = to_toml(&ast).unwrap();
    assert!(text.contains("\"\"\""), "{text}");
    // Idempotent: re-parsing the emitted text yields the same output.
    let back = from_toml(&text).unwrap();
    assert_eq!(to_toml(&back).unwrap(), text);
    // A single-line basic string is NOT marked multi-line.
    let single = to_toml(&from_toml("x = \"a\\nb\"\n").unwrap()).unwrap();
    assert!(!single.contains("\"\"\""), "{single}");
}

#[test]
fn to_toml_rejects_root_scalar_and_null() {
    assert!(to_toml(&CustomNode::plain_scalar("x")).is_err());
    let mut pairs = pyrs_ast::ast::NodeMap::default();
    pairs.insert(CustomNode::plain_scalar("k"), CustomNode::plain_null());
    let ast = CustomNode::plain_mapping(pairs);
    assert!(to_toml(&ast).is_err());
}

#[test]
fn to_toml_refuses_keys_that_become_one_key_without_the_tag() {
    // The shape `fmt_pbt::prop_toml_writer_is_fixed_point` drew at random on 2026-10-27 (seed
    // `16b4a97ca3115ecd9db10190e1011152ad03ac4adc071ec35866819a861a72dd`): `c` beside `!A c`,
    // which the reader keeps apart because a tag is part of a key's identity in YAML. TOML has
    // no spelling for that tag, so the pair used to go out as `c = 0` and `c = "!"` - text this
    // crate's own reader rejects, which is why the writer is asked to refuse instead.
    let mut tagged = CustomNode::plain_scalar("c");
    tagged.set_tag(pyrs_ast::ast::Tag::local("A"));
    let mut pairs = pyrs_ast::ast::NodeMap::default();
    pairs.insert(CustomNode::plain_scalar("c"), CustomNode::plain_scalar("0"));
    pairs.insert(tagged, CustomNode::plain_scalar("!"));
    assert_eq!(
        to_toml(&CustomNode::plain_mapping(pairs))
            .unwrap_err()
            .to_string(),
        "toml-keys-collide-without-metadata"
    );

    // Two clean keys that differ are not the writer's business: the gate that keeps the common
    // path cheap must not become a refusal of documents that were never at risk.
    let mut ok = pyrs_ast::ast::NodeMap::default();
    ok.insert(CustomNode::plain_scalar("c"), CustomNode::plain_scalar("0"));
    ok.insert(CustomNode::plain_scalar("d"), CustomNode::plain_scalar("1"));
    assert_eq!(
        to_toml(&CustomNode::plain_mapping(ok)).unwrap(),
        "c = 0\nd = 1\n"
    );

    // And a tagged key whose text is unique still writes: the refusal is about the collision,
    // not about tags, which the emitter elsewhere carries through the projection on purpose.
    let mut alone = pyrs_ast::ast::NodeMap::default();
    let mut keyed = CustomNode::plain_scalar("c");
    keyed.set_tag(pyrs_ast::ast::Tag::local("A"));
    alone.insert(keyed, CustomNode::plain_scalar("0"));
    alone.insert(CustomNode::plain_scalar("d"), CustomNode::plain_scalar("1"));
    assert_eq!(
        to_toml(&CustomNode::plain_mapping(alone)).unwrap(),
        "c = 0\nd = 1\n"
    );
}

#[test]
fn string_true_stays_string() {
    let ast = from_toml("s = \"true\"\nn = \"42\"\n").unwrap();
    let CustomNode::Mapping { pairs, .. } = &ast else {
        panic!()
    };
    for (_, v) in pairs {
        assert!(
            matches!(
                v,
                CustomNode::Scalar {
                    style: ScalarStyle::DoubleQuoted,
                    ..
                }
            ),
            "toml strings must not re-resolve"
        );
    }
}

#[test]
fn float_specials_map_both_ways() {
    let ast = from_toml("i = inf\nm = nan\nbig = 1.0e10\n").unwrap();
    let text = to_toml(&ast).unwrap();
    assert!(text.contains("inf"), "{text}");
    assert!(text.contains("nan"), "{text}");
}

#[test]
fn emits_top_level_pairs_before_sections() {
    // Regression: toml_edit put top-level pairs first; the writer must
    // preserve that invariant because TOML requires it.
    let src = "title = \"x\"\n\n[srv]\nport = 1\n";
    let ast = from_toml(src).unwrap();
    let text = to_toml(&ast).unwrap();
    let title_idx = text.find("title = ").expect("title line");
    let srv_idx = text.find("[srv]").expect("[srv] section");
    assert!(
        title_idx < srv_idx,
        "sections must follow top-level: {text}"
    );
}

/// The tree's order outranks a section header's placement. TOML admits no root key/value after
/// a root table header, so a table the tree lists ahead of a later pair cannot keep the header
/// form without that pair's key moving ahead of it - which is what the round trip used to do:
/// `0` holding a table and then `a` came back as `a`, `0`
/// (`prop_toml_roundtrip_preserves_the_tree`, 20 000 generated cases). Such a table goes out
/// inline, at its own position. Every order TOML can spell with headers - which is every order
/// a parsed document has - still gets the form above.
#[test]
fn a_section_before_a_pair_keeps_the_order_by_going_inline() {
    let mut table = pyrs_ast::ast::NodeMap::default();
    table.insert(CustomNode::plain_scalar("A"), CustomNode::plain_scalar("a"));
    let mut pairs = pyrs_ast::ast::NodeMap::default();
    pairs.insert(
        CustomNode::plain_scalar("0"),
        CustomNode::Mapping {
            pairs: table,
            flow_style: false,
            meta: pyrs_ast::ast::NodeMeta::default(),
        },
    );
    pairs.insert(CustomNode::plain_scalar("a"), CustomNode::plain_scalar("b"));
    let node = CustomNode::Mapping {
        pairs,
        flow_style: false,
        meta: pyrs_ast::ast::NodeMeta::default(),
    };

    let text = to_toml(&node).expect("the tree writes");
    assert_eq!(text, "0 = {A = \"a\"}\na = \"b\"\n", "{text:?}");
    let back = from_toml(&text).expect("the text reads");
    let CustomNode::Mapping { pairs: keys, .. } = &back else {
        panic!("a table root reads back as a mapping");
    };
    let names: Vec<String> = keys
        .iter()
        .map(|(k, _)| match k {
            CustomNode::Scalar { value, .. } => value.to_string(),
            _ => panic!("a scalar key was expected"),
        })
        .collect();
    assert_eq!(names, ["0", "a"], "the key order survives: {text:?}");
    assert_eq!(
        to_toml(&back).expect("writes twice"),
        text,
        "not a fixed point"
    );
}

#[test]
fn preserves_radix_integer_source_spelling() {
    // Fidelity #108: radix integers round-trip with their original prefix +
    // case intact, binary included — `0b` rides the hub under a `!!int` tag,
    // which every writer has honoured since (bu). Underscore separators are a
    // legal TOML spelling between digits and are kept too.
    for (src, expected) in [
        ("v = 0xDEADBEEF\n", "v = 0xDEADBEEF\n"),
        ("v = 0o755\n", "v = 0o755\n"),
        ("v = -31\n", "v = -31\n"),
        ("v = 0xFF_FF\n", "v = 0xFF_FF\n"),
        ("v = 0o1_7\n", "v = 0o1_7\n"),
        ("v = 0b101\n", "v = 0b101\n"),
        ("v = 0b1101_0110\n", "v = 0b1101_0110\n"),
    ] {
        let ast = from_toml(src).unwrap();
        let text = to_toml(&ast).unwrap();
        assert_eq!(text, expected, "radix fidelity lost on {src:?}");
    }
    // toml-test: a sign is only legal on decimal integers, never on a
    // `0x`/`0o`/`0b` prefixed literal, so these must be rejected.
    for bad in ["v = -0x1F\n", "v = +0o644\n", "v = +0b101\n"] {
        assert!(
            from_toml(bad).is_err(),
            "signed radix wrongly accepted on {bad:?}"
        );
    }
}

#[test]
fn preserves_exponent_float_source_spelling() {
    // Fidelity #108: exponent floats round-trip byte-for-byte.
    for src in [
        "v = 1e10\n",
        "v = -3.14e-2\n",
        "v = 6.02E23\n",
        "v = 0.0e1\n",
        // An explicit `+` is a legal exponent spelling and part of the
        // source text; dropping it made the second emission `0e8`
        // (libFuzzer `edit_yaml` crash-8a14f730).
        "v = +0e8\n",
        "v = +1.5e+3\n",
    ] {
        let ast = from_toml(src).unwrap();
        let text = to_toml(&ast).unwrap();
        assert_eq!(text, src, "float fidelity lost on {src:?}");
    }
}

#[test]
fn preserves_decimal_underscore_separators_and_plus_signs() {
    // Both are legal TOML spellings (twelve months of `boundaries.md`
    // claimed otherwise). The parser now records the token text, so the
    // writer's literal gate has to accept the same grammar it emits.
    for src in [
        "a = 1_000\n",
        "a = +42\n",
        "a = -1_000\n",
        "a = 5_349_221\n",
        "a = +9_223_372_036_854_775_807\n",
    ] {
        let ast = from_toml(src).unwrap();
        let text = to_toml(&ast).unwrap();
        assert_eq!(text, src, "decimal fidelity lost on {src:?}");
        assert_eq!(
            to_toml(&from_toml(&text).unwrap()).unwrap(),
            text,
            "not a fixed point on {src:?}"
        );
    }
}

#[test]
fn a_quoted_integer_stays_a_string_unless_a_tag_says_otherwise() {
    let pair = |node: CustomNode| {
        CustomNode::plain_mapping(
            [(CustomNode::plain_scalar("a"), node)]
                .into_iter()
                .collect(),
        )
    };
    // Untagged quoted `42` is YAML's way of saying "text", so it stays one.
    assert_eq!(
        to_toml(&pair(CustomNode::quoted_scalar("42"))).unwrap(),
        "a = \"42\"\n"
    );
    // The projection tags `-1_000` because Core cannot read it, and the
    // leading `-` makes the YAML emitter quote the text. The tag is
    // authoritative: the TOML writer must still emit an integer.
    let mut tagged = CustomNode::quoted_scalar("-1_000");
    tagged.set_tag(pyrs_ast::ast::Tag {
        handle: "!!".to_string(),
        suffix: "int".to_string(),
    });
    assert_eq!(to_toml(&pair(tagged)).unwrap(), "a = -1_000\n");
}

#[test]
fn parse_emit_is_idempotent_on_mixed_forms() {
    // Full-shape round trip: every numeric spelling we support
    // stabilises on the second pass, so `to_toml(from_toml(x))`
    // is a fixed point after one application.
    let src = "hex = 0xDEADBEEF\ndec = 42\nexp = 1e10\nneg = -3\nzero = 0\n";
    let once = to_toml(&from_toml(src).unwrap()).unwrap();
    let twice = to_toml(&from_toml(&once).unwrap()).unwrap();
    assert_eq!(once, twice);
    assert_eq!(once, src);
}

#[test]
fn preserves_blank_line_between_pairs() {
    // PR #114: a blank line separating two top-level pairs is a
    // visual grouping cue the writer must reproduce. The Q2 rule
    // suppresses blank at the very first pair (nothing precedes it).
    let src = "a = 1\n\nb = 2\n";
    let out = to_toml(&from_toml(src).unwrap()).unwrap();
    assert_eq!(out, src, "{out}");
}

#[test]
fn preserves_blank_line_before_section() {
    let src = "a = 1\n\n[srv]\nport = 1\n";
    let out = to_toml(&from_toml(src).unwrap()).unwrap();
    assert_eq!(out, src, "{out}");
}

#[test]
fn section_carries_both_leading_and_trailing_comments() {
    // The whole point of the #114 AST change: one node hosting both
    // slots side by side without one clobbering the other.
    let src = "# leading\n[srv] # trailing\nport = 1\n";
    let ast = from_toml(src).unwrap();
    let out = to_toml(&ast).unwrap();
    assert_eq!(out, src, "{out}");
}

#[test]
fn blank_line_and_leading_comment_coexist() {
    // A blank line separates visual blocks; a leading comment sits
    // directly above its pair. Both hints must survive together.
    let src = "a = 1\n\n# header for b\nb = 2\n";
    let out = to_toml(&from_toml(src).unwrap()).unwrap();
    assert_eq!(out, src, "{out}");
}

#[test]
fn to_toml_preserves_optional_seconds_time_spelling() {
    // PR #116 A4: a source `HH:MM` (no seconds) is preserved as
    // written, not canonicalised back to `HH:MM:00`. Round-trip is
    // byte-stable because the parser stores the exact source text
    // as the datetime scalar value.
    let src = "t = 14:15\ndt = 2010-02-03 14:15\n";
    let out = to_toml(&from_toml(src).unwrap()).unwrap();
    assert_eq!(out, src, "{out}");
}

#[test]
fn the_writer_refuses_the_time_ranges_the_reader_refuses() {
    // The reader policed the time-of-day ranges while the probe policed only their shape, so an
    // AST holding `24:00:00` or an offset of `+24:00` - text no TOML reader takes back - could
    // still be emitted. Both halves now carry the same bounds, which is what the corpus files
    // `invalid/datetime/offset-overflow-hour` and `offset-overflow-minute` describe. A legal
    // document is parsed first and only then re-written, because the reader would refuse these
    // spellings outright.
    for (seed, spelling) in [
        ("t = 17:45:00\n", "24:00:00"),
        ("t = 17:45:00\n", "17:60:00"),
        ("t = 17:45:00\n", "17:45:61"),
        (
            "d = 2020-01-02T03:04:05+09:00\n",
            "2020-01-02T03:04:05+24:00",
        ),
        (
            "d = 2020-01-02T03:04:05+09:00\n",
            "2020-01-02T03:04:05+09:60",
        ),
    ] {
        let mut doc = from_toml(seed).unwrap();
        let CustomNode::Mapping { pairs, .. } = &mut doc else {
            panic!("the seed document is not a table");
        };
        for (_, value) in pairs.iter_mut() {
            let CustomNode::Scalar { value: text, .. } = value else {
                panic!("the seed value is not a scalar");
            };
            *text = alloc::sync::Arc::from(spelling);
        }
        assert!(to_toml(&doc).is_err(), "wrote {spelling}");
    }
}

#[test]
fn a_root_level_inline_table_keeps_its_form_and_its_siblings_order() {
    // Measured before this was fixed: `[p] # t\na = 1\n` for the first case, and
    // `q = 2\n[p]\na = 1\n` for the second. The root classification looked only at "is this
    // value a non-empty mapping", so a source inline table was promoted to a section header -
    // which moves its note off the pair line and, because the grammar wants a table's plain
    // keys before its sub-table headers, pushes a sibling key ahead of it.
    let out = to_toml(&from_toml("p = { a = 1 } # t\n").unwrap()).unwrap();
    assert_eq!(
        out, "p = {a = 1} # t\n",
        "the note left the pair line: {out}"
    );

    // The padding inside the braces is normalised on the first emission (`{ a = 1 }` writes
    // `{a = 1}`), which is spelling, not shape; what used to be lost is the shape itself.
    let src = "p = { a = 1 }\nq = 2\n";
    let out = to_toml(&from_toml(src).unwrap()).unwrap();
    assert_eq!(out, "p = {a = 1}\nq = 2\n", "a sibling key moved: {out}");
    let again = to_toml(&from_toml(&out).unwrap()).unwrap();
    assert_eq!(out, again, "not a fixed point: {again}");

    // The control: a source that reads as a header still writes as one, so this is the reader's
    // `flow_style` bit doing the work and not the writer preferring one spelling.
    let src = "[p]\na = 1\n";
    assert_eq!(to_toml(&from_toml(src).unwrap()).unwrap(), src);
}

#[test]
fn preserves_inline_table_interior_leading_comments() {
    // PR #119: a `# ...` on its own line above an inline-table member
    // is no longer discarded. The top-level writer promotes a
    // non-empty mapping to a `[section]` (long-standing behaviour
    // since #107), and the captured leading note rides along onto
    // the promoted key — so the comment survives the round trip
    // instead of vanishing as it did before this PR.
    let src = "tbl = {\n  # lead a\n  a = 1,\n  # lead b\n  b = 2\n}\n";
    let ast = from_toml(src).unwrap();
    // Structural check: the leading notes landed on the member keys.
    let CustomNode::Mapping { pairs, .. } = &ast else {
        unreachable!()
    };
    let (_, tbl) = pairs.iter().next().unwrap();
    let CustomNode::Mapping { pairs: inner, .. } = tbl else {
        unreachable!()
    };
    let keys: Vec<_> = inner.keys().collect();
    assert_eq!(
        keys[0].leading_comment().map(|c| &*c.text).unwrap(),
        "lead a"
    );
    assert_eq!(
        keys[1].leading_comment().map(|c| &*c.text).unwrap(),
        "lead b"
    );
    // Emit preserves both notes, in the inline form the source used, and a
    // second parse + emit is byte-stable (idempotent normalisation).
    let out = to_toml(&ast).unwrap();
    assert!(out.contains("# lead a"), "leading a lost: {out}");
    assert!(out.contains("# lead b"), "leading b lost: {out}");
    let twice = to_toml(&from_toml(&out).unwrap()).unwrap();
    assert_eq!(out, twice, "not idempotent: {out} vs {twice}");
}

#[test]
fn a_note_between_two_inline_members_keeps_its_own_line() {
    // What this pins is that a note line sitting between two members of a decorated top-level
    // inline table keeps its own line, and that the emission is a fixed point. It is not the
    // guard for the placement rule below - its input parses the note as the *following* key's
    // leading comment, so the trailing-note branch never runs here, and withdrawing that rule
    // leaves this test green. Measured, not assumed: the attribution run said so.
    //
    // It used to pin a `[a]` section as well, because the root classification ignored
    // `flow_style` and promoted every decorated top-level inline table. That rewrite is gone,
    // so the strongest form holds instead: the text is its own first emission.
    let src = "a = {\n  b = 1,\n  # n\n  c = 2\n}\n";
    let ast = from_toml(src).unwrap();
    let out = to_toml(&ast).unwrap();
    assert_eq!(out, src, "note moved off its own line: {out}");
    let again = to_toml(&from_toml(&out).unwrap()).unwrap();
    assert_eq!(out, again, "the emission is not a fixed point: {again}");
}

#[test]
fn a_same_line_note_on_a_non_last_member_stays_on_its_member() {
    // The guard for the placement rule, and it has to build the AST rather than parse text:
    // no valid TOML produces this shape, because `#` runs to end of line and the comma that
    // TOML demands between members cannot sit inside a comment. So the only node carrying a
    // same-line note with a later member after it is one a conversion path (YAML -> hub ->
    // TOML) or a generator hands over - which is how `prop_toml_writer_is_fixed_point` found
    // it at 20 000 cases and could not find it at 256.
    //
    // This used to write the note on a line of its own above the next member, which settles
    // but changes owner: the reader reports a `#` line above a member as that member's leading
    // note, so `# n` came back on `c` instead of `b` (the array arm's defect, measured over
    // the corpus as `p[2]` -> `p[3]`). The note stays on its member's line and the separator
    // moves down instead - `b = 1 # n,` is not TOML, but `b = 1 # n\n  ,` is, and the reader
    // reports the note back on `b`.
    let mut b = CustomNode::plain_scalar("1");
    b.set_comment(Comment {
        text: "n".into(),
        standalone: false,
    });
    let inner = CustomNode::plain_mapping(
        [
            (CustomNode::plain_scalar("b"), b),
            (CustomNode::plain_scalar("c"), CustomNode::plain_scalar("2")),
        ]
        .into_iter()
        .collect(),
    );
    let root = CustomNode::plain_mapping(
        [(
            CustomNode::plain_scalar("t"),
            CustomNode::plain_sequence(vec![inner]),
        )]
        .into_iter()
        .collect(),
    );

    let out = to_toml(&root).unwrap();
    assert_eq!(
        out, "t = [{\n  b = 1 # n\n  ,\n  c = 2\n}]\n",
        "the note did not stay on its member's line: {out}"
    );
    let again = to_toml(&from_toml(&out).unwrap()).unwrap();
    assert_eq!(out, again, "the emission is not a fixed point: {again}");
}

#[test]
fn a_note_on_the_key_line_of_an_inline_member_is_written() {
    // The shape the hub hands over, measured: `arr = [{\n  # n\n  a = 1\n}]` goes to YAML as
    // `arr:\n  - {a: # n\n     1}` because a note that ends the key's line belongs to the key
    // there, and comes back with `n` on the KEY node's inline slot. That slot is the one this
    // writer never read - it looked at the key's leading list and the value's inline slot - so
    // the note vanished on the second hop: `arr = [{a = 1}]`.
    //
    // A note's own line above the member is where the TOML reader reports it from, so emitting
    // it there settles in one hop even though the slot it arrives in has no TOML counterpart.
    let mut key = CustomNode::plain_scalar("a");
    key.set_comment(Comment {
        text: "n".into(),
        standalone: false,
    });
    let inner =
        CustomNode::plain_mapping([(key, CustomNode::plain_scalar("1"))].into_iter().collect());
    let root = CustomNode::plain_mapping(
        [(
            CustomNode::plain_scalar("t"),
            CustomNode::plain_sequence(vec![inner]),
        )]
        .into_iter()
        .collect(),
    );

    let out = to_toml(&root).unwrap();
    assert_eq!(
        out, "t = [{\n  # n\n  a = 1\n}]\n",
        "the note did not survive: {out}"
    );
    let again = to_toml(&from_toml(&out).unwrap()).unwrap();
    assert_eq!(out, again, "the emission is not a fixed point: {again}");
}

#[test]
fn a_note_above_the_first_key_of_a_table_written_inline_is_written_inside_it() {
    // The YAML shape `nested:` / `  # n` / `  inner: 1` beside a later root pair, which TOML has
    // to write as an inline table. The hub homes `n` on the *mapping node's* leading list, and this
    // arm looked only at what a member carries - so the table stayed single-line and
    // `to_toml` gave back `nested = {inner = 1}` with the note gone, not moved. A note's own line
    // inside the braces is where this crate's reader reports it from, which is the slot #119 and
    // #146 already serve for a member's note; an undecorated table still owes the compact form.
    let mut table = CustomNode::plain_mapping(
        [(
            CustomNode::plain_scalar("inner"),
            CustomNode::plain_scalar("1"),
        )]
        .into_iter()
        .collect(),
    );
    table.push_leading_comment(Comment {
        text: "n".into(),
        standalone: true,
    });
    let root = CustomNode::plain_mapping(
        [
            (CustomNode::plain_scalar("nested"), table),
            (
                CustomNode::plain_scalar("tail"),
                CustomNode::plain_scalar("2"),
            ),
        ]
        .into_iter()
        .collect(),
    );

    let out = to_toml(&root).unwrap();
    assert_eq!(
        out, "nested = {\n  # n\n  inner = 1\n}\ntail = 2\n",
        "the note did not survive: {out}"
    );
    let again = to_toml(&from_toml(&out).unwrap()).unwrap();
    assert_eq!(out, again, "the emission is not a fixed point: {again}");
}

#[test]
fn a_key_line_stack_beside_a_section_stack_loses_neither_note() {
    // #114 freed the parent key's leading slot rather than replacing it, so a key carrying a
    // stack above a section carrying its own owes BOTH lines. The section pass read one list
    // *instead of* the other and lost the key's note, and the emission settled on the shortened
    // text, so no fixed-point check could see it - `prop_toml_writer_carries_every_note` drew it
    // at 20,000 cases.
    let mut key = CustomNode::plain_scalar("a");
    key.push_leading_comment(Comment {
        text: "K".into(),
        standalone: true,
    });
    let mut table = CustomNode::plain_mapping(
        [(CustomNode::plain_scalar("x"), CustomNode::plain_scalar("1"))]
            .into_iter()
            .collect(),
    );
    table.push_leading_comment(Comment {
        text: "T".into(),
        standalone: true,
    });
    let root = CustomNode::plain_mapping([(key, table)].into_iter().collect());

    let out = to_toml(&root).unwrap();
    assert_eq!(
        out, "# K\n# T\n[a]\nx = 1\n",
        "the key's leading stack did not reach the header"
    );
    let again = to_toml(&from_toml(&out).unwrap()).unwrap();
    assert_eq!(out, again, "the emission is not a fixed point: {again}");
}

#[test]
fn the_legacy_own_line_note_on_an_inline_table_is_written_inside_it_too() {
    // #114 reads both shapes for a section header because a hand-built node can still carry its
    // own-line note in the older `comment` slot with an empty leading list (`set_comment` writes
    // only that slot), and the inline-table arm takes the same fallback: a note authored the
    // pre-#117 way owes the same demotion, or it disappears exactly as the other one did.
    let mut table = CustomNode::plain_mapping(
        [(
            CustomNode::plain_scalar("inner"),
            CustomNode::plain_scalar("1"),
        )]
        .into_iter()
        .collect(),
    );
    table.set_comment(Comment {
        text: "n".into(),
        standalone: true,
    });
    let root = CustomNode::plain_mapping(
        [
            (CustomNode::plain_scalar("nested"), table),
            (
                CustomNode::plain_scalar("tail"),
                CustomNode::plain_scalar("2"),
            ),
        ]
        .into_iter()
        .collect(),
    );

    let out = to_toml(&root).unwrap();
    assert_eq!(
        out, "nested = {\n  # n\n  inner = 1\n}\ntail = 2\n",
        "the legacy note did not survive: {out}"
    );
}

#[test]
fn a_note_on_an_empty_inline_table_takes_the_key_line_and_settles() {
    // Pinned from `prop_toml_writer_is_fixed_point` at 20,000 cases (seed 87565b80, saved by
    // that run in `proptest-regressions/fmt_pbt.txt`): an *empty* mapping carrying its own note.
    // This test used to pin the opposite — `A = {}` with no note anywhere — on the reasoning that
    // "TOML has no line that can report it back". That premise only ever covered the inside brace:
    // `to_toml(from_toml("A = {\n  # a\n}"))` does hand back `A = {}` with no note, so demoting
    // the container moved the text on the second write. The line above the key is a line the
    // reader does report a member's leading note from, so the note survives the round trip and
    // settles — and the value keeps its compact `{}` spelling either way.
    let mut empty = CustomNode::plain_mapping(Default::default());
    empty.push_leading_comment(Comment {
        text: "a".into(),
        standalone: true,
    });
    let root = CustomNode::plain_mapping(
        [(CustomNode::plain_scalar("A"), empty)]
            .into_iter()
            .collect(),
    );

    let out = to_toml(&root).unwrap();
    assert_eq!(
        out, "# a\nA = {}\n",
        "the note did not reach the key line: {out}"
    );
    let again = to_toml(&from_toml(&out).unwrap()).unwrap();
    assert_eq!(out, again, "the emission is not a fixed point: {again}");
}

#[test]
fn a_note_on_an_empty_inline_array_takes_the_key_line_and_settles() {
    // The sequence twin, because the two arms are one rule and the array half of a shared helper
    // is the half a fixture tends not to reach.
    let mut empty = CustomNode::plain_sequence(Vec::new());
    empty.push_leading_comment(Comment {
        text: "a".into(),
        standalone: true,
    });
    let root = CustomNode::plain_mapping(
        [(CustomNode::plain_scalar("A"), empty)]
            .into_iter()
            .collect(),
    );

    let out = to_toml(&root).unwrap();
    assert_eq!(
        out, "# a\nA = []\n",
        "the note did not reach the key line: {out}"
    );
    let again = to_toml(&from_toml(&out).unwrap()).unwrap();
    assert_eq!(out, again, "the emission is not a fixed point: {again}");
}

#[test]
fn a_standalone_note_on_a_scalar_value_takes_the_key_line_and_settles() {
    // Pinned from `prop_toml_writer_carries_every_note`: a section body whose member carries its
    // value's note in the older `comment` slot with `standalone = true`. `emit_pair` asked the
    // value only for its *inline* slot — the note that ends the key's line — so a note standing
    // above the value had no slot the pair emitter read, and it vanished outright. The line above
    // the key is where this crate's reader reports a member's leading note from, so the note
    // survives and the second emission writes the same text from the key's own list.
    let mut value = CustomNode::plain_scalar("A");
    value.set_comment(Comment {
        text: "0".into(),
        standalone: true,
    });
    let root = CustomNode::plain_mapping(
        [(
            CustomNode::plain_scalar("a"),
            CustomNode::plain_mapping(
                [(CustomNode::plain_scalar(" "), value)]
                    .into_iter()
                    .collect(),
            ),
        )]
        .into_iter()
        .collect(),
    );

    let out = to_toml(&root).unwrap();
    assert_eq!(
        out, "[a]\n# 0\n\" \" = \"A\"\n",
        "the value's own-line note did not reach the member: {out}"
    );
    let again = to_toml(&from_toml(&out).unwrap()).unwrap();
    assert_eq!(out, again, "the emission is not a fixed point: {again}");
}

#[test]
fn a_key_line_note_beside_a_value_line_note_takes_the_line_above_and_settles() {
    // Pinned from `prop_toml_writer_carries_every_note`: the key carried an inline note and so did
    // its value. `emit_pair` asked `value … .or_else(key …)` — one slot for the whole line — so a
    // key's note disappeared the moment its value had a note of its own.
    let mut key = CustomNode::plain_scalar("a");
    key.set_comment(Comment {
        text: "0".into(),
        standalone: false,
    });
    let mut value = CustomNode::plain_scalar("A");
    value.set_comment(Comment {
        text: "A".into(),
        standalone: false,
    });
    let root = CustomNode::plain_mapping([(key, value)].into_iter().collect());

    let out = to_toml(&root).unwrap();
    assert_eq!(
        out, "# 0\na = \"A\" # A\n",
        "the key's own-line note did not reach the document: {out}"
    );
    let again = to_toml(&from_toml(&out).unwrap()).unwrap();
    assert_eq!(out, again, "the emission is not a fixed point: {again}");
}

#[test]
fn a_key_line_note_beside_a_section_note_takes_the_line_above_the_header() {
    // The header's twin of the pair above, reached through the section pass rather than
    // `emit_pair`: `[a]` writes one comment after the brackets and `header_inline` chose the
    // section's own note, so a key carrying a note of its own lost it.
    let mut key = CustomNode::plain_scalar("a");
    key.set_comment(Comment {
        text: "K".into(),
        standalone: false,
    });
    let mut table = CustomNode::plain_mapping(
        [(CustomNode::plain_scalar("x"), CustomNode::plain_scalar("1"))]
            .into_iter()
            .collect(),
    );
    table.set_comment(Comment {
        text: "T".into(),
        standalone: false,
    });
    let root = CustomNode::plain_mapping([(key, table)].into_iter().collect());

    let out = to_toml(&root).unwrap();
    assert_eq!(
        out, "# K\n[a] # T\nx = 1\n",
        "the key's own-line note did not reach the header: {out}"
    );
    let again = to_toml(&from_toml(&out).unwrap()).unwrap();
    assert_eq!(out, again, "the emission is not a fixed point: {again}");
}

#[test]
fn a_note_above_the_first_item_of_an_array_written_inline_is_written_inside_it() {
    // The same fifth slot one level down. `arr:` with `# n` above its first item reaches this
    // writer with the note on the sequence node, and `element_has_note` asks only the elements,
    // so the array stayed `arr = [1, 2]` and the note was gone - measured on the head before
    // this test. The brackets are where a `# ` line can live, and the reader hands the note back
    // from there, so the emission settles.
    let mut arr = CustomNode::plain_sequence(vec![
        CustomNode::plain_scalar("1"),
        CustomNode::plain_scalar("2"),
    ]);
    arr.push_leading_comment(Comment {
        text: "n".into(),
        standalone: true,
    });
    let root = CustomNode::plain_mapping(
        [
            (CustomNode::plain_scalar("arr"), arr),
            (
                CustomNode::plain_scalar("tail"),
                CustomNode::plain_scalar("2"),
            ),
        ]
        .into_iter()
        .collect(),
    );

    let out = to_toml(&root).unwrap();
    assert_eq!(
        out, "arr = [\n  # n\n  1,\n  2\n]\ntail = 2\n",
        "the note did not survive: {out}"
    );
    let again = to_toml(&from_toml(&out).unwrap()).unwrap();
    assert_eq!(out, again, "the emission is not a fixed point: {again}");
}

#[test]
fn a_note_on_the_key_line_of_a_section_header_is_written_on_the_header() {
    // The same slot #146 made the writer read for an inline member, one level up: the hub hands
    // over `sec: # note` with `n` on the KEY node's inline comment, and the section pass looked
    // only at the mapping's own slot - so `to_toml` returned `[sec]\nx = 1\n` and the note was
    // gone, not moved. A TOML-origin document keeps the note on the mapping instead (the shape
    // `cow_table_to_node` builds), which is why the header line already had a writer for it.
    let mut key = CustomNode::plain_scalar("sec");
    key.set_comment(Comment {
        text: "n".into(),
        standalone: false,
    });
    let section = CustomNode::plain_mapping(
        [(CustomNode::plain_scalar("x"), CustomNode::plain_scalar("1"))]
            .into_iter()
            .collect(),
    );
    let root = CustomNode::plain_mapping([(key, section)].into_iter().collect());

    let out = to_toml(&root).unwrap();
    assert_eq!(out, "[sec] # n\nx = 1\n", "the note was dropped: {out}");
    // One TOML round lands where the reader reports the note from, so the emission settles.
    let again = to_toml(&from_toml(&out).unwrap()).unwrap();
    assert_eq!(out, again, "the emission is not a fixed point: {again}");
}

#[test]
fn a_note_on_the_key_line_of_a_section_body_entry_is_written() {
    // The header line got its second slot; the entry line inside the body reads the same node
    // shape and had the same blind read. The hub hands `a:\n  b: # n\n    x: 1` over with `n` on
    // b's KEY node, while `emit_pair` looked only at the value's slot - so to_toml returned
    // "[a]\nb = {x = 1}\n" and the note was dropped. A TOML-origin note on that line is reported
    // on the value (`b = {x = 1} # n`), which is also where the written text comes back from, so
    // the value's slot keeps priority and the key node is the fallback.
    let mut bkey = CustomNode::plain_scalar("b");
    bkey.set_comment(Comment {
        text: "n".into(),
        standalone: false,
    });
    let inner = CustomNode::plain_mapping(
        [(CustomNode::plain_scalar("x"), CustomNode::plain_scalar("1"))]
            .into_iter()
            .collect(),
    );
    let section = CustomNode::plain_mapping([(bkey, inner)].into_iter().collect());
    let root = CustomNode::plain_mapping(
        [(CustomNode::plain_scalar("a"), section)]
            .into_iter()
            .collect(),
    );

    let out = to_toml(&root).unwrap();
    assert_eq!(out, "[a]\nb = {x = 1} # n\n", "the note was dropped: {out}");
    let again = to_toml(&from_toml(&out).unwrap()).unwrap();
    assert_eq!(out, again, "the emission is not a fixed point: {again}");
}

#[test]
fn an_array_element_note_takes_its_own_line_and_settles() {
    // The three places a note can sit on a multi-line array, measured: before an element, at
    // the end of the last element's line, and between an element's comma and the next element.
    // The middle case is the one the reader reports as the *following* element's leading note,
    // which is where the writer puts it, so the second emission is the same text.
    for (src, want) in [
        ("arr = [\n  # lead\n  1\n]\n", "arr = [\n  # lead\n  1\n]\n"),
        ("arr = [\n  1 # trail\n]\n", "arr = [\n  1 # trail\n]\n"),
        (
            "arr = [\n  1, # between\n  2\n]\n",
            "arr = [\n  1,\n  # between\n  2\n]\n",
        ),
    ] {
        let out = to_toml(&from_toml(src).unwrap()).unwrap();
        assert_eq!(out, want, "the note did not come back for {src:?}");
        let again = to_toml(&from_toml(&out).unwrap()).unwrap();
        assert_eq!(out, again, "not a fixed point: {out:?} -> {again:?}");
    }
}

#[test]
fn an_element_note_over_an_inline_table_is_written_once_and_settles() {
    // The reader has one place to report a `#` above an array element from - the end of the line
    // it sits on - and files it on the element node. For an inline-table element that is the same
    // slot `write_notated_table` reads as the table's own leading note, so hoisting it above the
    // element and laying the table out both wrote it: one copy above the `{`, one inside, and the
    // next round added another (libFuzzer `toml_roundtrip` crash-3e95a4cf and four siblings).
    for src in [
        "arr = [\n  # lead\n  {x = 1}\n]\n",
        // The empty text the fuzz corpus actually carried: `#` with nothing after it.
        "p = [\n  {a = 1},\n  # \n  {b = 2},\n  {c = 3}\n]\n",
    ] {
        let out = to_toml(&from_toml(src).unwrap()).unwrap();
        assert_eq!(
            out.matches("# ").count(),
            1,
            "the note was written more than once for {src:?}: {out}"
        );
        let again = to_toml(&from_toml(&out).unwrap()).unwrap();
        assert_eq!(out, again, "not a fixed point: {out:?} -> {again:?}");
    }
}

#[test]
fn a_note_above_an_array_of_tables_item_stays_above_it_and_settles() {
    // The same withholding, on the shape libFuzzer `toml_roundtrip` crash-969291e0 carried: a `# [`
    // line above a `[[p]]` header, which this crate's reader hands back on the table *item's* own
    // leading list rather than on its first member. `write_notated_array` writes that list above
    // the element and descends with the container's leading slot withheld, so the item keeps the
    // owner its line already reports and the table itself stays compact.
    let text = "# [\n\n\n\n\n\n[[p]]\nname = \"a\"\namE = \"b\"\n";
    let out = to_toml(&from_toml(text).unwrap()).unwrap();
    assert_eq!(
        out, "p = [\n  # [\n  {name = \"a\", amE = \"b\"}\n]\n",
        "the note did not stay above its element: {out}"
    );
    let again = to_toml(&from_toml(&out).unwrap()).unwrap();
    assert_eq!(out, again, "the emission is not a fixed point: {again}");
}

#[test]
fn a_note_above_a_nested_array_element_stays_above_it_and_settles() {
    // libFuzzer `edit_yaml` crash-dce5f5ed: an outer array holding a nested array that carries a
    // note of its own. A note above `[` reads back on the array while one inside the brackets
    // reads back on its first item, so writing both left the second round with an undecorated
    // inner array - the multi-line layout was dropped and the text moved rather than settling.
    let mut inner = CustomNode::plain_sequence(vec![
        CustomNode::plain_scalar("v0"),
        CustomNode::plain_scalar("2J"),
    ]);
    inner.set_leading_comment(Comment {
        text: "fuzz 155".into(),
        standalone: true,
    });
    let root = CustomNode::plain_mapping(
        [(
            CustomNode::plain_scalar("list"),
            CustomNode::plain_sequence(vec![
                CustomNode::plain_scalar("1 1"),
                inner,
                CustomNode::plain_scalar("v0"),
            ]),
        )]
        .into_iter()
        .collect(),
    );

    let out = to_toml(&root).unwrap();
    assert_eq!(
        out, "list = [\n  \"1 1\",\n  # fuzz 155\n  [\"v0\", \"2J\"],\n  \"v0\"\n]\n",
        "the note did not stay above its element: {out}"
    );
    let again = to_toml(&from_toml(&out).unwrap()).unwrap();
    assert_eq!(out, again, "the emission is not a fixed point: {again}");
}

#[test]
fn an_array_without_notes_keeps_the_compact_form() {
    // The control for the rule above: nothing decorated, nothing reformatted.
    let out = to_toml(&from_toml("arr = [1, 2]\n").unwrap()).unwrap();
    assert_eq!(out, "arr = [1, 2]\n");
}

#[test]
fn preserves_inline_table_interior_trailing_comment() {
    // A `# ...` on the same line as the last member is its trailing
    // note and rides onto the value node's `comment` slot. The
    // comment is preserved through the promotion round trip.
    let src = "tbl = {\n  a = 1,\n  b = 2 # trail b\n}\n";
    let ast = from_toml(src).unwrap();
    let out = to_toml(&ast).unwrap();
    assert!(out.contains("# trail b"), "trailing note lost: {out}");
    // Re-parse keeps the trailing note attached to member b.
    let reparsed = from_toml(&out).unwrap();
    let CustomNode::Mapping { pairs, .. } = &reparsed else {
        unreachable!()
    };
    let (_, tbl) = pairs.iter().next().unwrap();
    let CustomNode::Mapping { pairs: inner, .. } = tbl else {
        unreachable!()
    };
    let (_, b_val) = inner.iter().last().unwrap();
    assert_eq!(b_val.comment().map(|c| &*c.text).unwrap(), "trail b");
}

#[test]
fn preserves_nested_inline_table_interior_comment() {
    // An inline table nested inside an array stays inline (arrays
    // serialise element mappings via `value_str`), so its interior
    // comment forces the multi-line inline form specifically.
    let src = "arr = [{\n  # lead x\n  x = 1\n}]\n";
    let ast = from_toml(src).unwrap();
    let out = to_toml(&ast).unwrap();
    assert!(out.contains("# lead x"), "nested leading lost: {out}");
    // The nested table is emitted in the multi-line inline form.
    assert!(out.contains("arr = [{"), "not inline form: {out}");
    let twice = to_toml(&from_toml(&out).unwrap()).unwrap();
    assert_eq!(out, twice, "not idempotent: {out} vs {twice}");
}

#[test]
fn undecorated_nested_inline_table_stays_single_line() {
    // No interior comments => a nested inline table keeps the
    // compact single-line form inside its array.
    let src = "arr = [{ a = 1, b = 2 }]\n";
    let out = to_toml(&from_toml(src).unwrap()).unwrap();
    assert!(out.contains("a = 1, b = 2"), "lost compact form: {out}");
    assert!(out.contains("[{"), "not inline: {out}");
}

#[test]
fn to_toml_emits_multiline_inline_table_as_single_line() {
    // PR #116 A1: parsing a multi-line inline table succeeds and
    // the writer emits the compact single-line `{ ... }` shape
    // because the AST preserves `flow_style: true` for a
    // non-section inline mapping. Values and insertion order match
    // the source. The assertion used to be two `contains` checks, which the
    // old root-level promotion to `[tbl]` satisfied; the shape is what this
    // test is about, so the shape is what it pins.
    let src = "tbl = {\n  a = 1,\n  b = 2,\n}\n";
    let ast = from_toml(src).unwrap();
    let out = to_toml(&ast).unwrap();
    assert_eq!(out, "tbl = {a = 1, b = 2}\n", "not the inline form: {out}");
}

/// The same structural question the JSON family asks (`writer.rs::
/// every_dialect_reads_back_what_it_writes_for_the_notation_corpus`), for the other
/// source-fidelity writer in the matrix: a plain scalar carrying a notation TOML cannot spell
/// must be normalised or refused, never emitted as text `from_toml` rejects.
/// The prose promise both writer branches make — an undecorated inline table stays inside the
/// 1.0 grammar, and a note is the only thing that takes it out — checked rather than asserted,
/// because `fuzz/fuzz_targets/parse_toml.rs` now splits its oracle on exactly this.
#[test]
fn the_undecorated_1_0_promise_holds_and_a_note_is_what_leaves_it() {
    let plain = crate::from_toml("inli.inli.0bt = \"n\"\n").unwrap();
    let out = to_toml(&plain).unwrap();
    assert_eq!(out, "[inli]\ninli = {0bt = \"n\"}\n");
    crate::from_toml_v1_0(&out).expect("an undecorated inline table must stay 1.0-loadable: {out}");

    // The same document with a note on the member: `#` runs to end of line, so the table has
    // to break, and 1.0 forbids the break — the trade #119 made for comment survival.
    let noted = crate::from_toml("inli.inli.0bt = \"n\" # e\n").unwrap();
    let out = to_toml(&noted).unwrap();
    assert!(
        out.contains("{\n"),
        "the note needs a line of its own: {out}"
    );
    crate::from_toml(&out).expect("the 1.1 reader is the gate a noted inline table answers to");
    assert!(
        crate::from_toml_v1_0(&out).is_err(),
        "1.1 grammar is what the note buys: {out}"
    );
}

#[test]
fn to_toml_reads_back_what_it_writes_for_the_notation_corpus() {
    for spelling in [
        "0",
        "-0",
        "01",
        "001",
        "+7",
        "1_000",
        "0o17",
        "0x1F",
        "0b10",
        "1e3",
        "1.2e+3",
        ".5",
        "5.",
        "2024-01-01",
        "1:2",
        "~",
        "TRUE",
        "",
    ] {
        let root = CustomNode::plain_mapping(
            [(
                CustomNode::plain_scalar("a"),
                CustomNode::plain_scalar(spelling),
            )]
            .into_iter()
            .collect(),
        );
        let Ok(text) = to_toml(&root) else { continue };
        assert!(
            crate::from_toml(&text).is_ok(),
            "TOML wrote {text:?} for the spelling {spelling:?}, which its own reader refuses"
        );
    }
}

#[test]
fn preserves_trailing_inline_comment_on_kv() {
    // Fidelity #109: `key = val # comment` retains the same-line note.
    let src = "port = 8080 # default\nhost = \"localhost\"\n";
    let out = to_toml(&from_toml(src).unwrap()).unwrap();
    assert_eq!(out, src, "{out}");
}

#[test]
fn preserves_standalone_comment_above_kv() {
    // A `# ...` line above a pair rides into the AST and back out.
    let src = "# section marker\nkey = 1\n";
    let out = to_toml(&from_toml(src).unwrap()).unwrap();
    assert_eq!(out, src, "{out}");
}

#[test]
fn preserves_section_header_trailing_and_leading() {
    // `[name] # note` retains the inline note; a `# ...` block on
    // the line above the header retains its own slot.
    let src = "# above the section\n[srv] # inline\nport = 1\n";
    let out = to_toml(&from_toml(src).unwrap()).unwrap();
    assert_eq!(out, src, "{out}");
}

#[test]
fn preserves_comments_across_mixed_pairs_and_sections() {
    let src = "# top\nkey = 1 # same line\n\n# before section\n[sec] # note\ninner = 2 # tail\n";
    let out = to_toml(&from_toml(src).unwrap()).unwrap();
    // The blank-line separator is intentionally not preserved (see
    // design doc: PR #109 covers comment slots only; whitespace
    // fidelity would need a NodeMeta::blank_before field).
    assert!(out.contains("# top\nkey = 1 # same line"), "{out}");
    assert!(out.contains("# before section\n[sec] # note"), "{out}");
    assert!(out.contains("inner = 2 # tail"), "{out}");
}

/// The vector scan decides where the escaping loop starts, so a stop set differing by one byte
/// would change the emitted text rather than crash. Every byte value is asked for at every
/// offset of a tail that crosses the sixteen-byte boundary, against an inline restatement of
/// `forbidden_single_line`.
#[test]
fn the_body_scan_stops_where_the_predicate_stops_at_every_offset() {
    let mut corpus: Vec<u8> = (0..=255u8).collect();
    corpus.extend([0xE2, 0x82, 0xAC]);
    for start in 0..corpus.len() {
        let tail = &corpus[start..];
        let expected = tail
            .iter()
            .position(|b| forbidden_single_line(*b))
            .unwrap_or(tail.len());
        assert_eq!(forbidden_start(tail, 0), expected, "offset {start}");
    }
}

/// The bulk prefix copy must write exactly what the whole-string char loop wrote before it, at
/// the lengths where a vector boundary falls inside the value - including DEL, which the C0
/// range alone would have missed, and a run of newlines, which the loop collapses.
#[test]
fn a_bulk_copied_basic_body_writes_what_the_char_loop_would_have_written() {
    fn body_as_loop_would(s: &str) -> String {
        let mut out = String::new();
        let mut it = s.chars().peekable();
        while let Some(c) = it.next() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\u{8}' => out.push_str("\\b"),
                '\t' => out.push_str("\\t"),
                '\n' => {
                    out.push_str("\\n");
                    while it.peek() == Some(&'\n') {
                        it.next();
                        out.push_str("\\n");
                    }
                }
                '\r' => out.push_str("\\r"),
                '\u{c}' => out.push_str("\\f"),
                c if (c as u32) < 0x20 || c == '\u{7f}' => {
                    out.push_str(&format!("\\u{:04X}", c as u32));
                }
                c => out.push(c),
            }
        }
        out
    }
    for length in [0usize, 1, 15, 16, 17, 31, 33, 256] {
        for stop in ['"', '\\', '\n', '\r', '\t', '\u{0}', '\u{7f}', 'é'] {
            for at in 0..=length {
                let text = format!("{}{}{}", "a".repeat(at), stop, "a".repeat(length - at));
                let mut got = String::new();
                write_basic_body(&text, &mut got);
                assert_eq!(got, body_as_loop_would(&text), "length {length} at {at}");
            }
        }
        // A newline run straddling the boundary exercises the collapsing arm.
        for at in 14..18 {
            let text = format!("{}{}", "a".repeat(at), "\n\n\n");
            let mut got = String::new();
            write_basic_body(&text, &mut got);
            assert_eq!(got, body_as_loop_would(&text), "run at {at}");
        }
    }
}

/// The dispatch decides by `target_arch`, so on an x86 CI the scalar loop only ever sees the
/// last partial vector - yet that loop is the whole answer the aarch64 wheels ship. Ask both the
/// same questions over a body that crosses the boundary, with every byte value at every offset
/// where a vector starts, ends and straddles it, and require the same index from each.
#[test]
#[cfg(target_arch = "x86_64")]
fn the_scalar_body_scan_answers_what_the_vector_answers() {
    fn agree(bytes: &[u8], what: &str) {
        for pos in [0usize, 1, 7, 15, 16, 17, 31, 33, 63, 64, 79, 80] {
            let pos = pos.min(bytes.len());
            assert_eq!(
                forbidden_start_scalar(bytes, pos),
                forbidden_start_sse2(bytes, pos),
                "{what} from {pos}: {bytes:?}"
            );
        }
    }
    // 'a' is content for a single-line basic string, so a stop is only ever caused by the byte
    // placed - the tab and the newline included, which the writer must not skip over.
    let mut body = vec![b'a'; 80];
    agree(&body, "unbroken run");
    for offset in [0usize, 1, 7, 14, 15, 16, 17, 31, 32, 47, 63, 64, 79] {
        for value in 0u8..=255 {
            body[offset] = value;
            agree(&body, &format!("byte {value:#04x} at {offset}"));
            body[offset] = b'a';
        }
    }
    for offset in 0..=77 {
        body[offset] = 0xE2;
        body[offset + 1] = 0x82;
        body[offset + 2] = 0xAC;
        agree(&body, &format!("multi-byte at {offset}"));
        body[offset..offset + 3].fill(b'a');
    }
}
