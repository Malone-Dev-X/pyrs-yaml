use super::*;
use crate::parser::yaml::YamlSchema;

#[test]
fn duplicate_key_diagnostics_carry_path_and_position() {
    let parse_error = |src: &str| {
        parse_with_options(src, true, YamlSchema::Core, 1000, DuplicateKeys::Error)
            .expect_err("duplicate must be refused under the error policy")
    };

    let err = parse_error("outer:\n  k: 1\n  k: 2\n");
    let ParseError::DuplicateKey(info) = err else {
        panic!("expected DuplicateKey, got {err:?}");
    };
    assert_eq!(info.as_str(), "k");
    assert_eq!(info.path.as_deref(), Some("$.outer.k"));
    assert_eq!(info.line, Some(2));
    assert_eq!(info.col, Some(2));

    let err = parse_error("items:\n  - k: 1\n    k: 2\n");
    let ParseError::DuplicateKey(info) = err else {
        panic!("expected DuplicateKey, got {err:?}");
    };
    assert_eq!(info.path.as_deref(), Some("$.items[0].k"));
    assert_eq!(info.line, Some(2));
    assert_eq!(info.col, Some(4));

    // Tagged keys are settled at mapping end after the container frame is
    // gone: the path is still exact, the position falls back to the
    // container's start.
    let err = parse_error("outer:\n  !a k: 1\n  !a 'k': 2\n");
    let ParseError::DuplicateKey(info) = err else {
        panic!("expected DuplicateKey, got {err:?}");
    };
    assert_eq!(info.path.as_deref(), Some("$.outer.!a k"));
    assert!(info.line.is_some());
    assert!(info.col.is_some());
}

#[test]
fn a_declared_version_is_reported_as_declared() {
    for (src, want) in [
        ("%YAML 1.1\n---\na: 1\n", Some("1.1")),
        ("%YAML 1.2\n---\na: 1\n", Some("1.2")),
        ("%YAML 1.3\n---\na: 1\n", Some("1.3")),
        ("a: 1\n", None),
    ] {
        let parsed = parse_document(src, true, YamlSchema::Core, 1000, DuplicateKeys::AsIs)
            .expect("input parses");
        assert_eq!(parsed.version.as_deref(), want, "{src:?}");
        assert_eq!(
            parsed.node,
            parse(src, YamlSchema::Core).expect("the same input parses twice"),
            "reporting the directive must not change the tree"
        );
    }
}

/// Each document of a stream carries its own version, so the answers travel per document:
/// neither collapsed onto the first one, and the second document's `None` below is not
/// inherited from the first.
#[test]
fn each_document_of_a_stream_reports_its_own_version() {
    for (src, want) in [
        ("%YAML 1.1\n---\na: 1\n---\nb: 2\n", vec![Some("1.1"), None]),
        (
            "%YAML 1.1\n---\na: 1\n...\n%YAML 1.2\n---\nb: 2\n",
            vec![Some("1.1"), Some("1.2")],
        ),
    ] {
        let docs = parse_all_documents(src, true, YamlSchema::Core, 1000, DuplicateKeys::AsIs)
            .expect("the pinned stream parses");
        let versions: Vec<Option<&str>> = docs.iter().map(|d| d.version.as_deref()).collect();
        assert_eq!(versions, want, "{src:?}");
    }
}

/// A document that carries nothing but comments never fires `DocumentEnd`, so its version
/// cannot be paired at a document boundary — it is still what the header declared.
#[test]
fn a_declared_version_survives_a_document_with_no_content() {
    let parsed = parse_document(
        "%YAML 1.1\n---\n# only a note\n",
        true,
        YamlSchema::Core,
        1000,
        DuplicateKeys::AsIs,
    )
    .expect("a comment-only document parses");
    assert_eq!(parsed.version.as_deref(), Some("1.1"), "{parsed:?}");
}

/// One document requested, several offered: the route refuses instead of choosing.
///
/// Before this, `result` was overwritten once per document, so `a: 1\n---\nb: 2\n` answered
/// `b: 2` and `a: 1\n---\n` answered null — the caller lost documents without asking to.
/// `a: 1\n...\n%YAML 1.1\n---\nb: 2\n` is in the table because the two readings of "where the
/// second document starts" diverge there: this reports the separator (line index 3), PyYAML
/// marks that document's directive (its line 3, index 2). The verdicts agree; the anchors do
/// not, so the anchor is pinned rather than assumed to match.
#[test]
fn a_second_document_refuses_the_single_document_route() {
    for (src, line, col) in [
        ("a: 1\n---\nb: 2\n", 1, 0),
        ("a: 1\n---\nb: 2\n---\nc: 3\n", 1, 0),
        ("a: 1\n---\n", 1, 0),
        ("1\n---\n2\n", 1, 0),
        ("a: 1\n---\n# just a note\n", 1, 0),
        ("a: 1\n---\n---\nb: 2\n", 1, 0),
        ("a: 1\n...\n%YAML 1.1\n---\nb: 2\n", 3, 0),
    ] {
        let err = parse_with_options(src, true, YamlSchema::Core, 1000, DuplicateKeys::AsIs)
            .err()
            .unwrap_or_else(|| panic!("{src:?}: the stream route must not answer for one"));
        assert_eq!(
            err,
            ParseError::SingleDocumentExpected { line, col },
            "{src:?} refused at the wrong position"
        );
    }
}

/// The two routes agree in both directions, and that is the whole guard: a stream the
/// collection route reads as exactly one document must be answered identically by the
/// single-document route, and anything it reads as more than one must be refused there.
/// Checked over markers in every position, so an explicit start, an explicit end, a
/// directive, a comment-only body and the empty input stay readable while separators refuse.
#[test]
fn one_document_routes_agree_with_the_streams_arity() {
    for src in [
        "a: 1\n",
        "---\na: 1\n",
        "a: 1\n...\n",
        "%YAML 1.1\n---\na: 1\n",
        "---\n",
        "# only a note\n",
        "",
        "a: 1\n---\n",
        "a: 1\n---\n...\n",
        "a: 1\n---\nb: 2\n",
        "1\n---\n2\n",
        "a: 1\n...\n%YAML 1.1\n---\nb: 2\n",
    ] {
        let docs = parse_all_documents(src, true, YamlSchema::Core, 1000, DuplicateKeys::AsIs)
            .unwrap_or_else(|e| panic!("{src:?}: the stream route refused its own input: {e}"));
        let single = parse_with_options(src, true, YamlSchema::Core, 1000, DuplicateKeys::AsIs);
        match docs.len() {
            0 | 1 => {
                let node =
                    single.unwrap_or_else(|e| panic!("{src:?} is {docs:?} and it refused: {e}"));
                if let Some(first) = docs.first() {
                    assert_eq!(
                        node, first.node,
                        "{src:?}: the two routes built different trees"
                    );
                }
            }
            n => {
                assert!(
                    matches!(single, Err(ParseError::SingleDocumentExpected { .. })),
                    "{src:?} carries {n} documents and the single route answered {single:?}"
                );
            }
        }
    }
}

/// The refusal is scoped to the single-document route: every input the guard rejects is a
/// stream the collection route still reads whole, in order, with the same arity. Without this
/// the guard could not be told apart from a general rejection of separators.
#[test]
fn the_stream_route_still_reads_every_document() {
    for (src, want) in [
        ("a: 1\n---\nb: 2\n", 2usize),
        ("a: 1\n---\nb: 2\n---\nc: 3\n", 3),
        ("a: 1\n---\n", 2),
        ("1\n---\n2\n", 2),
        ("a: 1\n---\n# just a note\n", 2),
        ("a: 1\n---\n---\nb: 2\n", 3),
        ("a: 1\n...\n%YAML 1.1\n---\nb: 2\n", 2),
    ] {
        let docs = parse_all_documents(src, true, YamlSchema::Core, 1000, DuplicateKeys::AsIs)
            .unwrap_or_else(|e| panic!("{src:?} is a stream and the stream route refused: {e}"));
        assert_eq!(docs.len(), want, "{src:?}");
    }
}

/// The folded entry's comment survives the null-key fold. `: &b #*<CR>:` lost
/// `# *` together with the entry the fold removed, leaving `~: ~` — and the fold
/// never looked like a comment problem, so the loss hid behind a stable text
/// until the fuzz tier gained a note-survival oracle.
#[test]
fn a_folded_null_key_keeps_its_comment() {
    let src = ": &b #*\r:";
    let node = parse(src, YamlSchema::Core).expect("input parses");
    let one = crate::serializer::to_yaml(&node);
    assert!(one.contains('*'), "{src:?} lost the folded note: {one:?}");
    let again = crate::serializer::to_yaml(&parse(&one, YamlSchema::Core).unwrap());
    assert_eq!(again, one, "{one:?} must be a fixed point: {again:?}");
}

/// A document that carries nothing but comments still carries content. Its
/// notes used to be stranded in the pending slot — `DocumentEnd` never fires
/// when there is no node — and vanished, so `#&l<TAB><TAB>:` serialised to
/// `null`. Found by the fuzz tier's note-survival oracle rather than the drift
/// oracle, because the lossy output was perfectly stable.
#[test]
fn a_comment_only_document_keeps_its_notes() {
    for src in ["#&l\t\t:", "# one\n# two", "# only"] {
        let node = parse(src, YamlSchema::Core).expect("input parses");
        assert!(
            matches!(node, CustomNode::Null { .. }),
            "{src:?} stays a null document: {node:?}"
        );
        let one = crate::serializer::to_yaml(&node);
        for line in src.split(['\r', '\n']) {
            let Some(body) = line.trim_start().strip_prefix('#').map(str::trim) else {
                continue;
            };
            assert!(!body.is_empty(), "{src:?} has an empty note");
            assert!(one.contains(body), "{src:?} lost {body:?}: {one:?}");
        }
        let again = crate::serializer::to_yaml(&parse(&one, YamlSchema::Core).unwrap());
        assert_eq!(again, one, "{one:?} must be a fixed point: {again:?}");
    }
}

/// Stacked standalone comments are content: every note line above a key has
/// to survive ingest and emission, and the emission must already be a fixed
/// point. The receiver carried the next node's notes in a single slot and
/// overwrote it, so `# alpha` + `# beta` + `key: 1` came back one note short —
/// silently, and invisible to the round-trip tier, whose oracle is text
/// idempotence and therefore passes for any output that is stable and merely
/// missing a note (libFuzzer `yaml_roundtrip` crash-f8525a9e surfaced the same
/// shape under explicit-key markers, where it even changed position every
/// round and lost a note by round 3).
#[test]
fn stacked_comments_above_a_key_all_survive() {
    for src in [
        "# alpha\n# beta\nkey: 1\n",
        "# a\n# b\n# c\nkey: 1\n",
        "top:\n  # one\n  # two\n  k: v\n",
        "# head\n- one\n# mid\n- two\n",
    ] {
        let ast = parse(src, YamlSchema::Core).expect("input parses");
        let notes: Vec<&str> = ast.leading_comments().iter().map(|c| &*c.text).collect();
        let one = crate::serializer::to_yaml(&ast);
        let expected_lines = src
            .lines()
            .filter(|line| line.trim_start().starts_with('#'))
            .count();
        let emitted_lines = one
            .lines()
            .filter(|line| line.trim_start().starts_with('#'))
            .count();
        assert_eq!(
            emitted_lines, expected_lines,
            "{src:?} kept {notes:?} but emitted {one:?}"
        );
        let again = crate::serializer::to_yaml(&parse(&one, YamlSchema::Core).unwrap());
        assert_eq!(again, one, "{one:?} must be a fixed point: {again:?}");
    }
}

/// libFuzzer `yaml_roundtrip` (crash-f44eca1d, 36 bytes minimised to 12): a tag
/// URI that contains `&` next to an anchor let `anchor_name_before` harvest the
/// tag's ampersand instead of the real anchor, so `&F !-&l ` re-read as anchor
/// `l`. The name then mutated on every round and emission never reached a fixed
/// point - and a renamed anchor silently orphans every `*F` alias that referred
/// to it. Rejecting a `&` whose token opens with `!` pins the name.
#[test]
fn anchor_beside_tag_containing_ampersand_round_trips_stably() {
    let input = "!-&l &F";
    let one = crate::serializer::to_yaml(&parse(input, YamlSchema::Core).expect("input parses"));
    assert_eq!(
        one, "&F !-&l\n",
        "anchor must keep its name and the tag its URI"
    );
    let two = crate::serializer::to_yaml(
        &parse(&one, YamlSchema::Core).expect("emitted document re-parses"),
    );
    assert_eq!(two, one, "emission must be a fixed point");
}

/// The same crash at its authoritative bytes, replayed from the committed seed
/// rather than a hand-copy: the minimised case above is derived, this is what
/// libFuzzer actually found (36 bytes), and it carries a comment as well as a
/// tag and anchor, so it also proves the fix did not disturb comment recovery.
/// Asserted as a property because the exact emission is not what regressed.
#[test]
fn former_crash_f44eca1d_reaches_a_fixed_point() {
    let raw = include_bytes!("../../../../fuzz/seeds/yaml_roundtrip/former-crash-f44eca1d.seed");
    let src = std::str::from_utf8(raw).expect("seed is utf-8");
    let one = crate::serializer::to_yaml(&parse(src, YamlSchema::Core).expect("input parses"));
    let two = crate::serializer::to_yaml(
        &parse(&one, YamlSchema::Core).expect("emitted document re-parses"),
    );
    assert_eq!(
        two, one,
        "second round must not mutate the first: {one:?} -> {two:?}"
    );
}

