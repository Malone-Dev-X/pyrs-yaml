use super::*;
use pyrs_ast::ast::{CustomNode, ScalarStyle};

#[test]
fn unicode_escape_followed_by_multibyte_char_errors_not_panics() {
    // The TOML sibling of the json `hex4` fix: `\uXXXX` / `\UXXXXXXXX` and
    // `\xHH` escape readers sliced `&self.text[pos..pos+width]`, which
    // panics on a non-char boundary when the escape is followed by a
    // multibyte char. Must reject cleanly instead of aborting. Two U+FEFF
    // after `\u` put the 4-byte read window inside the second FEFF.
    let uni = "a = \"\\u\u{feff}\u{feff}\"";
    assert!(matches!(from_toml(uni), Err(ParseError::Syntax { .. })));
    // `\x` (width 2): one FEFF after the escape straddles the 2-byte window.
    let byte = "a = \"\\x\u{feff}\"";
    assert!(matches!(from_toml(byte), Err(ParseError::Syntax { .. })));
}

#[test]
fn a_multibyte_run_is_copied_whole_and_the_bytes_that_ended_it_still_do() {
    // The basic-string scanner bulk-copies up to the next ASCII byte that needs a decision, so
    // a run of multi-byte characters arrives as one slice - as the whole value, as the tail
    // after an escape, and as the run that resumes right after one. The stop set is unchanged:
    // a control character or DEL directly after multi-byte text, a line terminator, and the
    // end of input are still clean rejections rather than content or a panic.
    let src = "a = \"héllo — 名前\"\nb = \"\\u00e9尾\"\nc = \"é\\t\\ttab\"\n";
    let ast = from_toml(src).unwrap();
    let CustomNode::Mapping { pairs, .. } = &ast else {
        panic!("{ast:?}");
    };
    let got: Vec<(String, String)> = pairs
        .iter()
        .map(|(k, v)| match (k, v) {
            (CustomNode::Scalar { value: k, .. }, CustomNode::Scalar { value: v, .. }) => {
                (k.to_string(), v.to_string())
            }
            _ => panic!("expected scalar pair"),
        })
        .collect();
    assert_eq!(
        got,
        vec![
            ("a".to_string(), "héllo — 名前".to_string()),
            ("b".to_string(), "é尾".to_string()),
            ("c".to_string(), "é\t\ttab".to_string()),
        ]
    );

    for bad in [
        "a = \"é\u{1}\"",
        "a = \"é\u{7f}\"",
        "a = \"é\n\"",
        "a = \"é",
    ] {
        assert!(
            matches!(from_toml(bad), Err(ParseError::Syntax { .. })),
            "{bad:?} parsed instead of rejecting"
        );
    }
}

/// Run `f` on a thread with a large stack so the recursion-limit tests
/// exercise the guard, not the runner's default 2 MiB test-thread stack.
/// Debug builds carry fat frames, so reaching the 1000-deep trip point
/// overflows the small default stack before the guard can fire; production
/// callers (main thread / the maturin extension) have an 8 MiB stack, so
/// the guard is the real backstop there. The oversized thread mirrors that.
///
/// A thread is a `std` object, so these two cases - and only these - exist on
/// one side of the feature split. The depth guard itself is `alloc`-only logic
/// and the same code runs under `default-features = false`; what the `no_std`
/// side does not get here is a *stack* to overflow, which is why it cannot be
/// the thing under test.
#[cfg(feature = "std")]
fn on_big_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(f)
        .expect("spawn big-stack thread")
        .join()
        .expect("big-stack thread panicked")
}

#[cfg(feature = "std")]
#[test]
fn deep_nesting_errors_instead_of_overflowing_the_stack() {
    // Regression for the TOML analogue of the #166 YAML merge stack
    // overflow: before the depth guard, a 5000-deep array aborted the
    // process (native stack overflow, exit 0xC00000FD). With the guard
    // it must return `MaxDepthExceeded` cleanly, not overflow.
    on_big_stack(|| {
        let src = format!("a = {}{}", "[".repeat(5000), "]".repeat(5000));
        let err = from_toml(&src).expect_err("over-nested array must be rejected");
        assert!(matches!(err, ParseError::MaxDepthExceeded(_)), "{err:?}");

        let inline = format!("a = {}1{}", "{b = ".repeat(5000), "}".repeat(5000));
        let err = from_toml(&inline).expect_err("over-nested inline table must be rejected");
        assert!(matches!(err, ParseError::MaxDepthExceeded(_)), "{err:?}");
    });
}

#[cfg(feature = "std")]
#[test]
fn within_depth_budget_parses() {
    // Comfortably within the 1000 budget: a 500-deep array parses on a
    // production-sized stack.
    on_big_stack(|| {
        let src = format!("a = {}{}", "[".repeat(500), "]".repeat(500));
        assert!(from_toml(&src).is_ok());
    });
}

#[test]
fn dotted_key_path_beyond_budget_errors_instead_of_overflowing() {
    // The iterative table-descent in `register_kv` builds a nested table per
    // dotted segment, so the `parse_value` funnel never counted it. Before
    // that path was bounded, a fuzz input of ~1100 dotted segments
    // (`a.b.b.…b = 1`) overflowed the native stack on a 2 MiB thread and
    // only aborted; on a big stack it parsed, and the writer re-spelled the
    // chain as an inline table the reader then refused — a round trip that
    // lost the document. Run on the default test thread (2 MiB) so an
    // overflow aborts the process rather than passing quietly; the guard
    // must answer with `MaxDepthExceeded` first.
    let over = format!("{} = 1\n", vec!["a"; 1100].join("."));
    let err = from_toml(&over).expect_err("over-nested dotted key must be rejected, not overflow");
    assert!(matches!(err, ParseError::MaxDepthExceeded(_)), "{err:?}");

    let way_over = format!("{} = 1\n", vec!["a"; 2000].join("."));
    let err = from_toml(&way_over).expect_err("far-over-nested dotted key must reject cleanly too");
    assert!(matches!(err, ParseError::MaxDepthExceeded(_)), "{err:?}");
}

