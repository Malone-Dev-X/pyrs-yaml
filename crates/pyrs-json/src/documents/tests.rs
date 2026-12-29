use super::*;
use crate::{from_events, from_json5, parse_stream, parse_stream_with_options};
use alloc::string::{String, ToString};
use alloc::vec::Vec;

fn document_starts(events: &[StreamEvent<'_>]) -> Vec<(usize, usize, usize)> {
    events
        .iter()
        .filter(|event| event.event_type == StreamEventType::DocumentStart)
        .map(|event| (event.line, event.column, event.offset))
        .collect()
}

fn document_ends(events: &[StreamEvent<'_>]) -> Vec<(usize, usize, usize)> {
    events
        .iter()
        .filter(|event| event.event_type == StreamEventType::DocumentEnd)
        .map(|event| (event.line, event.column, event.offset))
        .collect()
}

/// A sink that keeps the first `stop_at` events and then asks the producer to stop.
struct Prefix<'a> {
    events: Vec<StreamEvent<'a>>,
    stop_at: usize,
}

impl<'a> EventSink<'a> for Prefix<'a> {
    fn event(&mut self, event: StreamEvent<'a>) -> ControlFlow<()> {
        if self.events.len() == self.stop_at {
            return ControlFlow::Break(());
        }
        self.events.push(event);
        ControlFlow::Continue(())
    }
}

#[test]
fn one_line_is_the_single_document_stream() {
    let doc = r#"{"a":[1,2]}"#;
    let single = parse_stream(doc).unwrap();
    let multi = parse_documents(doc).unwrap();
    assert_eq!(multi.first(), single.first());
    assert_eq!(multi.last(), single.last());
    assert_eq!(
        &multi[1..multi.len() - 1],
        &single[1..single.len() - 1],
        "one line must describe exactly the document the single-document walk describes"
    );
}

#[test]
fn positions_are_global_and_columns_count_characters() {
    let text = "[1]\n{\"k\":\"值\"}\n";
    let events = parse_documents(text).unwrap();
    assert_eq!(document_starts(&events), vec![(0, 0, 0), (1, 0, 4)]);
    assert_eq!(document_ends(&events), vec![(0, 3, 3), (1, 9, 15)]);
    let last = events.last().unwrap();
    assert_eq!(last.event_type, StreamEventType::StreamEnd);
    assert_eq!((last.line, last.column, last.offset), (2, 0, 16));
    // The scalar event starts at the string's opening quote: character 5, byte 9. The `}` after
    // the multi-byte value is where column and byte offset diverge: character 9, byte 15.
    let scalar = events
        .iter()
        .find(|event| match &event.event_type {
            StreamEventType::Scalar { value, .. } => value.as_ref() == "值",
            _ => false,
        })
        .expect("the value scalar must be reported");
    assert_eq!((scalar.line, scalar.column, scalar.offset), (1, 5, 9));
}

#[test]
fn a_crlf_file_reads_like_an_lf_one() {
    let text = "{\"a\":1}\r\n[2]\r\n";
    let events = parse_documents(text).unwrap();
    assert_eq!(document_starts(&events), vec![(0, 0, 0), (1, 0, 9)]);
    // `DocumentEnd` sits after the line's trailing whitespace, so the `\r` is included.
    assert_eq!(document_ends(&events), vec![(0, 8, 8), (1, 4, 13)]);
    let last = events.last().unwrap();
    assert_eq!((last.line, last.column, last.offset), (2, 0, 14));
}

#[test]
fn a_blank_line_is_refused_and_names_its_line() {
    let error = parse_documents("{\"a\":1}\n \t\r\n{}\n").unwrap_err();
    let ParseError::Syntax { message, line, col } = error else {
        panic!("a blank line must be a syntax error");
    };
    assert_eq!((line, col), (1, 0));
    assert!(
        message.contains("line 2"),
        "the message must name the global line: {message}"
    );
}

