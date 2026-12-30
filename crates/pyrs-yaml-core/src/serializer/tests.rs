use super::*;

/// The six-scan form this module replaced, kept here and never shipped, so the
/// one-byte-pass claim can be checked against an independent restatement rather than
/// against itself. Every code point, in the leading position and embedded, plus the
/// edge cases the fast path answers differently: edge whitespace, and an edge break,
/// which this clause has to catch before the non-string shortcut below it — a bare
/// `"\n"` resolves to null, so the shortcut would send the break out unquoted.
fn reference_needs_double_quoted(value: &str) -> bool {
    if value.is_empty() {
        return true;
    }
    if value.starts_with([' ', '\t', '\n', '\r']) || value.ends_with([' ', '\t', '\n', '\r']) {
        return true;
    }
    if value == "..." || value == "---" || value.starts_with("... ") || value.starts_with("--- ") {
        return true;
    }
    if core_type_is_non_string(value) {
        return false;
    }
    value.contains(':')
        || value.contains('#')
        || value.contains('\n')
        || value.contains('\u{00a0}')
        || value.contains('\u{feff}')
        || value.chars().any(char::is_control)
        || value.chars().any(is_yaml_noncharacter)
        || value.starts_with('-')
        || value.starts_with('{')
        || value.starts_with('}')
        || value.starts_with('[')
        || value.starts_with(']')
        || value.starts_with('*')
        || value.starts_with('&')
        || value.starts_with('!')
        || value.starts_with('?')
        || value.starts_with('%')
        || value.starts_with('@')
        || value.starts_with('`')
        || value.starts_with('\'')
        || value.starts_with('"')
        || value.starts_with('|')
        || value.starts_with('>')
        || value.starts_with(',')
}

#[test]
fn needs_double_quoted_agrees_with_the_scan_for_every_code_point() {
    let mut cases: Vec<String> = Vec::new();
    let mut push = |c: char| {
        let s = c.to_string();
        cases.extend([
            s.clone(),
            format!("a{s}"),
            format!("{s}b"),
            format!("a{s}b"),
            format!("{s} "),
            format!(" {s}"),
        ]);
    };
    for cp in 0u32..0x1_0000 {
        if let Some(c) = char::from_u32(cp) {
            push(c);
        }
    }
    // Astral planes are sampled rather than walked: this is 65k cases per plane and the
    // only thing above the BMP that changes the answer is a non-character or a control,
    // both of which the sampled steps include.
    for cp in (0x1_0000u32..0x11_0000).step_by(251) {
        if let Some(c) = char::from_u32(cp) {
            push(c);
        }
    }
    for c in ['\u{fffd}', '\u{fffe}', '\u{ffff}', '\u{1fffe}', '\u{1ffff}'] {
        push(c);
    }
    for value in cases {
        assert_eq!(
            needs_double_quoted(&value),
            reference_needs_double_quoted(&value),
            "{value:?}"
        );
    }
}
#[test]
fn an_edge_line_break_is_quoted_even_when_the_text_resolves_to_null() {
    // `"\n"` resolves to null, so the non-string shortcut inside `needs_double_quoted` sent it
    // out bare; a bare break ends the line, and the value came back as `~`. Found by
    // `prop_style_setting_roundtrip` once the generator could draw a break.
    for value in ["\n", "\r", "\na", "a\n", "\r\n", "a\r"] {
        assert!(needs_double_quoted(value), "{value:?}");
    }
    // A break that is not at an edge is caught by the embedded-newline clause, and plain text
    // without one stays unquoted.
    assert!(needs_double_quoted("a\nb"));
    assert!(!needs_double_quoted("a b"));
}

#[test]
fn the_key_width_estimate_matches_the_writer() {
    // The window guard decides on `double_quoted_width` instead of rendering the key, so
    // the two must agree character for character.
    let tricky = [
        "\\",
        "\"",
        "/",
        "\n",
        "\r\n",
        "\t",
        "\0",
        "\x08",
        "\x0C",
        "\x1B",
        "\u{7F}",
        "\u{85}",
        "\u{FEFF}",
        "\u{FDD0}",
        "\u{FFFE}",
        "\u{1FFFE}",
        "中",
        "a b",
        "? x: y",
        "# z",
        "'",
    ];
    for value in tricky {
        let mut rendered = String::new();
        write_double_quoted_scalar(&mut rendered, value);
        assert_eq!(
            double_quoted_width(value),
            rendered.chars().count(),
            "{value:?}"
        );
    }

    // Above the 102-byte band the estimate is exact, for both quoted styles.
    for fill in ["a", "\"", "\\", "\u{1FFFE}"] {
        let value = fill.repeat(120);
        let mut double = String::new();
        write_double_quoted_scalar(&mut double, &value);
        assert_eq!(
            scalar_key_body_width(&value, &ScalarStyle::DoubleQuoted, false),
            double.chars().count(),
            "{fill:?}"
        );
        // A single-quoted key whose text that style cannot hold (a break, a control,
        // a noncharacter) is demoted to double quotes by `write_scalar`, so the wide
        // spelling is the writer's own answer, not the raw single-quoted one.
        let mut single = String::new();
        if single_quoted_holds(&value) {
            write_single_quoted_scalar(&mut single, &value);
        } else {
            write_double_quoted_scalar(&mut single, &value);
        }
        assert_eq!(
            scalar_key_body_width(&value, &ScalarStyle::SingleQuoted, false),
            single.chars().count(),
            "{fill:?}"
        );
    }

    // Below it the answer is a bound, not the figure — it is only ever compared against
    // the window, and the widest escape keeps 102 content characters inside it.
    let all_escaped = "\u{1FFFE}".repeat(102);
    let mut rendered = String::new();
    write_double_quoted_scalar(&mut rendered, &all_escaped);
    assert!(rendered.chars().count() <= SIMPLE_KEY_WINDOW);
    assert!(
        scalar_key_body_width(&all_escaped, &ScalarStyle::DoubleQuoted, false) <= SIMPLE_KEY_WINDOW
    );
}

use crate::ast::Tag;
use std::sync::Arc;

#[test]
fn a_tagged_empty_value_does_not_leave_a_trailing_space() {
    // Issue #339: `n: !!null` re-emitted as `n: !!null `. The value, the re-parse and the
    // idempotence all hold, so this is byte-exactness of emission - but a round trip that adds
    // a space the document never had is a round trip that is not lossless, and every tool that
    // diffs bytes sees it.
    for src in ["n: !!null\n", "n: !!str\n"] {
        let node = crate::parser::parse(src, crate::parser::yaml::YamlSchema::Core).unwrap();
        let one = crate::serializer::to_yaml(&node);
        assert_eq!(
            one, src,
            "emission moved bytes the document did not have: {src:?}"
        );
        let again = crate::parser::parse(&one, crate::parser::yaml::YamlSchema::Core).unwrap();
        assert_eq!(crate::serializer::to_yaml(&again), one, "not a fixed point");
    }
    // The separator used to collide with the note's own two-space lead, so the same defect
    // showed up as three spaces before the `#`.
    let node =
        crate::parser::parse("n: !!null  # c\n", crate::parser::yaml::YamlSchema::Core).unwrap();
    let one = crate::serializer::to_yaml(&node);
    assert_eq!(
        one, "n: !!null  # c\n",
        "tag, separator and note lead doubled up: {one:?}"
    );
}

#[test]
fn a_block_value_that_is_only_line_breaks_stays_itself() {
    // libFuzzer `yaml_roundtrip`, 6-byte input `>+8\r\r#`. The reader hands back a
    // block scalar whose value is a single line break with `Keep` and an explicit
    // indent of 8; the writer emitted `>+8\n\n`, which re-reads as the same value
    // but as `Clip` with no indicator (measured), and the next round then wrote
    // `>\n\n` — a value of `""`. So it was the VALUE that drifted, not just the
    // header: `">+8\r\r#" -> ">+8\n\n" -> ">\n\n" -> ""`.
    //
    // Clip strips trailing breaks, so a body made of nothing but breaks needs
    // `Keep` to survive, and an indentation indicator has no content line to act
    // on, so it must be dropped — the two rules the empty body already applies,
    // which an all-break body walked straight past.
    for src in [">+8\r\r#", "|+8\r\r#"] {
        let node = crate::parser::parse(src, crate::parser::yaml::YamlSchema::Core).unwrap();
        let before = block_value(&node).to_string();
        let one = crate::serializer::to_yaml(&node);
        let again = crate::parser::parse(&one, crate::parser::yaml::YamlSchema::Core).unwrap();
        let two = crate::serializer::to_yaml(&again);
        assert_eq!(one, two, "not idempotent for {src:?}: {one:?} vs {two:?}");
        assert_eq!(
            block_value(&again),
            before,
            "value changed across a round for {src:?}: {one:?}"
        );
    }
}

#[test]
fn clip_cannot_carry_an_all_break_block_body() {
    // The predicate itself, pinned: one trailing break is the case the existing
    // `ends_with("\n\n")` promotion misses, and a value with real content plus one
    // final break must keep Clip exactly as before (that is what `|` means).
    //
    // The writers pass the cheap `first_text_line.is_empty()` flag rather than
    // scanning, so the equivalence of the two definitions is asserted here for
    // every shape that matters - a future refactor that decouples them would fail
    // this test rather than silently re-opening the drift.
    let semantic = |value: &str| value.is_empty() || value.bytes().all(|b| b == b'\n');
    let cheap = |value: &str| {
        value
            .lines()
            .find(|l| !l.is_empty())
            .unwrap_or("")
            .is_empty()
    };
    for value in [
        "", "\n", "\n\n", "x", "x\n", "x\n\n", "\nx", "a\nb", "\n \n",
    ] {
        assert_eq!(
            semantic(value),
            cheap(value),
            "flag disagrees for {value:?}"
        );
    }

    assert_eq!(
        effective_chomping("\n", &Chomping::Clip, true),
        Chomping::Keep
    );
    assert_eq!(
        effective_chomping("\n\n", &Chomping::Clip, true),
        Chomping::Keep
    );
    assert_eq!(
        effective_chomping("x\n", &Chomping::Clip, false),
        Chomping::Clip
    );
    assert_eq!(
        effective_chomping("x\n\n", &Chomping::Clip, false),
        Chomping::Keep
    );
    assert_eq!(
        effective_chomping("x", &Chomping::Strip, false),
        Chomping::Strip
    );
    // The other direction stays the caller's: `|-` is a header that spells "strip", so a value
    // ending in a break is dropped on purpose there - see
    // `a_strip_claim_survives_a_value_that_ends_in_a_break`.
    assert_eq!(
        effective_chomping("x\n", &Chomping::Strip, false),
        Chomping::Strip
    );
}

fn block_value(node: &CustomNode) -> &str {
    match node {
        CustomNode::Scalar { value, .. } => value,
        other => panic!("expected a scalar document root, got {other:?}"),
    }
}

/// A block scalar whose text ends without a break keeps its text.
///
/// Clip *denotes* one trailing line break, so writing `|` for the value `abc` re-reads as
/// `abc\n` — the document invents a byte the tree never held. The only faithful header for such a
/// body is `|-`, which is what `effective_chomping` now derives. Found by the property tier's
/// mismatch taxonomy: 255 of 4000 drawn trees, and every one of them the same shape — a value of
/// length N read back as length N+1 ending in a break. The pinned block tests all carry a trailing
/// `\n` in their fixture values, which is why none of them ever reached it.
#[test]
fn a_block_scalar_without_a_trailing_break_keeps_its_text() {
    for style in [ScalarStyle::Literal, ScalarStyle::Folded] {
        for value in ["abc", "a\nb", "line one\nline two"] {
            let node = CustomNode::Scalar {
                value: Arc::from(value),
                style,
                chomping: Chomping::Clip,
                block_indent: None,
                meta: Default::default(),
            };
            let emitted = to_yaml(&node);
            let again = crate::parser::parse(&emitted, pyrs_schema::types::Schema::Core)
                .unwrap_or_else(|error| panic!("{style:?} {value:?}: must re-parse: {error}"));
            assert_eq!(
                block_value(&again),
                value,
                "{style:?} clip for {value:?} wrote {emitted:?}"
            );
        }
    }
}

/// A `Strip` claim survives even when the value ends in a break.
///
/// The other direction from the rule above is *not* corrected, and the difference is whether the claim
/// can be spelled at all: `|-` exists, and choosing it is exactly the edit a caller means when it sets
/// the header to strip - the next read drops the break. Deriving it back to `|` would overrule a header
/// the user just set, so the derivation stops at the claims no header can express. Pinned here as well
/// as at the Python boundary, where `set_chomping("strip")` on a clipped value is the same promise.
#[test]
fn a_strip_claim_survives_a_value_that_ends_in_a_break() {
    assert_eq!(
        effective_chomping("abc\n", &Chomping::Strip, false),
        Chomping::Strip
    );
    for style in [ScalarStyle::Literal, ScalarStyle::Folded] {
        let node = CustomNode::Scalar {
            value: Arc::from("abc\n"),
            style,
            chomping: Chomping::Strip,
            block_indent: None,
            meta: Default::default(),
        };
        let emitted = to_yaml(&node);
        let indicator = match style {
            ScalarStyle::Literal => "|-",
            ScalarStyle::Folded => ">-",
            other => panic!("not a block style: {other:?}"),
        };
        assert!(
            emitted.contains(indicator),
            "{style:?} strip claim wrote {emitted:?}, expected {indicator:?} in it"
        );
    }
}

