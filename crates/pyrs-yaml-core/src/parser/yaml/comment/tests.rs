use super::*;
use alloc::string::ToString;

/// The byte offset immediately after an `&name` token — the `byte_start` a
/// granit event would carry for an anchored collection/null whose span is
/// empty right after the name.
fn after_anchor(s: &str, anchor: &str) -> usize {
    s.find(anchor).expect("anchor token present") + anchor.len()
}

/// Position-isolated name recovery for the plain, same-line case.
/// The tail of an anchor name is a property, not a mid-token dash: the quote after
/// `&a- ` opens the key node, so the `#` inside `" #"` stays quoted text and the next
/// node's own `&b` is not swallowed as comment text (proptest anchor round trip).
#[test]
fn opens_quoted_node_after_an_anchor_name_tail() {
    let src = b"&a- \" #\": [&b null]";
    let at = src
        .iter()
        .position(|byte| *byte == b'"')
        .expect("the quote");
    assert!(opens_quoted_node(src, 0, at));
}

/// The tail of a plain scalar is that scalar's own text: the quote after `0? ` opens
/// nothing, or a region started there swallows the `|+` header behind it (issue #810,
/// bug B, `? 0? ': |+`).
#[test]
fn opens_quoted_node_refuses_a_plain_scalar_tail() {
    let src = b"  0? ': |+";
    let at = src
        .iter()
        .position(|byte| *byte == b'\'')
        .expect("the quote");
    assert!(!opens_quoted_node(src, 0, at));
}

#[test]
fn anchor_name_before_reads_maximal_run() {
    assert_eq!(
        anchor_name_before(
            "defaults: &defaults\n  key: value",
            after_anchor("defaults: &defaults\n  key: value", "&defaults")
        ),
        Some("defaults".to_string())
    );
    // Colon, dot and hash are ordinary name chars (granit grammar).
    assert_eq!(
        anchor_name_before("key: &a:b value", after_anchor("key: &a:b value", "&a:b")),
        Some("a:b".to_string())
    );
    assert_eq!(
        anchor_name_before(
            "key: &anchor.name v",
            after_anchor("key: &anchor.name v", "&anchor.name")
        ),
        Some("anchor.name".to_string())
    );
    assert_eq!(
        anchor_name_before(
            "key: &anchor#name v",
            after_anchor("key: &anchor#name v", "&anchor#name")
        ),
        Some("anchor#name".to_string())
    );
    // A `"` is a name char; the run stops at the following space.
    assert_eq!(
        anchor_name_before("key: &\"q value", after_anchor("key: &\"q value", "&\"q")),
        Some("\"q".to_string())
    );
}

/// A flow collection puts an anchor after a quoted scalar on the same line, and the `#`
/// inside that scalar is content, not a comment.
///
/// The line scan used to read it as a comment opener, so the recovery walked past `&y` and
/// handed back the *previous* anchor's name: `b` re-read as `x`, and re-emitting the document
/// wrote one anchor name twice, orphaning every alias to `&y`. Found while classifying the
/// round-trip tier's filtered mismatches (11 anchor-name changes per 4000 trees).
#[test]
fn anchor_name_before_reads_past_a_quoted_hash_in_flow() {
    for src in [
        "{a: &x \"x # y\", b: &y 2}",
        "{a: &x 'x # y', b: &y 2}",
        "[&x \" #\", &y 2]",
    ] {
        assert_eq!(
            anchor_name_before(src, after_anchor(src, "&y")),
            Some("y".to_string()),
            "{src}"
        );
    }
}

/// An apostrophe inside a plain scalar is not a quoted node.
///
/// #421 made this scan skip a `#` that sits inside quotes, and it trusted any quote after a
/// space to open such a region. So the apostrophe ending a plain key (`a ': &m6 >-4  # it's`)
/// opened a phantom string whose closing apostrophe sat *inside the comment*, the real `#`
/// was never seen, and a `&` written in the comment became the node's anchor name. The
/// round-trip tier named that shape as an anchor coming back as `*~=9VjQq=8` - an alias
/// spelling, a name no anchor can hold - and it is the writer's own emitted text, so the
/// document it produced renamed the node rather than losing a style bit.
#[test]
fn anchor_name_before_reads_a_lone_apostrophe_as_text() {
    let src = "a ': &m6 >-4  # \":})!,\"Hab*5^Z|B':^<-&*~=9VjQq=8\n     Hz<V\n";
    assert_eq!(
        anchor_name_before(src, src.find("Hz<V").expect("the block body is there")),
        Some("m6".to_string())
    );
}