/// libFuzzer `yaml_roundtrip` (crash-b91536ce, 7 bytes `!y5%7c `): granit
/// hands the reader the *decoded* tag suffix, so the source tag `!y5%7c`
/// arrived as `y5|`. The writer emitted that decoded text, but `|` is not a
/// permitted tag character, so the output no longer parsed at all ("while
/// scanning a tag, did not find expected whitespace or line break"). Tag
/// emission now re-percent-encodes URI-illegal characters, which restores a
/// readable spelling - and the same one every round, so the text is stable.
#[test]
fn tag_suffix_with_illegal_uri_chars_round_trips_stably() {
    let crash = String::from_utf8(vec![0x21u8, 0x79, 0x35, 0x25, 0x37, 0x63, 0x20]).unwrap();
    for src in [
        crash,
        "!tag foo".to_string(),
        "key: !a%20b \n".to_string(),
        "key: !t x\n".to_string(),
    ] {
        let node =
            parse(&src, YamlSchema::Core).unwrap_or_else(|e| panic!("{src:?} must parse: {e}"));
        let once = crate::serializer::to_yaml(&node);
        let again = parse(&once, YamlSchema::Core)
            .unwrap_or_else(|e| panic!("{once:?} must re-parse: {e}\nfor {src:?}"));
        let twice = crate::serializer::to_yaml(&again);
        assert_eq!(once, twice, "tag drift for {src:?}: {once:?} vs {twice:?}");
    }
    // The escaped spelling survives rather than degrading to a bare `|`.
    let node = parse(&crash_input(), YamlSchema::Core).expect("crash input parses");
    let once = crate::serializer::to_yaml(&node);
    assert!(once.contains("%7c"), "tag not re-encoded: {once:?}");
    assert!(!once.contains("!y5|"), "illegal raw `|` emitted: {once:?}");
}

fn crash_input() -> String {
    String::from_utf8(vec![0x21u8, 0x79, 0x35, 0x25, 0x37, 0x63, 0x20]).unwrap()
}

/// libFuzzer `yaml_roundtrip` (crash-e92ce66f, 43 bytes `!5y…%2c `): granit
/// decodes that tag to a suffix carrying a literal `,`, but `,` is a flow
/// indicator, so `is_tag_char` refuses it and the suffix scan stops there — and
/// at flow level 0 the scanner then requires a blank or a line break. The writer
/// re-emitted the decoded `,` as it stood, so `to_yaml` produced text our own
/// reader rejects (`InvalidTagTerminator`). Same root cause as the 8-byte
/// `!5%2cy7 ` shape: the write set was taken from RFC 3986's punctuation instead
/// of the reader's character class, so it allowed four characters
/// (`,` `[` `]` `!`) that end the scan. Shorthand tags now encode exactly those.
#[test]
fn tag_suffix_flow_indicators_round_trips_stably() {
    // (source, the escape the emitted tag must carry instead of the raw char)
    for (src, marker) in [
        ("!a%2cb ", "%2c"),
        ("!5%2cy7 ", "%2c"),
        ("!a%5bb ", "%5b"),
        ("!a%5db ", "%5d"),
        ("!a%21b ", "%21"),
        ("k: !a%2cb v\n", "%2c"),
        ("- !a%2cb\n", "%2c"),
    ] {
        let node =
            parse(src, YamlSchema::Core).unwrap_or_else(|e| panic!("{src:?} must parse: {e}"));
        let once = crate::serializer::to_yaml(&node);
        let again = parse(&once, YamlSchema::Core)
            .unwrap_or_else(|e| panic!("{once:?} must re-parse: {e}\nfor {src:?}"));
        let twice = crate::serializer::to_yaml(&again);
        assert_eq!(twice, once, "tag drift for {src:?}: {once:?} vs {twice:?}");
        assert!(
            once.contains(marker),
            "flow indicator not re-encoded for {src:?}: {once:?}"
        );
    }

    // The authoritative bytes, replayed from the committed seed rather than a
    // hand-copy: it pairs the long suffix with a `'`, which is a legal tag
    // character, so it also proves the tightening did not over-encode.
    let raw = include_bytes!("../../../../fuzz/seeds/yaml_roundtrip/former-crash-e92ce66f.seed");
    let src = std::str::from_utf8(raw).expect("seed is utf-8");
    let one = crate::serializer::to_yaml(&parse(src, YamlSchema::Core).expect("input parses"));
    assert!(
        one.contains("%2c") && !one.contains("'rrr,"),
        "raw comma emitted: {one:?}"
    );
    assert!(one.contains('\''), "legal `'` must stay raw: {one:?}");
    let two = crate::serializer::to_yaml(
        &parse(&one, YamlSchema::Core).expect("emitted document re-parses"),
    );
    assert_eq!(two, one, "second round must not mutate the first");
}

/// The other half of the same read map. A verbatim `!<uri>` is scanned with
/// `is_uri_char`, where the flow indicators are legal and decode to themselves,
/// so they must stay raw: `!<tag:yaml.org,2002:str>` is ordinary YAML, and
/// percent-spelling it would trade a crash for needless source drift on every
/// verbatim tag. Characters the verbatim scan really refuses (a space, `>`) are
/// still encoded.
#[test]
fn verbatim_tag_keeps_its_uri_spelling() {
    let input = "k: !<tag:yaml.org,2002:str> v\n";
    let one = crate::serializer::to_yaml(&parse(input, YamlSchema::Core).expect("input parses"));
    assert!(
        one.contains("!<tag:yaml.org,2002:str>"),
        "a legal verbatim URI must not be re-encoded: {one:?}"
    );
    let two = crate::serializer::to_yaml(
        &parse(&one, YamlSchema::Core).expect("emitted document re-parses"),
    );
    assert_eq!(two, one, "verbatim tag must be a fixed point");

    // `!<a b>` cannot be read at all (the scan stops at the space and the `>`
    // is then missing), so the space has to arrive escaped and leave escaped.
    let src = "k: !<a%20b> v\n";
    let one = crate::serializer::to_yaml(&parse(src, YamlSchema::Core).expect("input parses"));
    assert!(one.contains("!<a%20b>"), "space in a verbatim URI: {one:?}");
}

/// libFuzzer `yaml_roundtrip` (crash-512814, 5 bytes: a stream's own BOM then a
/// single NBSP): the first round emitted the NBSP scalar and the second emitted
/// `null`. The empty-document fast path asked `str::trim().is_empty()`, and
/// Rust's `trim` is Unicode-based — it also strips NBSP, which YAML treats as
/// ordinary content (granit's blank set is SP and TAB only). The scan now uses
/// that set, so a NBSP-only document stays a string scalar.
#[test]
fn nbsp_only_document_is_a_scalar_not_null() {
    let raw = include_bytes!("../../../../fuzz/seeds/yaml_roundtrip/former-crash-512814.seed");
    let src = std::str::from_utf8(raw).expect("seed is utf-8");
    let node = parse(src, YamlSchema::Core).expect("input parses");
    assert!(
        matches!(&node, CustomNode::Scalar { value, .. } if value.as_ref() == "\u{a0}"),
        "a NBSP document must stay a string scalar, not null"
    );
    // Quoting is the engine's standing policy for any value containing NBSP
    // (`needs_double_quoted` lists U+00A0); before the fix that rule was never
    // reached, because the value mis-resolved to `Null` and plain emission
    // looked safe — which is exactly what lost the scalar on re-read.
    let one = crate::serializer::to_yaml(&node);
    assert_eq!(one, "\"\u{a0}\"\n", "NBSP document emission");
    let two = crate::serializer::to_yaml(
        &parse(&one, YamlSchema::Core).expect("emitted document re-parses"),
    );
    assert_eq!(two, one, "second round must not mutate the first");

    // The same trap one level in: a mapping value that is only a NBSP.
    let src = "k: \u{a0}\n";
    let one = crate::serializer::to_yaml(&parse(src, YamlSchema::Core).expect("input parses"));
    assert!(!one.contains("null"), "NBSP value became null: {one:?}");
    let two = crate::serializer::to_yaml(
        &parse(&one, YamlSchema::Core).expect("emitted document re-parses"),
    );
    assert_eq!(two, one, "NBSP value must be a fixed point");
}

/// The same wrong vocabulary sat in two other text scans. granit keeps NBSP
/// inside an anchor name and inside comment text, so a Unicode-based blank test
/// truncated `&a<NBSP>b` to `a` — and a renamed anchor silently orphans every
/// alias that refers to it, the same data-loss class as #265 — and ate an NBSP
/// at either edge of a note. Both scans now ask YAML's own question.
#[test]
fn nbsp_survives_in_anchor_names_and_comment_text() {
    let src = "&a\u{a0}b v";
    let one = crate::serializer::to_yaml(&parse(src, YamlSchema::Core).expect("input parses"));
    assert!(
        one.contains("&a\u{a0}b"),
        "anchor name truncated at the NBSP: {one:?}"
    );
    let two = crate::serializer::to_yaml(
        &parse(&one, YamlSchema::Core).expect("emitted document re-parses"),
    );
    assert_eq!(two, one, "anchor name must be a fixed point");

    let src = "#\u{a0}x\nk: v\n";
    let one = crate::serializer::to_yaml(&parse(src, YamlSchema::Core).expect("input parses"));
    assert!(
        one.contains("\u{a0}x"),
        "leading NBSP eaten from the comment: {one:?}"
    );
    let two = crate::serializer::to_yaml(
        &parse(&one, YamlSchema::Core).expect("emitted document re-parses"),
    );
    assert_eq!(two, one, "comment text must be a fixed point");
}

/// The same Unicode-trim trap sat one level deeper, in schema resolution:
/// `resolve_core_type` trimmed with `str::trim`, so a value whose content is
/// only NBSP resolved to `Null`, and `<NBSP>42` resolved to the *integer* 42 —
/// silent type corruption either way. The crash shape is the writer side of
/// it: `needs_double_quoted` returns early for any value that resolves to a
/// non-string type, so a multi-line NBSP scalar skipped quoting, went out with
/// raw line breaks, and those collapse on re-read — emission never settled
/// (libFuzzer `yaml_roundtrip` crash-b44481b2, 7 bytes: NBSP CR CR CR NBSP).
#[test]
fn nbsp_is_content_not_separation_for_schema_resolution() {
    use pyrs_schema::schema::core_type_is_non_string;

    // Separation the Unicode way is not separation the YAML way.
    assert!(
        !core_type_is_non_string("\u{a0}"),
        "a NBSP-only value resolved to a non-string type (null)"
    );
    assert!(
        !core_type_is_non_string("\u{a0}42"),
        "a NBSP-prefixed 42 resolved to a non-string type (int)"
    );
    assert!(
        !core_type_is_non_string("\u{2028}7"),
        "U+2028 treated as separation"
    );
    // Real YAML separation still is, so every ordinary spelling holds.
    assert!(core_type_is_non_string("42"));
    assert!(core_type_is_non_string("  42  "));
    assert!(core_type_is_non_string("\t42\t"));
    assert!(core_type_is_non_string(""));
    assert!(core_type_is_non_string("~"));
    assert!(core_type_is_non_string("true"));
    // YAML 1.1's legacy booleans read the same edge.
    assert!(
        matches!(
            pyrs_schema::schema::resolve_yaml11_type("\u{a0}yes"),
            pyrs_schema::types::YamlType::Str(_)
        ),
        "`<NBSP>yes` resolved to a legacy boolean"
    );

    // The crash input now reaches a fixed point: the value is quoted, so its
    // line breaks survive as escapes instead of folding into one space.
    let raw = include_bytes!("../../../../fuzz/seeds/yaml_roundtrip/former-crash-b44481b2.seed");
    let src = std::str::from_utf8(raw).expect("seed is utf-8");
    let one = crate::serializer::to_yaml(&parse(src, YamlSchema::Core).expect("input parses"));
    assert!(
        one.contains('"'),
        "multi-line scalar emitted unquoted: {one:?}"
    );
    let two = crate::serializer::to_yaml(
        &parse(&one, YamlSchema::Core).expect("emitted document re-parses"),
    );
    assert_eq!(
        two, one,
        "second round must not mutate the first: {one:?} -> {two:?}"
    );
}

/// granit spells a lone `!` tag as an empty handle whose suffix is `!`. The
/// encoder must not turn that sentinel into `%21` — the output would lose its
/// leading `!` and stop being a tag token entirely.
#[test]
fn lone_bang_tag_still_emits_a_bang() {
    for src in ["!\n", "k: !\n", "! \n"] {
        let Ok(node) = parse(src, YamlSchema::Core) else {
            continue; // shapes the reader refuses are not our contract
        };
        let one = crate::serializer::to_yaml(&node);
        assert!(
            !one.contains("%21"),
            "lone `!` tag escaped: {one:?} (from {src:?})"
        );
    }
}

/// libFuzzer `yaml_roundtrip` (crash-04fddeb8): the anchor name granit never
/// reports is read back by scanning left from the node's own content, and a
/// standalone comment sitting between that anchor and the content donated its
/// own `&l` — so the mapping was anchored `&~:` on one round and `&l` on the
/// next. A renamed anchor orphans every alias that used the real name, so this
/// is the same data-loss class as #265, reached from the other token that may
/// legally contain `&`. Recovery now refuses a `&` whose line is already inside
/// a comment, exactly as it refuses one inside a tag.
#[test]
fn anchor_name_is_not_donated_by_a_comment_line() {
    let src = "chi&&&: &~:\n  # &l\n  y: 2\n";
    let one = crate::serializer::to_yaml(&parse(src, YamlSchema::Core).expect("input parses"));
    assert!(
        one.contains("&~:"),
        "anchor name lost to the comment below it: {one:?}"
    );
    // The note itself stays — the fix rejects the comment's `&` as an anchor
    // *candidate*, it does not throw the comment away.
    assert!(one.contains("# &l"), "comment was dropped: {one:?}");
    assert_eq!(
        one, "chi&&&: &~:\n  # &l\n  y: 2\n",
        "emission must keep the real anchor and the note in place"
    );
    let two = crate::serializer::to_yaml(
        &parse(&one, YamlSchema::Core).expect("emitted document re-parses"),
    );
    assert_eq!(
        two, one,
        "anchor name must be a fixed point: {one:?} -> {two:?}"
    );
}

