//! The INI engine's write-side refusals.
//!
//! The reader keeps its original `Box<dyn std::error::Error>` strings (AC-7),
//! so no reader error is encoded here. The four variants below are the
//! writer's closed set: a tree that cannot be spelled as INI is refused with
//! a stable code, a path, and a detail, never silently dropped.
//!
//! The codes cross a process boundary (a future Python layer maps them onto
//! `ini-serialize-error`), so they are stable strings, not formatting
//! accidents.

use core::fmt;

/// A write-side INI refusal, carrying a stable code and a location.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IniError {
    /// The document root, or a section body, is not a mapping (`E-INI-001`).
    UnsupportedRoot {
        /// Where the offending shape sits (`$`, `$.s`, ...).
        path: String,
        /// What the shape was, and what INI needs instead.
        detail: String,
    },
    /// A key cannot be spelled (`E-INI-002`).
    UnsupportedKey {
        /// Where the offending key sits (`$.s.<key>`).
        path: String,
        /// What cannot be spelled.
        detail: String,
    },
    /// A value cannot be spelled (`E-INI-003`).
    UnsupportedValue {
        /// Where the offending value sits (`$.s.k`).
        path: String,
        /// What cannot be spelled.
        detail: String,
    },
    /// A section name cannot be spelled (`E-INI-004`).
    UnsupportedSection {
        /// Where the offending section sits (`$.<section>`).
        path: String,
        /// What cannot be spelled.
        detail: String,
    },
}

impl IniError {
    /// The stable code this refusal carries.
    ///
    /// Scripts and the i18n layer match on these strings, so they do not
    /// change with the message text.
    pub fn code(&self) -> &'static str {
        match self {
            Self::UnsupportedRoot { .. } => "E-INI-001",
            Self::UnsupportedKey { .. } => "E-INI-002",
            Self::UnsupportedValue { .. } => "E-INI-003",
            Self::UnsupportedSection { .. } => "E-INI-004",
        }
    }

    /// Whether this refusal came from the reader.
    ///
    /// All `IniError` variants are write-side; reader failures keep their
    /// original strings and never reach this type.
    pub fn is_parse_error(&self) -> bool {
        false
    }

    /// The path carried by the refusal (`$`, `$.s`, `$.s.k`, ...).
    pub fn path(&self) -> &str {
        match self {
            Self::UnsupportedRoot { path, .. }
            | Self::UnsupportedKey { path, .. }
            | Self::UnsupportedValue { path, .. }
            | Self::UnsupportedSection { path, .. } => path,
        }
    }
}

impl fmt::Display for IniError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedRoot { path, detail } => {
                write!(f, "{}: unsupported root at {path}: {detail}", self.code())
            }
            Self::UnsupportedKey { path, detail } => {
                write!(f, "{}: unsupported key at {path}: {detail}", self.code())
            }
            Self::UnsupportedValue { path, detail } => {
                write!(f, "{}: unsupported value at {path}: {detail}", self.code())
            }
            Self::UnsupportedSection { path, detail } => {
                write!(
                    f,
                    "{}: unsupported section at {path}: {detail}",
                    self.code()
                )
            }
        }
    }
}

// `core::error::Error` is the `no_std` trait; with `std` linked it is the
// same trait `std::error::Error` names, so `Box<dyn Error>` accepts it.
impl core::error::Error for IniError {}

#[cfg(test)]
mod tests;
