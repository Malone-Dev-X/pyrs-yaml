use super::*;
use granit_parser::{Scanner, StrInput, TokenType};

/// The veto exactly as [`replicable_events`] reaches it: the two cheap byte/line filters,
/// the scanner confirmation on a filter hit, then the collector's own answer.
///
/// Pinned here rather than only in `tests/test_reader_parity.py`, which mirrors these rules
/// to floor its corpus: a mirror is only trustworthy next to the decision it mirrors. The
/// decision lives in this crate, so its test does too — and this crate's test tier builds
/// no Python runtime, so the surface the fast path answers on is asserted without one.
fn would_bail(src: &str) -> bool {
    replicable_events(src).is_none()
}

/// The scanner is the new precision layer; pin its token span before pinning the decisions
/// built on it, so a granit upgrade that stops including `&` in an Anchor span is caught here
/// instead of silently degrading the early veto into the collector's late one.
#[test]
fn anchor_token_span_covers_the_source_ampersand() {
    let src = "a: &x 1\n";
    let anchors: Vec<_> = Scanner::new(StrInput::new(src))
        .filter_map(Result::ok)
        .filter(|token| matches!(token.token_type(), TokenType::Anchor(_)))
        .collect();
    assert_eq!(anchors.len(), 1);
    assert_eq!(anchors[0].span().slice(src), Some("&x"));
}

#[test]
fn implicit_key_guard_is_independent_of_the_ampersand_filter() {
    for src in [":\ng& b b x: 1\n", "? [a, b]\n: x&y\n", "a: 1\n: 2\n"] {
        assert!(
            has_implicit_key_candidate(src),
            "{src:?} may hold an implicit key"
        );
        assert!(would_bail(src), "{src:?} must stay on the AST path");
    }
    for src in ["a: 1\n", "---\na: 1\n...\n", "a: x&y\n"] {
        assert!(
            !has_implicit_key_candidate(src),
            "{src:?} has no implicit key candidate"
        );
    }
    // Accepted false positive: indented block-scalar text starting with `:` or `?`.
    assert!(has_implicit_key_candidate("note: |\n  : not a key\n"));
}

#[test]
fn cheap_ampersand_shape_check_skips_innocuous_bytes() {
    for src in ["a: &x 1\n", "a: &x 1\nb: *x\n", "- &x [1]\n", "v: &\n"] {
        assert!(
            ampersand_could_be_anchor(src),
            "{src:?} has an anchor-shaped ampersand"
        );
    }
    for src in [
        "a: \"x & y\"\n",
        "a: 'x & y'\n",
        "a: x&y\n",
        "# see & note\na: 1\n",
        "note: |\n  header & tail\n",
        "\"a&b\": 1\n",
        "text: \"first\n  second & third\"\n",
        "url: \"https://example.com/cb?a=1&b=2\"\n",
    ] {
        assert!(
            !ampersand_could_be_anchor(src),
            "{src:?} has no anchor-shaped ampersand"
        );
    }
}

#[test]
fn the_scanner_confirms_only_real_anchors() {
    assert!(anchor_bytes_are_real("a: &x 1\n"));
    assert!(anchor_bytes_are_real("a: &x 1\nb: *x\n"));
    for src in [
        "a: \"x & y\"\n",
        "a: x&y\n",
        "# see & note\na: 1\n",
        "\"a&b\": 1\n",
    ] {
        assert!(!anchor_bytes_are_real(src), "{src:?} has no anchor token");
    }
}

#[test]
fn only_a_second_document_is_a_real_separator() {
    assert!(!document_separator_is_real("a: 1\n...\n"));
    assert!(!document_separator_is_real("---\na: 1\n...\n"));
    assert!(!document_separator_is_real("a: 1\n...\n# tail\n"));
    // A directive on line 1 followed by an explicit `---` on line 2 is still one document.
    assert!(!document_separator_is_real("%YAML 1.2\n---\na: 1\n"));
    assert!(!document_separator_is_real(
        "note: |\n  header\n  ---\n  footer\n"
    ));
    for src in [
        "a: 1\n---\nb: 2\n",
        "a: 1\n...\n---\nb: 2\n",
        "a: 1\n--- \nb: 2\n",
    ] {
        assert!(
            document_separator_is_real(src),
            "{src:?} has a second document"
        );
    }
}

#[test]
fn value_only_documents_stay_on_the_direct_surface() {
    for (src, reason) in [
        ("a: 1\n", "plain mapping"),
        ("a:\n  b: [1, 2]\n  c: {d: e}\n", "nested collections"),
        ("list:\n  - one\n  - two\n", "block sequence"),
        ("block: |\n  line\n  more\n", "block scalar"),
        ("quoted: \"an exclamation mark!\"\n", "quoted punctuation"),
        (
            "url: \"https://example.com/cb?a=1&b=2\"\n",
            "double-quoted &",
        ),
        ("url: 'https://example.com/cb?a=1&b=2'\n", "single-quoted &"),
        ("v: x&y\n", "plain scalar x&y"),
        ("# see & note\na: 1\n", "comment &"),
        ("text: \"first\n  second & third\"\n", "multi-line quoted &"),
        ("\"a&b\": 1\n", "quoted key &"),
        ("a: 1\n...\n", "single document end"),
        ("---\na: 1\n...\n", "explicit start + single document end"),
        (
            "a: 1\n...\n# tail\n",
            "single document end + trailing comment",
        ),
        // Former US2 premise, disproved by measurement: indented `---` is block-scalar
        // content, never a separator line. It was always eligible; this pins the control.
        (
            "note: |\n  header\n  ---\n  footer\n",
            "indented --- in a block scalar",
        ),
    ] {
        assert!(
            !would_bail(src),
            "{src:?} ({reason}) is replicable and must not bail"
        );
        assert!(
            replicable_events(src).is_some(),
            "{src:?} ({reason}) lost eligibility"
        );
    }
}

#[test]
fn everything_outside_the_replicable_surface_bails() {
    for (src, reason) in [
        ("a: &x 1\n", "anchor definition"),
        ("a: &x 1\nb: *x\n", "alias"),
        (
            "x: &a {p: 1}\ny: &b {q: *a}\nz: *b\n",
            "nested anchor and alias",
        ),
        ("a: !!str 1\n", "tag on a scalar"),
        ("a: !!seq [1]\n", "tag on a collection"),
        ("a: 1\n<<: {b: 2}\n", "merge key"),
        ("a: 1\n---\nb: 2\n", "second document"),
        ("a: 1\n...\n---\nb: 2\n", "second document after end marker"),
        ("a: [1\n", "parse error"),
        ("v: &\n", "incomplete anchor"),
        ("a: *missing\n", "undefined alias"),
        (
            "a: \"l1\n---\nl3\"\n",
            "separator-looking text inside a quoted scalar",
        ),
        (
            ":\ng& b b x: 1\n",
            "implicit key with an ampersand (direct/AST key order diverges)",
        ),
    ] {
        assert!(would_bail(src), "{src:?} ({reason}) must bail");
    }
}
