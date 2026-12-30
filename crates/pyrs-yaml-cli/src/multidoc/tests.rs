use super::*;
use pyrs_yaml_core::editing::Segment;
use pyrs_yaml_core::editing::plan;
use pyrs_yaml_core::parser::yaml::Schema;
use std::borrow::Cow;

fn parse_docs(src: &str) -> Vec<CustomNode> {
    parser::parse_all(src, Schema::Core).unwrap()
}

#[test]
fn segments_partition_whole_text_and_own_separators() {
    let src = "---\nname: one\n---\nname: two\n";
    let docs = parse_docs(src);
    assert_eq!(docs.len(), 2);
    let segs = doc_segments(src, &docs);
    // contiguous coverage
    assert_eq!(segs[0].seg.start, 0);
    assert_eq!(segs[0].seg.end, segs[1].seg.start);
    assert_eq!(segs[1].seg.end, src.len());
    // each doc's own `---` line lives in ITS segment prelude
    assert!(src[segs[0].seg.clone()].starts_with("---\n"));
    assert!(src[segs[1].seg.clone()].starts_with("---\n"));
}

#[test]
fn untouched_docs_keep_exact_bytes_when_one_is_edited() {
    let src = "---\nname: one\nextra: 1\n---\nname: two\nweird:   2\n";
    let mut docs = parse_docs(src);
    let mut ed = MultiDocEditor::new(src, &docs);
    let seg = [Segment::Key(Cow::Borrowed("name"))];
    let value = parser::parse("\"updated\"", Schema::Core).unwrap();
    ed.edit(1, &mut docs[1], |node, offs| {
        plan::set_path(node, &seg, value.clone(), true, src, offs, false).map(|u| vec![u])
    })
    .unwrap();
    let out = ed.finalize(&docs);
    // doc 0 verbatim (incl. its separator); doc 1's edited line plus
    // its odd-spacing neighbour pinned byte-for-byte
    assert_eq!(
        out,
        "---\nname: one\nextra: 1\n---\nname: \"updated\"\nweird:   2\n"
    );
}

#[test]
fn dirty_doc_falls_back_alone_and_keeps_prelude_and_neighbours() {
    // doc 2 uses non-default indentation for its nested mapping
    let src = "a: 1\n---\nb:\n    deep: 1   # four-space child\nc: 2\n---\nd: 3\n";
    let mut docs = parse_docs(src);
    assert_eq!(docs.len(), 3);
    let mut ed = MultiDocEditor::new(src, &docs);
    let seg = [Segment::Key(Cow::Borrowed("b"))];
    let value = parser::parse("99", Schema::Core).unwrap();
    ed.edit(1, &mut docs[1], |node, offs| {
        plan::set_path(node, &seg, value.clone(), true, src, offs, false).map(|u| vec![u])
    })
    .unwrap();
    let out = ed.finalize(&docs);
    // neighbours byte-identical
    assert!(out.starts_with("a: 1\n---\n"), "{out:?}");
    assert!(out.contains("---\nd: 3\n"), "{out:?}");
    // the dirty doc re-dumped but kept its separator prelude verbatim
    assert!(out.contains("---\nb: 99"), "{out:?}");
}

#[test]
fn skipped_half_mutated_doc_never_leaks_into_output() {
    let src = "a: 1\n---\nno_target: 1\n";
    let mut docs = parse_docs(src);
    let mut ed = MultiDocEditor::new(src, &docs);
    let seg = [Segment::Key(Cow::Borrowed("missing"))];
    let r = ed.edit(1, &mut docs[1], |node, offs| {
        plan::delete_path(node, &seg, src, offs).map(|u| vec![u])
    });
    assert!(r.is_err(), "missing path must error for the caller to skip");
    // simulate caller skip: doc 1 never marked touched, its mutated AST
    // must not appear in the output
    let out = ed.finalize(&docs);
    assert_eq!(out, src);
}