#[test]
fn header_path_beyond_budget_errors_instead_of_overflowing() {
    // The sibling funnel: `register_header` descends from the root one table
    // per `[a.b.c]` segment, also iteratively, also uncounted until now.
    let path = vec!["a"; 1100].join(".");
    let src = format!("[{path}]\nx = 1\n");
    let err = from_toml(&src).expect_err("over-nested table header must be rejected");
    assert!(matches!(err, ParseError::MaxDepthExceeded(_)), "{err:?}");
}

#[test]
fn dotted_key_within_budget_round_trips_without_inflation() {
    // An accepted dotted path must survive a round trip: the old gap let the
    // writer re-spell the table chain as an inline table the reader refused,
    // so `parse -> emit -> parse` rejected a document `parse` had accepted.
    // Depth 300 is comfortably inside both the budget and the smallest test
    // thread stack, so this proves fidelity rather than the ceiling.
    let path = vec!["a"; 300].join(".");
    let src = format!("{path} = 1\n");
    let node = from_toml(&src).expect("within-budget dotted key must parse");
    let once = crate::to_toml(&node).expect("and emit");
    let again = from_toml(&once).expect("and re-parse the emission");
    let twice = crate::to_toml(&again).expect("and re-emit");
    assert_eq!(once, twice, "a within-budget dotted path is a fixed point");
}

#[test]
fn inline_dotted_key_beyond_budget_errors_instead_of_overflowing() {
    // `parse_inline_table` collects members as key paths and lays them out in
    // `nest_inline`, so a dotted member nests one table per segment without entering the
    // `parse_value` funnel or `register_kv`'s check. Unbounded, `t = { <1100> = 1 }`
    // parsed into a tree 1101 tables deep and the writer re-spelled it as nested inline
    // tables its own reader refused - fuzz crash-2a5ea394 panicked on that emission with
    // "max depth exceeded (max=1000)".
    let path = vec!["a"; 1100].join(".");
    let src = format!("t = {{ {path} = 1 }}\n");
    let err = from_toml(&src).expect_err("over-nested inline path must be rejected");
    assert!(matches!(err, ParseError::MaxDepthExceeded(_)), "{err:?}");
    // The guard is not a 1.1-only spelling: the 1.0 reader takes the same one-line form.
    let err = from_toml_v1_0(&src).expect_err("and the same under the 1.0 dialect");
    assert!(matches!(err, ParseError::MaxDepthExceeded(_)), "{err:?}");
}

#[test]
fn inline_dotted_paths_accumulate_across_nesting() {
    // Writing `{a.b = 1}` as `{a = {b = 1}}` pushes the value one level below the table
    // that held the path, so a nested inline table's budget has to count the paths
    // expanded above it. 600 + 600 segments inside `t` is 1201 tables in the emission
    // while each table's own path stays well inside 1000.
    let outer = vec!["a"; 600].join(".");
    let inner = vec!["b"; 600].join(".");
    let src = format!("t = {{ {outer} = {{ {inner} = 1 }} }}\n");
    let err = from_toml(&src).expect_err("the expanded chain exceeds the budget");
    assert!(matches!(err, ParseError::MaxDepthExceeded(_)), "{err:?}");
}

#[test]
fn inline_dotted_key_within_budget_round_trips() {
    // The sibling of `dotted_key_within_budget_round_trips_without_inflation`: the same
    // promise holds for a path a member writes, and 301 tables is comfortably inside
    // both the budget and the default test thread.
    let path = vec!["a"; 300].join(".");
    let src = format!("t = {{ {path} = 1 }}\n");
    let node = from_toml(&src).expect("within-budget inline path must parse");
    let once = crate::to_toml(&node).expect("and emit");
    let again = from_toml(&once).expect("and re-parse the emission");
    let twice = crate::to_toml(&again).expect("and re-emit");
    assert_eq!(once, twice, "a within-budget inline path is a fixed point");
}

#[cfg(feature = "std")]
#[test]
fn inline_dotted_key_at_the_budget_edge_still_round_trips() {
    // The accepted edge, measured the way the reader measures it: 999 segments under `t`
    // is exactly 1000 tables once the writer nests them, so the emission's re-parse lands
    // on the cap rather than past it. Big stack for the reason the sibling edge test names.
    on_big_stack(|| {
        let path = vec!["a"; 999].join(".");
        let src = format!("t = {{ {path} = 1 }}\n");
        let node = from_toml(&src).expect("at-edge inline path must parse");
        let once = crate::to_toml(&node).expect("and emit");
        let again = from_toml(&once).expect("the emission must re-parse");
        let twice = crate::to_toml(&again).expect("and re-emit");
        assert_eq!(once, twice, "the accepted inline edge is a fixed point");
    });
}

#[cfg(feature = "std")]
#[test]
fn dotted_key_at_the_budget_edge_still_round_trips() {
    // The accepted edge itself: a 999-segment path sits one below the
    // rejection boundary and must settle, not drift. It needs the big stack
    // because a legal ~1000-deep tree recurses in the conversion and writer
    // — the same budget-vs-native-stack residual the array tests already
    // acknowledge by running here (see `docs/dev/quality-ledger.md` `(hm)`).
    on_big_stack(|| {
        let path = vec!["a"; 999].join(".");
        let src = format!("{path} = 1\n");
        let node = from_toml(&src).expect("at-edge dotted key must parse");
        let once = crate::to_toml(&node).expect("and emit");
        let again = from_toml(&once).expect("the writer's spelling must re-parse");
        let twice = crate::to_toml(&again).expect("and re-emit");
        assert_eq!(
            once, twice,
            "the accepted edge is a fixed point, not a lost document"
        );
    });
}

