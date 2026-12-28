//! Direct JSON5 -> Python-object fast path for `load_json5`.
//!
//! The scanner extends the byte-walking shape of [`super::json_fast`] to the
//! bounded configuration subset of JSON5: line/block comments, both quote
//! styles, UTF-8 string bodies, ASCII and Unicode identifier keys, `\uXXXX`
//! escapes (including surrogate pairs), trailing commas, and the JSON5 number
//! spellings (`.5`, `5.`, `+7`, `0x1f`, `Infinity`, `NaN`).
//!
//! Correctness is *only* by whole-document bail: anything the scanner cannot
//! prove equivalent to the AST route — line continuations, escaped identifier
//! keys, malformed tokens, over-deep nesting — returns `None` and the caller
//! runs the existing `pyrs_json::from_json5` path. The fast path must never
//! widen or shift `load_json5`'s grammar; see `docs/dev/perf.md` for the
//! measured case. The 25 code points of JSON5 whitespace are matched by exact
//! UTF-8 byte sequences below; any other high byte stops the scanner and the
//! whole document falls back to the AST.

use std::borrow::Cow;

use pyo3::prelude::*;
use pyo3::types::{PyBool, PyDict, PyFloat, PyList, PyNone, PyString};

/// Owned reference to any Python object (pyo3 0.29 dropped the `PyObject`
/// alias from the prelude).
type PyObject = Py<PyAny>;

/// Depth cap matching the JSON parser's default; deeper input falls back to the
/// general path (which raises the identical depth error).
const MAX_DEPTH: usize = 1000;

/// Repeated member names on large documents reuse one immutable `PyString`.
/// A small linear table beats a hashed map here: configuration documents have
/// only a handful of distinct keys, and comparing `&str` avoids SipHash and a
/// `String` clone on every hit. Small documents never allocate it.
const KEY_CACHE_MIN_LEN: usize = 1024;
const KEY_CACHE_MAX_KEY_LEN: usize = 32;
const KEY_CACHE_MAX_ENTRIES: usize = 32;

struct Scanner<'a> {
    src: &'a [u8],
    text: &'a str,
    pos: usize,
    keys: Vec<(String, PyObject)>,
}

type Bail<T> = Option<T>;

/// Four ASCII hex digits at `at`, read from the byte slice so a malformed
/// escape followed by a multi-byte character never lands on a UTF-8 boundary.
#[inline]
fn hex4(bytes: &[u8], at: usize) -> Option<u32> {
    let mut value = 0_u32;
    for &b in bytes.get(at..at + 4)? {
        let digit = match b {
            b'0'..=b'9' => u32::from(b - b'0'),
            b'a'..=b'f' => u32::from(b - b'a') + 10,
            b'A'..=b'F' => u32::from(b - b'A') + 10,
            _ => return None,
        };
        value = (value << 4) | digit;
    }
    Some(value)
}

/// Advance across a long JSON5 string body sixteen bytes at a time, stopping
/// on the opening quote, a backslash, LF or CR. UTF-8 continuation bytes are
/// never equal to those ASCII stop bytes, so a vector scan cannot leave the
/// string body and the scalar fallback resumes on an exact UTF-8 boundary.
#[cfg(target_arch = "x86_64")]
#[inline]
fn body_stop_sse2(bytes: &[u8], mut pos: usize, quote: u8) -> usize {
    use core::arch::x86_64::*;
    let len = bytes.len();
    // SAFETY: SSE2 is in the x86_64 baseline, and every load is guarded by
    // `pos + 16 <= len`, so the 16-byte vector lies entirely inside `bytes`.
    unsafe {
        let q = _mm_set1_epi8(quote as i8);
        let slash = _mm_set1_epi8(b'\\' as i8);
        let lf = _mm_set1_epi8(b'\n' as i8);
        let cr = _mm_set1_epi8(b'\r' as i8);
        while pos + 16 <= len {
            let v = _mm_loadu_si128(bytes.as_ptr().add(pos) as *const __m128i);
            let m = _mm_or_si128(
                _mm_or_si128(_mm_cmpeq_epi8(v, q), _mm_cmpeq_epi8(v, slash)),
                _mm_or_si128(_mm_cmpeq_epi8(v, lf), _mm_cmpeq_epi8(v, cr)),
            );
            let mask = _mm_movemask_epi8(m) as u32;
            if mask != 0 {
                return pos + mask.trailing_zeros() as usize;
            }
            pos += 16;
        }
    }
    pos
}