/// An apostrophe that closes a question mark is not a quoted node either.
///
/// The token rule admits a boundary character, and `?` is one - the explicit-key indicator -
/// but `?` only separates when a blank follows it. A plain key like `A?'` puts the apostrophe
/// directly against the `?`, and opening a region there hides the comment that follows: the
/// same misread as the plain-apostrophe case, one character class over.
#[test]
fn anchor_name_before_reads_a_quote_after_a_question_mark_as_text() {
    let src = "A?': &x >-2  # o'k &evil\n  body\n";
    assert_eq!(
        anchor_name_before(src, src.find("body").expect("the block body is there")),
        Some("x".to_string())
    );
}

/// The name run ends at a flow indicator, not swallowing the flow opener.
#[test]
fn anchor_name_before_stops_at_flow_indicator() {
    let s = "key: &anchor{sub}";
    assert_eq!(
        anchor_name_before(s, after_anchor(s, "&anchor")),
        Some("anchor".to_string())
    );
    let s = "key: &anchor, next";
    assert_eq!(
        anchor_name_before(s, after_anchor(s, "&anchor")),
        Some("anchor".to_string())
    );
}

/// `&&&&:` names the anchor `&&&:` (colon is a name char): the interior `&`
/// characters are not at a node boundary, so the leftmost `&` of the token
/// wins and its full run is the name.
#[test]
fn anchor_name_of_run_of_ampersands() {
    let s = "a: &&&&:\n";
    // value is a null node whose empty span starts right after `&&&&:`.
    let b = s.find("&&&&:").unwrap() + "&&&&:".len();
    assert_eq!(anchor_name_before(s, b), Some("&&&:".to_string()));
}

/// A `&` embedded in a plain *key* (`sbb&e`) is literal content — granit
/// never marks that node anchored, and even if a byte_start were handed in
/// it must not harvest the interior `&` (fails the boundary test) but the
/// real `&b` that granit did anchor.
#[test]
fn anchor_name_before_ignores_embedded_ampersand_in_key() {
    let s = "sbb&e: &b v\n";
    // anchored scalar value `v`; nearest boundary `&` to its left is `&b`.
    let b = s.find(" v").unwrap();
    assert_eq!(anchor_name_before(s, b), Some("b".to_string()));
}

/// A tag URI may legally contain `&` (it is an ns-uri-char), and the writer
/// emits properties as `&anchor !tag`, so the rightmost boundary `&` left of a
/// node can sit *inside the tag* instead of being the anchor (libFuzzer
/// `yaml_roundtrip`, crash-f44eca1d minimised to 12 bytes): `&F !-&l ` read back
/// as anchor `l`, renaming the anchor every round and orphaning any `*F` alias,
/// so emission never reached a fixed point. Rejecting a `&` whose token opens
/// with `!` makes the scanner find the real `&F`.
#[test]
fn anchor_name_before_skips_ampersand_inside_tag_token() {
    let s = "&F !-&l \n";
    // granit's empty-scalar span for the anchored node starts at byte 7.
    assert_eq!(anchor_name_before(s, 7), Some("F".to_string()));

    // The reverse property order worked before and must keep working.
    let s = "!-&l &F";
    assert_eq!(anchor_name_before(s, s.len()), Some("F".to_string()));

    // A tag carrying the only `&`, with no anchor at all, must yield nothing
    // rather than harvesting the tag's innards.
    let s = "key: !a&b ";
    assert_eq!(anchor_name_before(s, s.len() - 1), None);
}

