use super::*;

/// Assert that a `SpliceState::materialize` result equals the expected
/// YAML string, printing a unified diff on mismatch.
macro_rules! assert_materialize_eq {
    ($splice:expr, $expected:expr) => {{
        let actual = $splice.materialize();
        let expected: Option<String> = Some($expected.to_string());
        if actual != expected {
            let actual_str = actual.as_deref().unwrap_or("<None>");
            let expected_str = expected.as_deref().unwrap();
            let diff = similar::TextDiff::from_lines(expected_str, actual_str);
            let out = diff
                .unified_diff()
                .context_radius(3)
                .header("expected", "actual")
                .to_string();
            panic!(
                "materialize mismatch:\n\
                     expected: {expected_str:?}\n\
                     actual:   {actual_str:?}\n\n\
                     diff:\n{out}"
            );
        }
    }};
}

fn unit(kind: DirtyKind, eligible: bool) -> DirtyUnit {
    DirtyUnit { kind, eligible }
}

fn region(base: &str, range: Range<usize>, text: &str) -> SpliceState {
    let mut s = SpliceState::new(Arc::from(base));
    s.apply(&unit(
        DirtyKind::Region {
            range,
            indent: 0,
            text: text.to_string(),
        },
        true,
    ))
    .unwrap();
    s
}

#[test]
fn set_splices_only_region() {
    let s = region("a: 1\nb: 2\n", 5..10, "b: 9\n");
    assert_materialize_eq!(s, "a: 1\nb: 9\n");
}

#[test]
fn insert_shifts_tail_bytes() {
    let mut s = SpliceState::new(Arc::from("- a\n- b\n"));
    s.apply(&unit(
        DirtyKind::Insert {
            at: 4,
            text: "- z\n".to_string(),
        },
        true,
    ))
    .unwrap();
    assert_materialize_eq!(s, "- a\n- z\n- b\n");
}

#[test]
fn insert_at_eof_appends() {
    let mut s = SpliceState::new(Arc::from("- a\n- b\n"));
    s.apply(&unit(
        DirtyKind::Insert {
            at: 8,
            text: "- c\n".to_string(),
        },
        true,
    ))
    .unwrap();
    assert_materialize_eq!(s, "- a\n- b\n- c\n");
}

#[test]
fn delete_removes_region() {
    let mut s = SpliceState::new(Arc::from("- a\n- b\n- c\n"));
    s.apply(&unit(DirtyKind::Delete { range: 4..8 }, true))
        .unwrap();
    assert_materialize_eq!(s, "- a\n- c\n");
}

#[test]
fn materialize_is_identity_on_empty_ops() {
    let s = SpliceState::new(Arc::from("a: 1\nb: 2\n"));
    assert_materialize_eq!(s, "a: 1\nb: 2\n");
}

#[test]
fn ineligible_unit_rejected() {
    let mut s = SpliceState::new(Arc::from("a: 1\n"));
    assert!(
        s.apply(&unit(
            DirtyKind::Insert {
                at: 0,
                text: "x\n".to_string(),
            },
            false,
        ))
        .is_err()
    );
    // State untouched.
    assert_materialize_eq!(s, "a: 1\n");
}

#[test]
fn delete_all_segments_yields_none() {
    let mut s = SpliceState::new(Arc::from("a: 1\n"));
    s.apply(&unit(DirtyKind::Delete { range: 0..5 }, true))
        .unwrap();
    assert_eq!(s.materialize(), None);
}

#[test]
fn owned_replaced_by_covering_region() {
    let mut s = region("a: 1\nb: 2\nc: 3\n", 5..10, "b: 9\n");
    s.apply(&unit(
        DirtyKind::Region {
            range: 5..15,
            indent: 0,
            text: "b: 9\nc: 3\n".to_string(),
        },
        true,
    ))
    .unwrap();
    let out = s.materialize().unwrap();
    assert!(out.starts_with("a: 1\n"));
    assert!(out.ends_with("c: 3\n"));
    assert!(out.contains('b'));
}

#[test]
fn insert_inside_owned_rejected() {
    let mut s = region("a: 1\nb: 2\nc: 3\n", 5..10, "b: 9\n");
    assert!(
        s.apply(&unit(
            DirtyKind::Insert {
                at: 6,
                text: "x\n".to_string(),
            },
            true,
        ))
        .is_err()
    );
}

#[test]
fn same_region_twice_replaces_owned() {
    let mut s = region("a: 1\nb: 2\nc: 3\n", 5..10, "b: 9\n");
    s.apply(&unit(
        DirtyKind::Region {
            range: 5..10,
            indent: 0,
            text: "b: 9\n".to_string(),
        },
        true,
    ))
    .unwrap();
    assert_materialize_eq!(s, "a: 1\nb: 9\nc: 3\n");
}

#[test]
fn two_inserts_at_same_point_both_materialize() {
    let mut s = SpliceState::new(Arc::from("a: 1\nb: 2\n"));
    for _ in 0..2 {
        s.apply(&unit(
            DirtyKind::Insert {
                at: 5,
                text: "x\n".to_string(),
            },
            true,
        ))
        .unwrap();
    }
    assert_materialize_eq!(s, "a: 1\nx\nx\nb: 2\n");
}

#[test]
fn sequential_regions_after_insert() {
    let mut s = SpliceState::new(Arc::from("a: 1\nb: 2\nc: 3\n"));
    s.apply(&unit(
        DirtyKind::Insert {
            at: 5,
            text: "x\n".to_string(),
        },
        true,
    ))
    .unwrap();
    s.apply(&unit(
        DirtyKind::Region {
            range: 10..15,
            indent: 0,
            text: "c: 8\n".to_string(),
        },
        true,
    ))
    .unwrap();
    assert_materialize_eq!(s, "a: 1\nx\nb: 2\nc: 8\n");
}

#[test]
fn root_scalar_replacement_splices_correctly() {
    let mut s = SpliceState::new(Arc::from("hello\n"));
    let unit = DirtyUnit {
        kind: DirtyKind::Region {
            range: 0..6,
            indent: 0,
            text: "world\n".into(),
        },
        eligible: true,
    };
    s.apply(&unit).unwrap();
    assert_materialize_eq!(s, "world\n");
}
