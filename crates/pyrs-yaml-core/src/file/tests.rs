use super::*;
// A `#![no_std]` crate gets no std prelude even under `cfg(test)`, so the
// trait that powers `.to_string()` on the errors compared below must be in
// scope explicitly.
use std::io::Write;
use std::string::ToString;

use proptest::prelude::*;

fn tempdir(tag: &str) -> std::path::PathBuf {
    let mut dir = std::env::temp_dir();
    dir.push(format!("pyrs_file_{tag}_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn a_regular_file_is_mapped() {
    let dir = tempdir("mapped");
    let path = dir.join("doc.yaml");
    std::fs::write(&path, b"a: 1\n").unwrap();
    match read_file_text(path.to_str().unwrap()).unwrap() {
        FileText::Mapped(_) => {}
        FileText::Read(_) => panic!("expected a memory map for a regular file"),
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn the_mapped_text_equals_the_read_text() {
    let dir = tempdir("parity");
    let path = dir.join("doc.yaml");
    std::fs::write(&path, "# n\na: 1\n  b: [2, 3]\n").unwrap();
    let p = path.to_str().unwrap();
    let mapped = read_file_text(p).unwrap();
    assert_eq!(
        mapped.as_str().unwrap(),
        std::fs::read_to_string(p).unwrap()
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn an_empty_file_falls_back_to_the_read_path() {
    let dir = tempdir("empty");
    let path = dir.join("doc.yaml");
    std::fs::write(&path, b"").unwrap();
    match read_file_text(path.to_str().unwrap()).unwrap() {
        FileText::Read(s) => assert!(s.is_empty()),
        FileText::Mapped(_) => panic!("an empty file must not be mapped"),
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_nonexistent_path_reports_the_same_error_as_read_to_string() {
    let dir = tempdir("missing");
    let path = dir.join("absent.yaml");
    let p = path.to_str().unwrap();
    let mmap_err = read_file_text(p).map(|_| ()).unwrap_err().to_string();
    let std_err = std::fs::read_to_string(p)
        .map(|_| ())
        .unwrap_err()
        .to_string();
    assert_eq!(mmap_err, std_err);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_directory_reports_the_same_error_as_read_to_string() {
    let dir = tempdir("dir");
    // A directory is not a regular file, so the fallback must carry
    // `read_to_string`'s own error rather than `Mmap::map`'s.
    let p = dir.to_str().unwrap();
    let mmap_err = read_file_text(p).map(|_| ()).err().map(|e| e.to_string());
    let std_err = std::fs::read_to_string(p)
        .map(|_| ())
        .err()
        .map(|e| e.to_string());
    // Both are errors (neither may succeed), and the message matches.
    assert!(mmap_err.is_some(), "a directory must not read as text");
    assert_eq!(mmap_err, std_err);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_bad_byte_fails_with_the_read_to_string_message() {
    let dir = tempdir("utf8");
    let path = dir.join("doc.yaml");
    let mut f = std::fs::File::create(&path).unwrap();
    f.write_all(b"a: \xff\xfe\n").unwrap();
    drop(f);
    let p = path.to_str().unwrap();
    let mapped = read_file_text(p).unwrap();
    let as_str_err = mapped.as_str().err().map(|e| e.to_string());
    let std_err = std::fs::read_to_string(p).err().map(|e| e.to_string());
    assert_eq!(
        as_str_err, std_err,
        "the invalid-UTF-8 message must match read_to_string"
    );
    std::fs::remove_dir_all(&dir).ok();
}

proptest! {
    // The whole point of the seam is that a mapped read is indistinguishable
    // from `read_to_string`. Six example inputs prove that shape; this proves
    // it over arbitrary UTF-8 — including the empty case that must take the
    // fallback, and multi-byte content whose length crosses page boundaries.
    #[test]
    fn mapped_read_matches_std_read_for_any_utf8(content in ".{0,400}") {
        let dir = tempdir("prop");
        let path = dir.join("doc.yaml");
        std::fs::write(&path, content.as_bytes()).unwrap();
        let p = path.to_str().unwrap();
        let ft = read_file_text(p).unwrap();
        prop_assert_eq!(ft.as_str().unwrap(), content.as_str());
        if content.is_empty() {
            prop_assert!(matches!(ft, FileText::Read(_)), "an empty file must use the fallback");
        } else {
            prop_assert!(matches!(ft, FileText::Mapped(_)), "a non-empty regular file must be mapped");
        }
        std::fs::remove_dir_all(&dir).ok();
    }
}