/// libFuzzer `yaml_roundtrip` (crash-89d81d99, 5 bytes `>+8<CR>#`, and
/// crash-b5dcc38f, 55 bytes): a block scalar with an **empty** body. The header's
/// declared chomping is written back verbatim and the body gets no line at all, so
/// `>+` re-reads as an empty `Keep` scalar instead of as `"\n"`, and the first
/// emission is already a fixed point. The indentation indicator is still dropped:
/// it has no content line to act on and re-reads as absent.
#[test]
fn empty_block_header_reaches_a_fixed_point() {
    let first = include_bytes!("../../../../fuzz/seeds/yaml_roundtrip/former-crash-89d81d99.seed");
    let src = std::str::from_utf8(first).expect("seed is utf-8");
    let one = crate::serializer::to_yaml(&parse(src, YamlSchema::Core).expect("input parses"));
    assert_eq!(
        one, ">+\n",
        "an empty body keeps its declared chomping and gets no body line"
    );
    let two = crate::serializer::to_yaml(
        &parse(&one, YamlSchema::Core).expect("emitted document re-parses"),
    );
    assert_eq!(two, one, "second round must not mutate the first");

    let second = include_bytes!("../../../../fuzz/seeds/yaml_roundtrip/former-crash-b5dcc38f.seed");
    let src = std::str::from_utf8(second).expect("seed is utf-8");
    let one = crate::serializer::to_yaml(&parse(src, YamlSchema::Core).expect("input parses"));
    assert!(
        one.contains("ancho: |+\n"),
        "an empty body lost its declared chomping: {one:?}"
    );
    let two = crate::serializer::to_yaml(
        &parse(&one, YamlSchema::Core).expect("emitted document re-parses"),
    );
    assert_eq!(
        two, one,
        "block header must be a fixed point: {one:?} -> {two:?}"
    );

    // A `Clip` header is not promoted: the declared indicator is written back, not
    // normalised toward `Keep`.
    let one = crate::serializer::to_yaml(&parse("k: |\n", YamlSchema::Core).expect("input parses"));
    assert_eq!(
        one, "k: |\n",
        "empty Clip body gained an indicator: {one:?}"
    );

    // A body that is not empty keeps its `+` — the rule is scoped to empty.
    let src = "k: |+\n  x\n\n";
    let one = crate::serializer::to_yaml(&parse(src, YamlSchema::Core).expect("input parses"));
    assert!(
        one.contains("|+"),
        "non-empty Keep body lost its indicator: {one:?}"
    );
}

/// libFuzzer `yaml_roundtrip` (crash-469125e3, 48 bytes after minimisation): two
/// container keys that differ only in the chomping of an empty block scalar inside
/// them. Map equality reads `chomping`, so the reader kept both; the writer used to
/// force `Clip` on every empty body and emit `|` for both, and its own reader then
/// refused the emission as a duplicate key. Both keys now spell their own header.
#[test]
fn container_keys_differing_only_in_chomping_survive() {
    let src = "\r\n? hF&a?k !tag o: |+1\r: ho\r\n? hF&a?k !tag o:  |";
    let node = parse(src, YamlSchema::Core).expect("input parses");
    let one = crate::serializer::to_yaml(&node);
    let again = parse(&one, YamlSchema::Core)
        .unwrap_or_else(|e| panic!("emitted document refused: {e}\n---\n{one:?}"));
    assert_eq!(
        crate::serializer::to_yaml(&again),
        one,
        "second round must not mutate the first: {one:?}"
    );
    let CustomNode::Mapping { pairs, .. } = &again else {
        panic!("expected a mapping, got {again:?}");
    };
    assert_eq!(pairs.len(), 2, "both container keys must survive: {one:?}");
}

/// The other answer to a container-key pair the writer cannot spell apart.
///
/// `write_scalar_for_key` quotes a block scalar and an empty plain key, and the plain
/// writer quotes text that would not read back unchanged, so two keys that stay apart in
/// the node map can still reach the page as one line. libFuzzer `yaml_roundtrip`
/// crash-b88f1b4f is that shape: its two keys were `{!? <empty literal>: ~}` and
/// `{!? <empty plain>: ~}`, and the writer emitted `? !? "": ~` for both, which its own
/// reader then refused. Unlike crash-469125e3 the writer has no second spelling to offer
/// here, so the reader refuses the source instead of trading a crash for a lossy round.
#[test]
fn container_keys_the_writer_spells_alike_are_refused() {
    // The authoritative bytes, replayed from the committed seed rather than a hand-copy.
    let raw = include_bytes!("../../../../fuzz/seeds/parse_yaml/former-crash-b88f1b4f.seed");
    let src = std::str::from_utf8(raw).expect("seed is utf-8");
    let err = parse(src, YamlSchema::Core).expect_err("crash-b88f1b4f must be refused");
    assert!(matches!(err, ParseError::DuplicateKey(_)), "{err:?}");

    // The same writer rule in the other three shapes it reaches: a plain inner key whose
    // text must be quoted, a tag that replaces the implicit resolution, and a note the
    // writer hoists above the `?` marker instead of onto the key line.
    for src in [
        "? {a:b: 1}\n: 0\n? {\"a:b\": 1}\n: 1\n",
        "? {!t : 1}\n: 0\n? {!t \"\": 1}\n: 1\n",
        "? {a: 1}\n: 0\n# n\n? {a: 1}\n: 1\n",
    ] {
        let err = parse(src, YamlSchema::Core).expect_err(&format!("{src:?} must be refused"));
        assert!(
            matches!(err, ParseError::DuplicateKey(_)),
            "{src:?}: {err:?}"
        );
    }

    // The negative control: spellings the writer keeps apart still parse and settle, and
    // so does a mapping whose only container key has nothing to collide with.
    for src in [
        "? - ~\n:\n  A\n? [~]\n:\n  B\n",
        "? {a: 1}\n: 0\nplain: 1\n",
    ] {
        let node = parse(src, YamlSchema::Core).unwrap_or_else(|e| panic!("{src:?}: {e}"));
        let one = crate::serializer::to_yaml(&node);
        let again = parse(&one, YamlSchema::Core)
            .unwrap_or_else(|e| panic!("{src:?} emitted text refused: {e}\n---\n{one:?}"));
        assert_eq!(
            crate::serializer::to_yaml(&again),
            one,
            "{src:?} must settle in one round"
        );
    }
}

/// A YAML mapping holds exactly one null key. `IndexMap` compares whole
/// `CustomNode`s and two spellings of null differ in metadata, so an empty key
/// and a `~` key both stayed and both rendered as `~:`; the reader folded them
/// on re-parse, so the document lost a line every round (libFuzzer
/// `yaml_roundtrip` crash-00e31785, minimised to 9 bytes `: &b #*\r:`). Ingest
/// folds them now — which is what re-reading the emitted text produces anyway —
/// while yaml-test-suite 2JQS still parses without error.
#[test]
fn null_keys_fold_to_one_entry() {
    // 2JQS: duplicate null keys are accepted, and the value that survives is
    // the one a reader sees when it folds them: the last.
    let node = parse(": a\n: b\n", YamlSchema::Core).expect("2JQS must parse");
    {
        let CustomNode::Mapping { pairs, .. } = &node else {
            panic!("expected a mapping, got {node:?}");
        };
        assert_eq!(pairs.len(), 1, "two null keys must fold to one entry");
    }
    assert_eq!(
        crate::serializer::to_yaml(&node),
        "~: b\n",
        "folded null key must carry the last value"
    );

    // Mixed spellings fold too, and the rest of the mapping keeps its order.
    let src = "~: 1\n: 2\nk: 3\n";
    let node = parse(src, YamlSchema::Core).expect("mixed null spellings parse");
    let one = crate::serializer::to_yaml(&node);
    assert_eq!(one, "~: 2\nk: 3\n", "null spellings must unify in place");
    let two = crate::serializer::to_yaml(
        &parse(&one, YamlSchema::Core).expect("emitted document re-parses"),
    );
    assert_eq!(two, one, "folded mapping must be a fixed point");

    // The crash input itself, at its authoritative bytes.
    let src = ": &b #*\r:";
    let one = crate::serializer::to_yaml(&parse(src, YamlSchema::Core).expect("input parses"));
    let two = crate::serializer::to_yaml(
        &parse(&one, YamlSchema::Core).expect("emitted document re-parses"),
    );
    assert_eq!(
        two, one,
        "anchored null-key mapping must settle: {one:?} -> {two:?}"
    );

    // The fold sits inside the strict path only: a caller who asked to keep
    // duplicate keys still gets no error, and still sees the last value (both
    // null spellings normalize to the same node, so `IndexMap` overwrite is what
    // collapses them there — the fold is for the pair the node keys keep apart).
    let node = parse_with_options(
        "~: 1\n: 2\n",
        true,
        YamlSchema::Core,
        1000,
        DuplicateKeys::LastWins,
    )
    .expect("duplicates allowed on request");
    assert_eq!(
        crate::serializer::to_yaml(&node),
        "~: 2\n",
        "the lenient path must agree on the surviving value"
    );

    // A quoted null spelling is a *string* key, so it survives beside a real
    // null key instead of being folded into it — the distinction the dialect
    // property tests caught when `is_null_key` looked at text only.
    let src = "\"\": 1\nNULL: 2\n~: 3\n";
    let node = parse(src, YamlSchema::Core).expect("string and null keys parse");
    assert_eq!(
        crate::serializer::to_yaml(&node),
        "\"\": 1\n~: 3\n",
        "only the plain null spellings may fold; the quoted key stays"
    );
}

/// libFuzzer `yaml_roundtrip` crash-ac5d9043 (18 bytes, minimised by `cargo fuzz
/// tmin` to `? ? ? #~`): a note trailing a line of explicit-key markers is
/// reported by granit one level shallower than the node it was attached to, so
/// writing it inside the key body let the note climb a level every serialization
/// and emission never settled. The serializer now brings such a note up to the
/// marker line that owns it — the spelling both sides agree on, and the one a
/// single-marker line already produced. crash-0e1c4378 looked like a second
/// carrier of exactly this shape, and needed this hoist too — but the hoist alone
/// did not settle it; the rest was a note-binding geometry fixed on the ingest
/// side, see `a_dedented_note_does_not_trail_a_deeper_node`.
#[test]
fn marker_note_settles_on_the_marker_line() {
    let raw = include_bytes!("../../../../fuzz/seeds/yaml_roundtrip/former-crash-ac5d9043.seed");
    let seed = std::str::from_utf8(raw).expect("seed is utf-8");
    for src in [seed, "? ? ? #~"] {
        let node = parse(src, YamlSchema::Core).unwrap_or_else(|e| panic!("{src:?} parses: {e}"));
        let one = crate::serializer::to_yaml(&node);
        assert_eq!(
            one.lines()
                .filter(|line| line.trim_start().starts_with('#'))
                .count(),
            1,
            "the note must be kept exactly once: {one:?}"
        );
        assert!(
            one.starts_with("# "),
            "the hoisted note must open the document: {one:?}"
        );
        let again = parse(&one, YamlSchema::Core)
            .unwrap_or_else(|e| panic!("{one:?} re-parses: {e}\nfor {src:?}"));
        let two = crate::serializer::to_yaml(&again);
        assert_eq!(
            two, one,
            "marker note must be a fixed point: {one:?} -> {two:?}"
        );
    }

    // Blast radius: a note granit lexed on its own line is reported where it
    // sits, so hoisting that one would move a note that already round-trips.
    // This shape was a fixed point before the change and must stay one.
    let src = "k:\n  ?\n    # c\n    ? a\n    : b\n";
    let one = crate::serializer::to_yaml(&parse(src, YamlSchema::Core).expect("input parses"));
    assert_eq!(
        one, "k:\n  # c\n  ?\n    a: b\n  :\n    ~\n",
        "an own-line note inside a key body must not be hoisted"
    );
    let two = crate::serializer::to_yaml(
        &parse(&one, YamlSchema::Core).expect("emitted document re-parses"),
    );
    assert_eq!(two, one, "own-line note must stay a fixed point");
}

/// The two lifts a marker line performs have to compose. A chain of `?` markers
/// can hold a note on the key node *and* a second one riding the first entry of
/// the key body, and the reader reports both at the marker's own level. Taking
/// only the key's note - which the `if`/`else if` chain did, because the key had
/// one - wrote the body note one indent deeper, so the first emission was not the
/// fixed point and the note climbed a level on the re-read (libFuzzer
/// `yaml_roundtrip` crash-456176be, 40 bytes as found: `?` + ` ### standab:` +
/// ` ?` + `  # ! y%% yam2:#l: tr` + `  ~: ~`, whose source tree keeps the first
/// note on the key mapping and the second on its inner `~` key).
#[test]
fn a_marker_carries_both_its_own_note_and_its_bodys_first_note() {
    let raw = include_bytes!("../../../../fuzz/seeds/yaml_roundtrip/former-crash-456176be.seed");
    let src = std::str::from_utf8(raw).expect("seed is utf-8");
    let node = parse(src, YamlSchema::Core).expect("input parses");

    let one = crate::serializer::to_yaml(&node);
    let lines: Vec<&str> = one.lines().collect();
    let notes: Vec<&str> = one.lines().filter(|line| line.starts_with("# ")).collect();
    assert_eq!(notes.len(), 2, "both notes survive as note lines: {one:?}");
    assert!(
        lines
            .iter()
            .all(|line| !line.starts_with(' ') || !line.trim_start().starts_with('#')),
        "neither note may sit inside a body: {one:?}"
    );
    assert_eq!(
        lines[0], "# ## standab:",
        "the key's own note opens the document: {one:?}"
    );
    assert_eq!(
        lines[1], "# ! y%% yam2:#l: tr",
        "the body's first note follows it at the same level, above the marker: {one:?}"
    );
    assert_eq!(lines[2], "?", "and only then comes the marker: {one:?}");

    let two = crate::serializer::to_yaml(
        &parse(&one, YamlSchema::Core).expect("emitted document re-parses"),
    );
    assert_eq!(two, one, "one emission has to reach the fixed point");
}

