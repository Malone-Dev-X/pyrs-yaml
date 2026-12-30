//! Sourcing a document's text from a file, optionally without copying it into
//! the heap first.
//!
//! The default build reads with [`std::fs::read_to_string`], exactly as the
//! binding always did. With the `mmap` feature a regular, non-empty file is
//! mapped read-only instead, so the parser reads straight through the page
//! cache and the only whole-file heap allocation left on the path is the
//! `Arc<str>` source an editable document keeps for round-tripping — that one
//! cannot be elided, because the document's lifetime must not ride on a mapping
//! of a file the caller can truncate from under it (a truncated map faults
//! `SIGBUS`).
//!
//! That lifetime constraint is also why the mapping is the *narrow* case. Empty
//! files, directories and other non-regular paths fall back to
//! `read_to_string` rather than being mapped, which keeps their error bytes —
//! `Is a directory (os error 21)`, for one — identical to the non-`mmap` build
//! instead of replacing them with a mapping error (`Mmap::map` on a directory
//! reports a different kind, and on an empty file errors outright). A caller
//! that gets a [`FileText::Mapped`] still has to validate it: [`FileText::as_str`]
//! returns the same `InvalidData` message `read_to_string` raises on a
//! non-UTF-8 file, so the two paths fail a bad byte the same way.

/// A file's text, owned or memory-mapped, kept alive so [`FileText::as_str`] can
/// hand out a borrow of it.
pub enum FileText {
    /// A copy made by `std::fs::read_to_string`.
    Read(alloc::string::String),
    /// A read-only memory map, present only with the `mmap` feature.
    #[cfg(feature = "mmap")]
    Mapped(memmap2::Mmap),
}

impl FileText {
    /// The text as a `&str`, validating it is UTF-8.
    ///
    /// A [`FileText::Read`] is already validated (so this never fails); a
    /// [`FileText::Mapped`] is checked here, and a bad byte is reported with the
    /// same `InvalidData` message `read_to_string` would have produced, so a
    /// caller maps the two paths' errors identically.
    pub fn as_str(&self) -> Result<&str, std::io::Error> {
        match self {
            FileText::Read(s) => Ok(s.as_str()),
            #[cfg(feature = "mmap")]
            FileText::Mapped(m) => std::str::from_utf8(m).map_err(|_| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "stream did not contain valid UTF-8",
                )
            }),
        }
    }
}

/// Read a file's text for parsing.
///
/// With the `mmap` feature, a regular file of non-zero length is mapped and
/// returned as [`FileText::Mapped`]; every other path — empty file, directory,
/// special file, and the whole function in a non-`mmap` build — goes through
/// [`std::fs::read_to_string`] so its IO errors are the ones the caller already
/// expects.
pub fn read_file_text(path: &str) -> Result<FileText, std::io::Error> {
    #[cfg(feature = "mmap")]
    {
        let file = std::fs::File::open(path)?;
        let metadata = file.metadata()?;
        if metadata.is_file() && metadata.len() > 0 {
            // SAFETY: a read-only map of a regular file the caller is about to
            // parse. It is unsound only if the file is truncated or otherwise
            // shrinks while mapped, which would fault `SIGBUS` mid-read — the
            // reason this path is an opt-in feature rather than the default.
            let mmap = unsafe { memmap2::Mmap::map(&file)? };
            return Ok(FileText::Mapped(mmap));
        }
        // Empty, a directory or a non-regular file: `read_to_string` is what the
        // caller's error handling already describes, so fall through to it.
    }
    Ok(FileText::Read(std::fs::read_to_string(path)?))
}

#[cfg(all(test, feature = "mmap"))]
mod tests;