#[test]
fn comment_only_document_keeps_its_note_on_the_root() {
    // A `# …` line with no following key used to drop on re-parse, so
    // the writer fixed point drifted (`# note` → parse → `` ). The
    // leftover standalone note now lands on the otherwise-empty root
    // table and survives a second emit unchanged.
    let node = from_toml("# only note\n").unwrap();
    let text = crate::to_toml(&node).unwrap();
    assert_eq!(text, "# only note\n");
    let again = crate::to_toml(&from_toml(&text).unwrap()).unwrap();
    assert_eq!(again, text);
}

fn parse_keys(node: &CustomNode) -> Vec<String> {
    let CustomNode::Mapping { pairs, .. } = node else {
        panic!("not a mapping");
    };
    pairs
        .iter()
        .map(|(k, _)| match k {
            CustomNode::Scalar { value, .. } => value.to_string(),
            _ => panic!("non-scalar key"),
        })
        .collect()
}

/// The value one key names inside a mapping. A dotted key's whole point is that its table sits
/// below the name, so these tests ask for a child by name and read as a failure whatever the
/// answer is not — a missing `type` under `animal` is the defect, not a `None` to branch on.
fn child<'a>(node: &'a CustomNode, name: &str) -> &'a CustomNode {
    let CustomNode::Mapping { pairs, .. } = node else {
        panic!("asked for `{name}` on a node that is not a mapping");
    };
    pairs
        .iter()
        .find(|(k, _)| matches!(k, CustomNode::Scalar { value, .. } if value.as_ref() == name))
        .map(|(_k, v)| v)
        .unwrap_or_else(|| panic!("no key `{name}` among {:?}", parse_keys(node)))
}

/// The text a scalar node carries, for the string-form tests that ask what a scanner kept.
fn scalar(node: &CustomNode) -> String {
    let CustomNode::Scalar { value, .. } = node else {
        panic!("asked for a scalar where the tree has something else");
    };
    value.to_string()
}

#[test]
fn parses_basic_kv_and_tables() {
    let ast = from_toml("a = 1\nb = \"hi\"\n[tbl]\nc = true\nd = 3.14\n").unwrap();
    assert_eq!(parse_keys(&ast), vec!["a", "b", "tbl"]);
}

#[test]
fn parses_array_of_tables() {
    let ast = from_toml("[[fruit]]\nname = \"apple\"\n[[fruit]]\nname = \"banana\"\n").unwrap();
    let CustomNode::Mapping { pairs, .. } = &ast else {
        unreachable!()
    };
    let fruit = pairs
        .iter()
        .find(|(k, _)| match k {
            CustomNode::Scalar { value, .. } => value.as_ref() == "fruit",
            _ => false,
        })
        .unwrap();
    let CustomNode::Sequence { items, .. } = &fruit.1 else {
        panic!("expected AOT sequence");
    };
    assert_eq!(items.len(), 2);
}

#[test]
fn parses_dotted_keys() {
    let ast = from_toml("a.b.c = 1\nx.y = 2\n").unwrap();
    assert_eq!(parse_keys(&ast), vec!["a", "x"]);
}

#[test]
fn parses_inline_table() {
    let ast = from_toml("point = { x = 1, y = 2 }\n").unwrap();
    let CustomNode::Mapping { pairs, .. } = &ast else {
        unreachable!()
    };
    let v = pairs.iter().next().unwrap().1;
    assert!(matches!(
        v,
        CustomNode::Mapping {
            flow_style: true,
            ..
        }
    ));
}

#[test]
fn an_inline_table_dotted_key_names_a_path_not_a_key_with_a_dot() {
    // `animal = { type.name = "pug" }` is the TOML spec's own example of the form, and it is the
    // shape `valid/spec-1.0.0/inline-table-0.toml` asserts. Keeping `type.name` as one key text
    // instead of a table both disagreed with the spec and collapsed this document onto the shape
    // of `animal = { "type.name" = "pug" }`, which says something different.
    let ast = from_toml("animal = { type.name = \"pug\" }\n").unwrap();
    let animal = child(&ast, "animal");
    assert_eq!(parse_keys(animal), vec!["type"]);
    assert_eq!(parse_keys(child(animal, "type")), vec!["name"]);
}

#[test]
fn sibling_dotted_members_of_an_inline_table_share_the_one_table_they_name() {
    let ast = from_toml("t = { a.b = 1, x = 2, a.c = 3 }\n").unwrap();
    let t = child(&ast, "t");
    assert_eq!(parse_keys(t), vec!["a", "x"]);
    assert_eq!(parse_keys(child(t, "a")), vec!["b", "c"]);
}

#[test]
fn a_quoted_dotted_key_stays_one_key() {
    // The other half of the distinction the fix opens: quotes put the dot inside the name, so
    // this document must stay one key and must not be read as the path it now spells.
    let ast = from_toml("t = { \"a.b\" = 1 }\n").unwrap();
    assert_eq!(parse_keys(child(&ast, "t")), vec!["a.b"]);
}

#[test]
fn a_deep_inline_dotted_key_nests_every_level_it_names() {
    let ast = from_toml("t = { a.b.c.d = 1 }\n").unwrap();
    let mut node = child(&ast, "t");
    for name in ["a", "b", "c"] {
        node = child(node, name);
    }
    assert_eq!(parse_keys(node), vec!["d"]);
}

