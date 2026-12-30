use super::*;
use alloc::vec;
use proptest::prelude::*;

#[test]
fn a_line_table_reports_the_granit_convention_for_both_engine_dialects() {
    // Two lines, one of them multi-byte, and a trailing line with no break of its own.
    let text = "a = 1\nkéy = 2";
    let mut table = LineTable::new(text);
    assert_eq!(table.line_col(0), (0, 0));
    assert_eq!(table.line_col(2), (0, 2));
    // The second line starts just after the `\n`; `é` is one character, so a column counted
    // in bytes would say 6 here and every consumer would shift by one.
    let key = text.find('k').unwrap();
    assert_eq!(table.line_col(key), (1, 0));
    let equals = text.rfind('=').unwrap();
    assert_eq!(table.line_col(equals), (1, 4));
}

#[test]
fn an_offset_at_or_past_the_end_is_a_position_not_a_panic() {
    let text = "a\né";
    let mut table = LineTable::new(text);
    let len = text.len();
    assert_eq!(table.line_col(len), table.line_col(len + 40));
    // Mid-code-point: `é` occupies two bytes, and the producer may stop at either.
    let accent = text.find('é').unwrap();
    assert_eq!(table.line_col(accent), (1, 0));
    assert_eq!(table.line_col(accent + 1), (1, 0));
}

/// The answer a rescan from the line start gives, computed independently of the table's index.
fn rescan(text: &str, pos: usize) -> (usize, usize) {
    let cut = floor_char_boundary(text, pos.min(text.len()));
    let before = &text[..cut];
    let line = before.bytes().filter(|&byte| byte == b'\n').count();
    let column = match before.rfind('\n') {
        Some(index) => text[index + 1..cut].chars().count(),
        None => before.chars().count(),
    };
    (line, column)
}

/// The word-at-a-time pass must read a newline in any lane, not just the first, and must still
/// hand the word's tail to the same arithmetic the scalar path uses. Each lane is its own case
/// because the column a word ends on depends on where inside it the last break sat.
#[test]
fn a_newline_in_any_lane_of_a_word_ends_on_its_own_column() {
    for lane in 0..8 {
        let mut bytes = vec![b'a'; 40];
        bytes[lane] = b'\n';
        let text = String::from_utf8(bytes).unwrap();
        let mut table = LineTable::new(&text);
        assert_eq!(
            table.starts,
            vec![0, lane + 1],
            "lane {lane} indexed its break wrong"
        );
        assert_eq!(table.line_col(20), rescan(&text, 20), "lane {lane}");
        assert_eq!(
            table.line_col(text.len()),
            (1, 40 - lane - 1),
            "lane {lane}"
        );
    }
    // Eight breaks inside one word: the line advances by the count of lanes, the column by the
    // last one only.
    let text = "\n".repeat(8) + "x";
    let mut table = LineTable::new(&text);
    assert_eq!(table.line_col(text.len()), (8, 1));
}

/// A stream of events over a one-line document must not cost a rescan per event.
///
/// This asserts the mechanism, not a wall-clock time: the cursor's own count of characters
/// stepped over cannot exceed the text length on a forward sweep. The implementation this
/// replaced counted from the line start per query, which on this input would step over
/// roughly `len² / 7` characters.
#[test]
fn a_forward_sweep_advances_the_cursor_once_per_character() {
    let text = "x".repeat(200_000);
    let mut table = LineTable::new(&text);
    for pos in (0..=text.len()).step_by(7) {
        assert_eq!(table.line_col(pos), (0, pos));
    }
    assert!(
        table.visited() <= text.len() + 64,
        "a forward sweep walked {} characters across {} bytes",
        table.visited(),
        text.len()
    );
    // And it did walk: an implementation that answered every query from the line start would
    // report zero here while still being quadratic.
    assert!(
        table.visited() >= text.len() - 7,
        "a forward sweep advanced only {} characters across {} bytes",
        table.visited(),
        text.len()
    );
    // Re-asking an answered position must not walk anything: a producer may report several
    // events at one byte (an empty close marker beside the delimiter that closed it).
    let settled = table.visited();
    for _ in 0..1_000 {
        assert_eq!(
            table.line_col(text.len() / 2),
            rescan(&text, text.len() / 2)
        );
    }
    assert_eq!(table.visited(), settled);
}

