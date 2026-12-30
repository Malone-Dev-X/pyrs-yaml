//! The lexical grammar of YAML's standard `!!` tags, apart from any object to build.
//!
//! An explicit tag states the type its author meant, and each tag brings its own lexemes: YAML 1.1's
//! `tag:yaml.org,2002:*` definitions say `!!int 0x1F` is 31, `!!float 1` is `1.0`, and `!!binary aGk=`
//! is `b"hi"`. Those readings are engine semantics rather than Python marshalling, so they live here -
//! the binding's job starts where a value has to become a `Py<PyAny>`, and it may disagree with Python
//! without this file noticing.
//!
//! The split is also what makes the grammar testable: measured 2026-10-15, the six tests below ran only
//! against functions whose signatures name no `Python<'_>`, yet they linked libpython because they sat
//! in the crate that owns the PyO3 dependency. Here they run in the Python-free lane
//! (`cargo nextest run -p pyrs-yaml-core`), which is the lane a contributor without an interpreter
//! develops in.
//!
//! Measured against PyYAML and ruamel - which agree with each other on every case in the tests -
//! `!!str 1.20` is the string `"1.20"`, `!!float 1` is `1.0`, `!!bool yes` is `true`, and
//! `!!binary aGk=` is `b'hi'`. Before this grammar existed, the loader resolved those texts as if the
//! tag were absent, which returned `1.2` (the type changed *and* the trailing zero was lost), `1`,
//! `"yes"` and `"aGk="`.

use alloc::string::String;
use alloc::vec::Vec;

/// The integer spellings the `!!int` tag defines: an optional sign, then base-10 digits or a `0x` /
/// `0o` / `0b` prefixed literal, plus YAML's legacy `07` octal.
///
/// `None` means "not a 64-bit integer in a spelling the tag allows", which the caller reads as either a
/// Python `int` of arbitrary width or a type error - the width is not this function's question.
pub fn integer_i64(text: &str) -> Option<i64> {
    let (sign, body) = match text.strip_prefix('-') {
        Some(rest) => (-1i64, rest),
        None => (1i64, text.strip_prefix('+').unwrap_or(text)),
    };
    if body.is_empty() {
        return None;
    }
    let (radix, digits) = if let Some(rest) = strip_prefix_ci(body, "0x") {
        (16, rest)
    } else if let Some(rest) = strip_prefix_ci(body, "0o") {
        (8, rest)
    } else if let Some(rest) = strip_prefix_ci(body, "0b") {
        (2, rest)
    } else if body.len() > 1 && body.starts_with('0') && body.bytes().all(|b| b.is_ascii_digit()) {
        // Legacy octal: `017` is 15 in YAML 1.1, and both reference libraries read it that way.
        (8, &body[1..])
    } else {
        (10, body)
    };
    if digits.is_empty() {
        return None;
    }
    i64::from_str_radix(digits, radix)
        .ok()
        .map(|n| n.saturating_mul(sign))
}

/// The numbers the `!!float` tag names. Read apart from Python so the boundary is testable.
pub fn float_value(text: &str) -> Option<f64> {
    let digits: String = text.chars().filter(|c| *c != '_').collect();
    match strip_sign_ci(&digits).as_str() {
        // The infinities and the not-a-number of YAML's own float resolution, spelled the way the
        // 1.1 tag defines them - `.inf`, `.Inf`, `.INF`, with the sign the implicit path also takes.
        ".inf" => Some(f64::INFINITY),
        "-.inf" => Some(f64::NEG_INFINITY),
        ".nan" => Some(f64::NAN),
        // A float has to carry a digit: Rust's `parse` also accepts `inf`, `infinity` and `NaN`,
        // which are Python's spellings rather than YAML's. A bare integer is allowed - becoming a
        // float is the whole point of the tag, so `!!float 1` is `1.0` in both references.
        _ if digits.bytes().any(|byte| byte.is_ascii_digit()) => {
            digits.parse::<f64>().ok().filter(|value| value.is_finite())
        }
        _ => None,
    }
}

/// Base64 as the `!!binary` tag uses it: whitespace is layout and is dropped, and the padding is read
/// leniently (`aGk===` decodes, as both reference libraries decode it).
pub fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let mut sextets: Vec<u8> = Vec::with_capacity(text.len());
    let mut padding = 0usize;
    for byte in text.bytes() {
        match byte {
            b' ' | b'\t' | b'\n' | b'\r' => continue,
            b'=' => padding += 1,
            _ => {
                if padding > 0 {
                    // Only trailing `=` is legal; anything after it makes the body unreadable.
                    return None;
                }
                sextets.push(base64_value(byte)?);
            }
        }
    }
    if sextets.is_empty() {
        return Some(Vec::new());
    }
    let mut out: Vec<u8> = Vec::with_capacity(sextets.len() * 3 / 4);
    let mut index = 0usize;
    while index + 4 <= sextets.len() {
        let group = &sextets[index..index + 4];
        let n = u32::from(group[0]) << 18
            | u32::from(group[1]) << 12
            | u32::from(group[2]) << 6
            | u32::from(group[3]);
        out.push((n >> 16) as u8);
        out.push((n >> 8) as u8);
        out.push(n as u8);
        index += 4;
    }
    match sextets.len() - index {
        0 => {}
        2 => {
            let n = u32::from(sextets[index]) << 18 | u32::from(sextets[index + 1]) << 12;
            out.push((n >> 16) as u8);
        }
        3 => {
            let n = u32::from(sextets[index]) << 18
                | u32::from(sextets[index + 1]) << 12
                | u32::from(sextets[index + 2]) << 6;
            out.push((n >> 16) as u8);
            out.push((n >> 8) as u8);
        }
        // A single leftover sextet cannot name a byte; that is a broken body, not a short one.
        _ => return None,
    }
    // The trailing group may declare padding; extra `=` is tolerated because both reference
    // libraries tolerate it, and refusing it breaks a document nobody meant to break.
    let _ = padding;
    Some(out)
}

fn base64_value(byte: u8) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

fn strip_prefix_ci<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    if text.len() >= prefix.len() && text[..prefix.len()].eq_ignore_ascii_case(prefix) {
        Some(&text[prefix.len()..])
    } else {
        None
    }
}

fn strip_sign_ci(text: &str) -> String {
    match text.strip_prefix('-') {
        Some(rest) => format!("-{}", rest.to_ascii_lowercase()),
        None => text.strip_prefix('+').unwrap_or(text).to_ascii_lowercase(),
    }
}

#[cfg(test)]
mod tests;