#[test]
fn a_document_that_needs_the_next_line_is_refused() {
    // Valid JSON5 as a whole document, but line one leaves its string open.
    let text = "\"a\\\nb\"\n";
    assert!(
        from_json5(text).is_ok(),
        "the whole input is one JSON5 string"
    );
    let error = parse_documents_with_options(text, JsonParseOptions::JSON5).unwrap_err();
    let ParseError::Syntax { line, .. } = error else {
        panic!("a spanning document must be refused line by line");
    };
    assert_eq!(
        line, 0,
        "the refusal belongs to the line that opened the string"
    );
}

#[test]
fn the_dialect_applies_to_every_line() {
    let text = "{a:1}\n[1,2,]\n";
    assert!(parse_documents(text).is_err(), "strict reads neither line");
    let events = parse_documents_with_options(text, JsonParseOptions::JSON5).unwrap();
    assert_eq!(document_starts(&events).len(), 2);
    assert_eq!(document_ends(&events).len(), 2);
}

#[test]
fn jsonc_notes_keep_global_positions() {
    let text = "{\"a\":1} // two\n{\"b\":2} // three\n";
    let events = parse_documents_with_options(text, JsonParseOptions::JSONC).unwrap();
    let notes: Vec<(String, usize, usize)> = events
        .iter()
        .filter_map(|event| match &event.event_type {
            StreamEventType::Comment { text, .. } => {
                Some((text.to_string(), event.line, event.offset))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        notes,
        vec![("two".to_string(), 0, 8), ("three".to_string(), 1, 23)]
    );
    assert_eq!(document_starts(&events), vec![(0, 0, 0), (1, 0, 15)]);

    // A line holding only a note is not a document, in a dialect that accepts notes: the
    // line-delimited contract is one complete document per line, so it is refused rather than
    // attached to a document it never named.
    assert!(parse_documents_with_options("// only a note\n{}\n", JsonParseOptions::JSONC).is_err());
}

#[test]
fn an_empty_input_is_an_empty_stream() {
    let events = parse_documents("").unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0], start_event());
    assert_eq!(events[1], end_event(""));
}

#[test]
fn a_sink_that_breaks_sees_the_serial_prefix_and_no_stream_end() {
    let text = "{\"a\":1}\n[2]\n{\"b\":3}\n";
    let mut sink = Prefix {
        events: Vec::new(),
        stop_at: 10,
    };
    parse_documents_with_options_to(text, JsonParseOptions::STRICT, &mut sink).unwrap();
    assert_eq!(sink.events.len(), 10);
    assert!(
        !sink
            .events
            .iter()
            .any(|event| event.event_type == StreamEventType::StreamEnd),
        "a stopped walk reports no StreamEnd"
    );
}

/// A line-delimited corpus with multi-byte values, so a walk that counts bytes and one that
/// counts characters cannot both get away with the same number.
fn corpus(count: usize) -> String {
    (0..count)
        .map(|index| format!("{{\"i\":{index},\"s\":\"名字{index}\",\"v\":[{index}]}}"))
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(feature = "parallel")]
fn shards<'a>(text: &'a str, count: usize) -> Vec<Vec<StreamEvent<'a>>> {
    let mut sinks: Vec<Vec<StreamEvent<'a>>> = (0..count).map(|_| Vec::new()).collect();
    parse_documents_with_options_to_parallel(text, JsonParseOptions::STRICT, &mut sinks).unwrap();
    sinks
}

#[cfg(feature = "parallel")]
#[test]
fn parallel_shards_concatenate_to_the_serial_stream() {
    let text = corpus(400);
    let expected = parse_documents(&text).unwrap();
    for count in 1..=8 {
        let sinks = shards(&text, count);
        let mut documents = Vec::new();
        for (index, events) in sinks.iter().enumerate() {
            assert!(
                !events.is_empty(),
                "shard {index} of {count} owns lines and must be opened"
            );
            assert_eq!(
                events.first().unwrap().event_type,
                StreamEventType::StreamStart
            );
            assert_eq!(
                events.last().unwrap().event_type,
                StreamEventType::StreamEnd
            );
            documents.extend_from_slice(&events[1..events.len() - 1]);
        }
        assert_eq!(
            documents.as_slice(),
            &expected[1..expected.len() - 1],
            "{count} shards must describe the serial documents in source order"
        );
    }
}