#[test]
fn the_last_three_quotes_of_a_run_close_a_literal_multiline_string() {
    // A literal multi-line string that ends in `'` is written with extra quotes ahead of the
    // closing delimiter, and only the last three of the run close it: `''''one quote''''` is
    // `'one quote'`, and the five-quote tail below is `''`. Slicing at the FIRST `'''` match
    // and stepping over the rest ate that tail — the corpus files
    // `valid/string/multiline-quotes` (`lit_one`) and `valid/string/raw-multiline`
    // (`this-str-has-apostrophes`) were the evidence.
    let one = from_toml("lit = ''''one quote''''\n").unwrap();
    assert_eq!(scalar(child(&one, "lit")), "'one quote'");
    let two = from_toml("lit = '''a'''''\n").unwrap();
    assert_eq!(scalar(child(&two, "lit")), "a''");
    // The control: a run of exactly three closes, and nothing is left to hand back.
    let plain = from_toml("lit = '''a'''\n").unwrap();
    assert_eq!(scalar(child(&plain, "lit")), "a");
}

#[test]
fn an_escaped_backslash_at_the_end_of_a_line_is_content_not_a_continuation() {
    // `\\` is an escaped backslash, so the break that follows it belongs to the string; only an
    // unescaped backslash at line end swallows the break and the indent after it. The old test
    // looked one byte past the first backslash, saw the break behind the second one, and ate the
    // newline — `valid/string/multiline`'s `escape-bs-1`.
    let escaped = from_toml("a = \"\"\"x \\\\\nb\"\"\"\n").unwrap();
    assert_eq!(scalar(child(&escaped, "a")), "x \\\nb");
    // The control that must keep working: a lone backslash at line end is a continuation.
    let continued = from_toml("a = \"\"\"x \\\n   b\"\"\"\n").unwrap();
    assert_eq!(scalar(child(&continued, "a")), "x b");
}

#[test]
fn a_deep_header_leaves_the_super_table_it_passed_through_open() {
    // A header's walk only closes the table it names, never the ones it passes through, so the
    // super-table `[x.y.z.w]` implied stays open: `[x]` below it is TOML 1.1's legal
    // super-table re-opening, which is the corpus file `valid/table/without-super.toml`.
    let ast = from_toml("[x.y.z.w]\nk = 1\n[x]\nj = 2\n").unwrap();
    assert_eq!(parse_keys(&ast), vec!["x"]);
    let x = child(&ast, "x");
    assert_eq!(parse_keys(x), vec!["y", "j"]);
}

#[test]
fn a_key_whose_name_contains_a_dot_is_not_the_deeper_path() {
    // `[a."b.c"]` and `[a.b.c]` join to the same text, which is how the header bookkeeping came
    // to refuse one of them as a duplicate of the other — the same conflation the inline-table
    // fix removed, in `[header]` form. `valid/table/names.toml` is the corpus case.
    let ast = from_toml("[a.b.c]\nx = 1\n[a.\"b.c\"]\ny = 2\n").unwrap();
    let a = child(&ast, "a");
    assert_eq!(parse_keys(a), vec!["b", "b.c"]);
    assert_eq!(parse_keys(child(a, "b")), vec!["c"]);
    assert_eq!(scalar(child(child(a, "b.c"), "y")), "2");
}

#[test]
fn a_header_under_an_array_of_tables_belongs_to_the_element_it_was_written_in() {
    // `[[a.b]]` / `[a.b.c]` twice is two tables, one per array element
    // (`valid/table/array-table-array.toml`): the header walks into the element it was written
    // under, so the sub-table it names belongs to that element and its sibling's of the same
    // name is a different table. Writing it twice inside one element is the other half, and the
    // duplicate TOML forbids.
    let ast =
        from_toml("[[a.b]]\n[a.b.c]\nd = \"val0\"\n[[a.b]]\n[a.b.c]\nd = \"val1\"\n").unwrap();
    let a = child(&ast, "a");
    let CustomNode::Sequence { items, .. } = child(a, "b") else {
        panic!("`a.b` is not an array of tables");
    };
    assert_eq!(items.len(), 2);
    for (i, item) in items.iter().enumerate() {
        let c = child(item, "c");
        assert_eq!(scalar(child(c, "d")), format!("val{i}"));
    }
    assert!(
        matches!(
            from_toml("[[a.b]]\n[a.b.c]\nd = 1\n[a.b.c]\ne = 2\n"),
            Err(ParseError::Syntax { .. })
        ),
        "a repeated header inside one array element was accepted"
    );
}

#[test]
fn a_table_a_dotted_key_created_stays_closed_to_a_later_header() {
    // The first two are the bit on the table: `[fruit.apple.taste]` ends on a table a dotted key
    // created, and the corpus insists it stays refused
    // (`invalid/table/duplicate-key-05.toml`, `redefine-03.toml`). The third is the plain
    // duplicate over a header's own table, refused by the walk reaching an `Explicit`.
    for src in [
        "[fruit]\napple.taste.sweet = true\n[fruit.apple.taste]\n",
        "[t1]\nt2.t3.v = 0\n[t1.t2.t3]\n",
        "[a.b.c]\nx = 1\n[a.b.c]\ny = 2\n",
    ] {
        assert!(
            matches!(from_toml(src), Err(ParseError::Syntax { .. })),
            "accepted: {src}"
        );
    }
}

#[test]
fn an_inline_table_still_refuses_a_member_that_extends_a_finished_path() {
    // The nesting is built on top of this rejection: a level walked here is always one a dotted
    // member opened, never an existing value the path would have to overwrite.
    for src in [
        "a = { x = 1, x.y = 2 }",
        "a = { x.y = 1, x = 2 }",
        "a = { x.y = 1, x.y.z = 2 }",
        "a = { b = { c = 1 }, b.d = 2 }",
    ] {
        let outcome = from_toml(src);
        assert!(
            matches!(outcome, Err(ParseError::Syntax { .. })),
            "{src} was accepted"
        );
    }
}

