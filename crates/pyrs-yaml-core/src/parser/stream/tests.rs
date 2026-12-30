use super::*;
use alloc::string::ToString;

#[test]
fn test_stream_start_and_end() {
    let events = parse_stream("hello").unwrap();
    assert!(!events.is_empty());
    assert!(matches!(
        &events[0].event_type,
        StreamEventType::StreamStart
    ));
    assert!(matches!(
        events.last().unwrap().event_type,
        StreamEventType::StreamEnd
    ));
}

/// What the `stream_medium` scenario is priced against: a scalar that needs no decode carries
/// the source's own bytes, and `into_owned` is the step that crosses a boundary which cannot
/// hold the borrow. Reintroducing a per-scalar copy here fails this test by name.
#[test]
fn a_plain_scalar_borrows_the_source_and_a_decoded_one_owns_its_text() {
    let src = "plain: 1\nquoted: \"a\\nb\"\n";
    let source_range = src.as_ptr() as usize..src.as_ptr() as usize + src.len();
    let events = parse_stream(src).unwrap();

    let scalar_of = |wanted: &str| {
        events.iter().find_map(|event| match &event.event_type {
            StreamEventType::Scalar { value, .. } if &**value == wanted => Some(value),
            _ => None,
        })
    };

    let plain = scalar_of("plain").expect("the plain key is in the stream");
    assert!(
        matches!(plain, std::borrow::Cow::Borrowed(_)),
        "a plain scalar must not be copied out of the source"
    );
    assert!(
        source_range.contains(&(plain.as_ptr() as usize)),
        "the borrowed scalar must point into the source it was parsed from"
    );

    // granit decodes an escaped double-quoted value, so that one owns its text already.
    assert!(matches!(
        scalar_of("a\nb").expect("the escaped value is in the stream"),
        std::borrow::Cow::Owned(_)
    ));

    // Detaching keeps the text: what the `#[pyclass]` boundary needs and nothing else pays.
    let owned: Vec<_> = events.into_iter().map(StreamEvent::into_owned).collect();
    let detached = owned
        .iter()
        .find_map(|event| match &event.event_type {
            StreamEventType::Scalar { value, .. } if &**value == "plain" => Some(value),
            _ => None,
        })
        .expect("the key survives the detach");
    assert!(matches!(detached, std::borrow::Cow::Owned(_)));
}

#[test]
fn test_stream_simple_scalar() {
    let events = parse_stream("hello").unwrap();
    let scalar = events
        .iter()
        .find(|e| matches!(&e.event_type, StreamEventType::Scalar { .. }));
    assert!(scalar.is_some());
    if let StreamEventType::Scalar {
        value,
        style,
        anchor,
        tag,
    } = &scalar.unwrap().event_type
    {
        assert_eq!(value, "hello");
        assert_eq!(style, &ScalarStyle::Plain);
        assert!(anchor.is_none());
        assert!(tag.is_none());
    }
}

#[test]
fn test_stream_mapping() {
    let events = parse_stream("key: value").unwrap();
    let mapping_starts: Vec<&StreamEvent> = events
        .iter()
        .filter(|e| matches!(&e.event_type, StreamEventType::MappingStart { .. }))
        .collect();
    assert_eq!(mapping_starts.len(), 1);
    let mapping_ends: Vec<&StreamEvent> = events
        .iter()
        .filter(|e| matches!(&e.event_type, StreamEventType::MappingEnd))
        .collect();
    assert_eq!(mapping_ends.len(), 1);
}

#[test]
fn test_stream_sequence() {
    let events = parse_stream("- item1\n- item2").unwrap();
    let seq_starts: Vec<&StreamEvent> = events
        .iter()
        .filter(|e| matches!(&e.event_type, StreamEventType::SequenceStart { .. }))
        .collect();
    assert_eq!(seq_starts.len(), 1);
    let seq_ends: Vec<&StreamEvent> = events
        .iter()
        .filter(|e| matches!(&e.event_type, StreamEventType::SequenceEnd))
        .collect();
    assert_eq!(seq_ends.len(), 1);
}