#[test]
fn a_note_after_a_tag_only_value_settles_in_one_round() {
    // libFuzzer `yaml_roundtrip`, crash-cf49fe85: a block mapping's own inline note
    // was appended after the line its last pair ends on, and when that value is a
    // property-only scalar (a bare `!`) a reader reports the note as the *value's*
    // leading note. The container then loses it on re-read and the document settles
    // one round late — the idempotence assertion's exact shape:
    // `~: ! # -\n# -\n` -> `~:  # -\n  # -\n  ! \n` -> stable.
    //
    // The note is written where a reader will report it from, so the first emission
    // is the fixed point. Read from the committed seed so the test cannot drift from
    // the bytes that crashed; the extra shapes keep it from over-fitting to the
    // carriage returns.
    let artifact =
        include_bytes!("../../../../fuzz/seeds/yaml_roundtrip/former-crash-cf49fe85.seed");
    let seed = String::from_utf8(artifact.to_vec()).expect("seed is valid utf-8");
    for src in [
        seed.as_str(),
        "a: 1\nb: !\n# tail\n",
        "p: ! # own\n",
        "q: !x\n# z\n",
    ] {
        let node = crate::parser::parse(src, crate::parser::yaml::YamlSchema::Core)
            .unwrap_or_else(|e| panic!("{src:?} does not parse: {e}"));
        let one = crate::serializer::to_yaml(&node);
        let re = crate::parser::parse(&one, crate::parser::yaml::YamlSchema::Core)
            .unwrap_or_else(|e| panic!("{src:?} emitted unparseable {one:?}: {e}"));
        let again = crate::serializer::to_yaml(&re);
        assert_eq!(
            again, one,
            "{src:?} did not settle in one round: {one:?} -> {again:?}"
        );
    }

    // Both `-` notes survive the re-homing (note survival as a class is owned by
    // `tests/note_survival.rs`, which replays this seed too; this pins the shape).
    let node = crate::parser::parse(":\t! #-\r... #-", crate::parser::yaml::YamlSchema::Core)
        .expect("seed parses");
    let one = crate::serializer::to_yaml(&node);
    assert_eq!(
        one.matches("# -").count(),
        2,
        "a note was dropped or duplicated by the re-homing: {one:?}"
    );

    // The rule is about the line, not the tag spelling. Measured over the shape
    // `crash-cf49fe85` came from, `!-`, `!:`, `!x` and `!!str` all drifted while
    // only `!` settled — which is what the tag whitelist got wrong.
    for tag in ["!", "!-", "!:", "!x", "!!str"] {
        let src = format!(":\t{tag} #-\r... #-\n");
        let node = crate::parser::parse(&src, crate::parser::yaml::YamlSchema::Core)
            .unwrap_or_else(|e| panic!("{src:?} does not parse: {e}"));
        let one = crate::serializer::to_yaml(&node);
        let again = crate::serializer::to_yaml(
            &crate::parser::parse(&one, crate::parser::yaml::YamlSchema::Core)
                .unwrap_or_else(|e| panic!("{src:?} emitted unparseable {one:?}: {e}")),
        );
        assert_eq!(
            again, one,
            "tag {tag:?} did not settle in one round: {one:?} -> {again:?}"
        );
    }

    // The sorted writer emits in a different order than the source, so "the pair
    // that ends the body" is not "the last pair in insertion order": with the
    // tag-only value written first and `sort_keys` on, only the sorted view puts the
    // note where a reader will report it from. Taking the insertion-order last pair
    // here drifts.
    let src = "b: !\na: 1\n# tail\n";
    let opts = SerializeOptions {
        sort_keys: true,
        ..Default::default()
    };
    let node = crate::parser::parse(src, crate::parser::yaml::YamlSchema::Core)
        .unwrap_or_else(|e| panic!("{src:?} does not parse: {e}"));
    let one = crate::serializer::to_yaml_with_options(&node, &opts).expect("serialize");
    let re = crate::parser::parse(&one, crate::parser::yaml::YamlSchema::Core)
        .unwrap_or_else(|e| panic!("{src:?} emitted unparseable {one:?}: {e}"));
    let again = crate::serializer::to_yaml_with_options(&re, &opts).expect("serialize");
    assert_eq!(
        one.matches("# tail").count(),
        1,
        "the container note did not survive the sorted writer: {one:?}"
    );
    assert_eq!(
        again, one,
        "sorted emission did not settle: {one:?} -> {again:?}"
    );
}

/// An empty block body writes back the chomping the AST declares. It gets no body
/// line, so every indicator re-reads the header as `""` and none has to be
/// normalised — and normalising would spell two nodes that differ only in
/// `chomping` identically, which map equality reads as two distinct keys (libFuzzer
/// `yaml_roundtrip` crash-469125e3). The indentation indicator is still dropped
/// (see the writer tests): it has no content line to act on.
#[test]
fn empty_block_body_writes_its_declared_chomping() {
    for claimed in [Chomping::Keep, Chomping::Strip, Chomping::Clip] {
        assert_eq!(
            effective_chomping("", &claimed, true),
            claimed,
            "an empty body must keep the chomping it claims"
        );
    }
    // Nothing else about the rule moves.
    assert_eq!(
        effective_chomping("\n", &Chomping::Clip, true),
        Chomping::Keep
    );
    assert_eq!(
        effective_chomping("x\n", &Chomping::Keep, false),
        Chomping::Keep
    );
    assert_eq!(
        effective_chomping("x\n\n", &Chomping::Clip, false),
        Chomping::Keep
    );
    assert_eq!(
        effective_chomping("x", &Chomping::Strip, false),
        Chomping::Strip
    );
}

/// The escaper's catch-all arm tested `is_control() || is_yaml_noncharacter()`.
/// U+FEFF satisfies neither: it is a `Cf` format character, and the noncharacter
/// mask `(c as u32) & 0xFFFE == 0xFFFE` is false for FEFF. It therefore fell
/// through to the push-verbatim arm and a BOM was written raw even inside
/// double quotes, where YAML does have an escape. The parser rejects a
/// mid-document BOM on input, so this is reached through the edit API.
#[test]
fn double_quoted_scalar_escapes_a_bom() {
    let mut out = String::new();
    write_double_quoted_scalar(&mut out, "a\u{FEFF}b");
    assert_eq!(out, "\"a\\ufeffb\"", "BOM must be escaped, not written raw");
    assert!(
        !out.contains('\u{FEFF}'),
        "a raw BOM survived escaping: {out:?}"
    );

    // The escaped form must read back and re-emit byte-identically.
    let emitted = format!("key: {out}\n");
    let node = crate::parser::parse(&emitted, crate::parser::yaml::YamlSchema::Core)
        .expect("escaped BOM scalar must re-parse");
    assert_eq!(to_yaml(&node), emitted, "re-emit must be byte-identical");
}