/// Length of the JSON5 whitespace UTF-8 sequence starting at `pos`, or `None`
/// when the byte there does not begin one of the 25 `is_json5_ws` code points.
///
/// The non-ASCII members are matched as whole byte sequences so `pos` always
/// lands on a char boundary: neither `pos += 1` nor a `self.text[pos..]` slice
/// ever splits a multi-byte character. U+0085 (NEL) and U+001C..=U+001F are
/// deliberately absent — they are not JSON5 separation, so they stop the
/// scanner and the whole document bails to the AST, which rejects them.
#[inline(never)]
fn json5_ws_advance(src: &[u8], pos: usize) -> Option<usize> {
    match src.get(pos..)? {
        [b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c, ..] => Some(1),
        // U+00A0 NBSP
        [0xC2, 0xA0, ..] => Some(2),
        // U+1680 OGHAM SPACE MARK
        [0xE1, 0x9A, 0x80, ..] => Some(3),
        // U+2000..=U+200A (11 Zs separators), U+2028 LS, U+2029 PS, U+202F NNBSP
        [0xE2, 0x80, 0x80..=0x8A | 0xA8 | 0xA9 | 0xAF, ..] => Some(3),
        // U+205F MEDIUM MATHEMATICAL SPACE
        [0xE2, 0x81, 0x9F, ..] => Some(3),
        // U+3000 IDEOGRAPHIC SPACE
        [0xE3, 0x80, 0x80, ..] => Some(3),
        // U+FEFF ZERO WIDTH NO-BREAK SPACE
        [0xEF, 0xBB, 0xBF, ..] => Some(3),
        _ => None,
    }
}

impl<'a> Scanner<'a> {
    fn new(s: &'a str) -> Self {
        Scanner {
            src: s.as_bytes(),
            text: s,
            pos: 0,
            keys: Vec::new(),
        }
    }

    /// Reuse an existing immutable `PyString` for a repeated member name.
    /// The table is dropped before `try_load` returns while the GIL is held,
    /// so every cached reference is released on the thread that created it.
    #[inline]
    fn cached_key(&mut self, py: Python<'a>, key: Cow<'a, str>) -> PyObject {
        if self.src.len() >= KEY_CACHE_MIN_LEN
            && let Cow::Borrowed(s) = key
            && s.len() <= KEY_CACHE_MAX_KEY_LEN
        {
            for (cached, obj) in &self.keys {
                if cached == s {
                    return obj.clone_ref(py);
                }
            }
            if self.keys.len() < KEY_CACHE_MAX_ENTRIES {
                let obj = PyString::new(py, s).into_any().unbind();
                self.keys.push((s.to_owned(), obj.clone_ref(py)));
                return obj;
            }
            return PyString::new(py, s).into_any().unbind();
        }
        match key {
            Cow::Borrowed(s) => PyString::new(py, s).into_any().unbind(),
            Cow::Owned(s) => PyString::new(py, &s).into_any().unbind(),
        }
    }

    /// Advance past a `//` comment up to (but not including) ASCII LF/CR.
    /// LS/PS do not terminate it, matching `parser.rs::ws_extended`.
    #[inline]
    fn skip_line_comment(&mut self) {
        self.pos += 2;
        while let Some(&b) = self.src.get(self.pos) {
            if b == b'\n' || b == b'\r' {
                break;
            }
            self.pos += 1;
        }
    }