/// A marker chain can carry more than one stack of notes along its first-pair-key
/// spine, and granit reports every one of them at the outermost marker's level.
/// Hoisting only the first stack left a second one a level deeper, so the re-read
/// lifted it too and the emission settled only on its second round. The tree names
/// the shape: `? ? ? ##` + 60 CR + `  #!!"#~` keeps `#` on the middle mapping and
/// `!!"#~` on the innermost `~` key - and the 99-byte crash-c9031de4 carries the
/// same layout three markers deep (libFuzzer `yaml_roundtrip`).
#[test]
fn every_note_on_the_marker_spine_lifts_to_the_marker_line() {
    let deep = include_bytes!("../../../../fuzz/seeds/yaml_roundtrip/former-crash-f8525a9e.seed");
    let wider = include_bytes!("../../../../fuzz/seeds/yaml_roundtrip/former-crash-c9031de4.seed");
    for (name, raw) in [
        ("f8525a9e", deep.as_slice()),
        ("c9031de4", wider.as_slice()),
    ] {
        let src = std::str::from_utf8(raw).expect("seed is utf-8");
        let node = parse(src, YamlSchema::Core).unwrap_or_else(|e| panic!("{name}: {e}"));
        let one = crate::serializer::to_yaml(&node);
        let lifted = one.lines().filter(|line| line.starts_with("# ")).count();
        assert!(
            lifted >= 2,
            "both stacks must sit at column 0: {name} -> {one:?}"
        );
        assert!(
            !one.lines()
                .any(|line| line.starts_with(' ') && line.trim_start().starts_with('#')),
            "no note may be left inside a body: {name} -> {one:?}"
        );
        let two = crate::serializer::to_yaml(
            &parse(&one, YamlSchema::Core).expect("emitted document re-parses"),
        );
        assert_eq!(two, one, "one emission must reach the fixed point: {name}");
    }
}

/// A block sequence used as an explicit key has the same problem its mapping
/// sibling already had: the writer puts the first item's note above the `- ` at
/// the body indent, granit reports that line one level up (on the sequence), and
/// the next emission hoists it onto the marker line. The note climbed a level per
/// round and the document only settled on its second (libFuzzer `yaml_roundtrip`
/// crash-1445c91a / crash-f1643b2d, which minimise to the same 10 bytes: `?` plus
/// `-` plus `#?` plus a space, a `?` and a trailing space).
#[test]
fn a_note_on_the_first_item_of_a_sequence_key_adopts_the_marker_line() {
    let raw = include_bytes!("../../../../fuzz/seeds/yaml_roundtrip/former-crash-1445c91a.seed");
    let seed = std::str::from_utf8(raw).expect("seed is utf-8");
    for src in [seed, "?\n-\n#?\n ? "] {
        let node = parse(src, YamlSchema::Core).expect("input parses");
        let one = crate::serializer::to_yaml(&node);
        assert_eq!(
            one, "# ?\n?\n  - ~: ~\n:\n  ~\n",
            "the body's note belongs to the marker line, not to the item: {src:?}"
        );
        let two = crate::serializer::to_yaml(
            &parse(&one, YamlSchema::Core).expect("emitted document re-parses"),
        );
        assert_eq!(two, one, "one emission must reach the fixed point: {src:?}");
    }

    // The whole stack travels, in source order - taking only the first note would
    // leave the rest a level down, which is the shape that made the mapping case
    // need a spine walk.
    assert_eq!(
        crate::serializer::to_yaml(
            &parse("?\n- #a\n  #b\n  x: 1\n: 2\n", YamlSchema::Core).unwrap()
        ),
        "# a\n# b\n?\n  - x: 1\n:\n  2\n",
        "every note above the first item belongs to the marker line"
    );
    // A note riding deeper - on the first item's own explicit key - is reached by
    // the same walk.
    assert_eq!(
        crate::serializer::to_yaml(
            &parse("?\n- #c\n  ? a\n  : b\n: 1\n", YamlSchema::Core).unwrap()
        ),
        "# c\n?\n  - a: b\n:\n  1\n",
        "the walk continues into the item's marker spine"
    );
    // A later item's note stays in the body, one line above its dash: below the
    // dash the reader has not resolved the item and buffers the note until it
    // does (see `write_sequence_item`).
    assert_eq!(
        crate::serializer::to_yaml(
            &parse("?\n  - k: v\n  # c\n  - 2\n: 1\n", YamlSchema::Core).unwrap()
        ),
        "?\n  - k: v\n  # c\n  - 2\n:\n  1\n",
        "a second item's note must stay in the body, above its dash"
    );
    // And only for keys: a sequence in value context is written by the item path,
    // which the reader agrees with, so the hoist must not reach it.
    assert_eq!(
        crate::serializer::to_yaml(&parse("k:\n- #c\n  a: b\n", YamlSchema::Core).unwrap()),
        "k:\n  # c\n  - a: b\n",
        "a value sequence keeps its item's note"
    );
}

/// The same accounting for a container's tag header: the container's own stack and
/// the body's first stack both belong above the header, in that order, and one
/// emission lands there (crash-fbc8f2ae, 32 bytes - the smallest carrier of this
/// shape, produced by the discovery window after the header guard was re-derived).
#[test]
fn both_note_stacks_land_above_a_tag_header_in_one_round() {
    let raw = include_bytes!("../../../../fuzz/seeds/yaml_roundtrip/former-crash-fbc8f2ae.seed");
    let src = std::str::from_utf8(raw).expect("seed is utf-8");
    let node = parse(src, YamlSchema::Core).expect("input parses");
    let one = crate::serializer::to_yaml(&node);
    assert_eq!(
        one, "# yr-\n# y?\n# yr-\n# yrrr\n!5b54? \n~: ~\n",
        "both stacks above the header, in source order"
    );
    let two = crate::serializer::to_yaml(
        &parse(&one, YamlSchema::Core).expect("emitted document re-parses"),
    );
    assert_eq!(two, one, "one emission has to reach the fixed point");
}

/// A note trailing a simple key used to vanish. granit reports it on the *key*
/// node, but once the pair is written as `key: value` that position has no
/// spelling, so `? a # note` + `: b` serialized to `a: b` — a silent comment loss
/// the round-trip tier cannot see (the text is stable, it is simply short a note).
/// It now rides the one slot a reader reports it back from, after the value, and
/// the line is a fixed point there.
#[test]
fn a_note_trailing_a_key_survives() {
    let src = "? a # note\n: b\n";
    let node = parse(src, YamlSchema::Core).expect("input parses");
    let CustomNode::Mapping { pairs, .. } = &node else {
        panic!("expected a mapping, got {node:?}");
    };
    let (key, value) = pairs.iter().next().expect("one pair");
    assert!(
        matches!(key, CustomNode::Scalar { meta, .. }
            if meta.comment().is_some_and(|c| c.text.as_ref() == "note")),
        "the source tree keeps the note on the key node"
    );
    assert!(
        value.comment().is_none(),
        "the value carries no note of its own"
    );

    let one = crate::serializer::to_yaml(&node);
    assert_eq!(
        one, "a: b  # note\n",
        "the note must be emitted, not dropped"
    );
    let two = crate::serializer::to_yaml(
        &parse(&one, YamlSchema::Core).expect("emitted document re-parses"),
    );
    assert_eq!(two, one, "the borrowed slot must be a fixed point");

    // One line has one trailing slot. The value keeps it, and the key's note goes above
    // the pair — where a reader reports it back to that same key (measured: `a: 1` +
    // `# K` + `b: 2  # V` re-reads with `K` on `b`), so neither note is lost.
    let src = "? a # kn\n: b # vv\n";
    let one = crate::serializer::to_yaml(&parse(src, YamlSchema::Core).expect("parses"));
    assert_eq!(
        one, "# kn\na: b  # vv\n",
        "the value keeps its slot, the key gets a line of its own"
    );
    let two = crate::serializer::to_yaml(
        &parse(&one, YamlSchema::Core).expect("emitted document re-parses"),
    );
    assert_eq!(two, one, "the promoted note line must be a fixed point");
}

/// An alias carries no metadata slot, and the reader used to report success after
/// `set_comment` silently no-opped: `<<: *d  # note` lost the note at ingest, before any
/// writer rule could see it, and the stable-but-short emission kept the round-trip tier
/// quiet. The note now rides the pair's key — the slot the block writer already re-homes
/// onto the pair line — so the source tree keeps it and one round is the fixed point.
#[test]
fn an_alias_valued_merge_key_keeps_its_inline_note() {
    let src = "d: &d {x: 1}\ns:\n  <<: *d  # keep me\n  y: 2\n";
    let node = parse_with_options(src, false, YamlSchema::Core, 1000, DuplicateKeys::AsIs)
        .expect("the unresolved-merge input parses");
    let CustomNode::Mapping { pairs, .. } = &node else {
        panic!("expected a root mapping, got {node:?}");
    };
    let CustomNode::Mapping { pairs: inner, .. } = pairs.values().nth(1).expect("the s pair")
    else {
        panic!("expected the merge target mapping, got {node:?}");
    };
    let (key, value) = inner.iter().next().expect("the merge pair");
    assert!(
        matches!(key, CustomNode::Scalar { meta, .. }
            if meta.comment().is_some_and(|c| c.text.as_ref() == "keep me")),
        "the note must ride the pair's key: an alias has no slot of its own"
    );
    assert!(
        matches!(value, CustomNode::Alias { .. }),
        "the value is still the alias: {value:?}"
    );

    let one = crate::serializer::to_yaml(&node);
    assert_eq!(
        one, src,
        "the merge pair's inline note must be emitted where it was written"
    );
    assert_eq!(
        one.matches('#').count(),
        1,
        "moved is fine, duplicated is not: {one:?}"
    );
    let two = crate::serializer::to_yaml(
        &parse_with_options(&one, false, YamlSchema::Core, 1000, DuplicateKeys::AsIs)
            .expect("the emitted document re-parses"),
    );
    assert_eq!(two, one, "one emission has to reach the fixed point");

    // Resolving the merge consumes the pair; the note has to survive on the mapping it
    // was merged into, where the merge layer re-homes the consumed pairs' notes.
    let resolved = crate::serializer::to_yaml(
        &parse(src, YamlSchema::Core).expect("the input parses with merges resolved"),
    );
    assert!(
        resolved.contains("# keep me"),
        "resolving the merge dropped the note: {resolved:?}"
    );
    let again = crate::serializer::to_yaml(
        &parse(&resolved, YamlSchema::Core).expect("the resolved document re-parses"),
    );
    assert_eq!(again, resolved, "the resolved form must be a fixed point");
}

/// A note on the line after an alias value belongs to the node that follows. The
/// backwards candidate had no range to judge the break against (an alias carries none),
/// so the note looked same-line and was bound to a node that cannot hold it — and the
/// false success then dropped it. The pair line is the key's line, which restores the
/// break test for both the merge-key and the ordinary-key spelling.
#[test]
fn a_note_after_an_alias_value_annotates_the_item_that_follows() {
    for (src, unresolved) in [
        ("d: &d 1\ns:\n  k: *d\n  # carry me\n  next: 2\n", false),
        ("d: &d {x: 1}\ns:\n  <<: *d\n  # carry me\n  y: 2\n", true),
    ] {
        let node = parse_with_options(
            src,
            !unresolved,
            YamlSchema::Core,
            1000,
            DuplicateKeys::AsIs,
        )
        .expect("input parses");
        let one = crate::serializer::to_yaml(&node);
        assert_eq!(
            one, src,
            "the note must stay on the line it was written above"
        );
        let two = crate::serializer::to_yaml(
            &parse_with_options(
                &one,
                !unresolved,
                YamlSchema::Core,
                1000,
                DuplicateKeys::AsIs,
            )
            .expect("the emitted document re-parses"),
        );
        assert_eq!(two, one, "one emission has to reach the fixed point");
    }
}