#[test]
fn test_stream_scalar_with_anchor() {
    let events = parse_stream("key: &anchor value").unwrap();
    let scalars: Vec<&StreamEvent> = events
        .iter()
        .filter(|e| matches!(&e.event_type, StreamEventType::Scalar { .. }))
        .collect();
    // The value scalar (with anchor) is the second scalar
    assert!(scalars.len() >= 2);
    if let StreamEventType::Scalar { anchor, .. } = &scalars[1].event_type {
        assert!(anchor.is_some());
        assert_eq!(anchor.as_deref(), Some("anchor"));
    }
}

#[test]
fn test_stream_scalar_with_tag() {
    let events = parse_stream("key: !!str value").unwrap();
    let scalars: Vec<&StreamEvent> = events
        .iter()
        .filter(|e| matches!(&e.event_type, StreamEventType::Scalar { .. }))
        .collect();
    // The value scalar (with tag) is the second scalar
    assert!(scalars.len() >= 2);
    if let StreamEventType::Scalar { tag, .. } = &scalars[1].event_type {
        assert!(tag.is_some());
        assert_eq!(tag.as_ref().unwrap().suffix, "str");
    }
}

#[test]
fn test_stream_alias() {
    let events = parse_stream("a: &x 1\nb: *x").unwrap();
    let alias_events: Vec<&StreamEvent> = events
        .iter()
        .filter(|e| matches!(&e.event_type, StreamEventType::Alias { .. }))
        .collect();
    assert_eq!(alias_events.len(), 1);
    if let StreamEventType::Alias { name } = &alias_events[0].event_type {
        assert_eq!(name, "x");
    }
}

#[test]
fn test_stream_standalone_comment() {
    let events = parse_stream("# standalone comment\nkey: value").unwrap();
    let comment_events: Vec<&StreamEvent> = events
        .iter()
        .filter(|e| matches!(&e.event_type, StreamEventType::Comment { .. }))
        .collect();
    assert!(!comment_events.is_empty());
    if let StreamEventType::Comment {
        text,
        owns_line,
        owner,
    } = &comment_events[0].event_type
    {
        assert_eq!(text.as_ref(), "standalone comment");
        assert!(*owns_line, "the note had a line of its own");
        assert_eq!(*owner, NoteOwner::FollowingLeading);
    }
}

#[test]
fn test_stream_inline_comment() {
    let events = parse_stream("key: value  # inline comment").unwrap();
    let comment_events: Vec<&StreamEvent> = events
        .iter()
        .filter(|e| matches!(&e.event_type, StreamEventType::Comment { .. }))
        .collect();
    assert!(!comment_events.is_empty());
    if let StreamEventType::Comment {
        text,
        owns_line,
        owner,
    } = &comment_events[0].event_type
    {
        assert_eq!(text.as_ref(), "inline comment");
        assert!(!*owns_line, "the note shared its line with the value");
        assert_eq!(*owner, NoteOwner::PrecedingInline);
    }
}

#[test]
fn test_stream_comment_before_mapping() {
    // Comment before a mapping should be emitted before MappingStart
    let events = parse_stream("# mapping comment\nkey: value").unwrap();
    let comment_pos = events
        .iter()
        .position(|e| matches!(&e.event_type, StreamEventType::Comment { .. }))
        .expect("comment event should exist");
    let mapping_pos = events
        .iter()
        .position(|e| matches!(&e.event_type, StreamEventType::MappingStart { .. }))
        .expect("mapping_start event should exist");
    assert!(
        comment_pos < mapping_pos,
        "comment should come before mapping_start"
    );
    if let StreamEventType::Comment {
        text,
        owns_line,
        owner,
    } = &events[comment_pos].event_type
    {
        assert_eq!(text.as_ref(), "mapping comment");
        assert!(*owns_line);
        assert_eq!(*owner, NoteOwner::FollowingLeading);
    }
}

#[test]
fn test_stream_empty_yaml() {
    let events = parse_stream("").unwrap();
    assert!(events.is_empty());
}