#[cfg(feature = "parallel")]
#[test]
fn parallel_reports_the_first_error_in_source_order_at_its_global_line() {
    let mut docs: Vec<String> = (0..200).map(|index| format!("[{index}]")).collect();
    docs[50] = "{\"a\":}".to_string();
    docs[150] = "{\"b\":}".to_string();
    let text = docs.join("\n");
    let mut sinks: Vec<Vec<StreamEvent>> = (0..8).map(|_| Vec::new()).collect();
    let error =
        parse_documents_with_options_to_parallel(&text, JsonParseOptions::STRICT, &mut sinks)
            .unwrap_err();
    let ParseError::Syntax { message, line, .. } = error else {
        panic!("the malformed line must be a syntax error");
    };
    assert_eq!(
        line, 50,
        "the earlier refusal wins regardless of shard order"
    );
    assert!(
        message.contains("line 51"),
        "the message must name the global line: {message}"
    );
}

#[cfg(feature = "parallel")]
#[test]
fn parallel_break_stops_only_the_shard_that_asked() {
    let text = corpus(400);
    let expected = parse_documents(&text).unwrap();
    let mut sinks: Vec<Prefix> = (0..4)
        .map(|index| Prefix {
            events: Vec::new(),
            stop_at: if index == 0 { 25 } else { usize::MAX },
        })
        .collect();
    parse_documents_with_options_to_parallel(&text, JsonParseOptions::STRICT, &mut sinks).unwrap();
    assert_eq!(sinks[0].events.as_slice(), &expected[..25]);
    assert!(
        sinks[0]
            .events
            .iter()
            .all(|event| event.event_type != StreamEventType::StreamEnd),
        "the stopped shard reports no StreamEnd"
    );
    for sink in &sinks[1..] {
        assert_eq!(
            sink.events.last().unwrap().event_type,
            StreamEventType::StreamEnd,
            "a shard whose sink did not stop must finish"
        );
    }
    assert_eq!(
        sinks[3].events.last(),
        expected.last(),
        "the last shard ends where the whole input does"
    );
}

#[cfg(feature = "parallel")]
#[test]
fn parallel_refuses_a_blank_line_at_its_global_number() {
    let mut docs: Vec<String> = (0..120).map(|index| format!("[{index}]")).collect();
    docs[77] = String::new();
    let text = docs.join("\n");
    let mut sinks: Vec<Vec<StreamEvent>> = (0..4).map(|_| Vec::new()).collect();
    let error =
        parse_documents_with_options_to_parallel(&text, JsonParseOptions::STRICT, &mut sinks)
            .unwrap_err();
    let ParseError::Syntax { message, line, .. } = error else {
        panic!("the blank line must be a syntax error");
    };
    assert_eq!(line, 77);
    assert!(
        message.contains("line 78"),
        "the message must name the global line: {message}"
    );
}

#[cfg(feature = "parallel")]
#[test]
fn parallel_opens_only_the_shards_that_own_a_line() {
    let text = corpus(2);
    let sinks = shards(&text, 5);
    for opened in &sinks[..2] {
        assert_eq!(
            opened.first().unwrap().event_type,
            StreamEventType::StreamStart
        );
        assert_eq!(
            opened.last().unwrap().event_type,
            StreamEventType::StreamEnd
        );
    }
    assert!(
        sinks[2..].iter().all(Vec::is_empty),
        "a sink with no line is not opened"
    );
}

#[cfg(feature = "parallel")]
#[test]
fn parallel_hands_an_empty_input_to_the_first_sink() {
    let sinks = shards("", 3);
    assert_eq!(sinks[0], parse_documents("").unwrap());
    assert!(sinks[1..].iter().all(Vec::is_empty));
}