/// A note granit reports in a *container's* inline slot has to be written where the
/// reader will report it back to the same node. When the pair ends on a pending tag-only
/// line (`… !- `), that line is not such a place: `:\t!-<CR>... #-o` used to emit
/// `~: !-   # -o`, which was text-stable but re-read with the note on the **key** — the
/// container had lost it, quietly, one slot at a time. The note line above the pair
/// settles in one round *and* leaves the note on the mapping, so ownership survives the
/// round trip; `a_note_above_a_pending_tag_line_keeps_its_owner` in `serializer.rs`
/// covers the crash input that found this (`crash-7eb273bc`, 24 bytes minimised to 13).
///
/// Both properties are asserted below because each has been traded for the other at
/// some point in this family's history: writing the note below the block settles and
/// re-parents it to the value (crash-11ced252), and closing the tag line plus a note
/// line oscillates outright (crash-cf49fe85's neighbour).
///
/// The name records where the note used to arrive - the inline slot - and the ingest
/// assertion below now expects the leading one, because `line_break_between` reads a
/// lone `\r` as the break granit already treats it as. The CR spelling of this document
/// and its `\n` spelling then land in the same slot, which is what the last assertion
/// measures; the text either way is unchanged, and the writer's route for a note the
/// container holds inline still serves the shapes that genuinely arrive there.
#[test]
fn a_containers_inline_note_after_a_text_less_value_settles_at_once() {
    let src = ":\t!-\r... #-o\n";
    let node = parse(src, YamlSchema::Core).expect("input parses");
    let CustomNode::Mapping { pairs, meta, .. } = &node else {
        panic!("expected a mapping, got {node:?}");
    };
    assert_eq!(
        pairs.len(),
        1,
        "one pair: the empty key and its tagged value"
    );
    assert!(
        meta.comment().is_none(),
        "a note that follows a break is not the container's inline slot: {node:?}"
    );
    assert!(
        node.leading_comments()
            .iter()
            .any(|c| c.text.as_ref() == "-o"),
        "the container owns the note as its leading note, the slot its LF spelling \
             reports: {node:?}"
    );
    let (_, value) = pairs.iter().next().expect("the pair");
    assert!(
        value.comment().is_none() && value.leading_comments().is_empty(),
        "in the source the note belongs to the container, not to the value"
    );

    let one = crate::serializer::to_yaml(&node);
    assert_eq!(
        one, "# -o\n~: !-\n",
        "the note goes above the pair: on the pending tag line it would re-read as the value's"
    );
    assert_eq!(
        one.matches('#').count(),
        1,
        "the note is moved, not duplicated: {one:?}"
    );
    assert_eq!(
        crate::serializer::to_yaml(
            &parse(&src.replace('\r', "\n"), YamlSchema::Core).expect("the LF spelling parses")
        ),
        one,
        "one document, two ways to break its lines: {one:?} is not how the LF spelling reads"
    );
    let again = parse(&one, YamlSchema::Core).expect("emitted document re-parses");
    let CustomNode::Mapping { pairs, .. } = &again else {
        panic!("expected a mapping, got {again:?}");
    };
    assert!(
        again
            .leading_comments()
            .iter()
            .any(|c| c.text.as_ref() == "-o"),
        "the container still owns the note after one round: {again:?}"
    );
    let (again_key, again_value) = pairs.iter().next().expect("the pair survives a round");
    assert!(
        again_key.comment().is_none(),
        "the note must not land on the key, which is what the old inline spelling did: {again:?}"
    );
    assert!(
        again_value.comment().is_none()
            && !again_value
                .leading_comments()
                .iter()
                .any(|c| c.text.as_ref() == "-o"),
        "nor on the value, which is what a note below the block did (crash-11ced252): {again:?}"
    );
    assert_eq!(
        crate::serializer::to_yaml(&again),
        one,
        "one emission has to reach the fixed point"
    );
}

/// The other half of the same rule: a note may only borrow a line that can host
/// a trailing note. A block scalar's body line cannot — `  y  # cn` would read
/// back as the literal `y  # cn`, silently changing the value. The writer tracks
/// slot ownership where lines are written rather than guessing from the text, so
/// this shape falls back to a note line and the content stays intact.
#[test]
fn a_block_scalar_body_never_borrows_the_containers_note() {
    let mut node = parse("a: |\n  x\n  y\n", YamlSchema::Core).expect("input parses");
    let CustomNode::Mapping { meta, .. } = &mut node else {
        panic!("expected a mapping, got {node:?}");
    };
    meta.set_comment(Comment {
        text: Arc::from("cn"),
        standalone: false,
    });

    let one = crate::serializer::to_yaml(&node);
    assert_eq!(
        one, "a: |\n  x\n  y\n# cn\n",
        "the note must not be appended into the block body"
    );
    assert!(
        !one.contains("y  #"),
        "a note inside the body would become content: {one:?}"
    );
    let again = parse(&one, YamlSchema::Core).expect("emitted document re-parses");
    let CustomNode::Mapping { pairs, meta, .. } = &again else {
        panic!("expected a mapping, got {again:?}");
    };
    let (_, value) = pairs.iter().next().expect("the `a` pair");
    assert!(
        matches!(value, CustomNode::Scalar { value, .. } if value.as_ref() == "x\ny\n"),
        "the block scalar keeps its content: {again:?}"
    );
    assert!(
        meta.comment().is_some_and(|c| c.text.as_ref() == "cn"),
        "and the fallback line still reports the note back to the container: {again:?}"
    );
}

/// A note that starts a dedented line cannot trail a node living deeper than
/// that line. granit spans the nested mapping through the line break ending
/// its own line, so the note's byte landed on the far side of `range.end` and
/// the old same-line test saw nothing between them; the note homed on the
/// deeper mapping, the writer spilled it inside the block, the re-read gave it
/// to the shallower next entry, and ownership climbed a level every round
/// (libFuzzer `yaml_roundtrip` crash-0e1c4378, minimised to `b:\n ?\n? #i` and
/// committed as `former-crash-0e1c4378.seed`).
#[test]
fn a_dedented_note_does_not_trail_a_deeper_node() {
    let src = "b:\n ?\n? #i";
    let node = parse(src, YamlSchema::Core).expect("input parses");
    let CustomNode::Mapping { pairs, .. } = &node else {
        panic!("expected a mapping, got {node:?}");
    };
    let (_, nested) = pairs.iter().next().expect("the `b` pair");
    assert!(
        nested.comment().is_none(),
        "the dedented note must not home on the deeper mapping: {node:?}"
    );

    let one = crate::serializer::to_yaml(&node);
    assert!(one.contains('#'), "the note has to survive: {one:?}");
    let two = crate::serializer::to_yaml(
        &parse(&one, YamlSchema::Core).expect("emitted document re-parses"),
    );
    assert_eq!(
        two, one,
        "dedented note must be a fixed point: {one:?} -> {two:?}"
    );
}

/// Backing the candidate's end over swallowed blanks must not *over*-refuse: a
/// note on the last line of a multi-line node still trails that node. Had the
/// rule been written as "same line as the node's first byte" this input would
/// have flipped the note onto the following entry and drifted.
#[test]
fn a_note_on_a_multi_line_nodes_last_line_still_trails_it() {
    let src = "a: [1,\n  2] # note\nb: 2\n";
    let node = parse(src, YamlSchema::Core).expect("input parses");
    let CustomNode::Mapping { pairs, .. } = &node else {
        panic!("expected a mapping, got {node:?}");
    };
    let (_, sequence) = pairs.iter().next().expect("the `a` pair");
    assert!(
        matches!(sequence, CustomNode::Sequence { .. }),
        "the value stays a flow sequence: {sequence:?}"
    );
    assert!(
        sequence.comment().is_some(),
        "the note stays on the flow sequence it annotated: {node:?}"
    );
    let one = crate::serializer::to_yaml(&node);
    let two = crate::serializer::to_yaml(
        &parse(&one, YamlSchema::Core).expect("emitted document re-parses"),
    );
    assert_eq!(
        two, one,
        "multi-line trailing note must be a fixed point: {one:?} -> {two:?}"
    );
}

/// libFuzzer `yaml_roundtrip` crash-105de752 (47 bytes) went CLEAN with the same
/// fix, but the attribution was *measured* rather than assumed: disabling the
/// blank-trim makes it crash again next to crash-0e1c4378, so the two inputs
/// share one root cause instead of merely one failing assertion — the
/// distinction the ledger owes after the earlier "confirmed twice" call. Read
/// from the committed seed so the test cannot drift from the bytes that
/// actually crashed.
#[test]
fn the_second_carrier_input_shares_the_trimmed_span_end_fix() {
    let artifact =
        include_bytes!("../../../../fuzz/seeds/yaml_roundtrip/former-crash-105de752.seed");
    let src = String::from_utf8(artifact.to_vec()).expect("seed is valid utf-8");
    let node = parse(&src, YamlSchema::Core).expect("input parses");
    let one = crate::serializer::to_yaml(&node);
    let two = crate::serializer::to_yaml(
        &parse(&one, YamlSchema::Core).expect("emitted document re-parses"),
    );
    assert_eq!(
        two, one,
        "{src:?} must reach a fixed point: {one:?} -> {two:?}"
    );
}

/// libFuzzer `yaml_roundtrip` (crash-2d14c6f6, 55 bytes): U+FEFF is *restricted*
/// to a stream's own leading byte-order mark, yet granit surfaces it inside
/// decoded comment text, and our `anchor_name_before` text re-scanner swept it
/// into an anchor name too. Both positions are emitted bare (`# note`,
/// `&name`) with no escape syntax available, so re-emitting it produced output
/// our own parser rejected outright ("a BOM must not appear inside a
/// document"). Comment and anchor text are now filtered to in-document
/// characters on ingest, so the AST is the single already-safe form.
#[test]
fn unrepresentable_code_points_never_reach_emitted_text() {
    // The pinned artifact bytes, read straight from the regression seed so this
    // test cannot drift from the input that actually failed.
    let artifact =
        include_bytes!("../../../../fuzz/seeds/yaml_roundtrip/former-crash-2d14c6f6.seed");
    let shapes = [
        String::from_utf8(artifact.to_vec()).expect("seed is valid utf-8"),
        "key: v # a\u{feff}b\n".to_string(),
        "# t\u{feff}u\nkey: v\n".to_string(),
        "\u{feff}key: v\n".to_string(),
    ];
    for src in shapes {
        let node =
            parse(&src, YamlSchema::Core).unwrap_or_else(|e| panic!("{src:?} must parse: {e}"));
        let once = crate::serializer::to_yaml(&node);
        let again = parse(&once, YamlSchema::Core)
            .unwrap_or_else(|e| panic!("{once:?} must re-parse: {e}\nfor {src:?}"));
        let twice = crate::serializer::to_yaml(&again);
        assert_eq!(once, twice, "BOM drift for {src:?}: {once:?} vs {twice:?}");
        assert!(
            !once.contains('\u{feff}'),
            "a BOM leaked into emitted text for {src:?}: {once:?}"
        );
    }
    // The note must survive with its readable text, not be dropped wholesale.
    let kept =
        crate::serializer::to_yaml(&parse("key: v # a\u{feff}b\n", YamlSchema::Core).unwrap());
    assert!(
        kept.contains("# ab"),
        "comment text lost rather than cleaned: {kept:?}"
    );
}

/// libFuzzer `yaml_roundtrip` (crash-aee06aca, 65 bytes, minimized to 12:
/// `- :\u{feff}:\n- #e`): a note on the dash line of a sequence item whose own
/// content is empty was bound *backwards* onto the previous item's value, so
/// the writer spilled it inside that item's block while the re-read bound it
/// to the next item - ownership flipped every round. A trailing note now
/// travels forward when it sits on a later line than its backwards candidate.
/// Two shapes must keep binding inline: a normal same-line note, and a note
/// on a block scalar's header line, where granit spans the node at its
/// *content* so the note's line precedes the node's range (regression pinned
/// by `block_scalar_emission_is_closed_under_reparse`).
#[test]
fn comment_line_ownership_is_stable_across_rounds() {
    let minimized = String::from_utf8(vec![
        0x2Du8, 0x20, 0x3A, 0xEF, 0xBB, 0xBF, 0x3A, 0x0A, 0x2D, 0x20, 0x23, 0x65,
    ])
    .unwrap();
    for (src, note) in [
        (minimized, "e"),
        ("- :\u{feff}:\n- #e\n- x: 1\n".to_string(), "e"),
        ("- a: 1\n  # c\n- 2\n".to_string(), "c"),
        ("key: value # own line note\n".to_string(), "own line note"),
        (
            "base: &b\n  x: 2  f,1\n:&hcild:\n  <<: *b\n  y: |  # inlEEE\n".to_string(),
            "inlEEE",
        ),
    ] {
        let node =
            parse(&src, YamlSchema::Core).unwrap_or_else(|e| panic!("{src:?} must parse: {e}"));
        let once = crate::serializer::to_yaml(&node);
        let again = parse(&once, YamlSchema::Core)
            .unwrap_or_else(|e| panic!("output must re-parse: {e}\n---\n{once}\n---"));
        let twice = crate::serializer::to_yaml(&again);
        assert_eq!(
            once, twice,
            "comment-ownership drift for {src:?}: {once:?} vs {twice:?}"
        );
        // The note must survive somewhere, not be silently dropped.
        assert!(once.contains(note), "comment lost for {src:?}: {once:?}");
    }
}

