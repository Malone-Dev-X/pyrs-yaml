use super::*;

#[test]
fn test_node_is_flow_scalar() {
    assert!(!node_is_flow(&CustomNode::plain_scalar("x")));
}

#[test]
fn test_line_start_end() {
    let offsets = vec![0, 5, 10, 15];
    assert_eq!(line_start(&offsets, 3), 0);
    assert_eq!(line_end(&offsets, 3, 15), 5);
    assert_eq!(line_end(&offsets, 8, 15), 10);
}

#[test]
fn test_line_end_last_line() {
    let offsets = vec![0, 5, 10];
    assert_eq!(line_end(&offsets, 12, 15), 15);
}

#[test]
fn test_line_indent_counts_spaces() {
    let text = "    key: val\n  next: v\n";
    let offsets = vec![0, 13];
    assert_eq!(line_indent(&offsets, text, 0), 4);
    assert_eq!(line_indent(&offsets, text, 13), 2);
}

#[test]
fn test_line_aligned_expands_range() {
    let text = "  a: 1\n  b: 2\n";
    let offsets = vec![0, 7, 13];
    let range = line_aligned(2..5, &offsets, text);
    assert_eq!(range, 0..7);
}

#[test]
fn test_extend_delete_over_comments_extends_backward() {
    let text = "# comment\nkey: val\n";
    let offsets = vec![0, 10];
    let range = 10..14;
    let extended = extend_delete_over_comments(range, &offsets, text);
    assert_eq!(extended, 0..14);
}

#[test]
fn test_extend_delete_over_comments_no_comment() {
    let text = "a: 1\nb: 2\n";
    let offsets = vec![0, 5, 10];
    let range = 5..8;
    let extended = extend_delete_over_comments(range, &offsets, text);
    assert_eq!(extended, 5..8);
}