#[test]
fn the_value_surface_resolves_each_line_the_event_surface_describes() {
    // The two ways this module answers a line-delimited stream: describe it as events and fold
    // them, or hand each line to the single-document reader. The Python value iterator takes the
    // second route and the registered contract is the first, so a line the stream describes has
    // to resolve to the tree that stream describes — same count, same trees, per line.
    let inputs = [
        ("lf", corpus(40)),
        ("crlf", corpus(40).replace('\n', "\r\n")),
        ("padding", " [1] \n\t{}\n{\"a\":2}".to_string()),
        ("no final break", "{\"a\":[1,2]}".to_string()),
        ("single line", "[1]".to_string()),
        ("empty", String::new()),
    ];
    for (name, text) in inputs {
        let events = parse_documents(&text).unwrap();
        let lines: Vec<(usize, Line)> = Lines::new(&text).collect();
        assert_eq!(
            lines.len(),
            document_starts(&events).len(),
            "{name}: the two surfaces count different documents"
        );
        for (number, line) in lines {
            let folded = from_events(
                &parse_stream_with_options(&text[line.0..line.1], JsonParseOptions::STRICT)
                    .unwrap(),
            )
            .unwrap_or_else(|error| panic!("{name} line {number}: replays ({error})"));
            let value = document_from_line(&text, line, number, JsonParseOptions::STRICT)
                .unwrap_or_else(|error| panic!("{name} line {number}: {error}"));
            assert_eq!(folded, value, "{name} line {number}: the surfaces disagree");
        }
    }
}

#[test]
fn a_resumed_line_walk_reads_the_same_lines_as_one_that_never_stopped() {
    // A `#[pyclass]` cannot borrow the text it owns, so the Python iterator rebuilds the walk
    // between every value from the two numbers the last item named: that line's `end + 1` and
    // its own number plus one. Off by one and it re-reads a line or skips one, so values repeat
    // or vanish with no error to say so.
    let text = corpus(60) + "\n";
    let whole: Vec<(usize, Line)> = Lines::new(&text).collect();
    let mut resumed: Vec<(usize, Line)> = Vec::new();
    let (mut at, mut number) = (0, 0);
    while let Some(item) = Lines::resume(&text, at, number).next() {
        let (index, line) = item;
        assert_eq!(
            index, number,
            "a resumed walk must number from where it was pointed"
        );
        resumed.push(item);
        at = line.1 + 1;
        number += 1;
    }
    assert_eq!(resumed, whole);
    assert!(Lines::resume(&text, at, number).next().is_none());
    // An input with no final break leaves the same offset one past the end rather than at it,
    // and the walk reads that as finished instead of slicing past the last byte.
    let open = corpus(3);
    let (_, last) = Lines::new(&open).last().unwrap();
    assert!(Lines::resume(&open, last.1 + 1, 3).next().is_none());
}

#[test]
fn the_value_surface_refuses_the_line_the_event_surface_refuses() {
    // Same refusal, same words, same line — the message is part of the contract because it is
    // what a caller sees when a record is malformed in the middle of a stream.
    let cases = [
        (
            "blank in the middle",
            JsonParseOptions::STRICT,
            "{\"a\":1}\n \t\r\n{}\n",
        ),
        ("trailing blank", JsonParseOptions::STRICT, "[1]\n\n"),
        (
            "parser error on a later line",
            JsonParseOptions::STRICT,
            "[1]\n[2]\n{oops}\n",
        ),
        ("document left open", JsonParseOptions::STRICT, "{\"a\":1\n"),
        (
            "string spanning the break",
            JsonParseOptions::JSON5,
            "\"a\\\nb\"\n",
        ),
        (
            "note and no value",
            JsonParseOptions::JSONC,
            "// only a note\n{}\n",
        ),
    ];
    for (name, opts, text) in cases {
        let described = parse_documents_with_options(text, opts)
            .err()
            .unwrap_or_else(|| panic!("{name}: the event surface must refuse it"));
        let resolved = Lines::new(text)
            .filter_map(|(number, line)| document_from_line(text, line, number, opts).err())
            .next()
            .unwrap_or_else(|| panic!("{name}: the value surface accepted every line"));
        let (
            ParseError::Syntax {
                message: first,
                line: first_line,
                ..
            },
            ParseError::Syntax {
                message: second,
                line: second_line,
                ..
            },
        ) = (described, resolved)
        else {
            panic!("{name}: both refusals must be syntax errors");
        };
        assert_eq!(
            first_line, second_line,
            "{name}: the two surfaces name different lines"
        );
        assert_eq!(
            first, second,
            "{name}: the two surfaces word the refusal differently"
        );
    }
}