/// Forward, backward and mid-character queries all agree with a rescan.
///
/// The cursor answers a position behind it through `recompute`, so this drives both paths and
/// compares each answer with the one the table's index never sees.
#[test]
fn a_cursor_answers_every_position_the_way_a_rescan_does() {
    let text = "αβγ\nx\nyz\n\néé\nlast\n";
    let mut table = LineTable::new(text);
    let forward: Vec<usize> = (0..=text.len()).collect();
    let mut queries = forward.clone();
    queries.extend(forward.iter().rev());
    // A third pass that jumps around, so the cursor meets both directions in one stream.
    queries.extend((0..=text.len()).rev().step_by(3));
    // Past the end is clamped, not a panic.
    queries.push(text.len() + 17);
    for pos in queries {
        assert_eq!(table.line_col(pos), rescan(text, pos), "at byte {pos}");
    }
}

/// The vocabulary has no constructor of its own, so a test builds the record directly.
///
/// The byte range is derived from the line and column rather than passed in: these events are
/// not tied to a source, and what the two tests below ask is whether every field survives
/// ownership, not whether a particular byte is the right one. `end` is deliberately not equal
/// to `offset`, so an arm that drops either field lands on a different value.
fn event<'a>(line: usize, column: usize, event_type: StreamEventType<'a>) -> StreamEvent<'a> {
    let offset = line * 64 + column;
    StreamEvent {
        event_type,
        line,
        column,
        offset,
        end: offset + 1,
    }
}

/// One event of every variant, built once so the two tests below ask the same question of all
/// eleven arms of `into_owned` rather than of whichever variants a producer happens to emit.
fn one_of_every_variant<'a>() -> Vec<StreamEvent<'a>> {
    let tag = Tag::local("str");
    vec![
        event(0, 0, StreamEventType::StreamStart),
        event(0, 9, StreamEventType::StreamEnd),
        event(0, 0, StreamEventType::DocumentStart),
        event(0, 9, StreamEventType::DocumentEnd),
        event(
            0,
            3,
            StreamEventType::Scalar {
                value: Cow::Borrowed("plain"),
                style: ScalarStyle::Plain,
                anchor: Some(String::from("a")),
                tag: Some(tag.clone()),
            },
        ),
        event(
            1,
            0,
            StreamEventType::Scalar {
                value: Cow::Owned(String::from("decoded")),
                style: ScalarStyle::DoubleQuoted,
                anchor: None,
                tag: None,
            },
        ),
        event(
            1,
            2,
            StreamEventType::MappingStart {
                anchor: Some(String::from("m")),
                tag: Some(tag.clone()),
                flow: false,
            },
        ),
        event(1, 8, StreamEventType::MappingEnd),
        event(
            2,
            2,
            StreamEventType::SequenceStart {
                anchor: None,
                tag: Some(tag),
                flow: false,
            },
        ),
        event(2, 8, StreamEventType::SequenceEnd),
        event(
            3,
            0,
            StreamEventType::Alias {
                name: String::from("m"),
            },
        ),
        event(
            4,
            0,
            StreamEventType::Comment {
                text: Arc::from("note"),
                owns_line: true,
                owner: NoteOwner::FollowingLeading,
            },
        ),
    ]
}

#[test]
fn a_vec_sink_collects_every_event_and_never_asks_the_producer_to_stop() {
    // The Vec impl is what the existing entry points will use, so its answer has to be the
    // "keep going" one for every event — a sink that broke here would silently truncate.
    let events: Vec<StreamEvent<'static>> = one_of_every_variant();
    let mut collected = Vec::new();
    for event in events.iter().cloned() {
        assert_eq!(
            EventSink::event(&mut collected, event),
            ControlFlow::Continue(())
        );
    }
    assert_eq!(collected, events);
}

#[test]
fn a_closure_sink_forwards_the_event_and_the_answer_it_returns() {
    // Producers decide nothing about the answer: they hand the event to the sink and obey what
    // comes back. A closure impl that swallowed or inverted the answer would turn a cancelled
    // stream into a complete one, and no producer-side test could see the difference.
    let events: Vec<StreamEvent<'static>> = one_of_every_variant();
    let mut seen = Vec::new();
    let mut sink = |event: StreamEvent<'static>| -> ControlFlow<()> {
        seen.push(event.line);
        if seen.len() == 3 {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    };
    let answers: Vec<_> = events.into_iter().map(|event| sink.event(event)).collect();
    assert_eq!(seen.len(), answers.len());
    assert_eq!(answers[0], ControlFlow::Continue(()));
    assert_eq!(answers[2], ControlFlow::Break(()));
    assert_eq!(answers[3], ControlFlow::Continue(()));
}