/// libFuzzer `yaml_roundtrip` crash-7918272c (11 bytes) and crash-ce106ccc
/// (69 bytes): a root node that carries only properties — a bare tag, a bare
/// anchor — never met its note. granit reports that note `Right` (trailing) but
/// delivers it *before* the `Scalar` event for `!x # note`, and *after*
/// `DocumentEnd` for `!m` CR `...` SP `# -o`; both orders used to end with the
/// note discarded, the first because `attach_inline_comment` claimed success while
/// nothing was attached, the second because the note was bound back onto the
/// finished root as an inline note whose own re-read homes it as a leading note.
/// Every case here must keep its text **and** settle in one emission.
#[test]
fn a_note_beside_a_property_only_root_survives_and_settles() {
    // The trailing space these rows used to expect was issue #339: `write_anchor_tag` left a
    // separator for scalar text that never came. The note placement, the ownership and the
    // one-round fixed point below are all unchanged without it.
    for (src, expected) in [
        ("!x # note\n", "# note\n!x\n"),
        ("&a # note\n", "# note\n&a ~\n"),
        ("!m   # -o\n", "# -o\n!m\n"),
        ("!m\r... #-o\n", "# -o\n!m\n"),
        (
            "!###0 ##################################################, #######&b #",
            "# #################################################, #######&b #\n!###0\n",
        ),
    ] {
        let one = crate::serializer::to_yaml(&parse(src, YamlSchema::Core).expect("parses"));
        assert_eq!(one, expected, "the note has to come back: {src:?}");
        let two = crate::serializer::to_yaml(&parse(&one, YamlSchema::Core).expect("reparses"));
        assert_eq!(
            two, one,
            "one emission is the fixed point: {one:?} -> {two:?}"
        );
    }

    // The same two inputs as committed seeds, so a regression cannot slip past
    // the tier that found them.
    for raw in [
        include_bytes!("../../../../fuzz/seeds/yaml_roundtrip/former-crash-7918272c.seed")
            as &[u8],
        include_bytes!("../../../../fuzz/seeds/yaml_roundtrip/former-crash-ce106ccc.seed")
            as &[u8],
    ] {
        let src = std::str::from_utf8(raw).expect("seed is utf-8");
        let one = crate::serializer::to_yaml(&parse(src, YamlSchema::Core).expect("parses"));
        let two = crate::serializer::to_yaml(&parse(&one, YamlSchema::Core).expect("reparses"));
        assert_eq!(two, one, "seed must settle at once: {one:?} -> {two:?}");
    }
}

/// libFuzzer `yaml_roundtrip` (crash-96fa252c, 12 bytes `&"\n-\r... #-o`):
/// the writer spills a block container's inline note onto its own trailing
/// line, but that shape re-reads as an EOF standalone comment with no node
/// after it, so the receiver used to strand and drop it — the second
/// serialize lost `# -o`. A still-pending note is now flushed onto the
/// document root, which is exactly where the writer read it from, so the
/// round trip is stable *and* keeps the comment.
#[test]
fn eof_trailing_comment_round_trips_stably() {
    let crash = String::from_utf8(vec![
        0x26u8, 0x22, 0x0A, 0x2D, 0x0D, 0x2E, 0x2E, 0x2E, 0x20, 0x23, 0x2D, 0x6F,
    ])
    .unwrap();
    for src in [
        crash,
        "&\" \n- ~\n# -o\n".to_string(),
        "a: 1\n# trailing note\n".to_string(),
        "- 1\n- 2\n# last\n".to_string(),
    ] {
        let node =
            parse(&src, YamlSchema::Core).unwrap_or_else(|e| panic!("{src:?} must parse: {e}"));
        let once = crate::serializer::to_yaml(&node);
        let again = parse(&once, YamlSchema::Core)
            .unwrap_or_else(|e| panic!("output must re-parse: {e}\n---\n{once}\n---"));
        let twice = crate::serializer::to_yaml(&again);
        assert_eq!(
            once, twice,
            "EOF-comment drift for {src:?}: {once:?} != {twice:?}"
        );
        // The note must genuinely survive, not merely become stably absent.
        let key = if src.contains("trailing note") {
            "trailing note"
        } else if src.contains("last") {
            "last"
        } else {
            "-o"
        };
        assert!(once.contains(key), "comment lost for {src:?}: {once:?}");
    }
}

/// libFuzzer `edit_yaml` (crash-e3294ab5): a sequence whose last item is an
/// alias carrying an inline note (`- *x  # A`) has no metadata slot for `A`,
/// so the reader stranded `A` in `pending_standalone_comment` ahead of a
/// genuine column-0 trailing note (`# B`). `flush_trailing_comment` then homed
/// the first pending note (`A`) into the root inline slot and led `B`, so the
/// editor's emission — which carries `A` on the sequence and `B` trailing —
/// re-read with `B` relocated above the root and never settled in one round.
///
/// Two homes close it. The alias tail's note now rides the *sequence's* inline
/// slot (`ParseState::Sequence::inline_note`), the position the writer prints
/// it from on the last item's line, mirroring the mapping case re-homing an
/// alias value's note onto its key. And any *extra* pending note at EOF rides
/// the root as a leading note rather than being dropped with the `mem::take`
/// (the stacked `# first` / `# second` case), while the inline slot still wins
/// for the first (crash-11ced252).
#[test]
fn extra_trailing_notes_survive_the_eof_flush() {
    for (src, notes) in [
        ("- &x 0\n- *x  # A\n# B\n", &["A", "B"][..]),
        ("k:\n  - &x 0\n  - *x  # A\n# B\n", &["A", "B"][..]),
        ("a: 1\n# first\n# second\n", &["first", "second"][..]),
        // Control: a scalar tail attaches its own inline note, so only the
        // trailing note reaches the flush and both survive unchanged.
        ("- 1\n- 2  # A\n# B\n", &["A", "B"][..]),
    ] {
        let node =
            parse(src, YamlSchema::Core).unwrap_or_else(|e| panic!("{src:?} must parse: {e}"));
        let once = crate::serializer::to_yaml(&node);
        let again = parse(&once, YamlSchema::Core)
            .unwrap_or_else(|e| panic!("output must re-parse: {e}\n---\n{once}\n---"));
        let twice = crate::serializer::to_yaml(&again);
        assert_eq!(
            once, twice,
            "trailing-note drift for {src:?}: {once:?} != {twice:?}"
        );
        // Each note survives exactly once — neither dropped nor duplicated.
        for note in notes {
            assert_eq!(
                once.matches(&format!("# {note}")).count(),
                1,
                "note {note:?} lost or doubled for {src:?}: {once:?}"
            );
        }
    }

    // The shape the editor actually emits: `A` on the alias's item line and a
    // genuine `# B` trailing at column 0. The crash was that *this* form was
    // not a fixed point — re-reading it relocated `B` above the root — so the
    // settle-in-one-round assertion above (which starts from source, whose
    // emission already leads `B`) could not see it. Pin the emitted form
    // itself: parse then serialize must return it byte for byte.
    for emitted in [
        "a: &x 0\nk:\n  - *x  # A\n# B\n",
        "k:\n  - &x 0\n  - *x  # A\n# B\n",
    ] {
        let node = parse(emitted, YamlSchema::Core)
            .unwrap_or_else(|e| panic!("{emitted:?} must parse: {e}"));
        let again = crate::serializer::to_yaml(&node);
        assert_eq!(
            again, emitted,
            "the editor's trailing-note emission must be a fixed point: {emitted:?} -> {again:?}"
        );
    }
}

/// libFuzzer `yaml_roundtrip` (crash-cad17b2b, 36 bytes): a mapping whose key
/// contains `|` (a plain `k:yam  |1` or a quoted `"k:yam  |1"`) and whose value
/// is a block scalar. An upward line scan used to land on the key's `|` and
/// parse a bogus indentation indicator, so the block drifted `|` -> `|1` across
/// rounds. `detect_block_header` is now byte-anchored to the content span and
/// takes the first sigil whose tail satisfies the block-header grammar (only
/// digit/chomping then end-of-line/comment), so the key's `|` is rejected.
#[test]
fn block_header_after_quoted_key_pipe() {
    let bytes: &[u8] = &[
        0x6b, 0x3a, 0x79, 0x61, 0x6d, 0x20, 0x20, 0x7c, 0x31, 0x3a, 0x20, 0x7c, 0x32, 0x0d, 0x20,
        0x20, 0x78, 0x7c, 0x26, 0x22, 0x2f, 0x26, 0x32, 0x0d, 0x20, 0x20, 0x58, 0x6f, 0x6f, 0x6f,
        0x6f, 0x6f, 0x6f, 0x6f, 0x2e, 0x2e,
    ];
    for src in [
        std::str::from_utf8(bytes).unwrap().to_string(),
        "\"q|1\": |\n  body\n".to_string(),
    ] {
        let node =
            parse(&src, YamlSchema::Core).unwrap_or_else(|e| panic!("{src:?} must parse: {e}"));
        let once = crate::serializer::to_yaml(&node);
        let again = parse(&once, YamlSchema::Core)
            .unwrap_or_else(|e| panic!("output must re-parse: {e}\n---\n{once}\n---"));
        assert_eq!(
            once,
            crate::serializer::to_yaml(&again),
            "drift for {src:?}: {once:?}"
        );
    }
}

/// libFuzzer `yaml_roundtrip` (crash-9ee754bf, 83 bytes): a long plain scalar
/// (>80) whose value contains a run of 2+ spaces. Width-folding broke beside
/// the run, leaving trailing spaces that re-parse to a different space count,
/// so the fold was not idempotent (`…999  y|` -> `…999 \n y|` -> `…999\n y|`).
/// Such values are now emitted unwrapped, preserving the exact spacing. A
/// long value with only single spaces still wraps and stays stable.
#[test]
fn long_plain_scalar_multispace_roundtrips() {
    let crash =
        "j99999999999999999999999999999999999999999999999999999999999999999999999999999  y|\n";
    for src in [crash.to_string(), format!("{}  b\n", "a".repeat(90))] {
        let node =
            parse(&src, YamlSchema::Core).unwrap_or_else(|e| panic!("{src:?} must parse: {e}"));
        let once = crate::serializer::to_yaml(&node);
        let again = parse(&once, YamlSchema::Core)
            .unwrap_or_else(|e| panic!("output must re-parse: {e}\n---\n{once}\n---"));
        assert_eq!(
            once,
            crate::serializer::to_yaml(&again),
            "wrap drift for {src:?}: {once:?}"
        );
        // The double-space value must survive verbatim (not collapsed by a
        // fold). Both inputs are root-level plain scalars.
        fn scalar_value(n: &CustomNode) -> String {
            match n {
                CustomNode::Scalar { value, .. } => value.as_ref().to_string(),
                _ => String::new(),
            }
        }
        let v = scalar_value(&node);
        assert!(
            v.contains("  ") || v.contains('\t'),
            "test premise: value has multi-ws run: {v:?}"
        );
        assert_eq!(v, scalar_value(&again), "value changed across round-trip");
    }
}

/// libFuzzer `yaml_roundtrip` (crash-bdf3f15f, and its 12-byte distillation
/// `k: |2\r  x|y\n`): the old `detect_block_header` scanned up from the content
/// line by the parser's line number, but granit counts only `\n` as a break, so
/// a source `\r` kept `key: |2` and a `|`-bearing content line on one logical
/// line; emitting `\n` shifted which line the scan hit, flipping the indicator
/// `|2` <-> `|` each round. Byte-anchoring to the scalar's source span reads the
/// single physical line above the content, so content lines and `\r` shifts can
/// never be mistaken for the header.
#[test]
fn block_header_detected_above_content_lines() {
    let crash: &[u8] = &[
        0x26, 0x62, 0x58, 0x2d, 0x0d, 0x57, 0x26, 0x44, 0x44, 0x44, 0x44, 0x21, 0x20, 0x20, 0x66,
        0x44, 0x44, 0x44, 0x44, 0x44, 0x21, 0x26, 0x26, 0x3a, 0x20, 0x7c, 0x32, 0x0a, 0x20, 0x20,
        0x66, 0x44, 0x44, 0x44, 0x44, 0x44, 0x44, 0x69, 0x72, 0x73, 0x74, 0x65, 0x2a, 0x22, 0x61,
        0x20, 0x66, 0x21, 0x66, 0x5b, 0x5b, 0x26, 0x26, 0x3a, 0x20, 0x7c, 0x26, 0x26, 0x3a, 0x20,
        0x7c, 0x32, 0x0a, 0x20, 0x20, 0x66, 0x44, 0x44, 0x44, 0x44, 0x44, 0x21, 0x26, 0x26, 0x3a,
        0x20, 0x7c, 0x32, 0x0a, 0x20, 0x20, 0x66, 0x44, 0x44, 0x44, 0x44, 0x44, 0x32,
    ];
    let inputs: Vec<String> = vec![
        "k: |2\r  x|y\n".into(),
        "&a\rk: |2\n  x|y\n".into(),
        "k: |2\n  data |2\n  more\n".into(),
        std::str::from_utf8(crash).unwrap().to_string(),
    ];
    for src in inputs {
        let node =
            parse(&src, YamlSchema::Core).unwrap_or_else(|e| panic!("{src:?} must parse: {e}"));
        let once = crate::serializer::to_yaml(&node);
        let again = parse(&once, YamlSchema::Core)
            .unwrap_or_else(|e| panic!("output must re-parse: {e}\n---\n{once}\n---"));
        assert_eq!(
            once,
            crate::serializer::to_yaml(&again),
            "drift for {src:?}: {once:?}"
        );
    }
}

/// libFuzzer `yaml_roundtrip` (crash-41acfbbe, 4 bytes ` ...`): a plain
/// scalar equal to a document indicator. granit reads ` ...` as the string
/// `"..."`, but emitting it bare as `...` re-parses as a document-end marker
/// (null), drifting `...` -> `null` every round. Such scalars are now quoted.
#[test]
fn document_indicator_scalar_is_quoted() {
    for input in [
        " ...",
        " ---",
        "a: ...\n",
        "a: ---\n",
        "- ...\n",
        // crash-08f05e25: granit folds ` ...\nk` into the plain scalar `... k`,
        // which emitted at column 0 re-reads as a document-end marker plus
        // invalid trailing content. The `<marker> ` prefix must be quoted too.
        " ...\nk",
        " ... k\n",
        "\r\r ...\nk",
    ] {
        let node =
            parse(input, YamlSchema::Core).unwrap_or_else(|e| panic!("{input:?} must parse: {e}"));
        let once = crate::serializer::to_yaml(&node);
        let again = parse(&once, YamlSchema::Core)
            .unwrap_or_else(|e| panic!("output must re-parse: {e}\n---\n{once}\n---"));
        assert_eq!(
            once,
            crate::serializer::to_yaml(&again),
            "drift for {input:?}: {once:?}"
        );
    }
}