    /// Consume all 25 JSON5 whitespace code points and JSON5 comments.
    /// Every non-ASCII member is consumed by [`json5_ws_advance`] as a whole
    /// UTF-8 sequence; anything else (including U+0085 NEL and U+001C..=U+001F)
    /// leaves `self.pos` on a char boundary for the caller to bail on.
    ///
    /// A `//` comment terminates only on ASCII LF/CR — LS/PS do not end it,
    /// matching `parser.rs::ws_extended`. An unterminated block comment rewinds
    /// to its opening `/`, which makes the next value (or the trailing-content
    /// check) bail rather than silently accepting a malformed document.
    #[inline(always)]
    fn skip_ws(&mut self) {
        loop {
            // 0x09..=0x0D (tab, LF, VT, FF, CR) plus space: Rust's
            // `is_ascii_whitespace` omits VT (0x0B), so spell the contiguous
            // range directly — one subtraction and two comparisons per byte.
            while let Some(&b) = self.src.get(self.pos) {
                if b.wrapping_sub(0x09) <= 4 || b == b' ' {
                    self.pos += 1;
                } else {
                    break;
                }
            }
            // Only `/` can open a comment and only a high byte can start a
            // non-ASCII JSON5 whitespace sequence; skip both checks on every
            // ordinary byte (mirrors `parser.rs::at_separation`).
            let Some(b) = self.peek() else {
                return;
            };
            if b >= 0x80 {
                let Some(len) = json5_ws_advance(self.src, self.pos) else {
                    return;
                };
                self.pos += len;
                continue;
            }
            if b != b'/' {
                return;
            }
            if self.src[self.pos..].starts_with(b"//") {
                self.skip_line_comment();
                continue;
            }
            if self.src[self.pos..].starts_with(b"/*") {
                let slash = self.pos;
                self.pos += 2;
                let mut closed = false;
                while let Some(&b) = self.src.get(self.pos) {
                    if b == b'*' && self.src.get(self.pos + 1) == Some(&b'/') {
                        self.pos += 2;
                        closed = true;
                        break;
                    }
                    self.pos += 1;
                }
                if !closed {
                    self.pos = slash;
                    return;
                }
                continue;
            }
            return;
        }
    }

    #[inline]
    fn peek(&self) -> Option<u8> {
        self.src.get(self.pos).copied()
    }

    /// Parse the top-level value; returns `None` to signal "use the AST path".
    fn value(&mut self, py: Python<'a>, depth: usize) -> Bail<PyObject> {
        // The AST reader refuses at depth 1000, so the scanner must bail at
        // the same boundary; otherwise a 1000-deep document would be accepted
        // here while the fallback rejects it. `depth` counts nested containers
        // already entered, starting at zero for the root value.
        if depth >= MAX_DEPTH {
            return None;
        }
        match self.peek()? {
            b'{' => self.object(py, depth),
            b'[' => self.array(py, depth),
            b'"' => self.string(b'"').map(|s| match s {
                Cow::Borrowed(s) => PyString::new(py, s).into_any().unbind(),
                Cow::Owned(s) => PyString::new(py, &s).into_any().unbind(),
            }),
            b'\'' => self.string(b'\'').map(|s| match s {
                Cow::Borrowed(s) => PyString::new(py, s).into_any().unbind(),
                Cow::Owned(s) => PyString::new(py, &s).into_any().unbind(),
            }),
            b't' => self.lit(py, b"true", |py| {
                PyBool::new(py, true).to_owned().into_any().unbind()
            }),
            b'f' => self.lit(py, b"false", |py| {
                PyBool::new(py, false).to_owned().into_any().unbind()
            }),
            b'n' => self.lit(py, b"null", |py| {
                PyNone::get(py).to_owned().into_any().unbind()
            }),
            b'I' => self.lit(py, b"Infinity", |py| {
                PyFloat::new(py, f64::INFINITY)
                    .to_owned()
                    .into_any()
                    .unbind()
            }),
            b'N' => self.lit(py, b"NaN", |py| {
                PyFloat::new(py, f64::NAN).to_owned().into_any().unbind()
            }),
            b'+' | b'-' | b'.' | b'0'..=b'9' => self.number(py),
            _ => None,
        }
    }