/// A bare apostrophe in a plain key (`bas'e`) is not a quote open, so a
/// later anchored node still resolves its name — the family bug #68da2420.
#[test]
fn anchor_after_plain_apostrophe_key_resolves() {
    let s = "bas'e: &b v\n";
    let b = s.find(" v").unwrap();
    assert_eq!(anchor_name_before(s, b), Some("b".to_string()));
}

/// A single-quoted key ending in a backslash (`'a\'`) does not hide a later
/// anchor's name recovery — the family bug #12f01ee0.
#[test]
fn anchor_after_single_quoted_backslash_key_resolves() {
    let s = "'a\\': &b v\n";
    let b = s.find(" v").unwrap();
    assert_eq!(anchor_name_before(s, b), Some("b".to_string()));
}

/// A bracket inside a plain key's text is not a flow opener.
///
/// #425 admitted a quote as a node opener after a flow indicator, and `[` is the one that
/// over-admits: `/[": &a v` is a plain key whose text holds a bracket, so its `"` opened a
/// region that never closed, the `#` behind it was read as region content rather than a comment
/// opener, and the `&` written in the comment came back as the node's anchor name - renaming
/// the anchor and orphaning every alias to it. The bracket now has to begin a token itself.
#[test]
fn anchor_name_before_reads_a_bracket_inside_a_plain_key_as_text() {
    let src = "!!t /[\": &Ilr |-8  # &m^fake\n   body\n";
    assert_eq!(
        anchor_name_before(src, src.find("body").expect("the block body is there")),
        Some("Ilr".to_string()),
        "the bracket inside the key opened a phantom string: {src}"
    );
}

/// A comma between flow members does open the node after it, bracket rule notwithstanding.
///
/// The same guard, tightened the other way: in `[a, " #", &x ~  # n]` the quoted member holds a
/// `#`, and the comma that precedes it sits right after a bare token (`a,`), so requiring the
/// indicator itself to begin a token read the `"` as plain-scalar content, the `#` as a real
/// comment opener, and the node's own anchor as comment text - the anchor came back `None` and
/// the re-emitted document dropped it. A member separator always opens, a bracket only when it
/// starts a token.
#[test]
fn anchor_name_before_reads_a_quoted_hash_after_a_member_comma_as_region_text() {
    let src = "0: [a, \" #\", &ANCH null  # n\n  ]\n";
    assert_eq!(
        anchor_name_before(src, src.find("null").expect("the anchored node is there")),
        Some("ANCH".to_string()),
        "the member comma was not read as a node boundary: {src}"
    );
    // And the document as a whole keeps it across a round trip through the reader.
    let again = crate::serializer::to_yaml(
        &crate::parser::parse_with_options(
            src,
            true,
            crate::parser::yaml::Schema::Core,
            1000,
            crate::parser::DuplicateKeys::AsIs,
        )
        .expect("the emitted form re-parses"),
    );
    assert!(again.contains("&ANCH"), "the anchor was dropped: {again}");
}

/// A block scalar's anchor sits on the header line while granit reports the
/// content start; the nearest boundary `&` to the left is that header anchor.
#[test]
fn anchor_name_before_reaches_block_scalar_header() {
    let s = "a: &x |\n  line1\n  line2\n";
    let b = s.find("line1").unwrap();
    assert_eq!(anchor_name_before(s, b), Some("x".to_string()));
}

/// A `&` anywhere inside comment text is never an anchor — not only one that
/// follows the `#` directly. `bg: &b` + `# !! &?` + content re-read as `&?`,
/// renaming the anchor and orphaning every alias to it (libFuzzer
/// `yaml_roundtrip` crash-68adf94c, the shape that escaped the immediate-token
/// version of this guard).
#[test]
fn anchor_name_before_ignores_ampersand_anywhere_in_comment_text() {
    let s = "bg: &b\n  # !! &?\n  ~: ~\n";
    let b = s.find("~: ~").expect("content present");
    assert_eq!(anchor_name_before(s, b), Some("b".to_string()));
    assert!(
        comment_opens_before_on_line(s.as_bytes(), s.find("&?").expect("comment amp"), 0),
        "the ampersand inside the comment body is comment text"
    );
    assert!(
        !comment_opens_before_on_line(s.as_bytes(), s.find("&b").expect("real anchor"), 0),
        "the real anchor precedes any comment on its line"
    );
    // A `#` embedded in a plain scalar opens nothing.
    let plain = "k: x#y &a v\n";
    assert!(
        !comment_opens_before_on_line(plain.as_bytes(), plain.find("&a").expect("anchor"), 0),
        "a mid-token `#` is not a comment opener"
    );
}

