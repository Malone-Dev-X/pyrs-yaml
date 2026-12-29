use super::*;

#[test]
fn test_unescape_newlines() {
    assert_eq!(unescape_double_quoted(r#"hello\nworld"#), "hello\nworld");
}

#[test]
fn test_unescape_tabs() {
    assert_eq!(unescape_double_quoted(r"hello\tworld"), "hello\tworld");
}

#[test]
fn test_unescape_unicode() {
    assert_eq!(unescape_double_quoted(r"\u0041"), "A");
}

#[test]
fn test_unescape_hex() {
    assert_eq!(unescape_double_quoted(r"\x41"), "A");
}

#[test]
fn test_unescape_backslash() {
    assert_eq!(unescape_double_quoted(r"hello\\world"), r"hello\world");
}

#[test]
fn test_unescape_double_quote() {
    assert_eq!(unescape_double_quoted(r#"hello\"world"#), r#"hello"world"#);
}

#[test]
fn test_unescape_line_continuation() {
    assert_eq!(unescape_double_quoted("hello\\\n  world"), "helloworld");
    // An NBSP after the folded break is content, not separation.
    assert_eq!(
        unescape_double_quoted("hello\\\n\u{a0}world"),
        "hello\u{a0}world"
    );
}

/// A block scalar whose body has no line of text is spanned on the header's own sigil, and the
/// backup that locates the header walked past the `: ` into the key — so the sigil was never in
/// the scanned range and every spelling read as Clip. The indicators are what this function
/// exists to recover, and `effective_chomping`'s comment already claims the AST keeps whatever
/// the source wrote; before this test that claim was false for exactly these inputs.
#[test]
fn a_header_with_no_content_line_still_reports_its_indicators() {
    for (src, want) in [
        ("a: |-\n\n", Chomping::Strip),
        ("a: >-\n\n", Chomping::Strip),
        ("a: |+\n\n", Chomping::Keep),
        ("a: >+\n\n", Chomping::Keep),
        ("a: |2\n\n", Chomping::Clip),
        ("-\n  a: |-\n\n", Chomping::Strip),
    ] {
        let sigil = src.find(['|', '>']).expect("the source has a sigil");
        assert_eq!(detect_block_header(src, sigil).chomping, want, "{src:?}");
    }
    // The indentation indicator rides on the same scan.
    assert_eq!(detect_block_header("a: |2\n\n", 3).indent, Some(2));
    assert_eq!(detect_block_header("a: |-2\n\n", 3).indent, Some(2));
}

/// A content line that merely begins with a sigil is not the header: its span starts a physical
/// line of its own, so the scan must keep walking back to the real header rather than read the
/// content's first byte as a sigil.
#[test]
fn a_content_line_beginning_with_a_sigil_is_not_the_header() {
    let src = "a: |+\n |\n";
    let content = src.rfind('|').expect("a second sigil, in the content");
    assert_eq!(detect_block_header(src, content).chomping, Chomping::Keep);
    let src = "a: |-\n  >x\n";
    let content = src.rfind('>').expect("a sigil-shaped content byte");
    assert_eq!(detect_block_header(src, content).chomping, Chomping::Strip);
}

/// The reader-level claim the two tests above support: the node the parse builds carries it.
#[test]
fn an_empty_block_scalar_node_keeps_the_chomping_it_was_written_with() {
    use crate::ast::CustomNode;
    use crate::parser::parse;
    use crate::parser::yaml::Schema;
    for (src, want) in [
        ("a: |-\n\n", Chomping::Strip),
        ("a: >+\n\n", Chomping::Keep),
    ] {
        let node = parse(src, Schema::Core).expect("valid");
        let pairs = match &node {
            CustomNode::Mapping { pairs, .. } => pairs,
            other => panic!("expected a mapping, got {other:?}"),
        };
        let (_, value) = pairs.iter().next().expect("one pair");
        match value {
            CustomNode::Scalar { chomping, .. } => assert_eq!(chomping, &want, "{src:?}"),
            other => panic!("expected a scalar value, got {other:?}"),
        }
    }
}

/// An empty block scalar inside an explicit (complex) key is reported by the reader with a
/// span whose start lands on the `:` that closes the key body, not on the `|`/`>` header —
/// measured 10..13 for the emitted `?\n  0?,': |+\n:\n  ~\n`. Both content-start fallbacks
/// above only fire when the byte at `content_start` is itself a sigil, so this shape read back
/// as Clip, and the next emission spelled `|`: one byte lost per round. GitHub issue #812,
/// libFuzzer `yaml_roundtrip` crash-5f393a17eae637d8101e6b2076b66538d81d850c.
#[test]
fn an_empty_block_scalar_behind_an_explicit_key_keeps_its_indicator_across_rounds() {
    use crate::ast::CustomNode;
    use crate::parser::parse;
    use crate::parser::yaml::Schema;
    use crate::serializer::to_yaml;

    // The 10-byte minimised input, and the writer's own first emission. Both must settle.
    for src in ["? 0?,': |+", "?\n  0?,': |+\n:\n  ~\n"] {
        let node = parse(src, Schema::Core).unwrap_or_else(|e| panic!("{src:?}: {e}"));
        let one = to_yaml(&node);
        let again = parse(&one, Schema::Core)
            .unwrap_or_else(|e| panic!("emitted document refused: {e}\n---\n{one:?}"));
        assert_eq!(
            to_yaml(&again),
            one,
            "second round must not drop the chomping: {one:?}"
        );
    }

    // Reader level: the header lives on the line above span start, and is recovered.
    let src = "?\n  0?,': |+\n:\n  ~\n";
    let node = parse(src, Schema::Core).expect("valid");
    let CustomNode::Mapping { pairs, .. } = &node else {
        panic!("expected a mapping, got {node:?}");
    };
    let (key, _) = pairs.iter().next().expect("one pair");
    let CustomNode::Mapping { pairs: inner, .. } = key else {
        panic!("expected a mapping key, got {key:?}");
    };
    let (_, value) = inner.iter().next().expect("one inner pair");
    match value {
        CustomNode::Scalar { chomping, .. } => {
            assert_eq!(chomping, &Chomping::Keep, "lost the `+` on re-read")
        }
        other => panic!("expected a scalar value, got {other:?}"),
    }
}

/// Issue #814: a key that itself contains a `|` before the real `|+` header. The fallback
/// used to take the first sigil on the line, hand `,': |+` to the tail grammar, get `None`
/// and fall back to Clip — so `|+` was lost on every round, all eight writer shapes.
#[test]
fn an_explicit_key_with_an_embedded_sigil_keeps_the_empty_body_header() {
    use crate::parser::parse;
    use crate::parser::yaml::Schema;
    use crate::serializer::to_yaml;

    // The three issue-#814 shapes, reduced to the inline explicit key that distinguishes
    // them: each key carries a `|` before the real `|+` header. The writer turns these into
    // a multi-line explicit key, where the reader's fallback must still find the trailing
    // `|+` rather than the `|` embedded in the key.
    for src in [
        "? 0|,': |+",             // embedded `|` directly after `0`
        "? 0|,,': |+",            // embedded `|` with more commas
        "? 0?,,,,,,, 0|,,,': |+", // embedded `|` later in a longer key
    ] {
        let node = parse(src, Schema::Core).unwrap_or_else(|e| panic!("{src:?}: {e}"));
        let one = to_yaml(&node);
        let again = parse(&one, Schema::Core)
            .unwrap_or_else(|e| panic!("emitted document refused: {e}\n---\n{one:?}"));
        assert_eq!(
            to_yaml(&again),
            one,
            "second round must not drop the chomping: {one:?}"
        );
    }
}

#[test]
fn detect_block_header_literal_clip() {
    let s = "key: |\n  content";
    assert_eq!(
        detect_block_header(s, s.find("content").unwrap()).chomping,
        Chomping::Clip
    );
}

#[test]
fn detect_block_header_strip() {
    let s = "key: |-\n  content";
    assert_eq!(
        detect_block_header(s, s.find("content").unwrap()).chomping,
        Chomping::Strip
    );
}

#[test]
fn detect_block_header_keep() {
    let s = "key: |+\n  content";
    assert_eq!(
        detect_block_header(s, s.find("content").unwrap()).chomping,
        Chomping::Keep
    );
}

#[test]
fn detect_block_header_folded_strip() {
    let s = "key: >-\n  content";
    assert_eq!(
        detect_block_header(s, s.find("content").unwrap()).chomping,
        Chomping::Strip
    );
}

#[test]
fn detect_block_header_explicit_indent() {
    let s = "yaml: |2\n  x\n";
    assert_eq!(detect_block_header(s, s.find('x').unwrap()).indent, Some(2));
}

#[test]
fn detect_block_header_indent_and_chomping() {
    let s = "k: |3-\n  v\n";
    let h = detect_block_header(s, s.find('v').unwrap());
    assert_eq!(h.indent, Some(3));
    assert_eq!(h.chomping, Chomping::Strip);
}

#[test]
fn detect_block_header_skips_embedded_sigil_in_key() {
    // crash-cad17b2b shape: plain key `k:yam  |1`, real header `|2`. The
    // embedded `|1` fails the tail grammar (a `:` follows), the header wins.
    let s = "k:yam  |1: |2\r  x|&y";
    let h = detect_block_header(s, s.find('x').unwrap());
    assert_eq!(h.indent, Some(2));
    assert_eq!(h.chomping, Chomping::Clip);
}

#[test]
fn detect_block_header_ignores_content_line_sigil() {
    // crash-bdf3f15f shape: header `|2` above a content line holding `|`.
    // Byte anchoring never scans the content line, so the `|` in `x|y` is
    // not mistaken for the header.
    let s = "k: |2\n  x|y\n";
    assert_eq!(detect_block_header(s, s.find('x').unwrap()).indent, Some(2));
}

#[test]
fn detect_block_header_trailing_comment_not_confused() {
    // The `|2` sits in a comment; the real header is the first `|` (Clip,
    // no indent). Scanning stops at the first sigil with a valid tail.
    let s = "key: | # a |2\n  content";
    let h = detect_block_header(s, s.find("content").unwrap());
    assert_eq!(h.indent, None);
    assert_eq!(h.chomping, Chomping::Clip);
}

#[test]
fn detect_block_header_quoted_key_pipe() {
    // crash-cad17b2b test shape: `|1` inside a double-quoted key, the real
    // header is the trailing `|` (Clip, no indent).
    let s = "\"k:yam  |1\": |\n  x";
    let h = detect_block_header(s, s.find('x').unwrap());
    assert_eq!(h.indent, None);
    assert_eq!(h.chomping, Chomping::Clip);
}

#[test]
fn detect_block_header_sigil_inside_key_text_is_not_the_header() {
    // crash-6d0caaa2 test shape: the `>` inside the quoted key has a
    // validating tail (`+#` reads as Keep plus a comment), so before the
    // position guard it shadowed the real `|` and the emission gained a `+`.
    let s = "?\n  \"h>+#\": |\n:\n  ~\n";
    // granit spans this empty body on the `:` of the next line (offset 14).
    let h = detect_block_header(s, 14);
    assert_eq!(h, BlockHeader::default());

    // crash-3411a423 test shape: the same shadowing through an anchor's
    // name, where the real header is the `>+` after the CR.
    let s = "&>#\r>+\r8";
    let h = detect_block_header(s, s.find('8').unwrap());
    assert_eq!(h.chomping, Chomping::Keep);
}

/// GitHub issue #800: the `>` inside `"0 >+#"` follows a blank and has a validating tail
/// (`+#` reads as Keep plus a comment), so the position guard alone took it for the header and
/// the real `|` below was never reached. A quote is a token boundary now, so the quoted key's
/// text is skipped. The single-quoted spelling is the same defect one quote style over.
#[test]
fn detect_block_header_skips_a_sigil_inside_a_quoted_key() {
    for (src, content) in [
        ("?\n  \"0 >+#\": |\n:\n  ~\n", 15usize),
        ("?\n  '0 >+#': |\n:\n  ~\n", 15usize),
    ] {
        assert_eq!(
            detect_block_header(src, content),
            BlockHeader::default(),
            "{src:?}"
        );
    }
}

/// A quote opens a quoted region only where a node can begin. An apostrophe inside a plain
/// scalar key is that key's own text, so `|+` after `don't:` is still the real header.
#[test]
fn detect_block_header_keeps_an_apostrophe_inside_a_plain_key() {
    let src = "don't: |+\n  x\n";
    assert_eq!(
        detect_block_header(src, src.find('x').unwrap()).chomping,
        Chomping::Keep
    );
}

/// Issue #852 / libFuzzer `yaml_roundtrip` crash-354b3046: the same plain-scalar apostrophe
/// one token over. Issue #810's run check refuses a `?` that follows a non-blank (`0? '`), but
/// a `? ` after a blank looks like an explicit-key indicator even when the line already holds
/// a plain key (`< ? '`). The unmatched `'` used to open a region that swallowed `|+`.
/// Granit spans this empty body on the *next* mapping key (`~` at offset 10), so none of the
/// content-start fallbacks fire: the main scan alone has to answer Keep.
#[test]
fn detect_block_header_keeps_an_apostrophe_after_a_question_marker() {
    let src = "< ? ': |+\n~: ~\n";
    assert_eq!(src.find('~'), Some(10));
    assert_eq!(
        detect_block_header(src, 10),
        BlockHeader {
            chomping: Chomping::Keep,
            indent: None,
        },
        "an unmatched apostrophe must not shadow the block header"
    );
}

#[test]
fn detect_block_header_blank_lines_before_content() {
    let s = "key: |-\n\n\n  content";
    assert_eq!(
        detect_block_header(s, s.find("content").unwrap()).chomping,
        Chomping::Strip
    );
}

#[test]
fn detect_block_header_no_sigil_returns_default() {
    let s = "key: value";
    let h = detect_block_header(s, s.find("value").unwrap());
    assert_eq!(h, BlockHeader::default());
}

#[test]
fn detect_block_header_comment_sigil_above_empty_body() {
    // crash-4886e2a5 / crash-ea1fdf7a: a standalone comment whose text begins
    // with a block sigil (`# >`, `# |`) sits above an empty block scalar. The
    // empty body's span starts on the real header sigil; the backup lands on
    // the comment line, whose `>`/`|` has an empty tail and would validate as
    // Clip — shadowing the real `+`. The comment opens with `#`, so the scan
    // stops and the content-start fallback reads the author's Keep.
    let s = "# >\n>+\n";
    let h = detect_block_header(s, s.rfind('>').unwrap());
    assert_eq!(h.chomping, Chomping::Keep);
    let s = "# |\n|+\n";
    let h = detect_block_header(s, s.rfind('|').unwrap());
    assert_eq!(h.chomping, Chomping::Keep);
    // A bare sigil with no `+` stays Clip — the fix recovers the indicator,
    // it does not invent one.
    let s = "# >\n>\n";
    let h = detect_block_header(s, s.rfind('>').unwrap());
    assert_eq!(h.chomping, Chomping::Clip);
}