/// libFuzzer `yaml_roundtrip` (crash-0de6be17): a bare `#` / `# ` comment
/// with no text. granit surfaces an empty `Event::Comment` on first parse,
/// the writer emitted it as a stray `# ` line, and the re-parse then dropped
/// it - so ONCE had a trailing `  # ` that TWICE lost, drifting every round.
/// A contentless comment is now not recorded, so the AST matches the
/// re-readable form. Non-empty comments must survive untouched.
#[test]
fn empty_comment_is_not_round_tripped_as_drift() {
    let bytes: &[u8] = &[
        0x62, 0x61, 0x73, 0x65, 0x3a, 0x20, 0x26, 0x62, 0x0a, 0x20, 0x68, 0x69, 0x6c, 0x64, 0x3a,
        0x0a, 0x20, 0x20, 0x3c, 0x3c, 0x3a, 0x20, 0x2a, 0x62, 0x0a, 0x3a, 0x20, 0x32, 0x20, 0x20,
        0x23, 0x20, 0x68, 0x6e, 0x6c, 0x69, 0x6e, 0x65, 0x60, 0x65, 0x2a, 0x62, 0x0a, 0x3a, 0x20,
        0x32, 0x20, 0x20, 0x23, 0x20, 0x62, 0x0a, 0x3a, 0x68, 0x61, 0x73, 0x65, 0x3a, 0x20, 0x26,
        0x62, 0x0a, 0x20, 0x68, 0x69, 0x6c, 0x64, 0x3a, 0x0a, 0x20, 0x20, 0x3c, 0x3c, 0x3a, 0x20,
        0x2a, 0x62, 0x0a, 0x3a, 0x20, 0x32, 0x20, 0x20, 0x23, 0x20, 0x20,
    ];
    let crash = std::str::from_utf8(bytes).unwrap();
    for input in [crash, "a: 1 # \n", "a: 1  # \nb: 2\n", "# \n- x\n"] {
        let node =
            parse(input, YamlSchema::Core).unwrap_or_else(|e| panic!("{input:?} must parse: {e}"));
        let once = crate::serializer::to_yaml(&node);
        let again = parse(&once, YamlSchema::Core)
            .unwrap_or_else(|e| panic!("output must re-parse: {e}\n---\n{once}\n---"));
        assert_eq!(
            once,
            crate::serializer::to_yaml(&again),
            "drift for {input:?}: {once:?}"
        );
        assert!(
            !once.contains("# \n"),
            "empty comment leaked into output for {input:?}: {once:?}"
        );
    }
    // A non-empty comment still survives parse -> emit -> re-parse.
    let node = parse("k: v # keep\n", YamlSchema::Core).unwrap();
    let once = crate::serializer::to_yaml(&node);
    assert!(
        once.contains("# keep"),
        "non-empty comment dropped: {once:?}"
    );
}

#[test]
fn test_parse_simple_scalar() {
    let result = parse("hello", YamlSchema::Core);
    assert!(result.is_ok());
    if let Ok(CustomNode::Scalar { value, style, .. }) = result {
        assert_eq!(value.as_ref(), "hello");
        assert_eq!(style, ScalarStyle::Plain);
    }
}

/// libFuzzer `yaml_roundtrip` (crash-3b0a7d1d): the `IndexMap` keys by the
/// full `CustomNode`, so two scalar keys with the same *value* but different
/// trailing comment / style stayed distinct and evaded the exact-node
/// duplicate check — yet `to_yaml` drops key decor and emitted two colliding
/// `key:` lines that re-parse rejected. Duplicate detection now identifies a
/// key by its value (what the serializer emits), while still allowing the
/// repeated `<<` merge key YAML permits.
#[test]
fn duplicate_scalar_key_by_value_is_rejected() {
    // same value, different inline comment on the key
    let err = parse("key: &a # tng\nkey: &a # trail\n", YamlSchema::Core)
        .expect_err("comment-differing duplicate keys must be rejected");
    assert!(matches!(err, ParseError::DuplicateKey(_)), "got {err:?}");
    // plain vs quoted are the same YAML key
    let err = parse("key: 1\n\"key\": 2\n", YamlSchema::Core)
        .expect_err("style-differing duplicate keys must be rejected");
    assert!(matches!(err, ParseError::DuplicateKey(_)), "got {err:?}");
    // repeated `<<` merge keys are legal and must NOT be flagged
    assert!(
        parse(
            "a: &x {p: 1}\nb: &y {q: 2}\nc:\n  <<: *x\n  <<: *y\n",
            YamlSchema::Core
        )
        .is_ok(),
        "duplicate merge keys must be allowed"
    );
}

/// The mapping's first value and its pair count, read out of a parse under one policy.
fn first_value_under(text: &str, policy: DuplicateKeys) -> (String, usize) {
    let node = parse_with_options(text, true, YamlSchema::Core, 1000, policy)
        .unwrap_or_else(|err| panic!("{text:?} under {policy:?}: {err}"));
    let CustomNode::Mapping { pairs, .. } = &node else {
        panic!("{text:?} is not a mapping");
    };
    let count = pairs.len();
    let (_, value) = pairs.iter().next().expect("one pair");
    let shown = match value {
        CustomNode::Scalar { value, .. } => value.to_string(),
        other => format!("{other:?}"),
    };
    (shown, count)
}

/// The table this flag exists because the reader used to answer it three ways at once. Each
/// identity class keeps the answer it had, and no other shape is affected.
#[test]
fn as_is_answers_each_identity_class_as_it_always_did() {
    let err = parse_with_options(
        "a: 1\na: 2\n",
        true,
        YamlSchema::Core,
        1000,
        DuplicateKeys::AsIs,
    )
    .expect_err("a scalar duplicate is refused");
    assert!(matches!(err, ParseError::DuplicateKey(_)), "got {err:?}");
    let err = parse_with_options(
        "a: 1\n\"a\": 2\n",
        true,
        YamlSchema::Core,
        1000,
        DuplicateKeys::AsIs,
    )
    .expect_err("plain and quoted spell one key");
    assert!(matches!(err, ParseError::DuplicateKey(_)), "got {err:?}");
    // two null keys are one key by YAML's model: folded to the last, silently
    assert_eq!(
        first_value_under(": 1\n: 2\n", DuplicateKeys::AsIs),
        ("2".to_string(), 1),
        "the null class folds to the last pair"
    );
    // a tag tells two keys apart, so nothing folds and nothing is refused
    let node = parse_with_options(
        "0set: 1\n!base 0set: 2\n",
        true,
        YamlSchema::Core,
        1000,
        DuplicateKeys::AsIs,
    )
    .expect("tag-distinct keys are not duplicates");
    let CustomNode::Mapping { pairs, .. } = &node else {
        panic!("root is a mapping");
    };
    assert_eq!(pairs.len(), 2, "both pairs stay in the tree");
}

/// The exemption the default grants the null and merge classes is exactly what `error` was
/// asked to stop granting.
#[test]
fn error_refuses_the_classes_the_default_exempts() {
    for (text, why) in [
        (": 1\n: 2\n", "a second null key"),
        ("<<: &x {a: 1}\n<<: &y {b: 2}\n", "a second merge key"),
    ] {
        let err = parse_with_options(text, true, YamlSchema::Core, 1000, DuplicateKeys::Error)
            .expect_err(why);
        assert!(
            matches!(err, ParseError::DuplicateKey(_)),
            "{why}: got {err:?}"
        );
    }
}

/// `last_wins` is what `allow_duplicate_keys = true` already meant, spelled as a policy.
#[test]
fn last_wins_folds_every_class_without_refusing() {
    assert_eq!(
        first_value_under("a: 1\na: 2\n", DuplicateKeys::LastWins),
        ("2".to_string(), 1),
        "the incoming pair takes the slot"
    );
    assert_eq!(
        first_value_under(": 1\n: 2\n", DuplicateKeys::LastWins),
        ("2".to_string(), 1),
        "the null class folds the same way it did under the boolean"
    );
}

/// The direction `error` and `last_wins` cannot express: keep what the document said first.
#[test]
fn first_wins_keeps_the_earlier_pair_of_the_mapping() {
    assert_eq!(
        first_value_under("a: 1\na: 2\n", DuplicateKeys::FirstWins),
        ("1".to_string(), 1),
        "a scalar duplicate keeps the first value"
    );
    assert_eq!(
        first_value_under(": 1\n: 2\n", DuplicateKeys::FirstWins),
        ("1".to_string(), 1),
        "a null duplicate keeps the first value"
    );
    // The identity that folds here is the emitted value, not the node: YAML counts a quoted and
    // a plain spelling of one text as one key, and the collision path below already refuses it.
    // `first_wins` has to fold the same pair or the two policies disagree on what collides.
    assert_eq!(
        first_value_under("'a': 1\na: 2\n", DuplicateKeys::FirstWins),
        ("1".to_string(), 1),
        "one value under two spellings is one key here too"
    );
    // and a document with no duplicate is left exactly as it was
    assert_eq!(
        first_value_under("a: 1\nb: 2\n", DuplicateKeys::FirstWins),
        ("1".to_string(), 2),
        "no collision, no fold"
    );
}

/// A fold may drop a pair, but the pair's content is not the pair's to take with it. The note
/// the reader saw on the folded-away side must still be on the mapping, and an anchor it
/// defined must not leave an alias dangling - the two losses this engine has been fuzzed for.
#[test]
fn first_wins_carries_the_note_and_the_anchor_of_the_folded_pair() {
    let node = parse_with_options(
        "a: 1\n# carried\na: 2\nb: 3\n",
        true,
        YamlSchema::Core,
        1000,
        DuplicateKeys::FirstWins,
    )
    .expect("parses");
    let CustomNode::Mapping { pairs, .. } = &node else {
        panic!("root is a mapping");
    };
    let survivor = pairs.keys().next().expect("one pair");
    assert!(
        survivor
            .leading_comments()
            .iter()
            .any(|c| c.text.contains("carried")),
        "the folded pair's note is re-homed, got {:?}",
        survivor.leading_comments()
    );

    let node = parse_with_options(
        "a: 1\na: &x 2\nuse: *x\n",
        true,
        YamlSchema::Core,
        1000,
        DuplicateKeys::FirstWins,
    )
    .expect("parses");
    let text = crate::serializer::to_yaml(&node);
    assert!(
        !text.contains('*'),
        "no alias may outlive the definition the fold removed, got {text:?}"
    );
    parse(&text, YamlSchema::Core).unwrap_or_else(|err| panic!("re-read fails: {err}"));
}

/// libFuzzer `yaml_roundtrip` (crash-4bf6ee37): the value-identity check ran
/// only for keys *without* a tag, so two `!?` keys a style apart - a plain
/// empty scalar and an empty double-quoted one, one value under that tag -
/// both reached the tree. The writer spelled them `!? "": ~` twice and the
/// reader then refused its own emission. A tagged key is identified by its
/// tag and its value, YAML's own equality for scalar nodes, so the style, the
/// quote and the anchor cannot separate two of them.
#[test]
fn duplicate_tagged_scalar_key_by_tag_and_value_is_rejected() {
    let err = parse("? !?\n:\n  ~\n? !? \"\"\n:\n  ~\n", YamlSchema::Core)
        .expect_err("two keys under one tag with one value are one key");
    assert!(matches!(err, ParseError::DuplicateKey(_)), "got {err:?}");
    // The second spelling the fuzzer drew: `a:b` needs the quotes on emission,
    // so the plain key goes out quoted and both lines read `!a "a:b"`.
    let err = parse("? !a a:b\n:\n  ~\n? !a \"a:b\"\n:\n  ~\n", YamlSchema::Core)
        .expect_err("the writer quotes the plain twin");
    assert!(matches!(err, ParseError::DuplicateKey(_)), "got {err:?}");
    // Anchors are decoration, not identity (the pbt table's row).
    let err = parse(
        "? &a !E null\n:\n  one\n? &b !E null\n:\n  two\n",
        YamlSchema::Core,
    )
    .expect_err("one tag and one value are one key under any anchors");
    assert!(matches!(err, ParseError::DuplicateKey(_)), "got {err:?}");
    // The check runs over a mapping's finished pairs, so a nested mapping
    // settles its own tagged keys too.
    let err = parse("outer:\n  !a k: 1\n  !a 'k': 2\n", YamlSchema::Core)
        .expect_err("a nested mapping holds one key for one tag and value");
    assert!(matches!(err, ParseError::DuplicateKey(_)), "got {err:?}");
    // The tag is part of that identity: different tags re-read apart, because
    // the emitted key line carries the tag.
    assert!(
        parse("? !a\n:\n  ~\n? !b\n:\n  ~\n", YamlSchema::Core).is_ok(),
        "different tags are different keys"
    );
    assert!(
        parse("? !? a\n:\n  ~\n? !? b\n:\n  ~\n", YamlSchema::Core).is_ok(),
        "one tag with different values is two keys"
    );
}

#[test]
fn standalone_comment_survives_nested_first_value() {
    // Regression: container starts clobbered a single shared comment
    // slot, so a document header comment was dropped at PARSE time
    // whenever the first key's value was itself a container.
    let ast = parse("# header\napp:\n  name: demo\nport: 1\n", YamlSchema::Core).unwrap();
    let CustomNode::Mapping { meta, .. } = &ast else {
        panic!("expected root mapping")
    };
    // PR #117b: standalone notes now ride onto `decor.leading_comment`;
    // the normalised `standalone_slot()` accessor reads whichever slot
    // the parser wrote to.
    assert_eq!(meta.standalone_slot().unwrap().text.as_ref(), "header");
    let yaml = crate::serializer::to_yaml(&ast);
    assert!(yaml.starts_with("# header\n"), "{yaml:?}");
}