/// The name run must end at or before the node's own content start, so an
/// empty offset region yields no name (never a spurious one).
#[test]
fn anchor_name_before_is_none_without_anchor() {
    assert_eq!(anchor_name_before("key: value", 0), None);
    assert_eq!(anchor_name_before("key: value", 4), None);
}

/// End-to-end: an anchor whose document contains a bare-apostrophe key
/// must survive the parse -> serialize -> re-parse -> serialize loop the
/// fuzz target exercises.
#[test]
fn anchor_survives_plain_apostrophe_key_roundtrip() {
    for input in [
        "bas'e: &b\n hhhbase: &b\n ild:\n  <<: *b\n  y___: 2  # inline\n",
        "a': &x\n  b: 1\nc: &x\n  d: 2\n",
    ] {
        let node = crate::parser::parse(input, pyrs_schema::types::Schema::Core)
            .unwrap_or_else(|e| panic!("{input:?} must parse: {e}"));
        let once = crate::serializer::to_yaml(&node);
        let again = crate::parser::parse(&once, pyrs_schema::types::Schema::Core)
            .unwrap_or_else(|e| panic!("output must re-parse: {e}\n---\n{once}\n---"));
        assert_eq!(
            once,
            crate::serializer::to_yaml(&again),
            "drift for {input:?}: {once:?}"
        );
    }
}

/// End-to-end: the document that renamed its anchor by harvesting a `&?` out of
/// the comment line below it now keeps the name and settles in one step. Bytes
/// are read from the committed seed so the test cannot drift from the input that
/// actually crashed (libFuzzer `yaml_roundtrip` crash-68adf94c).
#[test]
fn anchor_keeps_its_name_across_a_comment_line_holding_an_ampersand() {
    let raw =
        include_bytes!("../../../../../../fuzz/seeds/yaml_roundtrip/former-crash-68adf94c.seed");
    let src = String::from_utf8(raw.to_vec()).expect("seed is utf-8");
    let node = crate::parser::parse(&src, pyrs_schema::types::Schema::Core)
        .unwrap_or_else(|e| panic!("{src:?} must parse: {e}"));
    let once = crate::serializer::to_yaml(&node);
    let again = crate::parser::parse(&once, pyrs_schema::types::Schema::Core)
        .unwrap_or_else(|e| panic!("output must re-parse: {e}\n---\n{once}\n---"));
    assert!(
        once.starts_with("bg: &b\n"),
        "the anchor token stays `&b`, not the comment's `&?`: {once:?}"
    );
    assert!(
        once.contains("# !! &?"),
        "the comment keeps its own ampersand as text: {once:?}"
    );
    assert_eq!(
        crate::serializer::to_yaml(&again),
        once,
        "{src:?} must settle in one step: {once:?}"
    );
}

/// End-to-end idempotence on the embedded-`&` crash input + a minimal pair
/// (the family bug #83cc68c6).
#[test]
fn ampersand_in_plain_key_roundtrip() {
    for input in [
        "base]]]]]]]]]]]]]]]]]]] 0]] ] ]]]:  a\nsbb&e: &b\n  be: &b\n   ",
        "sbb&e: &b\n  be: &b\n",
    ] {
        let node = crate::parser::parse(input, pyrs_schema::types::Schema::Core)
            .unwrap_or_else(|e| panic!("{input:?} must parse: {e}"));
        let once = crate::serializer::to_yaml(&node);
        let again = crate::parser::parse(&once, pyrs_schema::types::Schema::Core)
            .unwrap_or_else(|e| panic!("output must re-parse: {e}\n---\n{once}\n---"));
        assert_eq!(
            once,
            crate::serializer::to_yaml(&again),
            "drift for {input:?}: {once:?}"
        );
    }
}