#[test]
fn owning_a_stream_keeps_every_field_of_every_variant() {
    // `into_owned` is an eleven-arm match, so the way it breaks is silently: an arm that maps to
    // a neighbouring variant, or one that rebuilds a variant without a field, still compiles.
    // Neither producer nor reader can see that; equality on the whole event can.
    let events = one_of_every_variant();
    for event in &events {
        assert_eq!(
            event,
            &event.clone(),
            "{:?} is not a faithful clone",
            event.event_type
        );
    }
    let owned: Vec<StreamEvent<'static>> = events
        .clone()
        .into_iter()
        .map(StreamEvent::into_owned)
        .collect();
    assert_eq!(events.len(), owned.len());
    for (before, after) in events.iter().zip(owned.iter()) {
        assert_eq!(before, after, "owning changed {:?}", before.event_type);
        assert_eq!(before.line, after.line);
        assert_eq!(before.column, after.column);
        assert_eq!(before.offset, after.offset);
        assert_eq!(before.end, after.end);
    }
}

#[test]
fn a_borrowed_scalar_and_its_copy_out_of_the_source_are_the_same_event() {
    // The replay gates compare an event that borrowed the source against one that owns its text;
    // that comparison is only meaningful if `Cow` answers equal for the two. Pinned here rather
    // than assumed, because a vocabulary whose borrowed and owned forms disagreed would make a
    // passing replay test say nothing.
    let borrowed = event(
        0,
        3,
        StreamEventType::Scalar {
            value: Cow::Borrowed("plain"),
            style: ScalarStyle::Plain,
            anchor: None,
            tag: None,
        },
    );
    let owned = event(
        0,
        3,
        StreamEventType::Scalar {
            value: Cow::Owned(String::from("plain")),
            style: ScalarStyle::Plain,
            anchor: None,
            tag: None,
        },
    );
    assert_eq!(borrowed, owned);
    assert_eq!(borrowed.clone().into_owned(), owned);
}

#[test]
fn owning_a_comment_moves_the_shared_text_rather_than_copying_it() {
    // A note's text is `Arc<str>` precisely so that detaching at the Python boundary costs a
    // reference-count bump; the claim is this pointer identity, and a change that copies here
    // would still pass every round-trip test above.
    let text: Arc<str> = Arc::from("note");
    let event = event(
        0,
        0,
        StreamEventType::Comment {
            text: Arc::clone(&text),
            owns_line: false,
            owner: NoteOwner::PrecedingInline,
        },
    );
    let owned = event.into_owned();
    let StreamEventType::Comment {
        text: owned_text,
        owns_line,
        owner,
    } = owned.event_type
    else {
        panic!("owning a comment stopped being a comment");
    };
    assert!(Arc::ptr_eq(&text, &owned_text));
    assert!(!owns_line);
    assert_eq!(owner, NoteOwner::PrecedingInline);
}

/// The four owners are four different claims, and a helper that answers one of them for the
/// wrong owner is a helper that lies. Each axis is checked on its own: the direction and the
/// slot are independent, so a mix-up in either has to be visible.
#[test]
fn an_owner_names_a_direction_and_a_slot_independently() {
    let owners = [
        NoteOwner::FollowingLeading,
        NoteOwner::FollowingInline,
        NoteOwner::PrecedingLeading,
        NoteOwner::PrecedingInline,
    ];
    for owner in owners {
        assert_eq!(owner.is_following(), owner.is_preceding() ^ true);
        assert_eq!(owner.is_leading(), owner.is_inline() ^ true);
    }
    assert!(NoteOwner::FollowingLeading.is_following());
    assert!(NoteOwner::FollowingLeading.is_leading());
    assert!(NoteOwner::FollowingInline.is_following());
    assert!(!NoteOwner::FollowingInline.is_leading());
    assert!(NoteOwner::PrecedingLeading.is_preceding());
    assert!(NoteOwner::PrecedingLeading.is_leading());
    assert!(NoteOwner::PrecedingInline.is_preceding());
    assert!(!NoteOwner::PrecedingInline.is_leading());
}