#[test]
fn a_nested_inline_table_writes_back_and_reads_as_the_same_data() {
    // The writer's own shape for the path it was handed (`a = {b = {c = 1}}`) differs from the
    // source spelling, which is what `a.b.c = 1` at table level already does; the claim pinned
    // here is that the data survives, because that is the claim the flat key used to break.
    let src = "animal = { type.name = \"pug\" }\n";
    let ast = from_toml(src).unwrap();
    let text = crate::writer::to_toml(&ast).unwrap();
    let back = from_toml(&text).unwrap();
    assert_eq!(back, ast);
    assert_eq!(parse_keys(child(&back, "animal")), vec!["type"]);
}

#[test]
fn parses_string_variants() {
    let src = "b = \"x\\ty\"\nl = 'x\\y'\nm = \"\"\"a\\\n b\"\"\"\nml = '''\nline1\nline2'''\n";
    let _ast = from_toml(src).unwrap();
}

#[test]
fn rejects_duplicate_keys() {
    let e = from_toml("a = 1\na = 2\n").unwrap_err();
    let ParseError::Syntax { message, .. } = e else {
        panic!("expected Syntax");
    };
    assert!(message.contains("duplicate"), "{message}");
}

#[test]
fn rejects_reopened_explicit_table() {
    let e = from_toml("[a]\n[a]\n").unwrap_err();
    assert!(format!("{e:?}").contains("duplicate table header"));
}

#[test]
fn the_time_of_day_ranges_are_decided_by_the_parser() {
    // The corpus asks the same claim in three shapes - `invalid/datetime/hour-over`,
    // `invalid/local-datetime/hour-over` and `invalid/local-time/hour-over`, each written as
    // `24:00:00` - and the engine used to answer none of them: the scalar text went to the
    // host's `datetime`/`time` constructor, which raised `ValueError` through CPython 3.13 and
    // parses the spelling on 3.14+. Refusing them here is what makes the reject rate a property
    // of the parser alone rather than of whichever interpreter loaded the document.
    for src in [
        "d = 2006-01-01T24:00:00-00:00\n",
        "d = 2006-01-01T24:00:00\n",
        "d = 24:00:00\n",
        "d = 2006-01-01T00:60:00-00:00\n",
        "d = 00:60:00\n",
        "d = 2006-01-01T00:00:61-00:00\n",
        "d = 00:00:61\n",
    ] {
        assert!(
            matches!(from_toml(src), Err(ParseError::Syntax { .. })),
            "accepted: {src}"
        );
    }
    // One inside each bound stays legal, including the second field's leap-second allowance
    // (`00-60` in the grammar comment). Which instant a `60` may sit at is a calendar rule the
    // corpus does not test, so it is not policed here either.
    for src in [
        "d = 2006-01-01T23:59:59-00:00\n",
        "d = 23:59:59\n",
        "d = 00:00:60\n",
        "d = 2006-01-01T00:59:00\n",
    ] {
        assert!(from_toml(src).is_ok(), "refused: {src}");
    }
}

#[test]
fn a_literal_multiline_string_cannot_hold_three_apostrophes() {
    // PR #464 made the closing delimiter the LAST three quotes of the run, which is what lets
    // `''''one quote''''` read back with its tail. Seen from the other side, that same rule
    // means at most two may precede it: a third would put `'''` in the content, and the first
    // such triple is what closes the string. `invalid/string/literal-multiline-quotes-01` is a
    // run of 6, `-02` a run of 20.
    for src in [
        "a = '''6 apostrophes: ''''''\n",
        "a = '''15 apostrophes: ''''''''''''''''''\n",
    ] {
        assert!(
            matches!(from_toml(src), Err(ParseError::Syntax { .. })),
            "accepted: {src}"
        );
    }
    for (src, want) in [
        ("a = ''''one quote''''\n", "'one quote'"),
        ("a = '''''two quotes'''''\n", "''two quotes''"),
    ] {
        let ast = from_toml(src).unwrap();
        assert_eq!(scalar(child(&ast, "a")), want, "mis-split: {src}");
    }
}

#[test]
fn a_basic_multiline_string_cannot_hold_three_quotes() {
    // The same bound on the escaping form, and the escaped-quote case is what separates the two
    // scanners: `\"` is consumed as an escape, so the run that follows it is shorter than the
    // text suggests, and `escaped = """lol\""""""` (valid, value `lol"""`) must not be refused.
    // `invalid/string/multiline-quotes-01` is `"""6 quotes: """"""`.
    assert!(
        matches!(
            from_toml("a = \"\"\"6 quotes: \"\"\"\"\"\"\n"),
            Err(ParseError::Syntax { .. })
        ),
        "accepted a run of six raw quotes"
    );
    for (src, want) in [
        ("a = \"\"\"\"one quote\"\"\"\"\n", "\"one quote\""),
        ("a = \"\"\"\"\"two quotes\"\"\"\"\"\n", "\"\"two quotes\"\""),
        ("a = \"\"\"lol\\\"\"\"\"\"\"\n", "lol\"\"\""),
    ] {
        let ast = from_toml(src).unwrap();
        assert_eq!(scalar(child(&ast, "a")), want, "mis-split: {src}");
    }
}

#[test]
fn an_escape_before_a_break_is_content_unless_nothing_follows_it() {
    // The continuation test starts at the escape letter, not one byte past it. Starting
    // after the letter made every single-character escape at the end of a line look like
    // a line-ending backslash: `\r` then a break decoded as a bare `r`, and the writer's
    // own `"""x\r\ny"""` therefore re-read as `xr\ny` and settled only on the next round
    // (libFuzzer `toml_roundtrip` crash-60b1bd77).
    for (src, want) in [
        ("a = \"\"\"x\\r\ny\"\"\"\n", "x\r\ny"),
        ("a = \"\"\"x\\t\ny\"\"\"\n", "x\t\ny"),
        ("a = \"\"\"x\\  \ny\"\"\"\n", "xy"),
    ] {
        let ast = from_toml(src).unwrap();
        assert_eq!(scalar(child(&ast, "a")), want, "mis-read: {src}");
    }
}