    /// Construct the Python object only after the word matches: a bare `t`, `n`
    /// etc. in a malformed document must not allocate a float or bool.
    #[inline]
    fn lit(
        &mut self,
        py: Python<'a>,
        word: &[u8],
        make: impl FnOnce(Python<'a>) -> PyObject,
    ) -> Bail<PyObject> {
        if self.src[self.pos..].starts_with(word) {
            self.pos += word.len();
            Some(make(py))
        } else {
            None
        }
    }

    /// A JSON5 string, either quote style. Raw UTF-8 bytes are legal content
    /// (including C0 bytes other than LF/CR, LS, PS and NBSP) and are copied
    /// verbatim into the same `PyString` the AST produces; only a line
    /// terminator bails. Of the escape productions only the unambiguous
    /// one-byte, `\xHH` and `\uXXXX` forms are handled; line continuations
    /// and unknown escapes bail.
    fn string(&mut self, quote: u8) -> Bail<Cow<'a, str>> {
        debug_assert!(matches!(self.peek(), Some(b'"') | Some(b'\'')));
        self.pos += 1; // opening quote
        let start = self.pos;
        let bytes = self.src;
        let mut i = self.pos;
        // Only long bodies pay the vector setup; short strings stay scalar.
        #[cfg(target_arch = "x86_64")]
        if bytes.len() - i >= 32 {
            i = body_stop_sse2(bytes, i, quote);
        }
        let mut first_escape: Option<usize> = None;
        loop {
            let b = *bytes.get(i)?;
            if b == quote {
                break;
            }
            if b == b'\n' || b == b'\r' {
                return None;
            }
            if b == b'\\' {
                if first_escape.is_none() {
                    first_escape = Some(i);
                }
                let kind = *bytes.get(i + 1)?;
                if matches!(
                    kind,
                    b'"' | b'\'' | b'/' | b'\\' | b'b' | b'f' | b'n' | b'r' | b't' | b'v' | b'0'
                ) {
                    i += 2;
                } else if kind == b'x'
                    && matches!(
                        bytes.get(i + 2),
                        Some(b'0'..=b'9' | b'a'..=b'f' | b'A'..=b'F')
                    )
                    && matches!(
                        bytes.get(i + 3),
                        Some(b'0'..=b'9' | b'a'..=b'f' | b'A'..=b'F')
                    )
                {
                    i += 4;
                } else if kind == b'u' {
                    // Mirror `parser.rs::unicode_escape`: a high surrogate must
                    // be followed immediately by a `\uDC00..=\uDFFF` pair. Any
                    // isolated surrogate or malformed digit bails the whole doc.
                    let code = hex4(bytes, i + 2)?;
                    match code {
                        0xD800..=0xDBFF => {
                            if bytes.get(i + 6) != Some(&b'\\') || bytes.get(i + 7) != Some(&b'u') {
                                return None;
                            }
                            let low = hex4(bytes, i + 8)?;
                            if !(0xDC00..=0xDFFF).contains(&low) {
                                return None;
                            }
                            i += 12;
                        }
                        0xDC00..=0xDFFF => return None,
                        _ => i += 6,
                    }
                } else {
                    return None;
                }
            } else {
                i += 1;
            }
        }
        let end = i;
        let Some(esc) = first_escape else {
            let s = self.text.get(start..end)?;
            self.pos = end + 1; // consume closing quote
            return Some(Cow::Borrowed(s));
        };
        let mut buf = String::with_capacity(end - start);
        buf.push_str(self.text.get(start..esc)?);
        let mut j = esc;
        while j < end {
            if bytes.get(j) == Some(&b'\\') {
                let kind = *bytes.get(j + 1)?;
                let (c, step) = match kind {
                    b'"' => ('"', 2),
                    b'\'' => ('\'', 2),
                    b'/' => ('/', 2),
                    b'\\' => ('\\', 2),
                    b'b' => ('\u{8}', 2),
                    b'f' => ('\u{c}', 2),
                    b'n' => ('\n', 2),
                    b'r' => ('\r', 2),
                    b't' => ('\t', 2),
                    b'v' => ('\u{b}', 2),
                    b'0' => ('\0', 2),
                    b'x' => {
                        let hi = (*bytes.get(j + 2)? as char).to_digit(16)?;
                        let lo = (*bytes.get(j + 3)? as char).to_digit(16)?;
                        (char::from_u32(hi * 16 + lo)?, 4)
                    }
                    b'u' => {
                        let code = hex4(bytes, j + 2)?;
                        match code {
                            0xD800..=0xDBFF => {
                                debug_assert_eq!(bytes.get(j + 6), Some(&b'\\'));
                                debug_assert_eq!(bytes.get(j + 7), Some(&b'u'));
                                let low = hex4(bytes, j + 8)?;
                                let combined = 0x1_0000 + ((code - 0xD800) << 10) + (low - 0xDC00);
                                (char::from_u32(combined)?, 12)
                            }
                            0xDC00..=0xDFFF => return None,
                            other => (char::from_u32(other)?, 6),
                        }
                    }
                    _ => return None,
                };
                buf.push(c);
                j += step;
            } else {
                let run = j;
                while j < end && bytes[j] != b'\\' {
                    j += 1;
                }
                buf.push_str(self.text.get(run..j)?);
            }
        }
        self.pos = end + 1; // consume closing quote
        Some(Cow::Owned(buf))
    }