proptest! {
    /// Every character offset of an arbitrary document maps to that character's own line and
    /// column, a producer that stops inside a code point gets the character's start rather than
    /// a position before it, and the answer never runs backwards as the offset grows. The two
    /// hand-picked tables above pin the convention; this is the statement that holds for every
    /// line count and every mix of one-, two-, three- and four-byte characters.
    #[test]
    fn every_character_offset_is_the_position_of_its_own_character(
        lines in prop::collection::vec(
            prop::collection::vec(
                prop::char::any().prop_filter("a line break belongs to the separator", |c| {
                    *c != '\u{a}'
                }),
                0..6,
            ),
            0..5,
        ),
    ) {
        let lines: Vec<String> = lines.into_iter().map(|l| l.into_iter().collect()).collect();
        let text = lines.join("\u{a}");
        let mut table = LineTable::new(&text);

        let mut offset = 0usize;
        let mut previous: Option<(usize, usize)> = None;
        for (line, content) in lines.iter().enumerate() {
            for (column, ch) in content.chars().enumerate() {
                let position = table.line_col(offset);
                prop_assert_eq!(position, (line, column));
                for inner in 1..ch.len_utf8() {
                    prop_assert_eq!(table.line_col(offset + inner), (line, column));
                }
                if let Some(earlier) = previous {
                    prop_assert!(earlier <= position, "{earlier:?} then {position:?} is not monotone");
                }
                previous = Some(position);
                offset += ch.len_utf8();
            }
            if line + 1 < lines.len() {
                let end = table.line_col(offset);
                prop_assert_eq!(end.0, line);
                offset += 1;
            }
        }

        // The end of the source, and anything past it, clamp to one answer rather than
        // panicking: a producer that ran off the end still has to report somewhere.
        prop_assert_eq!(table.line_col(text.len()), table.line_col(text.len() + 64));
    }

    /// The word-at-a-time index and the cursor's word steps agree with a rescan at every byte of
    /// an arbitrary document - including the words a multi-byte character straddles, which is how
    /// the fast path decides to back off. A line of six characters never fills a word, so the
    /// property, not the hand-picked table, is what covers a long document.
    #[test]
    fn a_word_at_a_time_sweep_matches_a_rescan_byte_for_byte(
        chars in prop::collection::vec(prop::char::any(), 0..72),
    ) {
        let text: String = chars.into_iter().collect();

        let mut expected = vec![0usize];
        expected.extend(
            text.bytes()
                .enumerate()
                .filter(|(_, byte)| *byte == b'\n')
                .map(|(index, _)| index + 1),
        );
        prop_assert_eq!(
            LineTable::new(&text).starts.clone(),
            expected,
            "line starts of {:?}",
            text
        );

        let mut table = LineTable::new(&text);
        for pos in 0..=text.len() {
            prop_assert_eq!(
                table.line_col(pos),
                rescan(&text, pos),
                "byte {} of {:?} resolved to a different place",
                pos, text
            );
        }
    }

    /// Owning an event is a no-op on everything but where its text lives, and it is idempotent
    /// — the boundary hands Python an owned stream, so the second `into_owned` is not a
    /// hypothetical. Generalises the eleven hand-built variants to arbitrary field contents.
    #[test]
    fn owning_an_event_changes_ownership_and_nothing_else(
        body in prop::collection::vec(prop::char::any(), 0..8),
        borrowed in any::<bool>(),
        positions in (any::<usize>(), any::<usize>()),
        quoted in any::<bool>(),
        anchored in any::<bool>(),
        owns_line in any::<bool>(),
        following in any::<bool>(),
        leading in any::<bool>(),
    ) {
        let text: String = body.into_iter().collect();
        let value = if borrowed {
            alloc::borrow::Cow::Borrowed(text.as_str())
        } else {
            alloc::borrow::Cow::Owned(text.clone())
        };
        let style = if quoted {
            ScalarStyle::DoubleQuoted
        } else {
            ScalarStyle::Plain
        };
        let anchor = anchored.then(|| text.clone());
        let owner = match (following, leading) {
            (true, true) => NoteOwner::FollowingLeading,
            (true, false) => NoteOwner::FollowingInline,
            (false, true) => NoteOwner::PrecedingLeading,
            (false, false) => NoteOwner::PrecedingInline,
        };

        let variants = alloc::vec![
            StreamEventType::Scalar {
                value: value.clone(),
                style,
                anchor: anchor.clone(),
                tag: None,
            },
            StreamEventType::MappingStart {
                anchor,
                tag: Some(Tag::local("str")),
                flow: false,
            },
            StreamEventType::SequenceStart {
                anchor: None,
                tag: None,
                flow: false,
            },
            StreamEventType::Alias { name: text.clone() },
            StreamEventType::Comment {
                text: Arc::from(text.as_str()),
                owns_line,
                owner,
            },
            StreamEventType::StreamStart,
            StreamEventType::MappingEnd,
        ];

        for event_type in variants {
            let offset = positions.0 % 4096;
            let event = StreamEvent {
                event_type,
                line: positions.0 % 64,
                column: positions.1 % 64,
                offset,
                end: offset + positions.1 % 8,
            };
            prop_assert_eq!(&event, &event.clone());
            let owned = event.clone().into_owned();
            prop_assert_eq!(&event, &owned, "owning changed {:?}", event.event_type);
            prop_assert_eq!(&owned, &owned.clone().into_owned(), "owning twice differs");
            prop_assert_eq!(event.line, owned.line);
            prop_assert_eq!(event.column, owned.column);
            prop_assert_eq!(event.offset, owned.offset);
            prop_assert_eq!(event.end, owned.end);
        }
    }
}