#[test]
fn datetime_forms_carry_distinct_tags() {
    let ast = from_toml(
        "a = 1979-05-27T07:32:00Z\nb = 1979-05-27T07:32:00\nc = 1979-05-27\nd = 07:32:00\n",
    )
    .unwrap();
    let CustomNode::Mapping { pairs, .. } = &ast else {
        unreachable!()
    };
    let tags: Vec<String> = pairs
        .iter()
        .map(|(_, v)| v.tag().map(|t| t.to_string()).unwrap_or_default())
        .collect();
    // A date and a datetime share YAML's one temporal tag and the load path forks on the text,
    // so the three datetime shapes all arrive as `!!timestamp`; a bare time is the local
    // exception, because `time.fromisoformat` needs naming and YAML defines no tag for it.
    assert_eq!(
        tags,
        vec!["!!timestamp", "!!timestamp", "!!timestamp", "!time"]
    );
}

#[test]
fn i64_lower_bound_negative_integer_is_accepted() {
    // TOML's i64 range is asymmetric: -2^63 is legal. A magnitude-then-
    // negate flow overflows because 9223372036854775808 does not fit i64
    // (found by the Python-side Hypothesis dialect fuzz, PR #172 follow-up).
    let ast = from_toml("lo = -9223372036854775808\nhi = 9223372036854775807\n").unwrap();
    let CustomNode::Mapping { pairs, .. } = &ast else {
        unreachable!()
    };
    let vals: Vec<&str> = pairs
        .values()
        .map(|v| match v {
            CustomNode::Scalar { value, .. } => value.as_ref(),
            _ => unreachable!(),
        })
        .collect();
    assert_eq!(vals, vec!["-9223372036854775808", "9223372036854775807"]);
    // One past the lower bound stays a clean rejection, not a panic.
    assert!(from_toml("lo = -9223372036854775809\n").is_err());
    // ...and so does one past the upper bound.
    assert!(from_toml("hi = 9223372036854775808\n").is_err());
}

#[test]
fn integers_in_every_radix() {
    let ast = from_toml("d = 42\nh = 0xDEADBEEF\no = 0o01234567\nb = 0b11010110\nu = 5_349_221\n")
        .unwrap();
    let CustomNode::Mapping { pairs, .. } = &ast else {
        unreachable!()
    };
    for (_, v) in pairs {
        assert!(matches!(
            v,
            CustomNode::Scalar {
                style: ScalarStyle::Plain,
                ..
            }
        ));
    }
}

#[test]
fn binary_spelling_reaches_the_hub_under_an_int_tag() {
    // YAML Core has no `0b` lexeme, so an untagged `0b1010` plain scalar
    // re-resolves to a string. The projection keeps the spelling and states
    // the type instead; hex and octal need no such fence because Core reads
    // them back as integers and a tag would only change the hub text.
    let observed = |src: &str| -> (String, Option<(String, String)>) {
        let ast = from_toml(src).unwrap();
        let CustomNode::Mapping { pairs, .. } = &ast else {
            unreachable!()
        };
        let (_, v) = pairs.iter().next().unwrap();
        let CustomNode::Scalar { value, .. } = v else {
            unreachable!()
        };
        (
            value.to_string(),
            v.tag().map(|t| (t.handle.clone(), t.suffix.clone())),
        )
    };
    assert_eq!(
        observed("b = 0b1010\n"),
        (
            "0b1010".to_string(),
            Some(("!!".to_string(), "int".to_string()))
        )
    );
    assert_eq!(
        observed("h = 0xDEADBEEF\n"),
        ("0xDEADBEEF".to_string(), None)
    );
    assert_eq!(observed("o = 0o755\n"), ("0o755".to_string(), None));
    assert_eq!(observed("d = 42\n"), ("42".to_string(), None));
}

#[test]
fn decimal_spellings_reach_the_hub_word_for_word() {
    // `_` and an explicit `+` are legal TOML, so the token text is kept. The
    // hub states the type only when YAML Core would not read the same text as
    // the same integer: `+5` and `0x1f` resolve on their own, `1_000` and a
    // signed radix do not.
    let observed = |src: &str| -> (String, Option<(String, String)>) {
        let ast = from_toml(src).unwrap();
        let CustomNode::Mapping { pairs, .. } = &ast else {
            unreachable!()
        };
        let (_, v) = pairs.iter().next().unwrap();
        let CustomNode::Scalar { value, .. } = v else {
            unreachable!()
        };
        (
            value.to_string(),
            v.tag().map(|t| (t.handle.clone(), t.suffix.clone())),
        )
    };
    let int = || Some(("!!".to_string(), "int".to_string()));
    assert_eq!(observed("v = +5\n"), ("+5".to_string(), None));
    assert_eq!(observed("v = 0x1f\n"), ("0x1f".to_string(), None));
    assert_eq!(observed("v = 1_000\n"), ("1_000".to_string(), int()));
    assert_eq!(observed("v = -1_000\n"), ("-1_000".to_string(), int()));
    assert_eq!(observed("v = 0o1_7\n"), ("0o1_7".to_string(), int()));
    assert_eq!(
        observed("v = 0b1101_0110\n"),
        ("0b1101_0110".to_string(), int())
    );
    // A canonical decimal has no text to preserve.
    assert_eq!(observed("v = 1000\n"), ("1000".to_string(), None));
}

#[test]
fn the_fence_reaches_values_inside_a_container() {
    // The projection is one function, so an array or inline-table member
    // gets the same answer as a top-level pair. The inline table keeps the
    // inline form: a reader marks `inline = { .. }` flow and only a `[inline]`
    // header block, so the first emission is already the fixed point rather
    // than the second one after a rewrite to a section.
    let src = "arr = [0b10, 0x1F]\ninline = { b = 0b11, d = 7 }\n";
    let once = crate::to_toml(&from_toml(src).unwrap()).unwrap();
    assert_eq!(once, "arr = [0b10, 0x1F]\ninline = {b = 0b11, d = 7}\n");
    assert_eq!(once, crate::to_toml(&from_toml(&once).unwrap()).unwrap());
}