    /// A JSON5 number literal. Accepted spellings are the ones the repository's
    /// `resolve_json5_type` maps to the same Python value as a direct parse:
    /// signed decimals, `.5`, `5.`, hex integers and the non-finite words.
    /// Any other form bails; in particular a decimal integer outside `i64`
    /// bails because the resolver turns it into a *string*.
    fn number(&mut self, py: Python<'a>) -> Bail<PyObject> {
        let start = self.pos;
        let mut negative = false;
        if matches!(self.peek(), Some(b'+') | Some(b'-')) {
            negative = self.peek() == Some(b'-');
            self.pos += 1;
        }
        // Signed `Infinity` is dispatched here because it starts with a sign.
        if self.src[self.pos..].starts_with(b"Infinity") {
            self.pos += b"Infinity".len();
            let f = if negative {
                f64::NEG_INFINITY
            } else {
                f64::INFINITY
            };
            return Some(PyFloat::new(py, f).to_owned().into_any().unbind());
        }
        // Hex integer. The resolver parses the digits with `i64::from_str_radix`
        // and only then applies the sign, so an overflowing magnitude bails.
        if self.peek() == Some(b'0') && matches!(self.src.get(self.pos + 1), Some(b'x' | b'X')) {
            self.pos += 2;
            let ds = self.pos;
            while matches!(self.peek(), Some(b'0'..=b'9' | b'a'..=b'f' | b'A'..=b'F')) {
                self.pos += 1;
            }
            if self.pos == ds {
                self.pos = start;
                return None;
            }
            let magnitude = i64::from_str_radix(self.text.get(ds..self.pos)?, 16).ok()?;
            let n = if negative { -magnitude } else { magnitude };
            return Some(n.into_pyobject(py).ok()?.into_any().unbind());
        }
        let digits_start = self.pos;
        let mut saw_leading_dot = false;
        if self.peek() == Some(b'.') {
            saw_leading_dot = true;
            self.pos += 1;
            let fs = self.pos;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
            if self.pos == fs {
                self.pos = start;
                return None;
            }
        } else {
            match self.peek() {
                Some(b'0') => {
                    self.pos += 1;
                    if matches!(self.peek(), Some(b'0'..=b'9')) {
                        self.pos = start; // leading zero -> AST rejects / resolves differently
                        return None;
                    }
                }
                Some(b'1'..=b'9') => {
                    while matches!(self.peek(), Some(b'0'..=b'9')) {
                        self.pos += 1;
                    }
                }
                _ => {
                    self.pos = start;
                    return None;
                }
            }
        }
        let mut is_float = saw_leading_dot;
        if !saw_leading_dot && self.peek() == Some(b'.') {
            is_float = true;
            self.pos += 1;
            // JSON5 allows a trailing dot (`5.`), so no digits are required.
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            is_float = true;
            self.pos += 1;
            if matches!(self.peek(), Some(b'+') | Some(b'-')) {
                self.pos += 1;
            }
            let es = self.pos;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
            if self.pos == es {
                self.pos = start;
                return None;
            }
        }
        if is_float {
            // Rust's `f64` parser accepts every JSON5 float spelling we emit
            // here: `.5`, `5.`, `+7.5`, and exponents with a sign.
            let token = self.text.get(start..self.pos)?;
            let f = token.parse::<f64>().ok()?;
            return Some(PyFloat::new(py, f).to_owned().into_any().unbind());
        }
        let mut acc: u64 = 0;
        for &b in &self.src[digits_start..self.pos] {
            acc = acc.checked_mul(10)?.checked_add(u64::from(b - b'0'))?;
            if acc > i64::MAX as u64 {
                self.pos = start;
                return None;
            }
        }
        let magnitude = i64::try_from(acc).ok()?;
        let n = if negative { -magnitude } else { magnitude };
        Some(n.into_pyobject(py).ok()?.into_any().unbind())
    }