#[test]
fn test_stream_multiple_documents() {
    let events = parse_stream("---\nkey1: val1\n---\nkey2: val2").unwrap();
    let doc_starts: Vec<&StreamEvent> = events
        .iter()
        .filter(|e| matches!(&e.event_type, StreamEventType::DocumentStart))
        .collect();
    assert_eq!(doc_starts.len(), 2);
}

#[test]
fn test_stream_single_quoted_scalar() {
    let events = parse_stream("key: 'value'").unwrap();
    let scalars: Vec<&StreamEvent> = events
        .iter()
        .filter(|e| matches!(&e.event_type, StreamEventType::Scalar { .. }))
        .collect();
    // The value scalar is the second scalar
    assert!(scalars.len() >= 2);
    if let StreamEventType::Scalar { style, .. } = &scalars[1].event_type {
        assert_eq!(style, &ScalarStyle::SingleQuoted);
    }
}

#[test]
fn test_stream_double_quoted_scalar() {
    let events = parse_stream(r#"key: "value""#).unwrap();
    let scalars: Vec<&StreamEvent> = events
        .iter()
        .filter(|e| matches!(&e.event_type, StreamEventType::Scalar { .. }))
        .collect();
    assert!(scalars.len() >= 2);
    if let StreamEventType::Scalar { value, style, .. } = &scalars[1].event_type {
        assert_eq!(style, &ScalarStyle::DoubleQuoted);
        assert_eq!(value, "value");
    }
}

#[test]
fn test_stream_literal_scalar() {
    let events = parse_stream("key: |\n  line1\n  line2").unwrap();
    let scalars: Vec<&StreamEvent> = events
        .iter()
        .filter(|e| matches!(&e.event_type, StreamEventType::Scalar { .. }))
        .collect();
    assert!(scalars.len() >= 2);
    if let StreamEventType::Scalar { style, .. } = &scalars[1].event_type {
        assert_eq!(style, &ScalarStyle::Literal);
    }
}

#[test]
fn test_stream_folded_scalar() {
    let events = parse_stream("key: >\n  line1\n  line2").unwrap();
    let scalars: Vec<&StreamEvent> = events
        .iter()
        .filter(|e| matches!(&e.event_type, StreamEventType::Scalar { .. }))
        .collect();
    assert!(scalars.len() >= 2);
    if let StreamEventType::Scalar { style, .. } = &scalars[1].event_type {
        assert_eq!(style, &ScalarStyle::Folded);
    }
}

#[test]
fn test_stream_nested_mapping() {
    let events = parse_stream("a:\n  b: 1\n  c: 2").unwrap();
    let mapping_starts: Vec<&StreamEvent> = events
        .iter()
        .filter(|e| matches!(&e.event_type, StreamEventType::MappingStart { .. }))
        .collect();
    assert_eq!(mapping_starts.len(), 2);
}

#[test]
fn test_stream_nested_sequence() {
    let events = parse_stream("- - a\n  - b\n- c").unwrap();
    let seq_starts: Vec<&StreamEvent> = events
        .iter()
        .filter(|e| matches!(&e.event_type, StreamEventType::SequenceStart { .. }))
        .collect();
    assert_eq!(seq_starts.len(), 2);
}

#[test]
fn test_stream_line_column() {
    let events = parse_stream("key: value").unwrap();
    for event in &events {
        assert!(event.line < 100);
    }
}

#[test]
fn spike_new_from_iter_matches_str() {
    // 项 1：new_from_iter 与 new_from_str 事件序列一致（值/样式/line/col 逐项相等）
    let mut p1 = SaphyrParser::new_from_str("a: 1\n");
    let mut p2 = SaphyrParser::new_from_iter("a: 1\n".chars());
    loop {
        match (p1.next_event(), p2.next_event()) {
            (None, None) => break,
            (Some(Ok(e1)), Some(Ok(e2))) => assert_eq!(e1, e2),
            _ => panic!("spike 1: 序列不一致 (streams diverged)"),
        }
    }
}

#[test]
fn spike_alias_event_carries_only_id() {
    // 项 1 附加：Event::Alias(usize) 只带 id（设计 A'''' 验证）
    let mut p = SaphyrParser::new_from_iter("a: &x 1\nb: *x\n".chars());
    let mut alias_ids = Vec::new();
    while let Some(Ok((event, _))) = p.next_event() {
        if let Event::Alias(id) = event {
            alias_ids.push(id);
        }
    }
    assert_eq!(alias_ids.len(), 1);
    assert_ne!(alias_ids[0], 0);
}

#[test]
fn spike_eof_returns_none() {
    // 项 2：EOF 后 next_event() → None（stream_end_emitted flag）
    let mut p = SaphyrParser::new_from_iter("a: 1\n".chars());
    let mut count = 0;
    while p.next_event().is_some() {
        count += 1;
    }
    assert!(count > 2);
    assert!(p.next_event().is_none());
    assert!(p.next_event().is_none());
}

#[test]
fn spike_multidoc_sequence() {
    // 项 2a：多文档 `--- a\n--- b\n` 事件序列 = StreamStart→DocStart→…→DocEnd→…→StreamEnd
    let mut p = SaphyrParser::new_from_iter("--- a\n--- b\n".chars());
    let mut types = Vec::new();
    while let Some(Ok((event, _))) = p.next_event() {
        types.push(match event {
            Event::StreamStart => "SS",
            Event::StreamEnd => "SE",
            Event::DocumentStart(..) => "DS",
            Event::DocumentEnd => "DE",
            Event::Scalar(..) => "SC",
            _ => "?",
        });
    }
    assert_eq!(types, ["SS", "DS", "SC", "DE", "DS", "SC", "DE", "SE"]);
}

#[test]
fn spike_empty_input_yields_stream_start_end() {
    // 项 2b：空输入 → [StreamStart, StreamEnd]（与字符串 parse_stream 的 [] 不同，架构性差异）
    let mut p = SaphyrParser::new_from_iter("".chars());
    let mut types = Vec::new();
    while let Some(Ok((event, _))) = p.next_event() {
        types.push(match event {
            Event::StreamStart => "SS",
            Event::StreamEnd => "SE",
            other => panic!("unexpected: {:?}", other),
        });
    }
    assert_eq!(types, ["SS", "SE"]);
}

#[test]
fn spike_crlf_line_col() {
    // 项 4：CRLF 输入 line/col 正确（skip_linebreak → 单次 line 增量，scanner.rs:619-625）。
    // 实测结论（spike）：key 与 value 都是 scalar 事件——key 在 col 0，value 在 col 3；
    // line 1-indexed；每条 CRLF 使 line 仅 +1。
    let mut p = SaphyrParser::new_from_iter("a: 1\r\nb: 2\r\n".chars());
    let mut cols = Vec::new();
    while let Some(Ok((event, span))) = p.next_event() {
        if matches!(event, Event::Scalar(..)) {
            cols.push((span.start.line(), span.start.col()));
        }
    }
    assert_eq!(cols, [(1, 0), (1, 3), (2, 0), (2, 3)]);
}

fn mk_span(line: usize, col: usize) -> Span {
    Span::new(
        granit_parser::Marker::new(0, line, col),
        granit_parser::Marker::new(0, line, col),
    )
}

#[test]
fn event_to_stream_event_double_quoted_is_pass_through() {
    // granit delivers double-quoted scalars already decoded; the receiver
    // must NOT unescape a second time (that decode turned raw-pair text
    // like `\n` into LF — the libFuzzer `yaml_roundtrip` double-decode
    // bug). Both shapes therefore flow through byte-identical.
    let mut anchor_map = NodeMap::default();
    let decoded = Event::Scalar("a\n\t".into(), SaphyrScalarStyle::DoubleQuoted, 0, None);
    let ev =
        super::event_to_stream_event(decoded, mk_span(1, 0), 0, 0, &mut anchor_map, &mut |_| None)
            .expect("scalar maps to Some");
    match ev.event_type {
        super::StreamEventType::Scalar {
            value,
            style,
            anchor,
            tag,
        } => {
            assert_eq!(value, "a\n\t");
            assert_eq!(style, ScalarStyle::DoubleQuoted);
            assert_eq!(anchor, None);
            assert_eq!(tag, None);
        }
        other => panic!("wrong variant: {:?}", other),
    }
    let mut anchor_map = NodeMap::default();
    let raw_pair = Event::Scalar("a\\n".into(), SaphyrScalarStyle::DoubleQuoted, 0, None);
    let ev =
        super::event_to_stream_event(raw_pair, mk_span(1, 0), 0, 0, &mut anchor_map, &mut |_| {
            None
        })
        .expect("scalar maps to Some");
    match ev.event_type {
        super::StreamEventType::Scalar { value, .. } => {
            assert_eq!(value, "a\\n", "second decode must not collapse raw pairs");
        }
        other => panic!("wrong variant: {:?}", other),
    }
}

#[test]
fn event_to_stream_event_plain_scalar_passthrough() {
    let mut anchor_map = NodeMap::default();
    let event = Event::Scalar("hello".into(), SaphyrScalarStyle::Plain, 0, None);
    let ev =
        super::event_to_stream_event(event, mk_span(2, 4), 8, 13, &mut anchor_map, &mut |_| None)
            .unwrap();
    match ev.event_type {
        super::StreamEventType::Scalar { value, style, .. } => {
            assert_eq!(value, "hello");
            assert_eq!(style, ScalarStyle::Plain);
        }
        other => panic!("wrong variant: {:?}", other),
    }
    assert_eq!((ev.line, ev.column), (1, 4)); // line = span.line - 1
    // The byte extent is the caller's answer, carried through unchanged: this function has no
    // source text to convert char indices against.
    assert_eq!((ev.offset, ev.end), (8, 13));
}

#[test]
fn event_to_stream_event_anchor_resolves_and_registers() {
    let mut anchor_map = NodeMap::default();
    let event = Event::Scalar("v".into(), SaphyrScalarStyle::Plain, 7, None);
    let ev = super::event_to_stream_event(event, mk_span(1, 0), 0, 0, &mut anchor_map, &mut |id| {
        Some(format!("anchor_{}", id))
    })
    .unwrap();
    match ev.event_type {
        super::StreamEventType::Scalar {
            anchor: Some(name), ..
        } => {
            assert_eq!(name, "anchor_7");
            assert_eq!(anchor_map.get(&7), Some(&"anchor_7".to_string()));
        }
        other => panic!("wrong variant: {:?}", other),
    }
}

#[test]
fn event_to_stream_event_alias_lookup_and_fallback() {
    let mut anchor_map = NodeMap::default();
    let ev = super::event_to_stream_event(
        Event::Alias(3),
        mk_span(1, 0),
        0,
        0,
        &mut anchor_map,
        &mut |_| None,
    )
    .unwrap();
    assert!(matches!(ev.event_type, super::StreamEventType::Alias { name } if name == "alias_3"));

    let mut anchor_map = NodeMap::default();
    anchor_map.insert(3, "real".to_string());
    let ev = super::event_to_stream_event(
        Event::Alias(3),
        mk_span(1, 0),
        0,
        0,
        &mut anchor_map,
        &mut |_| None,
    )
    .unwrap();
    assert!(matches!(ev.event_type, super::StreamEventType::Alias { name } if name == "real"));
}

#[test]
fn event_to_stream_event_comment_is_none() {
    let mut anchor_map = NodeMap::default();
    // granit-parser emits Comment events; event_to_stream_event returns None for them
    assert!(
        super::event_to_stream_event(
            Event::Comment(Default::default(), Default::default()),
            mk_span(1, 0),
            0,
            0,
            &mut anchor_map,
            &mut |_| None
        )
        .is_none()
    );
}

#[test]
fn test_stream_max_depth_exceeded() {
    let result = parse_stream_with_options("{a: {a: {a: {a: 1}}}}", 2);
    assert!(matches!(
        result,
        Err(crate::parser::ParseError::MaxDepthExceeded(
            crate::parser::DepthError(2)
        ))
    ));
}

#[test]
fn test_stream_max_depth_ok() {
    let events = parse_stream_with_options("{a: {a: {a: {a: 1}}}}", 5).unwrap();
    assert!(!events.is_empty());
}

/// The (dr) skew, at the reader that had no window: on this document the events named the flow
/// value after the `&` written *inside* the preceding quoted key, because the recovery read left
/// across the whole line and that line's quote state was skewed by the plain key `$,"` before it.
/// Each node is now named only from its own window, so the events say what granit attached.
#[test]
fn an_event_names_its_anchor_from_its_own_window() {
    let s = r#"$,": {&k "<-&w #q": &v "x"}"#;
    let events = parse_stream(s).unwrap();
    let anchor_of = |wanted: &str| {
        events.iter().find_map(|event| match &event.event_type {
            StreamEventType::Scalar { value, anchor, .. } if &**value == wanted => {
                Some(anchor.clone())
            }
            _ => None,
        })
    };
    assert_eq!(anchor_of("x"), Some(Some("v".to_string())));
    assert_eq!(anchor_of("<-&w #q"), Some(Some("k".to_string())));
}

/// An anchored node whose window the tally must not fence it out of: the anchor is written to
/// the *left* of the span granit reports, so a container's end may only be taken from a flow's
/// own bracket - a block `End` event sits on the token that follows, and fencing there would
/// drop the next sibling's name. Every anchor here survives, on both lines.
#[test]
fn a_block_containers_end_never_fences_the_next_anchors() {
    let s = "top:\n  &a1 k1: &v1 v1\n  &a2 k2: &v2 v2\n&nx next: &nv 3\n";
    let events = parse_stream(s).unwrap();
    let named: Vec<Option<String>> = events
        .iter()
        .filter_map(|event| match &event.event_type {
            StreamEventType::Scalar { anchor, .. } => Some(anchor.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        named,
        vec![
            None,
            Some("a1".to_string()),
            Some("v1".to_string()),
            Some("a2".to_string()),
            Some("v2".to_string()),
            Some("nx".to_string()),
            Some("nv".to_string()),
        ]
    );
}

/// The invariant the two readers must keep: on one text they name the same nodes with the same
/// names, in the same order. A table rather than a generated tree because each shape is the one
/// the recovery has to survive and says which - and because a reader that quietly disagrees with
/// the other is exactly what no single-reader round-trip can see.
#[test]
fn the_tree_and_the_events_name_the_same_anchors() {
    use crate::ast::CustomNode;
    use crate::parser::yaml::Schema;

    fn collect(node: &CustomNode, out: &mut Vec<String>) {
        if let Some(name) = node.anchor() {
            out.push(name.to_string());
        }
        match node {
            CustomNode::Mapping { pairs, .. } => {
                for (key, value) in pairs {
                    collect(key, out);
                    collect(value, out);
                }
            }
            CustomNode::Sequence { items, .. } => {
                for item in items {
                    collect(item, out);
                }
            }
            _ => {}
        }
    }

    for doc in [
        r#"$,": {&k "<-&w #q": &v "x"}"#,
        "\"q k\": &qv 1\nx: &y 2 # &z\n",
        "\"#h\": &ha 1\n&hb k: &hc 2\n",
        "flow: [&fa 1, \"#&,\": &fb 2]\n",
        "&root key: 1\nplain: &p 2\n",
        "- &a1 one\n- &a2 two\n",
        "top: &seq\n  - &i 1\n",
        "a: &map {p: &q 1, r: &s 2}\n",
        "&x m: &y\n  deep: &z 1\n",
        "k: &n\n",
        "l: &b |\n  body\n",
        "m: &outer {in: &inner [1, 2]}\n",
    ] {
        let tree = crate::parser::parse(doc, Schema::Core).expect("the table parses");
        let mut from_tree = Vec::new();
        collect(&tree, &mut from_tree);
        let from_events: Vec<String> = parse_stream(doc)
            .expect("the same text streams")
            .iter()
            .filter_map(|event| match &event.event_type {
                StreamEventType::Scalar { anchor, .. }
                | StreamEventType::MappingStart { anchor, .. }
                | StreamEventType::SequenceStart { anchor, .. } => anchor.clone(),
                _ => None,
            })
            .collect();
        assert_eq!(from_tree, from_events, "the readers disagree on {doc:?}");
    }
}