#[test]
fn floats_special_forms() {
    let _ast = from_toml("a = inf\nb = -inf\nc = nan\nd = 1e10\ne = -3.14e-2\n").unwrap();
}

// ------ TOML 1.1.0 (PR #116) ----------------------------------------------

#[test]
fn v1_1_accepts_multiline_inline_table() {
    // A1: inline tables may span lines when the parser runs under
    // V1_1. Members remain in insertion order and surface as a
    // nested Mapping just like their single-line siblings.
    let src = "tbl = {\n  a = 1,\n  b = 2,\n}\n";
    let ast = from_toml(src).unwrap();
    let CustomNode::Mapping { pairs, .. } = &ast else {
        unreachable!()
    };
    let (_, val) = pairs.iter().next().unwrap();
    let CustomNode::Mapping { pairs: inner, .. } = val else {
        panic!("expected inline mapping, got {val:?}")
    };
    assert_eq!(inner.len(), 2);
}

#[test]
fn v1_1_accepts_trailing_comma_in_inline_table() {
    // A1: the trailing `,` before `}` is valid TOML 1.1.
    let src = "p = { x = 1, y = 2, }\n";
    let ast = from_toml(src).unwrap();
    let CustomNode::Mapping { pairs, .. } = &ast else {
        unreachable!()
    };
    assert_eq!(pairs.len(), 1);
}

#[test]
fn v1_0_rejects_trailing_comma_in_inline_table() {
    // Dialect gate: the same source is a syntax error under V1_0.
    let src = "p = { x = 1, y = 2, }\n";
    let err = from_toml_v1_0(src).unwrap_err();
    assert!(
        matches!(&err, ParseError::Syntax { message, .. } if message.contains("TOML parse error")),
        "expected Syntax, got {err:?}"
    );
}

#[test]
fn v1_1_accepts_byte_escape_x_hh() {
    // A2: `\xHH` covers codepoints 0x00..=0xFF. Two hex digits,
    // exactly one byte appended.
    let src = "null = \"nul:\\x00\"\nletter_a = \"a:\\x61\"\n";
    let ast = from_toml(src).unwrap();
    let CustomNode::Mapping { pairs, .. } = &ast else {
        unreachable!()
    };
    let mut seen_a = false;
    for (k, v) in pairs {
        if let CustomNode::Scalar { value, .. } = k
            && &**value == "letter_a"
        {
            let CustomNode::Scalar { value, .. } = v else {
                unreachable!()
            };
            assert_eq!(&**value, "a:a");
            seen_a = true;
        }
    }
    assert!(seen_a, "letter_a pair not found");
}

#[test]
fn v1_1_accepts_escape_e() {
    // A3: `\e` is U+001B (ESC). Commonly used with ANSI CSI
    // sequences (`"\e["`).
    let src = "csi = \"\\e[\"\n";
    let ast = from_toml(src).unwrap();
    let CustomNode::Mapping { pairs, .. } = &ast else {
        unreachable!()
    };
    let (_, v) = pairs.iter().next().unwrap();
    let CustomNode::Scalar { value, .. } = v else {
        unreachable!()
    };
    assert_eq!(&**value, "\u{1b}[");
}

#[test]
fn v1_0_rejects_escape_x_and_e() {
    // Dialect gate: `\x41` and `\e` are unknown escapes in TOML
    // 1.0 and must fall through to the standard error path.
    for src in ["a = \"\\x41\"\n", "a = \"\\e\"\n"] {
        let err = from_toml_v1_0(src).unwrap_err();
        assert!(
            matches!(&err, ParseError::Syntax { message, .. } if message.contains("invalid escape")),
            "expected invalid-escape Syntax, got {err:?}"
        );
    }
}

#[test]
fn v1_1_accepts_optional_seconds_in_time_and_datetime() {
    // A4: `HH:MM` is valid time / date-time under TOML 1.1.
    let src = "t = 14:15\ndt = 2010-02-03 14:15\n";
    let ast = from_toml(src).unwrap();
    let CustomNode::Mapping { pairs, .. } = &ast else {
        unreachable!()
    };
    assert_eq!(pairs.len(), 2);
    // Exact spellings ride through unchanged in the scalar text.
    let texts: Vec<String> = pairs
        .iter()
        .filter_map(|(_, v)| {
            if let CustomNode::Scalar { value, .. } = v {
                Some(value.to_string())
            } else {
                None
            }
        })
        .collect();
    assert!(texts.contains(&"14:15".to_string()), "{texts:?}");
    assert!(texts.contains(&"2010-02-03 14:15".to_string()), "{texts:?}");
}

#[test]
fn v1_0_rejects_missing_seconds() {
    // Dialect gate: the same source without seconds is a syntax
    // error under V1_0.
    for src in ["t = 14:15\n", "dt = 2010-02-03 14:15\n"] {
        let err = from_toml_v1_0(src).unwrap_err();
        assert!(
            matches!(&err, ParseError::Syntax { .. }),
            "expected Syntax, got {err:?}"
        );
    }
}