#[test]
fn receiver_writes_standalone_into_leading_comment_slot() {
    // Structural invariant introduced by PR #117b: after the
    // receiver migration a parsed standalone note lands in
    // `decor.leading_comment`, NOT in the older `comment` field.
    // The accessor equality from #117 would pass either way, so
    // this test locks the WRITE location specifically.
    let ast = parse("key:\n  # above the value\n  value\n", YamlSchema::Core).unwrap();
    let CustomNode::Mapping { pairs, .. } = &ast else {
        panic!("expected root mapping")
    };
    let (_, val) = pairs.iter().next().unwrap();
    let CustomNode::Scalar { meta, .. } = val else {
        panic!("expected scalar value")
    };
    assert!(
        meta.decor().and_then(|d| d.leading_comment()).is_some(),
        "standalone comment did not land in the new leading_comment slot"
    );
    assert!(
        meta.comment().is_none(),
        "legacy `comment` slot should be empty after #117b"
    );
}

#[test]
fn test_parse_mapping() {
    let yaml = "key: value";
    let result = parse(yaml, YamlSchema::Core);
    assert!(result.is_ok());
    if let Ok(CustomNode::Mapping { pairs, .. }) = result {
        assert_eq!(pairs.len(), 1);
    }
}

#[test]
fn test_parse_sequence() {
    let yaml = "- item1\n- item2";
    let result = parse(yaml, YamlSchema::Core);
    assert!(result.is_ok());
    if let Ok(CustomNode::Sequence { items, .. }) = result {
        assert_eq!(items.len(), 2);
    }
}

#[test]
fn flow_continuation_under_indented_is_rejected() {
    // Regression for the strictness gap granit-parser 1.3 opened
    // (yaml-test-suite `9C9N`): a multi-line flow collection used as a block
    // value may not have a continuation line indented at or below the block
    // key. The in-tree guard rejects it and restores 405/406 compliance.
    assert!(parse("flow: [a,\nb,\nc]\n", YamlSchema::Core).is_err());
    // Correctly out-dented continuations still parse (no over-rejection).
    assert!(parse("flow: [a,\n  b,\n  c]\n", YamlSchema::Core).is_ok());
    // Single-line flow never has a continuation to check.
    assert!(parse("flow: [a, b, c]\n", YamlSchema::Core).is_ok());
    // Same rule via a flow mapping value.
    assert!(parse("flow: {a: 1,\nb: 2}\n", YamlSchema::Core).is_err());
}

#[test]
fn test_parse_tag() {
    let yaml = "name: !!str John";
    let result = parse(yaml, YamlSchema::Core);
    assert!(result.is_ok());
    if let Ok(CustomNode::Mapping { pairs, .. }) = result {
        for (k, v) in pairs {
            if let CustomNode::Scalar { value, .. } = k
                && value.as_ref() == "name"
                && let CustomNode::Scalar { meta, .. } = v
            {
                assert_eq!(meta.tag().map(|t| t.suffix.as_str()), Some("str"));
            }
        }
    }
}

#[test]
fn test_parse_complex_key() {
    let yaml = "? [key1, key2]\n: value";
    let result = parse(yaml, YamlSchema::Core);
    assert!(result.is_ok());
    if let Ok(CustomNode::Mapping { pairs, .. }) = result {
        assert_eq!(pairs.len(), 1);
    }
}

#[test]
fn test_parse_empty() {
    let result = parse("", YamlSchema::Core);
    assert!(result.is_ok());
    assert!(matches!(result.unwrap(), CustomNode::Null { .. }));
}

#[test]
fn test_parse_anchor() {
    let yaml = "defaults: &defaults\n  timeout: 30";
    let result = parse(yaml, YamlSchema::Core);
    assert!(result.is_ok());
    if let Ok(CustomNode::Mapping { pairs, .. }) = result {
        for (k, v) in pairs {
            if let CustomNode::Scalar { value, .. } = k
                && value.as_ref() == "defaults"
                && let CustomNode::Mapping { meta, .. } = v
            {
                assert_eq!(meta.anchor(), Some("defaults"));
            }
        }
    }
}

/// The multi-doc collection path moves each finished document out of
/// `result` (no deep clone). Every document must still arrive intact and
/// in order, and no state may leak between documents.
#[test]
fn test_parse_all_moves_documents_intact() {
    let yaml = "first: 1\n# c\n---\nsecond: [a, b]\n---\nthird: &t x\nfourth: *t\n";
    let docs = parse_all(yaml, YamlSchema::Core).unwrap();
    assert_eq!(docs.len(), 3);
    // doc 1: single mapping entry
    let CustomNode::Mapping { pairs, .. } = &docs[0] else {
        panic!("doc0")
    };
    assert_eq!(pairs.len(), 1);
    let CustomNode::Scalar {
        value: key_value, ..
    } = pairs.keys().next().unwrap()
    else {
        panic!("doc0 key")
    };
    assert_eq!(key_value.as_ref(), "first");
    // doc 2: mapping with a 2-item sequence
    let CustomNode::Mapping { pairs, .. } = &docs[1] else {
        panic!("doc1")
    };
    assert_eq!(pairs.len(), 1);
    let CustomNode::Sequence { items, .. } = pairs.values().next().unwrap() else {
        panic!("doc1 seq")
    };
    assert_eq!(items.len(), 2);
    // doc 3: anchor + alias preserved through the move
    let CustomNode::Mapping { pairs, .. } = &docs[2] else {
        panic!("doc2")
    };
    assert_eq!(pairs.len(), 2);
    assert_eq!(pairs.values().next().unwrap().anchor(), Some("t"));
    assert!(matches!(
        pairs.values().nth(1).unwrap(),
        CustomNode::Alias { .. }
    ));
}

#[test]
fn test_scalar_byte_range() {
    let node = parse_with_options(
        "key: value\n",
        true,
        YamlSchema::Core,
        1000,
        DuplicateKeys::AsIs,
    )
    .unwrap();
    let CustomNode::Mapping { pairs, .. } = node else {
        panic!()
    };
    let key = pairs.keys().next().unwrap();
    let val = pairs.values().next().unwrap();
    assert_eq!(key.source_range(), Some(&(0usize..3))); // "key"
    assert_eq!(val.source_range(), Some(&(5usize..10))); // "value"
}

#[test]
fn test_mapping_range_spans_children() {
    let node = parse_with_options(
        "a:\n  b: 1\n",
        true,
        YamlSchema::Core,
        1000,
        DuplicateKeys::AsIs,
    )
    .unwrap();
    let CustomNode::Mapping { pairs, meta, .. } = node else {
        panic!()
    };
    assert_eq!(meta.source_range(), Some(&(0usize..9))); // up to the last child ("1") end
    let inner = pairs.values().next().unwrap();
    let CustomNode::Mapping { pairs, .. } = inner else {
        panic!()
    };
    assert_eq!(
        pairs.values().next().unwrap().source_range(),
        Some(&(8usize..9))
    );
}

#[test]
fn test_non_ascii_byte_range() {
    // '值' is 3 bytes; char index 5 != byte offset 7
    let node = parse_with_options(
        "key: 值\n",
        true,
        YamlSchema::Core,
        1000,
        DuplicateKeys::AsIs,
    )
    .unwrap();
    let CustomNode::Mapping { pairs, .. } = node else {
        panic!()
    };
    assert_eq!(pairs.values().next().unwrap().source_range(), Some(&(5..8)));
}

#[test]
fn test_flow_mapping_range_includes_closing_token() {
    let node = parse_with_options(
        "{a: 1}\n",
        true,
        YamlSchema::Core,
        1000,
        DuplicateKeys::AsIs,
    )
    .unwrap();
    let CustomNode::Mapping { meta, .. } = node else {
        panic!()
    };
    assert_eq!(meta.source_range(), Some(&(0usize..6))); // covers "{a: 1}" incl. '}'
}

#[test]
fn test_splice_gate_default_layout_ok() {
    let node = parse_with_options(
        "a:\n  b: 1\n",
        true,
        YamlSchema::Core,
        1000,
        DuplicateKeys::AsIs,
    )
    .unwrap();
    assert!(check_default_layout(&node, "a:\n  b: 1\n"));
}

#[test]
fn test_splice_gate_non_default_indent_rejected() {
    let node = parse_with_options(
        "a:\n    b: 1\n",
        true,
        YamlSchema::Core,
        1000,
        DuplicateKeys::AsIs,
    )
    .unwrap();
    assert!(!check_default_layout(&node, "a:\n    b: 1\n")); // 4-space indent violates indent_mapping=2
}

#[test]
fn test_splice_gate_crlf_rejected() {
    let node = parse_with_options(
        "a: 1\r\nb: 2\r\n",
        true,
        YamlSchema::Core,
        1000,
        DuplicateKeys::AsIs,
    )
    .unwrap();
    assert!(!check_default_layout(&node, "a: 1\r\nb: 2\r\n")); // CRLF -> fallback (P1)
}

#[test]
fn test_splice_gate_bom_rejected() {
    let node = parse_with_options(
        "\u{FEFF}a: 1\n",
        true,
        YamlSchema::Core,
        1000,
        DuplicateKeys::AsIs,
    )
    .unwrap();
    assert!(!check_default_layout(&node, "\u{FEFF}a: 1\n")); // BOM -> fallback (P1)
}

fn first_alias(node: &CustomNode) -> Option<&CustomNode> {
    match node {
        CustomNode::Alias { .. } => Some(node),
        CustomNode::Mapping { pairs, .. } => pairs
            .iter()
            .find_map(|(k, v)| first_alias(k).or_else(|| first_alias(v))),
        CustomNode::Sequence { items, .. } => items.iter().find_map(first_alias),
        _ => None,
    }
}

/// granit's scanner opens the alias token's span on the `*` and closes it
/// after the last name character, so the recorded range slices exactly
/// `*name` out of the source. This is the ruling-unclear probe from the
/// design: if granit ever changes span semantics (position without end),
/// the span recording degrades to start + name length and this test is
/// the tripwire.
#[test]
fn an_alias_records_the_span_of_its_token() {
    let source = "a: &x 1\nb: *x\n";
    let node = parse_with_options(source, true, YamlSchema::Core, 1000, DuplicateKeys::AsIs)
        .expect("the fixture parses");
    let alias = first_alias(&node).expect("the document carries an alias");
    let range = alias
        .source_range()
        .expect("the parser records the *name span on an alias");
    assert_eq!(
        &source[range.clone()],
        "*x",
        "the span covers exactly the alias token"
    );
}

/// Splice eligibility for alias keys and alias items used to be an
/// accident: aliases had no source range, so the layout walk bailed on
/// the missing range. Aliases carry ranges now, so the exclusion is
/// explicit (ruling D3: splice qualification is unchanged).
#[test]
fn an_alias_as_a_key_or_an_item_keeps_the_document_out_of_splice() {
    let key_doc = "a: &x 1\n*x : 2\n";
    let node = parse_with_options(key_doc, true, YamlSchema::Core, 1000, DuplicateKeys::AsIs)
        .expect("the alias-key fixture parses");
    assert!(
        !check_default_layout(&node, key_doc),
        "an alias key must keep the splice fallback"
    );

    let item_doc = "a: &x 1\nb:\n  - *x\n";
    let node = parse_with_options(item_doc, true, YamlSchema::Core, 1000, DuplicateKeys::AsIs)
        .expect("the alias-item fixture parses");
    assert!(
        !check_default_layout(&node, item_doc),
        "an alias item must keep the splice fallback"
    );
}

/// The exclusion never applied to an alias used as a mapping *value* (the
/// value arm checks nothing about it), and the ruling keeps that: pinning
/// this is what stops the explicit alias guards above from silently
/// widening into a doc-wide exclusion.
#[test]
fn an_alias_as_a_mapping_value_never_affected_splice_eligibility() {
    let doc = "a: &x 1\nb: *x\n";
    let node = parse_with_options(doc, true, YamlSchema::Core, 1000, DuplicateKeys::AsIs)
        .expect("the fixture parses");
    assert!(check_default_layout(&node, doc));
}

#[test]
fn test_splice_gate_nested_layout_ok() {
    // nested mapping (indent_mapping) + sequence value (indent_sequence)
    let node = parse_with_options(
        "a:\n  b:\n    c: 1\nd:\n  - 1\n",
        true,
        YamlSchema::Core,
        1000,
        DuplicateKeys::AsIs,
    )
    .unwrap();
    assert!(check_default_layout(
        &node,
        "a:\n  b:\n    c: 1\nd:\n  - 1\n"
    ));
}

#[test]
fn test_splice_gate_compact_item_layout_ok() {
    let node = parse_with_options(
        "- a: 1\n  b: 2\n",
        true,
        YamlSchema::Core,
        1000,
        DuplicateKeys::AsIs,
    )
    .unwrap();
    assert!(check_default_layout(&node, "- a: 1\n  b: 2\n"));
}

#[test]
fn test_splice_gate_sequence_bad_indent_rejected() {
    let node = parse_with_options(
        "a:\n   - 1\n",
        true,
        YamlSchema::Core,
        1000,
        DuplicateKeys::AsIs,
    )
    .unwrap();
    assert!(!check_default_layout(&node, "a:\n   - 1\n")); // dash at col 3 instead of indent_sequence=2
}

#[test]
fn test_splice_gate_flow_doc_eligible() {
    let node = parse_with_options(
        "{a: 1}\n",
        true,
        YamlSchema::Core,
        1000,
        DuplicateKeys::AsIs,
    )
    .unwrap();
    assert!(check_default_layout(&node, "{a: 1}\n")); // flow docs stay eligible (only flow *regions* fall back)
}