/// libFuzzer `yaml_roundtrip` find: granit delivers double-quoted scalars
/// already decoded, and the receiver's own unescape used to run a *second*
/// decode over them — `a: "\\n"` (two literal chars `\` `n`) collapsed to
/// LF, and the fuzz repro `!-# \\f"\t0:!` lost a backslash per round-trip.
#[test]
fn double_quoted_escapes_decode_exactly_once() {
    let node = crate::parser::parse(r#"a: "\\n""#, pyrs_schema::types::Schema::Core).unwrap();
    let CustomNode::Mapping { pairs, .. } = &node else {
        panic!()
    };
    let value = pairs.values().next().unwrap();
    assert!(
        matches!(value, CustomNode::Scalar { value, .. } if value.as_ref() == r"\n"),
        "double-decode regressed: {value:?}"
    );
    // And the full serialize loop is stable on the original fuzz input.
    let input = "!-# \\f\"\t0:!";
    let node = crate::parser::parse(input, pyrs_schema::types::Schema::Core).unwrap();
    let once = to_yaml(&node);
    let again = crate::parser::parse(&once, pyrs_schema::types::Schema::Core).unwrap();
    assert_eq!(once, to_yaml(&again), "first output: {once:?}");
}

/// libFuzzer `yaml_roundtrip` (12 bytes `&&&&:<LF>#&&&:&`): the raw anchor
/// scanner took the `:` (followed by end-of-line, i.e. the value indicator)
/// as name material and re-harvested phantom anchors from the `#&&&:&`
/// comment, so the emitted `&&&&: v` re-parsed as anchor `&&&` plus an
/// indicator — drifting one character per serialize round. Pinned here at
/// the full parse -> to_yaml -> re-parse -> to_yaml loop the fuzz target
/// exercises, not just the `anchor_name_before` unit.
#[test]
fn anchor_value_indicator_roundtrip_is_stable() {
    let input = "&&&&:\n#&&&:&";
    let node = crate::parser::parse(input, pyrs_schema::types::Schema::Core).unwrap();
    let once = to_yaml(&node);
    let again = crate::parser::parse(&once, pyrs_schema::types::Schema::Core)
        .unwrap_or_else(|e| panic!("fmt output failed to re-parse: {e}\n---\n{once}\n---"));
    assert_eq!(
        once,
        to_yaml(&again),
        "serialization not idempotent: {once:?}"
    );
}

/// libFuzzer `yaml_roundtrip` (crash-62bcff6f, 14 bytes `&f& !&&f&&&  :`): a
/// mapping key carried an anchor and a tag and its scalar was the empty
/// string. `write_scalar_for_key` emitted neither property and left the empty
/// key bare, so ONCE was `: ~` (the empty key re-read as the null `~` scalar,
/// dropping anchor + tag) and TWICE drifted to `~: ~`. The key emitter now
/// writes the node's anchor/tag like a value and quotes an empty key, pinning
/// idempotence for the crash shape plus adjacent simple-key / null-key /
/// complex-key property shapes.
#[test]
fn key_anchor_tag_and_empty_key_roundtrip() {
    for input in [
        "&f& !&&f&&&  :",
        "&a !t k: v",
        "a: &k !t {}",
        "&q : val",
        "? &s !t k\n: v",
        "&a !tag anchored-key: value\nkey2: &b !!str anchored-value\n\"\": empty-string-key\n&c !type anchor-and-tag-key: v\n",
    ] {
        let node = crate::parser::parse(input, pyrs_schema::types::Schema::Core)
            .unwrap_or_else(|e| panic!("{input:?} must parse: {e}"));
        let once = to_yaml(&node);
        let again = crate::parser::parse(&once, pyrs_schema::types::Schema::Core)
            .unwrap_or_else(|e| panic!("output must re-parse: {e}\n---\n{once}\n---"));
        assert_eq!(
            once,
            to_yaml(&again),
            "key-metadata drift for {input:?}: {once:?}"
        );
    }
}

/// libFuzzer `yaml_roundtrip` (crash-d4ea8a23, 58 bytes): an empty block
/// scalar carried an explicit indentation indicator (`|2`), which re-parse
/// drops (there is no body to measure the indent against), so the emit
/// drifted `|2` -> `|` each round. The block writers now omit the indicator
/// for an empty body, making the empty shape idempotent. Pinned on the crash
/// input plus bare empty literal / folded indicators followed by a dedent.
/// (The raw BOM in the crash body is a separate concern: granit tolerates a
/// BOM inside a block body, so it round-trips identically — only the
/// indicator drifted.)
#[test]
fn empty_block_scalar_drops_indent_indicator_roundtrip() {
    for input in [
        "yaml: |2\nml: |2\n  >|2\n    MRRRRR\u{feff}st\n\n  \u{feff}st\n  lines\n \n\n",
        "k: |2\nz: 1\n",
        "k: >2\nz: 1\n",
        "a: |1\nb: 2\n",
    ] {
        let node = crate::parser::parse(input, pyrs_schema::types::Schema::Core)
            .unwrap_or_else(|e| panic!("{input:?} must parse: {e}"));
        let once = to_yaml(&node);
        let again = crate::parser::parse(&once, pyrs_schema::types::Schema::Core)
            .unwrap_or_else(|e| panic!("output must re-parse: {e}\n---\n{once}\n---"));
        assert_eq!(
            once,
            to_yaml(&again),
            "empty-block drift for {input:?}: {once:?}"
        );
    }
}

/// libFuzzer `yaml_roundtrip` (42 bytes `&"X-::::…:<CR>ba`): an anchor name
/// ending in `:` was emitted as a plain `&name ` token, so the trailing
/// colon merged with the following space into a value indicator and each
/// serialize round dropped exactly one colon (drift). The serializer now
/// wraps unsafe names in quotes; the emitted form must re-parse and stay
/// byte-identical across rounds.
#[test]
fn anchor_name_with_trailing_colon_roundtrips() {
    let input = format!("&\"X-{}{}ba", ":".repeat(35), "\r");
    let node = crate::parser::parse(&input, pyrs_schema::types::Schema::Core).unwrap();
    let once = to_yaml(&node);
    let twice = to_yaml(&crate::parser::parse(&once, pyrs_schema::types::Schema::Core).unwrap());
    let thrice = to_yaml(&crate::parser::parse(&twice, pyrs_schema::types::Schema::Core).unwrap());
    assert_eq!(
        once, twice,
        "not idempotent (round1->2): {once:?} vs {twice:?}"
    );
    assert_eq!(twice, thrice, "not idempotent (round2->3): {twice:?}");
    // And the anchor name is genuinely preserved, not silently emptied.
    assert!(once.contains("X-"), "anchor lost: {once:?}");
}

/// libFuzzer `yaml_roundtrip` (49 bytes, crash-c18cb1fd; the 43-byte
/// crash-cfb3fa83 rides the same writer rules): a Clip-chomped block whose
/// value carries a trailing blank line round-trips only with the Keep
/// indicator — granit's Clip read strips trailing newlines — and a block
/// scalar's inline comment must ride the header line, never a line of its
/// own (it would be absorbed as block content). Both closures hold by
/// construction now; assert the exact crash inputs re-serialize stable.
#[test]
fn block_scalar_emission_is_closed_under_reparse() {
    for input in [
        "yaml: |2\n  filineam  first\n  lineaml: |-ml: |2\n  ",
        "base: &b\n  x: 2  f,1\n:&hcild:\n  <<: *b\n  y: |  # inlEEE\n",
        "y: |2\n  a\n  b\n  ",
        "y: |\n  a\n  ",
        "y: |1\n a\n ",
    ] {
        let node = crate::parser::parse(input, pyrs_schema::types::Schema::Core)
            .unwrap_or_else(|e| panic!("{input:?} must parse: {e}"));
        let once = to_yaml(&node);
        let again = crate::parser::parse(&once, pyrs_schema::types::Schema::Core)
            .unwrap_or_else(|e| panic!("output must re-parse: {e}\n---\n{once}\n---"));
        let twice = to_yaml(&again);
        assert_eq!(
            once, twice,
            "not idempotent for {input:?}: {once:?} vs {twice:?}"
        );
    }
}

/// libFuzzer `yaml_roundtrip` (14 bytes, crash-490c4beb): a folded scalar
/// whose value carries a run of newlines between text lines. granit's
/// folded read turns k blank lines into exactly k newlines, but the old
/// line-splitting writer emitted one blank too few, so every run shrank a
/// newline per round (4 -> 3 -> 2 -> ...). The fold-aware writer now closes
/// every run length by construction; pin the crash input plus runs 1..=5.
#[test]
fn folded_newline_runs_roundtrip() {
    let input = ">\r,2C\u{f6bf}\r\r\r\r\r,";
    let node = crate::parser::parse(input, pyrs_schema::types::Schema::Core).unwrap();
    let once = to_yaml(&node);
    let again = crate::parser::parse(&once, pyrs_schema::types::Schema::Core)
        .unwrap_or_else(|e| panic!("output must re-parse: {e}\n---\n{once}\n---"));
    assert_eq!(once, to_yaml(&again), "crash input drift: {once:?}");
    for m in 1..=5usize {
        for value in [
            format!("a{}b\n", "\n".repeat(m)),
            format!("{}b\n", "\n".repeat(m)),
            format!("a{} b\n", "\n".repeat(m)),
            format!("{} b\n", "\n".repeat(m)),
        ] {
            let node = CustomNode::Scalar {
                value: Arc::from(value.as_str()),
                style: ScalarStyle::Folded,
                chomping: Chomping::Clip,
                block_indent: None,
                meta: Default::default(),
            };
            let once = to_yaml(&node);
            let again = crate::parser::parse(&once, pyrs_schema::types::Schema::Core)
                .unwrap_or_else(|e| panic!("{value:?}: must re-parse: {e}\n{once:?}"));
            assert_eq!(
                once,
                to_yaml(&again),
                "folded run drifts for {value:?}: {once:?}"
            );
        }
    }
}

/// libFuzzer `yaml_roundtrip` (crash-b7a2285e): a folded scalar whose value
/// has a MORE-INDENTED continuation line (leading tab/space) flanked by
/// plain text lines. granit's fold rule keys on `leading_blank`: a
/// more-indented line keeps the break *before* it and also suppresses the
/// fold of the break *after* it, so an r-newline run touching a
/// more-indented neighbour needs exactly r physical newlines — not r + 1.
/// The writer previously padded every run to r + 1, so each round-trip
/// gained a blank line (the ONCE/TWICE drift). Pin the crash input plus
/// synthesized normal↔more-indented shapes and assert full value fidelity
/// (re-parse preserves the scalar value), not just byte idempotency.
#[test]
fn folded_more_indented_continuation_roundtrip() {
    // crash-b7a2285e exact input.
    let crash = ">\n'\"\"\n\t<\t\t\t(\n(\t\t(\n([";
    for input in [crash, ">\na\n\tb\n", ">\n \tq\n r\n"] {
        let node = crate::parser::parse(input, pyrs_schema::types::Schema::Core)
            .unwrap_or_else(|e| panic!("{input:?} must parse: {e}"));
        let once = to_yaml(&node);
        let again = crate::parser::parse(&once, pyrs_schema::types::Schema::Core)
            .unwrap_or_else(|e| panic!("output must re-parse: {e}\n---\n{once}\n---"));
        assert_eq!(once, to_yaml(&again), "crash input drift: {once:?}");
        let scalar_value = |n: &CustomNode| match n {
            CustomNode::Scalar { value, .. } => value.as_ref().to_string(),
            other => panic!("expected scalar, got {other:?}"),
        };
        assert_eq!(
            scalar_value(&node),
            scalar_value(&again),
            "value not preserved for {input:?}: {once:?}"
        );
    }
}

/// libFuzzer `yaml_roundtrip` (crash-e432d4b8): a literal (`|`) block
/// scalar whose first content line begins with a blank but a later line is
/// shallower. The AST drops the source's explicit `|1` indicator, so the
/// de-indented value (e.g. ` 1|l\n:t\n`) re-emitted with auto-detect lets
/// granit read the deeper first line as the block indent and treat the
/// shallower line as a dedent — the output no longer re-parses. The literal
/// writer now forces an indentation indicator (mirroring the folded writer)
/// so detection is skipped. Pin the crash input plus blank-first-line shapes
/// with full value fidelity.
#[test]
fn literal_leading_blank_line_roundtrip() {
    for input in [
        "yaml: |1\n  1|l\n :t  ts  lins  lines\n\n",
        "k: |1\n   x\n  y\n",
        "k: |1\n  a\n  b\n c\n",
    ] {
        let node = crate::parser::parse(input, pyrs_schema::types::Schema::Core)
            .unwrap_or_else(|e| panic!("{input:?} must parse: {e}"));
        let once = to_yaml(&node);
        let again = crate::parser::parse(&once, pyrs_schema::types::Schema::Core)
            .unwrap_or_else(|e| panic!("output must re-parse: {e}\n---\n{once}\n---"));
        assert_eq!(
            once,
            to_yaml(&again),
            "literal drift for {input:?}: {once:?}"
        );
    }
}

/// libFuzzer `yaml_roundtrip` (crash-d0e84310): a block-style *empty*
/// mapping/sequence used as a mapping value. An empty collection has no
/// block form, so emitting `key:` then `  {}` on the next line re-reads as
/// a FLOW mapping (flow_style flips), and the second round inlined it —
/// ONCE `key:\n  {}` vs TWICE `key: {}` drift. Empty containers must always
/// serialize inline. Pin the crash input plus empty-value shapes with tag.
#[test]
fn empty_container_value_is_inlined() {
    for input in [
        "base: &b\n  \n: 1xchi\n  \n!: 1xchild:\n  <<: *b\n: y: 2  # inline\n",
        "k:\n  {}\n",
        "k: !a {}\n",
        "? {}\n: !a {}\n",
        "a:\n  b: {}\n  c: []\n",
    ] {
        let node = crate::parser::parse(input, pyrs_schema::types::Schema::Core)
            .unwrap_or_else(|e| panic!("{input:?} must parse: {e}"));
        let once = to_yaml(&node);
        let again = crate::parser::parse(&once, pyrs_schema::types::Schema::Core)
            .unwrap_or_else(|e| panic!("output must re-parse: {e}\n---\n{once}\n---"));
        assert_eq!(once, to_yaml(&again), "drift for {input:?}: {once:?}");
    }
}

/// Print a unified diff when two YAML strings differ, then panic.
macro_rules! assert_yaml_eq {
    ($expected:expr, $actual:expr) => {{
        let expected = $expected;
        let actual = $actual;
        let expected_str: &str = expected.as_ref();
        let actual_str: &str = actual.as_ref();
        if expected_str != actual_str {
            let diff = similar::TextDiff::from_lines(expected_str, actual_str);
            let out = diff
                .unified_diff()
                .context_radius(3)
                .header("expected", "actual")
                .to_string();
            panic!(
                "YAML mismatch:\n\
                     expected ({} bytes):\n{expected_str:?}\n\
                     actual   ({} bytes):\n{actual_str:?}\n\n\
                     diff:\n{out}",
                expected_str.len(),
                actual_str.len()
            );
        }
    }};
}

/// Test fixture: core-schema parse with the standard options.
fn parse_core(yaml: &str) -> CustomNode {
    crate::parser::parse_with_options(
        yaml,
        true,
        crate::parser::yaml::YamlSchema::Core,
        1000,
        crate::parser::DuplicateKeys::AsIs,
    )
    .unwrap()
}

/// libFuzzer `yaml_roundtrip` crash-c5b367d3 (68 bytes, minimised to 23):
/// `bg: !:` TAB / `<<: #*b` / `  ::` TAB `!)`. The merge key is consumed and its
/// note re-homed onto the pair it contributes, so the writer emits that note as a
/// line right after `bg: !:` — a tag-only line with no scalar text, which the scanner
/// still considers unfinished. It therefore handed the note to `bg`'s value, and the
/// document settled only on the second round. Closing the pending line (writing the
/// value's own `~`) makes the first emission the fixed point, and unlike re-routing
/// the note it keeps the note on the node the AST says owns it.
#[test]
fn a_note_after_a_tag_only_line_keeps_its_owner_and_settles() {
    let raw = include_bytes!("../../../../fuzz/seeds/yaml_roundtrip/former-crash-c5b367d3.seed");
    let src = std::str::from_utf8(raw).expect("seed is utf-8");
    let node = parse_core(src);
    let one = to_yaml(&node);
    assert_eq!(
        one.matches("# *").count(),
        1,
        "the re-homed note appears exactly once: {one:?}"
    );
    assert!(
        one.contains("bg: !: ~"),
        "the tag-only line is closed before the note line: {one:?}"
    );
    let again = to_yaml(&parse_core(&one));
    assert_eq!(
        again, one,
        "not a fixed point in one round: {one:?} -> {again:?}"
    );
}

/// libFuzzer `yaml_roundtrip` crash-08cf4fe4 (46 bytes): a pair follows a
/// tag-only line and its key's inline note cannot ride the pair line (the value
/// carries one of its own), so the note is inserted *above* the pair — directly
/// under `bg: !:`. The scanner then reports it as `bg`'s value's leading note
/// and the figure settles only on the second emission. The note is placed after
/// the pair has been written, and every scalar write resets
/// `pending_tag_insert_at`, so the close has to work from an offset captured at
/// the pair's start (`close_captured_pending_line`) rather than the live field.
#[test]
fn a_key_note_below_a_pending_tag_only_line_keeps_its_owner() {
    let raw = include_bytes!("../../../../fuzz/seeds/yaml_roundtrip/former-crash-08cf4fe4.seed");
    let src = std::str::from_utf8(raw).expect("seed is utf-8");
    let node = parse_core(src);
    let one = to_yaml(&node);
    assert!(
        one.contains("bg: !: ~"),
        "the tag-only line is closed before the note line: {one:?}"
    );
    assert_eq!(
        one.matches("# *b").count(),
        1,
        "the note appears exactly once: {one:?}"
    );
    let reparsed = parse_core(&one);
    let CustomNode::Mapping { pairs, .. } = &reparsed else {
        panic!("root is a mapping: {reparsed:#?}");
    };
    let (key, _) = pairs.iter().nth(1).expect("the crash input has two pairs");
    assert_eq!(
        key.leading_comments()
            .iter()
            .map(|c| c.text.as_ref())
            .collect::<Vec<_>>(),
        vec!["*b"],
        "the note still belongs to the `<<` key"
    );
    let again = to_yaml(&reparsed);
    assert_eq!(
        again, one,
        "not a fixed point in one round: {one:?} -> {again:?}"
    );
}
/// `write_mapping_pair` has a slot for it. The compact dash loop in
/// `write_sequence_item` hand-rolls the same `key: value` line without that slot, so
/// under a `- ` the note vanished on the *first* emission — silent data loss, not a
/// relocation. Measured by holding everything else still: `a: !   # n` at the document
/// root keeps its note, `- a: !   # n` dropped it; the tag-only value and the quoted
/// key were both innocent.
#[test]
fn a_note_on_a_compact_dash_key_survives_the_first_emission() {
    for src in [
        "- a: !   # n\n",
        "- \"a\": !   # n\n",
        "- a: !   # ! - *:\n",
    ] {
        let node = parse_core(src);
        let one = to_yaml(&node);
        assert!(
            one.contains("# "),
            "{src:?} lost the key's note on the first emission: {one:?}"
        );
        let again = to_yaml(&parse_core(&one));
        assert_eq!(
            again, one,
            "not a fixed point in one round: {one:?} -> {again:?}"
        );
    }
}

/// granit 2.0 accepts an explicit key whose key or value is empty: `?`, `? `, `?\t` and
/// `?\n:\n` are documents, not errors. The writer has no marker for an *empty* explicit key,
/// so each re-emits as the null pair `~: ~` — the mapping the reader actually built, since an
/// empty explicit key *is* the null key — and the second round is the first. Ruled
/// 2026-10-14: accepted, with the re-emitted spelling recorded here and in
/// `docs/dev/boundaries.md`, rather than the loader refusing input the pinned parser accepts.
/// What is deliberately not preserved is the source's `?` layout: `? a` comes back compact as
/// `a: b`, and only a key that needs the marker to round-trip at all (`? ?`) keeps it.
#[test]
fn a_degenerate_explicit_key_is_accepted_and_re_emits_the_null_pair() {
    for (src, emitted) in [
        ("?", "~: ~\n"),
        ("? ", "~: ~\n"),
        ("?\t", "~: ~\n"),
        ("?\n:\n", "~: ~\n"),
        ("? ?", "?\n  ~: ~\n:\n  ~\n"),
        ("? a\n: b", "a: b\n"),
    ] {
        let node = parse_core(src);
        let one = to_yaml(&node);
        assert_eq!(one, emitted, "{src:?} does not re-emit as measured");
        let again = to_yaml(&parse_core(&one));
        assert_eq!(
            again, one,
            "not a fixed point in one round: {one:?} -> {again:?}"
        );
    }
}

/// An alias in key position is a node the writer must spell, not one it may resolve away. The
/// compact spelling `*x: v` is refused by this engine's own reader ("simple key expected ':'"),
/// so the explicit marker is the only form that survives being read back here; ruamel.yaml
/// agrees from 0.19 and read the compact form as an empty-tuple key on 0.18.16, which is why
/// the version-scoped note lives in the cross-library test rather than in this rule.
#[test]
fn an_alias_key_is_written_with_the_explicit_marker_and_reads_back() {
    let src = "a: &x [1, 2]\n? *x\n: v\n";
    let one = to_yaml(&parse_core(src));
    assert_eq!(
        one, src,
        "the alias key must survive as an alias, not as `null`"
    );
    let again = to_yaml(&parse_core(&one));
    assert_eq!(again, one, "not a fixed point: {one:?} -> {again:?}");
}

/// The same node in a flow container, where the writer has no marker line to lean on. What
/// must hold either way is that the emitted text re-reads into the tree it came from: an
/// alias key resolved away is a different document, and dropped to `null` is a shorter one.
#[test]
fn an_alias_key_in_a_flow_mapping_reads_back_as_the_same_tree() {
    let src = "{a: &x [1, 2], ? *x : v}\n";
    let node = parse_core(src);
    let one = to_yaml(&node);
    assert_eq!(
        parse_core(&one),
        node,
        "alias key lost in one round: {one:?}"
    );
    let again = to_yaml(&parse_core(&one));
    assert_eq!(again, one, "not a fixed point: {one:?} -> {again:?}");
}

/// A note that ends a flow member's line is the one slot this engine's reader hands back to
/// that member, measured over eight spellings: the value's note after the value, the key's
/// note after the `:` (which forces the value onto the next line), an item's note after the
/// item. Before this the writer answered none of them — the AST kept the note, `{A: x}` came
/// out without it, and the note was gone for whoever read the text back.
#[test]
fn a_note_on_a_flow_member_is_written_and_reads_back() {
    for (src, expected) in [
        ("{A: x  # V\n}\n", "{A: x  # V\n }\n"),
        ("{A: # K\n  x}\n", "{A: # K\n x}\n"),
        ("[x  # V\n]\n", "[x  # V\n ]\n"),
        ("{A: 1, B: x  # V\n}\n", "{A: 1, B: x  # V\n }\n"),
        ("{A: x  # U\n, B: 2}\n", "{A: x  # U\n , B: 2}\n"),
    ] {
        let node = parse_core(src);
        let one = to_yaml(&node);
        assert_eq!(one, expected, "flow note emission for {src:?}");
        assert_eq!(
            parse_core(&one),
            node,
            "the note or the member changed shape on re-read: {one:?}"
        );
        let again = to_yaml(&parse_core(&one));
        assert_eq!(again, one, "not a fixed point: {one:?} -> {again:?}");
    }
}

/// A member note forces a line break, so the pair's continuation must not start at column 0
/// when the container itself began mid-line: the reader reports `wrongly indented flow
/// collection continuation` for that, both under a `k:` and under a `- `. The writer indents
/// one past the bracket it wrote, which is measured to satisfy every context.
#[test]
fn a_flow_member_note_continues_deeper_than_the_block_that_holds_it() {
    for (src, expected) in [
        ("k:\n  {A: x  # V\n  }\n", "k: {A: x  # V\n    }\n"),
        ("- {A: x  # V\n}\n", "- {A: x  # V\n   }\n"),
        ("{A: [x  # V\n]}\n", "{A: [x  # V\n     ]}\n"),
    ] {
        let node = parse_core(src);
        let one = to_yaml(&node);
        assert_eq!(one, expected, "continuation column for {src:?}");
        let again = to_yaml(&parse_core(&one));
        assert_eq!(again, one, "not a fixed point: {one:?} -> {again:?}");
    }
}

/// A note the reader never hands to a flow member is a note the braces cannot hold: two on one
/// member, and the second has no slot. Such a container goes block, where every note keeps its
/// own line — the same answer the block path already gives.
#[test]
fn two_notes_on_one_flow_member_send_the_container_to_block() {
    let mut value = CustomNode::plain_scalar("x");
    value.push_leading_comment(Comment {
        text: "L1".into(),
        standalone: true,
    });
    value.push_leading_comment(Comment {
        text: "L2".into(),
        standalone: true,
    });
    value.set_comment(Comment {
        text: "T".into(),
        standalone: false,
    });
    let mut pairs = NodeMap::default();
    pairs.insert(CustomNode::plain_scalar("A"), value);
    let flow = CustomNode::Mapping {
        pairs,
        flow_style: true,
        meta: NodeMeta::default(),
    };
    let one = to_yaml(&flow);
    assert_eq!(one, "A:\n  # L1\n  # L2\n  x  # T\n");
    for text in ["L1", "L2", "T"] {
        assert!(one.contains(text), "note {text} missing from {one:?}");
    }
    let again = to_yaml(&parse_core(&one));
    assert_eq!(again, one, "not a fixed point: {one:?} -> {again:?}");
}

/// The other half of what the shrinking probe surfaced: a container used as a key inside a
/// flow mapping. `write_scalar_for_key` has nothing to say about a mapping or a sequence, so
/// the pair came back keyed by `null` — the same corruption PR #410 closed for an alias key,
/// in the sibling branch of the same call. The marker form is measured readable for all three
/// container shapes.
#[test]
fn a_container_key_in_a_flow_mapping_keeps_its_marker() {
    for src in ["{? {} : v}\n", "{? {A: 1} : v}\n", "{? [1, 2] : v}\n"] {
        let node = parse_core(src);
        let one = to_yaml(&node);
        assert!(one.contains("? "), "explicit-key marker dropped: {one:?}");
        assert_eq!(
            parse_core(&one),
            node,
            "container key lost in one round: {src:?} -> {one:?}"
        );
        let again = to_yaml(&parse_core(&one));
        assert_eq!(again, one, "not a fixed point: {one:?} -> {again:?}");
    }
}

/// A comment whose whole text is whitespace is not a note this engine's reader keeps: the line
/// is a marker plus blanks, and the tree comes back with nothing attached. Recorded because the
/// flow-note property in `pbt.rs` excludes exactly this case — an exclusion with no measurement
/// beside it is where a blind spot goes back to sleep.
#[test]
fn a_comment_of_only_whitespace_is_not_a_note_the_reader_keeps() {
    fn carries_a_note(node: &CustomNode) -> bool {
        let own = node.comment().is_some() || !node.leading_comments().is_empty();
        own || match node {
            CustomNode::Mapping { pairs, .. } => pairs
                .iter()
                .any(|(k, v)| carries_a_note(k) || carries_a_note(v)),
            CustomNode::Sequence { items, .. } => items.iter().any(carries_a_note),
            _ => false,
        }
    }
    for src in ["{a: 1  #  \n}\n", "a: 1  #  \n", "[1  # \n]\n"] {
        let node = parse_core(src);
        assert!(
            !carries_a_note(&node),
            "a whitespace-only note survived: {src:?}"
        );
    }
}

/// A comment's trailing blanks are not part of its text: the reader hands `A ` back as `A`, and
/// a comment of only blanks as no comment at all — in block style exactly as in flow, which is
/// why the flow property normalizes the same way instead of the writer trying to fight it.
#[test]
fn a_comments_trailing_blanks_are_not_part_of_its_text() {
    let node = parse_core("a: 1  # A \n");
    let CustomNode::Mapping { pairs, .. } = &node else {
        panic!("expected a mapping");
    };
    let (_, value) = pairs.iter().next().unwrap_or_else(|| panic!("no pair"));
    let text = value
        .comment()
        .map(|c| c.text.to_string())
        .unwrap_or_else(|| "<none>".to_string());
    assert_eq!(text, "A", "trailing blank kept in the comment text");
}

/// A note whose whole text is blanks has no spelling this reader keeps, so the canonical
/// emission writes none: `null  # ` re-reads as no note at all, and a second round would then
/// differ from the first. Flow and block answer it the same way, from one rule.
#[test]
fn a_blank_note_is_written_nowhere_and_leaves_the_line_alone() {
    let build = |flow: bool| {
        let mut value = CustomNode::plain_scalar("x");
        value.set_comment(Comment {
            text: " ".into(),
            standalone: false,
        });
        let mut pairs = NodeMap::default();
        pairs.insert(CustomNode::plain_scalar("A"), value);
        CustomNode::Mapping {
            pairs,
            flow_style: flow,
            meta: NodeMeta::default(),
        }
    };
    assert_eq!(to_yaml(&build(true)), "{A: x}\n");
    assert_eq!(to_yaml(&build(false)), "A: x\n");
}

/// Each pair of a multi-pair compact item owns its own line, so each key note has to
/// land on its own line — and a value that carries a note of its own keeps the slot,
/// because one line has exactly one trailing note.
#[test]
fn each_compact_dash_line_keeps_its_own_key_note() {
    let src = "- a: !   # one\n  b: !   # two\n";
    let one = to_yaml(&parse_core(src));
    assert_eq!(one.matches("# one").count(), 1, "first note: {one:?}");
    assert_eq!(one.matches("# two").count(), 1, "second note: {one:?}");
    let again = to_yaml(&parse_core(&one));
    assert_eq!(again, one, "not a fixed point: {one:?} -> {again:?}");
}

/// The same loop also ignored the item's own leading stack: `  -` / `# z` / `a: 1`
/// records the note on the item mapping, and the compact branch wrote only the pair,
/// emitting `- a: 1` and dropping the note. Only the dash line can hold it, so it is
/// hoisted above the dash — which is also where the sibling spelling (`- # z`) already
/// puts it, so both inputs land on the same emission.
#[test]
fn a_leading_note_on_a_compact_dash_item_survives() {
    for src in [
        "-\n  # z\n  a: 1\n",
        "- # z\n  a: 1\n",
        "-\n  # z1\n  # z2\n  a: 1\n",
    ] {
        let one = to_yaml(&parse_core(src));
        assert!(
            one.contains("# z"),
            "{src:?} dropped the item's note: {one:?}"
        );
        let again = to_yaml(&parse_core(&one));
        assert_eq!(again, one, "not a fixed point: {one:?} -> {again:?}");
    }
}

/// A *later* pair can own a leading stack (`- a: 1` / `# z` / `b: 2` measures as
/// `root[0][1].key.leading`), and its line begins at the pair indent, so the notes go on
/// their own lines above it. The old loop wrote the indent and the key and skipped the
/// stack, so the note was gone from the first emission.
#[test]
fn a_note_above_a_later_compact_dash_key_survives() {
    for src in [
        "- a: 1\n  # z\n  b: 2\n",
        "- a: 1\n  # z1\n  # z2\n  b: 2\n",
    ] {
        let one = to_yaml(&parse_core(src));
        assert_eq!(
            one, src,
            "the stack was dropped or the shape moved: {one:?}"
        );
        let again = to_yaml(&parse_core(&one));
        assert_eq!(again, one, "not a fixed point: {one:?} -> {again:?}");
    }
}

/// libFuzzer `yaml_roundtrip` crash-55c199ef (25 bytes, kept as found: the input no
/// longer drifts, so `tmin` has nothing to take). `-` TAB `?"."` `:` TAB `!` CR ` #`
/// CR CR `... #` TAB `! - *:` round-trips into a pair line whose note the reader hands
/// to the **key**, and the compact dash loop had no slot for that, so the second
/// emission dropped the note entirely — the class this fix closes.
#[test]
fn a_note_on_a_dash_key_from_the_ci_artifact_survives_one_round() {
    let raw = include_bytes!("../../../../fuzz/seeds/yaml_roundtrip/former-crash-55c199ef.seed");
    let src = std::str::from_utf8(raw).expect("seed is utf-8");
    let one = to_yaml(&parse_core(src));
    assert!(
        one.contains("# ! - *:"),
        "the key's note vanished on the first emission: {one:?}"
    );
    let again = to_yaml(&parse_core(&one));
    assert_eq!(again, one, "not a fixed point: {one:?} -> {again:?}");
}

/// libFuzzer `yaml_roundtrip` crash-5561902a (88 bytes, minimised to 15: `b: ! #&`
/// LF `#e` LF `? #!`). `close_pending_tag_line` remembers the tag-only line by an
/// absolute offset; writing a simple key's inline note inserts text *before* that
/// offset, and the remembered position was never shifted — so the closure checked the
/// distance from the wrong place, decided the pending line was no longer adjacent, and
/// left it open. The next round then read the following column-0 note line as the
/// value's own leading note (`tree1` gains a second leading note), and the note moved
/// from column 0 to indent 2. Shifting the marker on every earlier insertion keeps the
/// line closed, the note on the key it belongs to, and the first emission the fixed point.
#[test]
fn a_key_note_inserted_before_a_pending_tag_line_keeps_the_closure() {
    let raw = include_bytes!("../../../../fuzz/seeds/yaml_roundtrip/former-crash-5561902a.seed");
    let src = std::str::from_utf8(raw).expect("seed is utf-8");
    let one = to_yaml(&parse_core(src));
    assert!(
        one.contains("! ~\n"),
        "the tag-only line must be closed even after an earlier insertion: {one:?}"
    );
    assert_eq!(
        one.matches("# !").count() + one.matches("#!").count(),
        1,
        "the column-0 note survives exactly once: {one:?}"
    );
    let again = to_yaml(&parse_core(&one));
    assert_eq!(
        again, one,
        "not a fixed point in one round: {one:?} -> {again:?}"
    );
}

/// The value's own note has priority for the line's trailing slot; the key's note must
/// not duplicate it into two notes on one line.
#[test]
fn a_value_note_still_owns_the_compact_dash_line_slot() {
    let src = "- a: 1  # own\n";
    let one = to_yaml(&parse_core(src));
    assert_eq!(one, src, "value-owned slot changed shape: {one:?}");
}

/// libFuzzer `yaml_roundtrip` crash-22cb5f67 (15 bytes): a `#` that is only *text*
/// inside a quoted key used to refuse the note slot, stranding the document's own
/// inline note on a line the reader hands to the next node, so the emission needed two
/// rounds. The document's note now goes above the pair — `# -o` then `"+#": !- ` —
/// which settles in one round and leaves the note on the container. The earlier spelling
/// `"+#": !-   # -o` also settled, but re-read with the note on the key, so the
/// container had silently lost it; see
/// `a_containers_inline_note_after_a_text_less_value_settles_at_once` in `parser/mod.rs`
/// for the ownership assertion on the unquoted key.
#[test]
fn a_quoted_hash_key_settles_the_containers_note_at_once() {
    let raw = include_bytes!("../../../../fuzz/seeds/yaml_roundtrip/former-crash-22cb5f67.seed");
    let src = std::str::from_utf8(raw).expect("seed is utf-8");
    let one = to_yaml(&parse_core(src));
    assert_eq!(
        one, "# -o\n\"+#\": !-\n",
        "the container's note leads the pair, and the quoted `#` must not refuse it"
    );
    assert_eq!(
        one.matches('#').count(),
        2,
        "the quoted `#` in the key plus exactly one note, no duplication: {one:?}"
    );
    assert_eq!(
        to_yaml(&parse_core(&one)),
        one,
        "one emission is enough to reach the fixed point"
    );
}

/// libFuzzer `yaml_roundtrip` crash-7eb273bc (24 bytes) and crash-9733643a (27 bytes),
/// each minimised to 13. A root mapping owns a note that sits on the line after its only
/// value - a tag-only scalar that has a leading note of its own; the container's note
/// used to be appended to that pending tag line, where the reader hands it to the value,
/// so the second emission moved it. Asserted on both properties, because the earlier
/// single-line spelling traded one for the other: it settles, but the key ends up
/// owning a note the container was given.
///
/// Both inputs break their lines with `\r`, so the ingest slot is the container's leading
/// one now - what a `\n` spelling of the same document always gave, and the slot the
/// emission is re-read into. `meta.comment()` holding the note was the CR-blind reading,
/// and the writer had to route it; see
/// `a_containers_inline_note_after_a_text_less_value_settles_at_once` for that history.
#[test]
fn a_note_above_a_pending_tag_line_keeps_its_owner() {
    for (name, raw) in [
        (
            "7eb273bc",
            include_bytes!("../../../../fuzz/seeds/yaml_roundtrip/former-crash-7eb273bc.seed"),
        ),
        (
            "9733643a",
            include_bytes!("../../../../fuzz/seeds/yaml_roundtrip/former-crash-9733643a.seed"),
        ),
    ] {
        let src = std::str::from_utf8(raw).expect("seed is utf-8");
        let tree = parse_core(src);
        let CustomNode::Mapping { meta, .. } = &tree else {
            panic!("{name}: {src:?} is not a mapping");
        };
        assert!(
            meta.comment().is_none(),
            "{name}: {src:?} breaks its lines with a CR, and a break separates the note \
                 from the container's inline slot"
        );
        let note = tree
            .leading_comments()
            .first()
            .map(|c| c.text.clone())
            .expect("the container owns the note as its leading note at the start");
        let one = to_yaml(&tree);
        assert!(
            one.starts_with("# "),
            "{name}: the container's note leads its pair instead of riding the tag line: {one:?}"
        );
        let again = parse_core(&one);
        let CustomNode::Mapping { pairs, .. } = &again else {
            panic!("{name}: {one:?} is not a mapping");
        };
        assert!(
            again.leading_comments().iter().any(|c| c.text == note),
            "{name}: the container no longer owns {note:?} after one round: {one:?}"
        );
        for (k, v) in pairs.iter() {
            assert!(
                k.comment().is_none() && v.comment().is_none(),
                "{name}: a node other than the container claimed {note:?}: {one:?}"
            );
        }
        assert_eq!(
            to_yaml(&again),
            one,
            "{name}: not a fixed point in one round: {one:?}"
        );
    }
}

/// An empty block container has no block spelling — `{}` and `[]` re-read as *flow*
/// nodes — so giving one a line of its own below a `- ` made the next emission inline
/// it: the first emission was never the fixed point. `pbt::tests::prop_mapping_order_preserved`
/// found it on a Linux seed with a sequence-wrapped empty mapping used as a mapping key
/// (`- ` / `    {}` then `- {}`), a tree no text input produces, so it is pinned from the
/// AST here. The note and anchor variants matter because the exemption has to hold for
/// them too: `- \n  {}  # cn` needed a round as well, and now settles on the dash line.
#[test]
fn an_empty_block_container_is_inlined_on_the_dash_line() {
    let empty_map = || CustomNode::plain_mapping(Default::default());

    let one = to_yaml(&CustomNode::plain_sequence(vec![empty_map()]));
    assert_eq!(
        one, "- {}\n",
        "an empty block mapping has no block spelling"
    );
    assert_eq!(
        to_yaml(&parse_core(&one)),
        one,
        "the dash line is where it settles: {one:?}"
    );

    let one = to_yaml(&CustomNode::plain_sequence(vec![
        CustomNode::plain_sequence(Vec::new()),
    ]));
    assert_eq!(one, "- []\n", "same for an empty block sequence");
    assert_eq!(to_yaml(&parse_core(&one)), one, "{one:?}");

    let mut noted = empty_map();
    if let CustomNode::Mapping { meta, .. } = &mut noted {
        meta.set_comment(Comment {
            text: Arc::from("cn"),
            standalone: true,
        });
    }
    let one = to_yaml(&CustomNode::plain_sequence(vec![noted]));
    assert_eq!(
        one, "- {}  # cn\n",
        "the note comes up to the dash line with its empty item"
    );
    assert_eq!(to_yaml(&parse_core(&one)), one, "{one:?}");

    let mut tagged = empty_map();
    if let CustomNode::Mapping { meta, .. } = &mut tagged {
        meta.set_anchor("a");
        meta.set_tag(Tag {
            handle: String::new(),
            suffix: "t".into(),
        });
    }
    let one = to_yaml(&CustomNode::plain_sequence(vec![tagged]));
    assert_eq!(one, "- &a !<t> {}\n", "anchor and tag ride along");
    assert_eq!(to_yaml(&parse_core(&one)), one, "{one:?}");

    // Control: a non-empty block mapping still takes its own lines under the dash.
    let one = to_yaml(&CustomNode::plain_sequence(vec![
        CustomNode::plain_mapping(
            [(CustomNode::plain_scalar("a"), CustomNode::plain_scalar("1"))]
                .into_iter()
                .collect(),
        ),
    ]));
    assert_eq!(one, "- a: 1\n", "the compact form is untouched: {one:?}");
}

/// A note carried by the item mapping itself had no slot on the dash line, so the mapping
/// was pushed onto its own lines — and a note written after a block is filed by the reader
/// with the pair that ends it, so the next emission compacted the line back and the text
/// moved: `- \n  a: 1  # in` then `- a: 1  # in` (libFuzzer `edit_yaml` crash-61474da6,
/// reached by a `set_comment` on `root[0]`). The compact line is where that note belongs.
#[test]
fn a_note_on_a_block_sequence_item_rides_its_dash_line() {
    let mut item = CustomNode::plain_mapping(
        [(CustomNode::plain_scalar("a"), CustomNode::plain_scalar("1"))]
            .into_iter()
            .collect(),
    );
    item.set_comment(Comment {
        text: "in".into(),
        standalone: false,
    });

    let one = to_yaml(&CustomNode::plain_sequence(vec![item]));
    assert_eq!(one, "- a: 1  # in\n", "the note has a dash line to sit on");
    assert_eq!(
        to_yaml(&parse_core(&one)),
        one,
        "not a fixed point: {one:?}"
    );
}

/// One YAML line has one trailing note, so when the pair line has claimed its slot the
/// item's note takes the only other place the reader reports it back from: a line above
/// the dash. Written inside the block instead it re-reads as the enclosing sequence's, and
/// the next emission moves it up — the same second round as the single-pair shape, one
/// branch over (`- \n  # in\n  a: 1  # vn` measured against `# in\n- a: 1  # vn`).
#[test]
fn an_item_note_with_no_room_on_the_dash_line_goes_above_it() {
    let mut value = CustomNode::plain_scalar("1");
    value.set_comment(Comment {
        text: "vn".into(),
        standalone: false,
    });
    let mut item = CustomNode::plain_mapping(
        [(CustomNode::plain_scalar("a"), value)]
            .into_iter()
            .collect(),
    );
    item.set_comment(Comment {
        text: "in".into(),
        standalone: false,
    });

    let one = to_yaml(&CustomNode::plain_sequence(vec![item]));
    assert_eq!(one, "# in\n- a: 1  # vn\n", "both notes keep their line");
    assert_eq!(
        to_yaml(&parse_core(&one)),
        one,
        "not a fixed point: {one:?}"
    );
}

/// The pending line this item may close belongs to the item *before* it. An empty tagged
/// value in item 1 leaves `!t:` waiting for its own `~`, and when item 2's note has nowhere
/// else to go it lands between that tag and the dash — a slot whose insertion silently made
/// the pending marker stale, so the first emission kept a bare `!t:` and only the round
/// after wrote its `~` (libFuzzer `edit_yaml` crash-beb3428d: `- &a0 !!ss:` / `# fuzz 47`
/// settled as `- &a0 !!ss: ~` one round late).
#[test]
fn an_item_note_above_the_dash_pays_the_tag_only_line_it_sits_under() {
    let mut tagged_empty = NodeMeta::default();
    tagged_empty.set_anchor("a");
    tagged_empty.set_tag(Tag::primary("ss"));
    let empty = CustomNode::Scalar {
        value: String::new().into(),
        style: ScalarStyle::Plain,
        chomping: Chomping::Clip,
        block_indent: None,
        meta: tagged_empty,
    };
    let mut value = CustomNode::plain_scalar("1");
    value.set_comment(Comment {
        text: "vn".into(),
        standalone: false,
    });
    let mut item = CustomNode::plain_mapping(
        [(CustomNode::plain_scalar("a"), value)]
            .into_iter()
            .collect(),
    );
    item.set_comment(Comment {
        text: "in".into(),
        standalone: false,
    });

    let one = to_yaml(&CustomNode::plain_sequence(vec![empty, item]));
    assert_eq!(
        one, "- &a !!ss ~\n# in\n- a: 1  # vn\n",
        "the tag-only line pays its `~` before the note moves above the dash"
    );
    assert_eq!(
        to_yaml(&parse_core(&one)),
        one,
        "not a fixed point: {one:?}"
    );
}

/// A note that trails a *simple key* rode whatever line had just been
/// written — which stopped being the pair line as soon as the value moved down
/// to take a leading note of its own. On a tag-only value, a trailing note on
/// that line re-reads as the *value's* leading note, so the note changed owner
/// between rounds and the emission never settled: `b:\n  # ~\n  !   # &` then
/// `b:\n  # ~\n  # &\n  ! ` (libFuzzer `yaml_roundtrip` crash-1b01ac3f, 93 bytes
/// minimised to 11). The key's note has to stay on the `key:` line.
#[test]
fn a_keys_note_stays_on_the_key_line_when_the_value_moves_down() {
    let raw = include_bytes!("../../../../fuzz/seeds/yaml_roundtrip/former-crash-1b01ac3f.seed");
    let src = std::str::from_utf8(raw).expect("seed is utf-8");
    let one = to_yaml(&parse_core(src));
    assert_eq!(
        one, "b:  # &\n  # ~\n  !\n",
        "the key's note belongs on the `key:` line, the value's own note below it"
    );
    assert_eq!(
        to_yaml(&parse_core(&one)),
        one,
        "one emission must already be the fixed point; first round was {one:?}"
    );
}

/// The predicate behind that fix, on its own terms: quoting and the
/// whitespace rule decide whether a `#` on a written line is a marker.
#[test]
fn comment_marker_scan_respects_quoting() {
    assert!(line_has_comment_marker(b"a: 1  # note"));
    assert!(line_has_comment_marker(b"# whole line"));
    assert!(line_has_comment_marker(b"a: \"x#y\"  # real"));
    assert!(!line_has_comment_marker(b"\"+#\": !- "));
    assert!(!line_has_comment_marker(b"a: \"x#y\""));
    assert!(!line_has_comment_marker(b"a: 'x#y'"));
    assert!(!line_has_comment_marker(b"a: \"esc\\\"#still\""));
    assert!(!line_has_comment_marker(b"a: 'doubled''#still'"));
    assert!(
        !line_has_comment_marker(b"!-#tail"),
        "a `#` with no space before it is text, not a marker"
    );
}

/// libFuzzer `yaml_roundtrip` crash-e6551c75 (60 bytes) and crash-8f7085b0
/// (43 bytes): the notes riding the marker spine inside a tagged container have
/// to be lifted *with* the first key's own stack, or the header line is written
/// first and the notes land under it — where the reader reports them as the
/// tagged node's leading comments, so round 2 moves them above the header.
/// Asserted exactly because the ordering *is* the fix.
#[test]
fn every_spine_note_clears_a_tagged_containers_header_line() {
    let cases = [
        (
            include_bytes!("../../../../fuzz/seeds/yaml_roundtrip/former-crash-e6551c75.seed")
                as &[u8],
            "# yrrrrrrrr!yrrrr%3c57\n# yrrrrrrrr!yrrrr%3c57%c\n!5j4? \n?\n  ~: ~\n:\n  ~\n",
        ),
        (
            include_bytes!("../../../../fuzz/seeds/yaml_roundtrip/former-crash-8f7085b0.seed")
                as &[u8],
            "# ycn-r\n# ?\n# y-r\n# r\n# yrrr\n!3b55?b55? \n?\n  ~: ~\n:\n  ~\n",
        ),
    ];
    for (raw, expected) in cases {
        let src = std::str::from_utf8(raw).expect("seed is utf-8");
        let one = to_yaml(&parse_core(src));
        assert_eq!(one, expected, "notes must sit above the header at once");
        assert_eq!(
            to_yaml(&parse_core(&one)),
            one,
            "one emission is enough to reach the fixed point"
        );
    }
}

#[test]
fn test_pair_helper_matches_full_serialize() {
    let yaml = "a: 1\nb:\n  c: 2\n";
    let ast = parse_core(yaml);
    let full = crate::serializer::to_yaml(&ast);
    let mut s = Serializer::new(&SerializeOptions::default());
    let CustomNode::Mapping { pairs, .. } = &ast else {
        panic!()
    };
    for (k, v) in pairs.iter() {
        s.write_mapping_pair(k, v, 0, 0).unwrap();
    }
    assert_yaml_eq!(&full, &s.output);
}

#[test]
fn test_item_helper_matches_full_serialize() {
    // mixed items: simple scalar + compact mapping (multi-key alignment) + block container
    let yaml = "- a\n- b: c\n  d: 1\n- - 1\n  - 2\n";
    let ast = parse_core(yaml);
    let full = crate::serializer::to_yaml(&ast);
    let mut s = Serializer::new(&SerializeOptions::default());
    let CustomNode::Sequence { items, .. } = &ast else {
        panic!()
    };
    for item in items.iter() {
        s.write_sequence_item(item, 0, 0, None).unwrap();
    }
    assert_yaml_eq!(&full, &s.output);
}

#[test]
fn test_item_helper_preserves_compact_dash() {
    let yaml = "- host: a\n";
    let ast = parse_core(yaml);
    let mut s = Serializer::new(&SerializeOptions::default());
    let CustomNode::Sequence { items, .. } = &ast else {
        panic!()
    };
    s.write_sequence_item(&items[0], 0, 0, None).unwrap();
    assert_yaml_eq!(&s.output, "- host: a\n"); // P2: dash prefix must survive
}

#[test]
fn test_serialize_plain_scalar() {
    let node = CustomNode::plain_scalar("hello");
    assert_yaml_eq!(to_yaml(&node), "hello\n");
}

#[test]
fn test_serialize_scalar_with_comment() {
    let node = CustomNode::Scalar {
        value: Arc::from("value"),
        style: ScalarStyle::Plain,
        meta: NodeMeta::with_comment(crate::ast::Comment {
            text: Arc::from("a comment"),
            standalone: false,
        }),
        chomping: Chomping::Clip,
        block_indent: None,
    };
    assert_yaml_eq!(to_yaml(&node), "value  # a comment\n");
}

#[test]
fn test_single_quoted_control_char_downgrades_to_double_quoted() {
    // Regression for the dialect re-parse fuzz (from_json5): a JSON5
    // single-quoted string holding a control char keeps SingleQuoted
    // style for fidelity, but `'\0'` is not re-parseable YAML. The
    // serializer must downgrade such values to double-quoted, which
    // escapes them losslessly.
    for value in ["\0", "a\u{1f}b", "line\nbreak", "\u{fffe}"] {
        let node = CustomNode::Scalar {
            value: Arc::from(value),
            style: ScalarStyle::SingleQuoted,
            meta: NodeMeta::default(),
            chomping: Chomping::Clip,
            block_indent: None,
        };
        let dumped = to_yaml(&node);
        let reparsed = parse_core(&dumped);
        let CustomNode::Scalar { value: got, .. } = reparsed else {
            panic!("re-parse of {dumped:?} did not yield a scalar")
        };
        assert_eq!(&*got, value, "round-trip via {dumped:?}");
    }
}

#[test]
fn test_serialize_scalar_with_tag() {
    let node = CustomNode::Scalar {
        value: Arc::from("42"),
        style: ScalarStyle::Plain,
        meta: NodeMeta::with_tag(Tag::primary("int")),
        chomping: Chomping::Clip,
        block_indent: None,
    };
    assert_yaml_eq!(to_yaml(&node), "!!int 42\n");
}

#[test]
fn test_serialize_mapping() {
    let key = CustomNode::plain_scalar("key");
    let value = CustomNode::plain_scalar("value");

    let mut pairs = NodeMap::default();
    pairs.insert(key, value);

    let node = CustomNode::Mapping {
        pairs,
        flow_style: false,
        meta: Default::default(),
    };

    assert_yaml_eq!(to_yaml(&node), "key: value\n");
}

#[test]
fn test_serialize_complex_key() {
    let key = CustomNode::Sequence {
        items: vec![
            CustomNode::plain_scalar("key1"),
            CustomNode::plain_scalar("key2"),
        ],
        flow_style: false,
        meta: Default::default(),
    };
    let value = CustomNode::plain_scalar("value");

    let mut pairs = NodeMap::default();
    pairs.insert(key, value);

    let node = CustomNode::Mapping {
        pairs,
        flow_style: false,
        meta: Default::default(),
    };

    let output = to_yaml(&node);
    assert!(output.contains("?\n"));
    // The explicit-key spelling must re-parse.
    let reparsed = crate::parser::parse_with_options(
        &output,
        true,
        crate::parser::yaml::Schema::Core,
        1000,
        crate::parser::DuplicateKeys::AsIs,
    );
    assert!(reparsed.is_ok(), "{output:?} -> {reparsed:?}");
}

/// Serialize `node` and assert the emitted text re-parses; returns the
/// text so callers can also pin the exact spelling.
fn assert_reparses(node: &CustomNode) -> String {
    let out = to_yaml(node);
    let reparsed = crate::parser::parse_with_options(
        &out,
        true,
        crate::parser::yaml::Schema::Core,
        1000,
        crate::parser::DuplicateKeys::AsIs,
    );
    assert!(
        reparsed.is_ok(),
        "serialized output failed to re-parse: {out:?} -> {reparsed:?}"
    );
    out
}

fn literal_scalar(value: &str) -> CustomNode {
    let mut node = CustomNode::quoted_scalar(value);
    node.set_scalar_style(ScalarStyle::Literal);
    node
}

/// A literal scalar pinned to an explicit indentation indicator, as
/// `|2` in the source would produce.
fn literal_scalar_with_indent(value: &str, indent: u8) -> CustomNode {
    let mut node = literal_scalar(value);
    if let CustomNode::Scalar { block_indent, .. } = &mut node {
        *block_indent = Some(indent);
    }
    node
}

/// The `|2` header has to survive a round trip together with the body
/// indentation it pins. Without it the reader re-detects the content
/// indent from the *first* body line, so a body whose first line is
/// deeper than the rest (`4RWC.yaml`) would come back as a dedent.
///
/// The indicator is relative to the line carrying the header, so a
/// top-level `yaml: |2` puts the body at column 2 — which then leaves the
/// second line's own 2 leading spaces as content.
#[test]
fn explicit_block_indent_indicator_round_trips() {
    let mut pairs = NodeMap::default();
    pairs.insert(
        CustomNode::plain_scalar("yaml"),
        literal_scalar_with_indent("[1, 2, 3]  \n  \n", 2),
    );
    let node = CustomNode::Mapping {
        pairs,
        flow_style: false,
        meta: Default::default(),
    };
    let out = assert_reparses(&node);
    assert_yaml_eq!("yaml: |2\n  [1, 2, 3]  \n    \n", &out);

    // The indicator is the only thing that makes the shallower second
    // line part of the body rather than a dedent, so the re-parsed value
    // must be byte-identical to the original.
    let reparsed = crate::parser::parse_with_options(
        &out,
        true,
        crate::parser::yaml::Schema::Core,
        1000,
        crate::parser::DuplicateKeys::AsIs,
    )
    .expect("re-parse");
    let CustomNode::Mapping { pairs, .. } = &reparsed else {
        panic!("unexpected shape: {reparsed:?}");
    };
    let Some(CustomNode::Scalar { value, .. }) = pairs.get(&CustomNode::plain_scalar("yaml"))
    else {
        panic!("missing `yaml` key: {out:?}");
    };
    assert_eq!(value.as_ref(), "[1, 2, 3]  \n  \n");
}

/// Chomping precedes indentation in a block header (`c-b-block-header`),
/// so the two indicators have to be emitted in that order.
#[test]
fn block_indent_indicator_follows_chomping_indicator() {
    let mut node = literal_scalar_with_indent("x\ny", 2);
    if let CustomNode::Scalar { chomping, .. } = &mut node {
        *chomping = Chomping::Strip;
    }
    let mut pairs = NodeMap::default();
    pairs.insert(CustomNode::plain_scalar("a"), node);
    let mapping = CustomNode::Mapping {
        pairs,
        flow_style: false,
        meta: Default::default(),
    };
    let out = assert_reparses(&mapping);
    assert_yaml_eq!("a: |-2\n  x\n  y\n", &out);
}

/// The pinned number must drive the body indent, not `indent_size`: at
/// `a:\n  b: |-4` the header sits on the `b:` line (column 2), so the body
/// lands at column 6. Deriving it from `indent_size` would emit a `|-4`
/// header over a column-4 body, and the reader would believe the header.
#[test]
fn explicit_block_indent_is_relative_to_parent_line() {
    let mut inner = NodeMap::default();
    inner.insert(
        CustomNode::plain_scalar("b"),
        literal_scalar_with_indent("x\ny", 4),
    );
    let mut outer = NodeMap::default();
    outer.insert(
        CustomNode::plain_scalar("a"),
        CustomNode::Mapping {
            pairs: inner,
            flow_style: false,
            meta: Default::default(),
        },
    );
    let node = CustomNode::Mapping {
        pairs: outer,
        flow_style: false,
        meta: Default::default(),
    };
    let out = assert_reparses(&node);
    assert_yaml_eq!("a:\n  b: |-4\n      x\n      y\n", &out);
}

/// No indicator in, no indicator out: the writer must not invent one
/// (it would pin a value the source never expressed).
#[test]
fn block_scalar_without_indicator_keeps_derived_indent() {
    let mut pairs = NodeMap::default();
    pairs.insert(CustomNode::plain_scalar("b"), literal_scalar("x\ny"));
    let node = CustomNode::Mapping {
        pairs,
        flow_style: false,
        meta: Default::default(),
    };
    let out = assert_reparses(&node);
    assert_yaml_eq!("b: |-\n  x\n  y\n", &out);
}

/// The block scalar's parent, reached through a sequence item whose mapping
/// value was pushed onto its own line by a leading note.
fn own_line_literal(value: &str) -> CustomNode {
    let mut scalar = CustomNode::quoted_scalar(value);
    scalar.set_scalar_style(ScalarStyle::Literal);
    scalar.set_comment(crate::ast::Comment {
        text: "A".into(),
        standalone: true,
    });
    let mut pairs = NodeMap::default();
    pairs.insert(CustomNode::plain_scalar("a"), scalar);
    CustomNode::Sequence {
        items: vec![CustomNode::Mapping {
            pairs,
            flow_style: false,
            meta: Default::default(),
        }],
        flow_style: false,
        meta: Default::default(),
    }
}

fn own_line_value_text(out: &str) -> String {
    let reparsed = crate::parser::parse_with_options(
        out,
        true,
        crate::parser::yaml::Schema::Core,
        1000,
        crate::parser::DuplicateKeys::AsIs,
    )
    .expect("re-parse");
    let CustomNode::Sequence { items, .. } = &reparsed else {
        panic!("unexpected shape: {reparsed:?}");
    };
    let CustomNode::Mapping { pairs, .. } = &items[0] else {
        panic!("expected a block mapping item: {reparsed:?}");
    };
    let Some(CustomNode::Scalar { value, .. }) = pairs.get(&CustomNode::plain_scalar("a")) else {
        panic!("missing `a` in {out:?}");
    };
    value.as_ref().to_string()
}

/// A block scalar pushed onto its own line by a leading note still takes its
/// indentation indicator from the **parent node**, not from the header line.
///
/// Here the pair sits at column 2 and the header at column 4. The writer
/// invented `|-2` for the value `" "` and then laid the body out at
/// `header(4) + 2`, but the reader — granit, PyYAML and ruamel alike, all
/// measured on this shape — strips `parent(2) + 2 = 4` columns and hands back
/// `"   "`. The emitted document therefore changed the value the tree held.
/// Found by the property tier's residue attribution: 434 of 4000 drawn trees,
/// every one of them this same two-column shift.
/// A note line above the pair's own line, at the pair's indent.
///
/// Measured against the reader: a note line written directly above a key that is not
/// the mapping's first belongs to **that key**, so the pair line's single trailing
/// slot is not the only place a key's note can live.
/// A key carrying a standalone note of its own.
fn noted_key(key: CustomNode) -> CustomNode {
    let mut key = key;
    key.set_comment(crate::ast::Comment {
        text: "2".into(),
        standalone: true,
    });
    key
}

/// The compact sequence form prints the first key's notes on no line at all.
///
/// `write_mapping_pair` puts a simple key's leading notes above the pair, and the compact
/// `- key: value` loop does the same for every pair *but the first* — that one shares the
/// dash line, so nothing ever printed its notes. The shape the shrinker minimised to is a
/// `null` key over a one-space value: `- null: " "`, the key's `# 2` gone. Same for a
/// scalar key, and it is why the round-trip tier still cannot assert unconditionally.
#[test]
fn a_standalone_note_above_a_compact_first_key_reaches_the_document() {
    for key in [
        noted_key(CustomNode::Null {
            meta: Default::default(),
        }),
        noted_key(CustomNode::plain_scalar("a")),
    ] {
        let mut pairs = NodeMap::default();
        pairs.insert(key, CustomNode::quoted_scalar("x"));
        let node = CustomNode::Sequence {
            items: vec![CustomNode::Mapping {
                pairs,
                flow_style: false,
                meta: Default::default(),
            }],
            flow_style: false,
            meta: Default::default(),
        };
        let out = assert_reparses(&node);
        assert!(out.contains("# 2"), "the key's note vanished: {out:?}");
        // A note promoted to a line has to settle on the first emission: the reader hands a
        // line above a mapping's first pair to the mapping, and the writer prints a
        // container's notes above it too, so the shape must not keep moving.
        let again = crate::parser::parse_with_options(
            &out,
            true,
            crate::parser::yaml::Schema::Core,
            1000,
            crate::parser::DuplicateKeys::AsIs,
        )
        .expect("re-parse");
        let twice = to_yaml(&again);
        assert_eq!(twice, out, "second emission drifted: {out:?} -> {twice:?}");
    }
}

#[test]
fn a_key_note_with_no_room_on_the_pair_line_is_written_above_it() {
    let mut key = CustomNode::plain_scalar("b");
    key.set_comment(crate::ast::Comment {
        text: "K".into(),
        standalone: false,
    });
    let mut value = CustomNode::plain_scalar("2");
    value.set_comment(crate::ast::Comment {
        text: "V".into(),
        standalone: false,
    });
    let mut pairs = NodeMap::default();
    pairs.insert(CustomNode::plain_scalar("a"), CustomNode::plain_scalar("1"));
    pairs.insert(key, value);
    let node = CustomNode::Mapping {
        pairs,
        flow_style: false,
        meta: Default::default(),
    };
    let out = assert_reparses(&node);
    assert!(out.contains("# K"), "the key note vanished: {out:?}");
    assert!(out.contains("# V"), "the value note vanished: {out:?}");

    // And it stayed the key's own: the note is not merely present in the text.
    let reparsed = crate::parser::parse_with_options(
        &out,
        true,
        crate::parser::yaml::Schema::Core,
        1000,
        crate::parser::DuplicateKeys::AsIs,
    )
    .expect("re-parse");
    let CustomNode::Mapping { pairs, .. } = &reparsed else {
        panic!("unexpected shape: {reparsed:?}");
    };
    let owned = pairs
        .iter()
        .find(|(k, _)| matches!(k, CustomNode::Scalar { value, .. } if &**value == "b"))
        .expect("`b` survived the round trip");
    let notes: Vec<String> = owned
        .0
        .leading_comments()
        .iter()
        .map(|c| c.text.to_string())
        .collect();
    assert_eq!(
        notes,
        vec!["K".to_string()],
        "the note moved off its key: {out:?}"
    );
}

/// The same collision on the first pair of a mapping, where the reader gives the note
/// line to the container rather than the key: the text still has to reach the document.
#[test]
fn a_first_pair_key_note_with_no_room_still_reaches_the_text() {
    let mut key = CustomNode::plain_scalar("a");
    key.set_comment(crate::ast::Comment {
        text: "K".into(),
        standalone: false,
    });
    let mut value = CustomNode::plain_scalar("1");
    value.set_comment(crate::ast::Comment {
        text: "V".into(),
        standalone: false,
    });
    let mut pairs = NodeMap::default();
    pairs.insert(key, value);
    let node = CustomNode::Mapping {
        pairs,
        flow_style: false,
        meta: Default::default(),
    };
    let out = assert_reparses(&node);
    assert!(out.contains("# K"), "the key note vanished: {out:?}");
    assert!(out.contains("# V"), "the value note vanished: {out:?}");
}

/// The compact sequence form hand-rolls the same pair line, and drops the same note.
#[test]
fn a_compact_item_key_note_with_no_room_is_written_above_it() {
    let mut key = CustomNode::plain_scalar("b");
    key.set_comment(crate::ast::Comment {
        text: "K".into(),
        standalone: false,
    });
    let mut value = CustomNode::plain_scalar("2");
    value.set_comment(crate::ast::Comment {
        text: "V".into(),
        standalone: false,
    });
    let mut pairs = NodeMap::default();
    pairs.insert(CustomNode::plain_scalar("a"), CustomNode::plain_scalar("1"));
    pairs.insert(key, value);
    let node = CustomNode::Sequence {
        items: vec![CustomNode::Mapping {
            pairs,
            flow_style: false,
            meta: Default::default(),
        }],
        flow_style: false,
        meta: Default::default(),
    };
    let out = assert_reparses(&node);
    assert!(out.contains("# K"), "the key note vanished: {out:?}");
    assert!(out.contains("# V"), "the value note vanished: {out:?}");
}

/// A key's note may ride only its own pair's line.
///
/// `block_header_break` records the last block header the writer put down - anywhere. The slot
/// rule took it without asking whose line that was, so for a pair whose value is a *container*
/// the outer key's note was inserted into a **nested** pair's header line: two comments merged
/// into one text, and with an indentation indicator the header was commented away entirely,
/// leaving a body no block declares. The shape the property tier minimized to - a key `" "`
/// carrying a note over a mapping whose last value is a folded block - does not re-parse at
/// all (`misplaced bracket`).
#[test]
fn a_key_note_never_rides_a_nested_pairs_header_line() {
    let mut folded = CustomNode::quoted_scalar("]$$2.RzM*yl>");
    folded.set_scalar_style(ScalarStyle::Folded);
    if let CustomNode::Scalar {
        block_indent, meta, ..
    } = &mut folded
    {
        *block_indent = Some(5);
        meta.set_comment(crate::ast::Comment {
            text: "%note".into(),
            standalone: false,
        });
    }
    let mut inner = NodeMap::default();
    inner.insert(CustomNode::plain_scalar("a"), CustomNode::plain_scalar(" "));
    let mut key_a = CustomNode::plain_scalar("A");
    key_a.set_comment(crate::ast::Comment {
        text: "%inner".into(),
        standalone: false,
    });
    inner.insert(key_a, folded);
    let mut outer_key = CustomNode::plain_scalar(" ");
    outer_key.set_comment(crate::ast::Comment {
        text: "a".into(),
        standalone: false,
    });
    let mut outer = NodeMap::default();
    outer.insert(outer_key, CustomNode::plain_mapping(inner));
    let node = CustomNode::plain_mapping(outer);

    let out = assert_reparses(&node);
    assert!(out.contains("# a"), "the key note vanished: {out:?}");
    assert!(out.contains("# %note"), "the block note vanished: {out:?}");
    assert!(
        !out.contains("# a  #") && !out.contains("# a >"),
        "two notes were merged onto one header line: {out:?}"
    );
    assert!(
        out.lines()
            .any(|line| line.starts_with("\" \":") && line.contains("# a")),
        "the key note belongs to its own pair line: {out:?}"
    );
}

/// The same rule with no block scalar in sight.
///
/// The reader's span, not the body's style, is what decides this: a nested container's
/// note line written below its last entry lands outside the span, so the shape here is a
/// sequence item carrying a note over a single `null` entry that has a note of its own -
/// the tier minimized to it after the block-scalar case closed, which is why the rule is
/// stated by indent rather than by "the tail is a block body".
#[test]
fn a_nested_container_note_is_written_above_its_own_line() {
    let mut entry = CustomNode::Null {
        meta: Default::default(),
    };
    entry.set_comment(crate::ast::Comment {
        text: "0".into(),
        standalone: false,
    });
    let mut item = CustomNode::Sequence {
        items: vec![entry],
        flow_style: false,
        meta: Default::default(),
    };
    item.set_comment(crate::ast::Comment {
        text: "$".into(),
        standalone: false,
    });
    let mut root = CustomNode::Sequence {
        items: vec![
            item,
            CustomNode::Sequence {
                items: vec![],
                flow_style: false,
                meta: Default::default(),
            },
        ],
        flow_style: false,
        meta: Default::default(),
    };
    root.set_comment(crate::ast::Comment {
        text: "0".into(),
        standalone: false,
    });

    let once = assert_reparses(&root);
    let parsed = crate::parser::parse_with_options(
        &once,
        true,
        crate::parser::yaml::Schema::Core,
        1000,
        crate::parser::DuplicateKeys::AsIs,
    )
    .expect("the first emission re-parses");
    let twice = assert_reparses(&parsed);
    assert!(
        twice.contains('$'),
        "the container note vanished on the second emission: {once:?} -> {twice:?}"
    );
    assert_eq!(
        once, twice,
        "the emission needs a second round to settle: {once:?} -> {twice:?}"
    );
}

/// A sequence item whose subtree ends in a block scalar, carrying a note of its own,
/// plus a sibling that ends the outer sequence, and a note on that outer sequence.
fn noted_item_over_block_body() -> CustomNode {
    let mut body = CustomNode::quoted_scalar("A");
    body.set_scalar_style(ScalarStyle::Literal);
    body.set_chomping(crate::ast::Chomping::Strip);
    let mut item = CustomNode::Sequence {
        items: vec![body],
        flow_style: false,
        meta: Default::default(),
    };
    item.set_comment(crate::ast::Comment {
        text: "$".into(),
        standalone: false,
    });
    let mut root = CustomNode::Sequence {
        items: vec![
            item,
            CustomNode::Sequence {
                items: vec![],
                flow_style: false,
                meta: Default::default(),
            },
        ],
        flow_style: false,
        meta: Default::default(),
    };
    root.set_comment(crate::ast::Comment {
        text: "0".into(),
        standalone: false,
    });
    root
}

/// The shape the round-trip tier named last: 1 tree in ~20 000.
///
/// A container's own note falls back to a bare comment line at that container's indent
/// when its tail line cannot host one, and for an item whose body is a block scalar that
/// line lands *below* the body. The reader files a note line below a block with the node
/// that ended the block - the same fact `note_line_above_last_pair` records for a pending
/// tag line - so the container had already lost `$` by the time the second emission ran,
/// and the text "settled" by dropping it. Survival and the fixed point are asserted
/// together on purpose: a placement that loses the note is also stable.
#[test]
fn a_container_note_below_a_block_body_survives_the_second_emission() {
    let node = noted_item_over_block_body();
    let once = assert_reparses(&node);
    let parsed = crate::parser::parse_with_options(
        &once,
        true,
        crate::parser::yaml::Schema::Core,
        1000,
        crate::parser::DuplicateKeys::AsIs,
    )
    .expect("the first emission re-parses");
    let twice = assert_reparses(&parsed);
    assert!(
        twice.contains('$'),
        "the item note vanished on the second emission: {once:?} -> {twice:?}"
    );
    assert_eq!(
        once, twice,
        "the emission needs a second round to settle: {once:?} -> {twice:?}"
    );
}

#[test]
fn an_own_line_block_header_measures_its_indicator_from_the_parent() {
    let node = own_line_literal(" ");
    let out = assert_reparses(&node);
    assert_eq!(own_line_value_text(&out), " ", "{out:?}");
}

/// The same rule when the indicator came from the source rather than from the
/// writer: `|4` under a header at column 4 means content at `parent(2) + 4`.
#[test]
fn an_own_line_block_header_keeps_a_source_indicator_parent_relative() {
    let mut scalar = literal_scalar_with_indent("x", 4);
    scalar.set_comment(crate::ast::Comment {
        text: "A".into(),
        standalone: true,
    });
    let mut pairs = NodeMap::default();
    pairs.insert(CustomNode::plain_scalar("a"), scalar);
    let node = CustomNode::Sequence {
        items: vec![CustomNode::Mapping {
            pairs,
            flow_style: false,
            meta: Default::default(),
        }],
        flow_style: false,
        meta: Default::default(),
    };
    let out = assert_reparses(&node);
    assert_eq!(own_line_value_text(&out), "x", "{out:?}");
}

/// A block scalar's body has to survive the key's note.
///
/// A simple key's inline note has no slot between the key and its `:`, so the
/// writer rides it on "the pair line, at the end" — and when the value is a
/// block scalar that end is its **last body line**, where `#` is not a comment.
/// The note therefore became content: `- a: |-` + `    a  # a` re-read the value
/// as `"a  # a"`, inventing bytes the tree never held. Found by the property
/// tier's residue attribution, and the shape the tier had been filtering. The
/// note now rides the header line, where a reader hands it to the value and the
/// body keeps its bytes.
fn key_note_over_block_scalar(compact: bool) -> CustomNode {
    let mut key = CustomNode::plain_scalar("a");
    key.set_comment(crate::ast::Comment {
        text: "n".into(),
        standalone: false,
    });
    let mut pairs = NodeMap::default();
    pairs.insert(key, literal_scalar("abc"));
    let mapping = CustomNode::Mapping {
        pairs,
        flow_style: false,
        meta: Default::default(),
    };
    if compact {
        CustomNode::Sequence {
            items: vec![mapping],
            flow_style: false,
            meta: Default::default(),
        }
    } else {
        mapping
    }
}

fn block_value_of(out: &str) -> String {
    let reparsed = crate::parser::parse_with_options(
        out,
        true,
        crate::parser::yaml::Schema::Core,
        1000,
        crate::parser::DuplicateKeys::AsIs,
    )
    .expect("re-parse");
    let root = match &reparsed {
        CustomNode::Sequence { items, .. } => &items[0],
        other => other,
    };
    let CustomNode::Mapping { pairs, .. } = root else {
        panic!("expected a block mapping: {reparsed:?}");
    };
    let Some(CustomNode::Scalar { value, .. }) = pairs.get(&CustomNode::plain_scalar("a")) else {
        panic!("missing `a` in {out:?}");
    };
    value.as_ref().to_string()
}

#[test]
fn a_key_note_rides_the_block_header_not_the_body() {
    for compact in [false, true] {
        let node = key_note_over_block_scalar(compact);
        let out = assert_reparses(&node);
        assert_eq!(block_value_of(&out), "abc", "{out:?}");
        assert!(out.contains("# n"), "the note vanished: {out:?}");
    }
}

#[test]
fn nested_literal_block_scalar_body_follows_parent_indent() {
    let mut inner = NodeMap::default();
    inner.insert(CustomNode::plain_scalar("b"), literal_scalar("x\ny"));
    let mut outer = NodeMap::default();
    outer.insert(
        CustomNode::plain_scalar("a"),
        CustomNode::Mapping {
            pairs: inner,
            flow_style: false,
            meta: Default::default(),
        },
    );
    let node = CustomNode::Mapping {
        pairs: outer,
        flow_style: false,
        meta: Default::default(),
    };
    let out = assert_reparses(&node);
    assert_yaml_eq!("a:\n  b: |-\n    x\n    y\n", &out);
}

#[test]
fn seq_item_literal_block_scalar_body_hangs_off_dash() {
    let seq = CustomNode::Sequence {
        items: vec![literal_scalar("x\ny")],
        flow_style: false,
        meta: Default::default(),
    };
    let out = assert_reparses(&seq);
    assert_yaml_eq!("- |-\n  x\n  y\n", &out);
}

#[test]
fn compact_dash_literal_block_scalar_body_indents_past_key() {
    let mut pairs = NodeMap::default();
    pairs.insert(CustomNode::plain_scalar("b"), literal_scalar("x\ny"));
    let seq = CustomNode::Sequence {
        items: vec![CustomNode::Mapping {
            pairs,
            flow_style: false,
            meta: Default::default(),
        }],
        flow_style: false,
        meta: Default::default(),
    };
    let out = assert_reparses(&seq);
    assert_yaml_eq!("- b: |-\n    x\n    y\n", &out);
}

#[test]
fn literal_block_scalar_in_flow_demotes_to_double_quoted() {
    let seq = CustomNode::Sequence {
        items: vec![literal_scalar("x")],
        flow_style: true,
        meta: Default::default(),
    };
    let out = assert_reparses(&seq);
    assert_eq!(&out, "[\"x\"]\n");
}

#[test]
fn plain_scalar_with_edge_spaces_is_quoted() {
    let mut pairs = NodeMap::default();
    pairs.insert(
        CustomNode::plain_scalar("k"),
        CustomNode::plain_scalar(" %"),
    );
    let node = CustomNode::Mapping {
        pairs,
        flow_style: false,
        meta: Default::default(),
    };
    let out = assert_reparses(&node);
    assert_eq!(&out, "k: \" %\"\n");
}

#[test]
fn plain_scalar_with_comma_in_flow_is_quoted() {
    let seq = CustomNode::Sequence {
        items: vec![CustomNode::plain_scalar("a,b")],
        flow_style: true,
        meta: Default::default(),
    };
    let out = assert_reparses(&seq);
    assert_eq!(&out, "[\"a,b\"]\n");
}

#[test]
fn tagged_empty_block_container_puts_header_on_braces_line() {
    let seq = CustomNode::Sequence {
        items: vec![],
        flow_style: false,
        meta: NodeMeta::with_tag(Tag {
            handle: "!".into(),
            suffix: "a".into(),
        }),
    };
    let out = assert_reparses(&seq);
    assert_eq!(&out, "!a []\n");
}

#[test]
fn seq_item_value_with_standalone_comment_is_not_compacted() {
    let mut pairs = NodeMap::default();
    pairs.insert(
        CustomNode::plain_scalar("0"),
        CustomNode::Null {
            meta: NodeMeta::with_comment(crate::ast::Comment {
                text: "note".into(),
                standalone: true,
            }),
        },
    );
    let seq = CustomNode::Sequence {
        items: vec![CustomNode::Mapping {
            pairs,
            flow_style: false,
            meta: Default::default(),
        }],
        flow_style: false,
        meta: Default::default(),
    };
    assert_reparses(&seq);
}

#[test]
fn test_serialize_max_depth_exceeded() {
    let inner = CustomNode::plain_scalar("leaf");
    let mut current = inner;
    for _ in 0..200 {
        let mut m = NodeMap::default();
        m.insert(CustomNode::plain_scalar("a"), current);
        current = CustomNode::plain_mapping(m);
    }
    let options = SerializeOptions {
        indent_size: 2,
        explicit_start: false,
        explicit_end: false,
        sort_keys: false,
        max_depth: 50,
        ..Default::default()
    };
    let result = to_yaml_with_options(&current, &options);
    assert!(result.is_err());
    assert!(matches!(
        result,
        Err(SerializeError::MaxDepthExceeded(DepthError(50)))
    ));
}

#[test]
fn test_serialize_indent_mapping() {
    let mut inner = NodeMap::default();
    inner.insert(CustomNode::plain_scalar("b"), CustomNode::plain_scalar("1"));
    let inner_map = CustomNode::Mapping {
        pairs: inner,
        flow_style: false,
        meta: Default::default(),
    };
    let mut pairs = NodeMap::default();
    pairs.insert(CustomNode::plain_scalar("a"), inner_map);
    let node = CustomNode::Mapping {
        pairs,
        flow_style: false,
        meta: Default::default(),
    };
    let options = SerializeOptions {
        indent_mapping: 4,
        ..Default::default()
    };
    assert_eq!(
        to_yaml_with_options(&node, &options).unwrap(),
        "a:\n    b: 1\n"
    );
}

#[test]
fn test_serialize_indent_sequence() {
    let inner_seq = CustomNode::Sequence {
        items: vec![CustomNode::plain_scalar("1"), CustomNode::plain_scalar("2")],
        flow_style: false,
        meta: Default::default(),
    };
    let node = CustomNode::Sequence {
        items: vec![inner_seq],
        flow_style: false,
        meta: Default::default(),
    };
    let options = SerializeOptions {
        indent_sequence: 4,
        ..Default::default()
    };
    assert_eq!(
        to_yaml_with_options(&node, &options).unwrap(),
        "- \n    - 1\n    - 2\n"
    );
}

#[test]
fn test_serialize_indent_offset() {
    let mut pairs = NodeMap::default();
    pairs.insert(CustomNode::plain_scalar("a"), CustomNode::plain_scalar("1"));
    let node = CustomNode::Mapping {
        pairs,
        flow_style: false,
        meta: Default::default(),
    };
    let options = SerializeOptions {
        indent_offset: 2,
        ..Default::default()
    };
    assert_yaml_eq!(to_yaml_with_options(&node, &options).unwrap(), "  a: 1\n");
}

#[test]
fn test_standalone_comment_before_simple_key() {
    let yaml = "a: 1\n# c1\nb: 2\n";
    let ast = crate::parser::parse_with_options(
        yaml,
        true,
        crate::parser::yaml::YamlSchema::Core,
        1000,
        crate::parser::DuplicateKeys::AsIs,
    )
    .unwrap();
    assert_yaml_eq!(crate::serializer::to_yaml(&ast), "a: 1\n# c1\nb: 2\n");
}

#[test]
fn test_standalone_comment_before_nested_key() {
    let yaml = "top:\n  x: 1\n  # c2\n  y: 2\n";
    let ast = crate::parser::parse_with_options(
        yaml,
        true,
        crate::parser::yaml::YamlSchema::Core,
        1000,
        crate::parser::DuplicateKeys::AsIs,
    )
    .unwrap();
    assert_yaml_eq!(
        crate::serializer::to_yaml(&ast),
        "top:\n  x: 1\n  # c2\n  y: 2\n"
    );
}

/// A note written *under* a container's own anchor/tag header line re-reads as
/// that container's leading comment, so one emission step never reached a fixed
/// point: the writer put the tag line first, and the next round moved the note
/// above it (libFuzzer `yaml_roundtrip` crash-77a8039b, 28 bytes). Such a note is
/// now lifted above the header — the one line the reader hands it back from.
#[test]
fn a_note_under_a_tag_header_is_lifted_above_it() {
    let yaml = "!5b4?\n ? \n#yrrrrrrrrrrrr%3c ";
    let ast = crate::parser::parse_with_options(
        yaml,
        true,
        crate::parser::yaml::YamlSchema::Core,
        1000,
        crate::parser::DuplicateKeys::AsIs,
    )
    .unwrap();
    let one = crate::serializer::to_yaml(&ast);
    assert!(
        one.starts_with("# yrrrrrrrrrrrr%3c\n!5b4? \n"),
        "the note must be lifted above the tag line: {one:?}"
    );
    let again = crate::parser::parse_with_options(
        &one,
        true,
        crate::parser::yaml::YamlSchema::Core,
        1000,
        crate::parser::DuplicateKeys::AsIs,
    )
    .unwrap();
    assert_eq!(
        crate::serializer::to_yaml(&again),
        one,
        "one emission step must reach the fixed point: {one:?}"
    );
}

/// Both note stacks go above a block container's tag header, and the first
/// emission is already the fixed point. This shape used to be pinned as the
/// deliberate *cost* of a guard, because a node owned one leading slot and a
/// second stack there would have overwritten the first; the slot is a `Vec`
/// now, so refusing the lift only made the emission take an extra round to
/// arrive at the same spelling (measured before the change: round 0 kept
/// `# b` under the header, round 1 hoisted it, round 2 was the fixed point).
/// Re-derived rather than quietly kept, and pinned in both directions: the
/// order the reader agrees on, and that no note is lost or duplicated.
#[test]
fn notes_stack_above_a_tagged_containers_own_note() {
    let yaml = "# a\n!5b4?\n?\n# b\nk: v\n";
    let ast = crate::parser::parse_with_options(
        yaml,
        true,
        crate::parser::yaml::YamlSchema::Core,
        1000,
        crate::parser::DuplicateKeys::AsIs,
    )
    .unwrap();
    let one = crate::serializer::to_yaml(&ast);
    assert_eq!(
        one.lines().filter(|line| line.starts_with("# ")).count(),
        2,
        "both stacks survive above the header: {one:?}"
    );
    assert_eq!(one, "# a\n# b\n!5b4? \n~: ~\nk: v\n", "and in source order");
    let again = crate::parser::parse_with_options(
        &one,
        true,
        crate::parser::yaml::YamlSchema::Core,
        1000,
        crate::parser::DuplicateKeys::AsIs,
    )
    .unwrap();
    assert_eq!(
        crate::serializer::to_yaml(&again),
        one,
        "one emission step must reach the fixed point: {one:?}"
    );
}

/// A note in the first key's inline slot, under a header inside a header, lifts in one round.
///
/// `"k": !s:  # n` leaves the note in the *key's* inline slot - a tag-only value occupies no
/// line-end slot of its own. Under one header the reader hands that lifted note to the mapping
/// and returns it there, which is already a fixed point; under a second header (`&a0` over
/// `&a3`) it belongs one level further out, so the lift has to go all the way in the emission
/// that saw it. The guard on the lift asked only the leading stacks, skipped the lift the walk
/// makes, and the note then climbed one header per round: libFuzzer `edit_yaml`
/// crash-db718a7e.
#[test]
fn a_first_key_inline_note_climbs_a_chain_of_headers_in_one_round() {
    let yaml = "- &a0\n  - &a3\n    \"k\": !s:  # n\n";
    let ast = crate::parser::parse_with_options(
        yaml,
        true,
        crate::parser::yaml::YamlSchema::Core,
        1000,
        crate::parser::DuplicateKeys::AsIs,
    )
    .unwrap();
    let one = crate::serializer::to_yaml(&ast);
    assert_eq!(one, "- \n  # n\n  &a0 \n  - \n    &a3 \n    \"k\": !s:\n");
    let again = crate::parser::parse_with_options(
        &one,
        true,
        crate::parser::yaml::YamlSchema::Core,
        1000,
        crate::parser::DuplicateKeys::AsIs,
    )
    .unwrap();
    assert_eq!(
        crate::serializer::to_yaml(&again),
        one,
        "one emission step must reach the fixed point: {one:?}"
    );
}

/// An empty container offers one inline slot, so a stack of notes above it used
/// to keep only one: the comment-only document `# d1` + `# d2` came back as
/// `{}  # d1` with the rest gone. The earlier notes are now written above the
/// token — which is also where a reader reports them from — so a single emission
/// is already stable.
#[test]
fn notes_above_an_empty_container_all_survive() {
    let mut node = CustomNode::Mapping {
        pairs: NodeMap::default(),
        flow_style: false,
        meta: NodeMeta::default(),
    };
    for text in ["d1", "d2", "d3"] {
        node.push_leading_comment(crate::ast::Comment {
            text: text.into(),
            standalone: true,
        });
    }
    let one = to_yaml(&node);
    assert_eq!(one, "# d1\n# d2\n{}  # d3\n", "{one:?}");
    let again = to_yaml(
        &crate::parser::parse(&one, crate::parser::yaml::YamlSchema::Core)
            .expect("emitted document re-parses"),
    );
    assert_eq!(again, one, "{one:?} must be a fixed point: {again:?}");
}

#[test]
fn test_wrap_plain_scalar_does_not_split_multibyte() {
    // A value longer than the wrap width with a 4-byte char straddling the
    // continuation slice (byte 78). `wrap_plain_scalar` must floor the
    // slice to a char boundary instead of panicking, and must never split
    // inside the multi-byte character.
    let value = format!("x {}y", "y".repeat(75)) + &char::from_u32(0x10a09b).unwrap().to_string();
    let mut out = String::new();
    wrap_plain_scalar(&mut out, &value, 80, 2);
    assert!(out.contains('\u{10a09b}'), "multibyte char lost: {out:?}");
    assert!(out.contains("yyy"), "wrapped output incomplete: {out:?}");
}

/// Issue #336, ruled: the write path does not look for keys its reader resolves alike.
///
/// Folding such a pair — or refusing it — needs a pass over every key of every mapping, and
/// that was measured rather than estimated: +31…33% on the five `serialize_*` scenarios on the
/// branch that tried it (`docs/dev/perf.md`), structural rather than incidental, so no
/// implementation of it fits the committed 0.5% floor. The boundary that already touches each
/// key once is the edit layer, and it does resolve by identity: see
/// `tests/test_edit.py::TestKeyIdentityAcrossSpellings` and the construction case pinned with
/// this ruling. What stays unsupervised is a caller who builds a `NodeMap` by hand.
///
/// So this test pins the shape of that unsupervised path instead of a fix: the writer writes
/// both lines and the reader is the one that refuses them, or answers with one entry. Anyone who
/// later folds at emission, or reports it, must edit this test and say what moved the price.
#[test]
fn the_write_path_keeps_both_lines_of_a_pair_its_reader_resolves_as_one() {
    use crate::parser::yaml::Schema;
    use crate::parser::{ParseError, parse_with_options};

    let nul = |tag: Option<&str>, comment: Option<&str>| {
        let mut meta = NodeMeta::default();
        if let Some(t) = tag {
            meta.set_tag(Tag::primary(t));
        }
        if let Some(c) = comment {
            meta.set_comment(Comment {
                text: c.into(),
                standalone: false,
            });
        }
        CustomNode::Null { meta }
    };
    let plain = |value: &str| CustomNode::Scalar {
        value: value.into(),
        style: ScalarStyle::Plain,
        chomping: Chomping::Clip,
        block_indent: None,
        meta: NodeMeta::default(),
    };
    let two = |a: CustomNode, b: CustomNode| {
        let mut pairs = NodeMap::default();
        // Distinct values, so a dropped entry shows up as a lost line rather than an overwrite.
        pairs.insert(a, plain("one"));
        pairs.insert(b, plain("two"));
        CustomNode::plain_mapping(pairs)
    };

    // Row 1 of the issue's table: the pair the property tier minimised to.
    let text = to_yaml(&two(nul(Some("E"), Some("0")), nul(Some("E"), None)));
    assert_eq!(
        text.lines().count(),
        2,
        "the writer folded a line it was ruled not to fold: {text:?}"
    );
    let err = parse_with_options(
        &text,
        true,
        Schema::Core,
        1000,
        crate::parser::DuplicateKeys::AsIs,
    )
    .expect_err("two `!E null` keys are the shape the reader refuses");
    assert!(
        matches!(err, ParseError::DuplicateKey(_)),
        "expected a duplicate-key refusal, got {err}"
    );

    // Row 2: a null node beside a plain `null` reads as one key without saying so, and the
    // document that comes back is one entry shorter than the tree that produced it.
    let text = to_yaml(&two(nul(None, None), plain("null")));
    assert_eq!(
        text.lines().count(),
        2,
        "the writer dropped a line: {text:?}"
    );
    let CustomNode::Mapping { pairs: read, .. } = parse_with_options(
        &text,
        true,
        Schema::Core,
        1000,
        crate::parser::DuplicateKeys::AsIs,
    )
    .expect("re-parses") else {
        panic!("{text:?} did not re-read as a mapping");
    };
    assert_eq!(read.len(), 1, "the silent shortening, as ruled: {text:?}");
}