/// All four string scanners ask one question through `body_end`, so the vector's answer is
/// pinned against an inline restatement of each stop set at every offset of a corpus holding
/// every byte value. A stop byte the vector misses widens what a body accepts; one it invents
/// refuses content the dialect allows.
#[test]
fn every_string_scanner_answers_where_the_byte_scan_would() {
    let mut source: Vec<u8> = (0..=0xffu8).collect();
    source.extend_from_slice("一二三😀".as_bytes());
    source.extend_from_slice(&[b'x'; 40]);

    let oracle = |bytes: &[u8], pos: usize, quote: u8, slash: bool, multi: bool| {
        let refused = |b: u8| b == 0x7f || (b <= 0x1f && b != b'\t' && !(multi && b == b'\n'));
        let mut i = pos;
        while i < bytes.len() {
            let b = bytes[i];
            if b == quote || refused(b) || (slash && b == b'\\') {
                return i;
            }
            i += 1;
        }
        bytes.len()
    };

    for pos in 0..=source.len() {
        for (label, got, want) in [
            (
                "single-line basic",
                body_end::<b'"', true, false>(&source, pos),
                oracle(&source, pos, b'"', true, false),
            ),
            (
                "single-line literal",
                body_end::<b'\'', false, false>(&source, pos),
                oracle(&source, pos, b'\'', false, false),
            ),
            (
                "multiline basic",
                body_end::<b'"', true, true>(&source, pos),
                oracle(&source, pos, b'"', true, true),
            ),
            (
                "multiline literal",
                body_end::<b'\'', false, true>(&source, pos),
                oracle(&source, pos, b'\'', false, true),
            ),
        ] {
            assert_eq!(got, want, "the {label} scan differs at offset {pos}");
        }
    }
}

/// `next_cr` replaced only the search inside the whole-document carriage-return walk, so it has
/// to name the same candidate byte the walk would have inspected - including a CR that is the
/// last byte of the input, where the pairing question has no next byte to read.
#[test]
fn the_cr_search_names_the_byte_the_walk_would_reach() {
    let mut source: Vec<u8> = Vec::new();
    for i in 0..70usize {
        source.push(if i % 7 == 0 {
            b'\r'
        } else if i % 3 == 0 {
            b'\n'
        } else {
            b'a'
        });
    }
    let scalar = |pos: usize| {
        let mut i = pos;
        while i < source.len() && source[i] != b'\r' {
            i += 1;
        }
        i
    };
    for pos in 0..=source.len() {
        assert_eq!(
            next_cr(&source, pos),
            scalar(pos),
            "CR search differs at {pos}"
        );
    }
    assert_eq!(next_cr(b"ab\r", 0), 2);
    assert_eq!(next_cr(b"abcd", 0), 4);
    assert!(
        from_toml("a = 1\r").is_err(),
        "a trailing bare CR was accepted"
    );
}

/// A quote run is where a first-match scan could part from the shipped rule, so the closing
/// delimiters are placed at every offset across a vector boundary: the last three quotes still
/// close, the one before them still comes back as content, and a run of six is still refused.
#[test]
fn a_quote_run_closes_the_same_way_at_every_offset_across_a_vector() {
    for pad in 0..40usize {
        let filler = "y".repeat(pad);

        let basic = format!("a = \"\"\"{filler}\"\"\"\"\n");
        assert_eq!(
            scalar(child(&from_toml(&basic).unwrap(), "a")),
            format!("{filler}\""),
            "pad {pad}: a basic multiline run of four lost its content quote"
        );

        let lit = format!("a = '''{filler}''''\n");
        assert_eq!(
            scalar(child(&from_toml(&lit).unwrap(), "a")),
            format!("{filler}'"),
            "pad {pad}: a literal multiline run of four lost its content quote"
        );

        let too_many = format!("a = \"\"\"{filler}\"\"\"\"\"\"\n");
        assert!(
            matches!(from_toml(&too_many), Err(ParseError::Syntax { .. })),
            "pad {pad}: accepted a run of six raw quotes"
        );
    }
}

/// The dispatch decides by `target_arch`, so on an x86 CI the scalar loop only ever sees the
/// last partial vector - yet that loop is the whole answer the aarch64 wheels ship. Ask both the
/// same questions over a body that crosses the boundary, for every instantiation the readers
/// use, and require the same index from each.
#[test]
#[cfg(target_arch = "x86_64")]
fn the_scalar_body_scan_answers_what_the_vector_answers() {
    fn agree<const QUOTE: u8, const SLASH: bool, const MULTI: bool>(bytes: &[u8], what: &str) {
        for pos in [0usize, 1, 7, 15, 16, 17, 31, 33, 63, 64, 79, 80] {
            let pos = pos.min(bytes.len());
            assert_eq!(
                body_end_scalar::<QUOTE, SLASH, MULTI>(bytes, pos),
                body_end_sse2::<QUOTE, SLASH, MULTI>(bytes, pos),
                "{what} from {pos}: {bytes:?}"
            );
        }
    }
    fn sweep<const QUOTE: u8, const SLASH: bool, const MULTI: bool>(name: &str) {
        // 'a' is content in every TOML string kind, so a stop is only ever caused by the byte
        // placed - including the tab and the newline a multi-line body copies through.
        let mut body = vec![b'a'; 80];
        agree::<QUOTE, SLASH, MULTI>(&body, &format!("{name}: unbroken run"));
        for offset in [0usize, 1, 7, 14, 15, 16, 17, 31, 32, 47, 63, 64, 79] {
            for value in 0u8..=255 {
                body[offset] = value;
                agree::<QUOTE, SLASH, MULTI>(
                    &body,
                    &format!("{name}: byte {value:#04x} at {offset}"),
                );
                body[offset] = b'a';
            }
        }
        for offset in 0..=77 {
            body[offset] = 0xE2;
            body[offset + 1] = 0x82;
            body[offset + 2] = 0xAC;
            agree::<QUOTE, SLASH, MULTI>(&body, &format!("{name}: multi-byte at {offset}"));
            body[offset..offset + 3].fill(b'a');
        }
    }
    sweep::<b'"', true, false>("basic");
    sweep::<b'"', true, true>("multiline basic");
    sweep::<b'\'', false, true>("literal multiline");
    sweep::<b'\'', false, false>("literal");
}