    /// A JSON5 identifier key: ASCII `[A-Za-z_$][A-Za-z0-9_$]*` plus Unicode
    /// `ID_Start` / `ID_Continue` via the same `unicode-ident` tables the AST
    /// parser uses. Escaped keys stay on the AST route; the source bytes are
    /// sliced verbatim, so a Unicode key is the original `str`.
    fn identifier_key(&mut self) -> Bail<Cow<'a, str>> {
        let first = self.peek()?;
        let start = self.pos;
        if matches!(first, b'a'..=b'z' | b'A'..=b'Z' | b'_' | b'$') {
            self.pos += 1;
            while matches!(
                self.peek(),
                Some(b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'$')
            ) {
                self.pos += 1;
            }
            // Pure ASCII keys pay no char decoding and no Unicode table lookup.
            if self.peek().is_none_or(|b| b < 0x80) {
                let s = self.text.get(start..self.pos)?;
                return Some(Cow::Borrowed(s));
            }
        } else if first >= 0x80 {
            let ch = self.text[self.pos..].chars().next()?;
            if !unicode_ident::is_xid_start(ch) {
                return None;
            }
            self.pos += ch.len_utf8();
        } else {
            return None;
        }
        // Only a key carrying non-ASCII code points reaches this loop.
        while let Some(ch) = self.text[self.pos..].chars().next() {
            let ok = if ch.is_ascii() {
                matches!(ch, 'a'..='z' | 'A'..='Z' | '0'..='9' | '_' | '$')
            } else {
                unicode_ident::is_xid_continue(ch)
            };
            if !ok {
                break;
            }
            self.pos += ch.len_utf8();
        }
        let s = self.text.get(start..self.pos)?;
        Some(Cow::Borrowed(s))
    }

    fn object(&mut self, py: Python<'a>, depth: usize) -> Bail<PyObject> {
        self.pos += 1; // '{'
        let dict = PyDict::new(py);
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Some(dict.into_any().unbind());
        }
        loop {
            self.skip_ws();
            let key_text = match self.peek()? {
                b'"' => self.string(b'"')?,
                b'\'' => self.string(b'\'')?,
                _ => self.identifier_key()?,
            };
            let key = self.cached_key(py, key_text);
            // Compact documents put `:` immediately after the key; only call
            // the whitespace scanner when a separator is actually present.
            if self.peek() != Some(b':') {
                self.skip_ws();
                if self.peek() != Some(b':') {
                    return None;
                }
            }
            self.pos += 1;
            self.skip_ws();
            let val = self.value(py, depth + 1)?;
            // Duplicate keys: last value wins, first position kept — PyDict's
            // set_item has the same observable order as the AST's NodeMap.
            dict.set_item(key.bind(py), val).ok()?;
            if !matches!(self.peek(), Some(b',' | b'}')) {
                self.skip_ws();
            }
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                    if self.peek() != Some(b'}') {
                        self.skip_ws();
                    }
                    if self.peek() == Some(b'}') {
                        self.pos += 1;
                        return Some(dict.into_any().unbind());
                    }
                }
                Some(b'}') => {
                    self.pos += 1;
                    return Some(dict.into_any().unbind());
                }
                _ => return None,
            }
        }
    }

    fn array(&mut self, py: Python<'a>, depth: usize) -> Bail<PyObject> {
        self.pos += 1; // '['
        let mut items: Vec<PyObject> = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            let empty: Vec<PyObject> = Vec::new();
            return Some(PyList::new(py, empty).ok()?.into_any().unbind());
        }
        loop {
            self.skip_ws();
            let val = self.value(py, depth + 1)?;
            items.push(val);
            if !matches!(self.peek(), Some(b',' | b']')) {
                self.skip_ws();
            }
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                    if self.peek() != Some(b']') {
                        self.skip_ws();
                    }
                    if self.peek() == Some(b']') {
                        self.pos += 1;
                        return Some(PyList::new(py, items).ok()?.into_any().unbind());
                    }
                }
                Some(b']') => {
                    self.pos += 1;
                    return Some(PyList::new(py, items).ok()?.into_any().unbind());
                }
                _ => return None,
            }
        }
    }
}

/// Attempt the JSON5 fast path. `Some(obj)` = produced a value identical to
/// the AST route; `None` = caller must use the AST path.
pub(crate) fn try_load(py: Python<'_>, json_str: &str) -> Option<Py<PyAny>> {
    let mut sc = Scanner::new(json_str);
    sc.skip_ws();
    let val = sc.value(py, 0)?;
    sc.skip_ws();
    // Reject trailing content: the AST path validates the document fully.
    if sc.pos != sc.src.len() {
        return None;
    }
    Some(val)
}