/// End-to-end idempotence on the single-quote-backslash crash input (the
/// family bug #12f01ee0).
#[test]
fn backslash_in_single_quote_roundtrip() {
    let crash: &[u8] = &[
        0x79, 0x61, 0x20, 0x7c, 0x32, 0x30, 0x20, 0x20, 0x66, 0x69, 0x72, 0x3a, 0x5c, 0x5c, 0x5c,
        0x3a, 0x20, 0x26, 0x62, 0x0a, 0x20, 0x21, 0x78,
    ];
    let input = std::str::from_utf8(crash).unwrap();
    let node = crate::parser::parse(input, pyrs_schema::types::Schema::Core)
        .unwrap_or_else(|e| panic!("{input:?} must parse: {e}"));
    let once = crate::serializer::to_yaml(&node);
    let again = crate::parser::parse(&once, pyrs_schema::types::Schema::Core)
        .unwrap_or_else(|e| panic!("output must re-parse: {e}\n---\n{once}\n---"));
    assert_eq!(
        once,
        crate::serializer::to_yaml(&again),
        "drift for {input:?}: {once:?}"
    );
}

/// A name that would cross a line break must not be harvested — granit ends
/// an anchor token at a line break.
#[test]
fn anchor_name_never_crosses_line_break() {
    let yaml = "&\"X-\r:&\"X-\r";
    let node = crate::parser::parse(yaml, pyrs_schema::types::Schema::Core).unwrap();
    let once = crate::serializer::to_yaml(&node);
    let again = crate::parser::parse(&once, pyrs_schema::types::Schema::Core).unwrap();
    let twice = crate::serializer::to_yaml(&again);
    assert_eq!(once, twice, "not idempotent: {once:?} vs {twice:?}");
}

/// Grammar regression round-trips: colon/dot/hash names, quoted-leading
/// names and the value-indicator-colon case must all re-emit and re-parse
/// to themselves (the emit is bare `&name `, a maximal run re-scans equal).
#[test]
fn anchor_grammar_shapes_round_trip() {
    for input in [
        "key: &a:b value\n",
        "key: &anchor.name value\n",
        "key: &anchor#name value\n",
        "key: &anchor{sub}\n",
        "a: &x: 1\n",
        "a: &x:y 1\n",
        "&\"X-\r:",
    ] {
        let node = crate::parser::parse(input, pyrs_schema::types::Schema::Core)
            .unwrap_or_else(|e| panic!("{input:?} must parse: {e}"));
        let once = crate::serializer::to_yaml(&node);
        let again = crate::parser::parse(&once, pyrs_schema::types::Schema::Core)
            .unwrap_or_else(|e| panic!("output must re-parse: {e}\n---\n{once}\n---"));
        assert_eq!(
            once,
            crate::serializer::to_yaml(&again),
            "drift for {input:?}: {once:?}"
        );
    }
}

/// The window is what makes the answer exact, and this is the shape that proves it.
///
/// `$,"` is a plain key, so its comma is the key's own text - but read as a member separator, it
/// opens a quoted region at the quote after it and every quote state on the line is skewed from
/// there: the `#` inside the next member's quoted key becomes a comment opener, that member's own
/// `&v` is skipped as comment text, and the `&` written *inside* the key is returned as the name.
/// The text-only scan still answers `w`; bounded by the node's own window - where the previous
/// node, the key, ended - it answers `v`, the name granit attached.
#[test]
fn a_nodes_own_window_names_its_anchor_past_a_plain_key_comma() {
    let s = r#"$,": {&k "<-&w #q": &v "x"}"#;
    let at = s.find("&v ").expect("the value's anchor") + "&v ".len();
    let floor = s.find(r#"": &"#).expect("the key closes before the value") + 1;
    assert_eq!(anchor_name_before(s, at), Some("w".to_string()));
    assert_eq!(
        anchor_name_within(s, at, Some(floor)),
        Some("v".to_string()),
        "the window must reach the anchor the event pointed at"
    );
}
