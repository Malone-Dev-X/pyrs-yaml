use super::*;

#[test]
fn shifted_moves_every_offset_kind() {
    let region = DirtyUnit {
        kind: DirtyKind::Region {
            range: 100..140,
            indent: 2,
            text: "x".into(),
        },
        eligible: true,
    };
    let got = region.shifted(80);
    assert_eq!(
        got.kind,
        DirtyKind::Region {
            range: 20..60,
            indent: 2,
            text: "x".into()
        }
    );
    assert!(got.eligible);
    let ins = DirtyUnit {
        kind: DirtyKind::Insert {
            at: 90,
            text: "y".into(),
        },
        eligible: false,
    };
    assert_eq!(
        ins.shifted(95).kind,
        DirtyKind::Insert {
            at: 0,
            text: "y".into()
        }
    );
}

#[test]
fn test_dirty_kind_insert() {
    let kind = DirtyKind::Insert {
        at: 5,
        text: "hello".into(),
    };
    match kind {
        DirtyKind::Insert { at, text } => {
            assert_eq!(at, 5);
            assert_eq!(text, "hello");
        }
        _ => panic!("expected Insert"),
    }
}

#[test]
fn test_dirty_kind_delete() {
    let kind = DirtyKind::Delete { range: 3..7 };
    match kind {
        DirtyKind::Delete { range } => {
            assert_eq!(range, 3..7);
        }
        _ => panic!("expected Delete"),
    }
}

#[test]
fn test_dirty_kind_region() {
    let kind = DirtyKind::Region {
        range: 0..5,
        indent: 2,
        text: "abc".into(),
    };
    match kind {
        DirtyKind::Region {
            range,
            indent,
            text,
        } => {
            assert_eq!(range, 0..5);
            assert_eq!(indent, 2);
            assert_eq!(text, "abc");
        }
        _ => panic!("expected Region"),
    }
}

#[test]
fn test_dirty_unit_ineligible() {
    let unit = DirtyUnit {
        kind: DirtyKind::Delete { range: 0..1 },
        eligible: false,
    };
    assert!(!unit.eligible);
}
