use super::*;

#[test]
fn tty_stdin_answers_with_help_instead_of_blocking() {
    let err = read_input_with_tty(&None, true).unwrap_err().to_string();
    assert!(err.contains("stdin is a terminal"), "{err}");
    assert!(err.contains("pyq get"), "{err}");
    assert!(!err.contains("did you mean"), "{err}");
    let err = read_input_with_tty(&Some(PathBuf::from("-")), true)
        .unwrap_err()
        .to_string();
    assert_eq!(err, STDIN_TTY_HELP);
}

#[test]
fn an_explicit_file_ignores_the_tty_guard() {
    let dir = std::env::temp_dir().join(format!("pyq-tty-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("doc.yaml");
    std::fs::write(&path, "a: 1\n").unwrap();
    let text = read_input_with_tty(&Some(path), true).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    assert_eq!(text, "a: 1\n");
}
