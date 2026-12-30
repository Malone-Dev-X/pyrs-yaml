use super::comment::opens_quoted_node;
use crate::ast::Chomping;
use alloc::string::{String, ToString};

/// 反转义双引号 YAML 字符串中的转义序列。
///
/// 支持的转义序列：`\n`, `\r`, `\t`, `\\`, `\"`, `\/`, `\0`, `\a`, `\b`,
/// `\f`, `\e`, `\ `（空格），行续接（`\` + 换行），`\uXXXX`（Unicode），`\UXXXXXXXX`（Unicode），`\xXX`（十六进制）。
///
/// # Arguments
/// * `s` - 包含转义序列的字符串（不含外层双引号）。
///
/// # Returns
/// 反转义后的字符串。
///
/// # Examples
/// ```rust
/// use pyrs_yaml_core::parser::yaml::scalar::unescape_double_quoted;
/// assert_eq!(unescape_double_quoted(r#"hello\nworld"#), "hello\nworld");
/// assert_eq!(unescape_double_quoted(r"\u0041"), "A");
/// ```
pub fn unescape_double_quoted(s: &str) -> String {
    // Every transformation below keys off a backslash; with none present the
    // output equals the input, so skip the per-char state machine entirely
    // (common case: quoted scalars without escapes).
    if !s.contains('\\') {
        return s.to_string();
    }
    let mut result = String::with_capacity(s.len());
    let mut chars = s.chars();

    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => result.push('\n'),
                Some('r') => result.push('\r'),
                Some('t') => result.push('\t'),
                Some('\\') => result.push('\\'),
                Some('"') => result.push('"'),
                Some('/') => result.push('/'),
                Some('0') => result.push('\0'),
                Some('a') => result.push('\x07'),
                Some('b') => result.push('\x08'),
                Some('f') => result.push('\x0C'),
                Some('e') => result.push('\x1B'),
                Some(' ') => result.push(' '),
                Some('\n') => {
                    // Escaped line break folding (YAML 1.2 §5.7): the break and the
                    // *s-space* that follows it disappear. `char::is_whitespace` is
                    // Unicode-wide and would also delete a leading NBSP, which is
                    // content — the value would come back shorter than it was.
                    while let Some(&next) = chars.clone().peekable().peek() {
                        if pyrs_schema::is_yaml_blank(next) {
                            chars.next();
                        } else {
                            break;
                        }
                    }
                }
                Some('u') => {
                    let hex: String = chars.by_ref().take(4).collect();
                    result.push_str(&unescape_unicode_hex(&hex, 4));
                }
                Some('U') => {
                    let hex: String = chars.by_ref().take(8).collect();
                    result.push_str(&unescape_unicode_hex(&hex, 8));
                }
                Some('x') => {
                    let hex: String = chars.by_ref().take(2).collect();
                    result.push_str(&unescape_hex_escape(&hex));
                }
                Some(other) => {
                    result.push('\\');
                    result.push(other);
                }
                None => result.push('\\'),
            }
        } else {
            result.push(c);
        }
    }

    result
}

/// Decode a hex string as a Unicode code point and return the character.
fn unescape_unicode_hex(hex: &str, expected_len: usize) -> String {
    if hex.len() != expected_len {
        return String::new();
    }
    match u32::from_str_radix(hex, 16) {
        Ok(code_point) => char::from_u32(code_point).map_or(String::new(), |c| c.to_string()),
        Err(_) => String::new(),
    }
}

/// Decode a two-character hex escape and return the character.
fn unescape_hex_escape(hex: &str) -> String {
    if hex.len() != 2 {
        return String::new();
    }
    match u8::from_str_radix(hex, 16) {
        Ok(byte) => (byte as char).to_string(),
        Err(_) => String::new(),
    }
}

/// 块标量头的探测结果：`|`/`>` 后可以带 chomping（`-`/`+`）与显式缩进
/// 指示器（`1`-`9`），两者可任意组合（如 `|-2`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BlockHeader {
    /// Chomping 指示符。
    pub chomping: Chomping,
    /// 显式缩进指示器（`|2` 中的 `2`）；`None` 表示源码未显式给出。
    pub indent: Option<u8>,
}

/// 解析紧跟块标量 sigil（`|`/`>`）之后的字节，判定它是否是一个合法的块头部，
/// 并从中取出 chomping 与缩进指示符。
///
/// 合法块头部的文法：sigil 后至多一个 `1`-`9` 数字与一个 `-`/`+`（顺序不限），
/// 其后只能再接空白或一个 `# 注释`，直至行末。任一不合规的字符都会让它被否定
/// （例如普通/带引号键里内嵌的 `|1:`，其 `1` 后面紧跟 `:` 便不合格）。
/// `from` 是 sigil 之后第一个字节，`line_end` 是该头部行的结束偏移（不含换行）。
fn parse_block_header_tail(bytes: &[u8], from: usize, line_end: usize) -> Option<BlockHeader> {
    let mut chomping = Chomping::Clip;
    let mut indent: Option<u8> = None;
    let mut tail = from;
    while tail < line_end {
        match bytes[tail] {
            b'1'..=b'9' if indent.is_none() => {
                indent = Some(bytes[tail] - b'0');
                tail += 1;
            }
            b'-' if matches!(chomping, Chomping::Clip) => {
                chomping = Chomping::Strip;
                tail += 1;
            }
            b'+' if matches!(chomping, Chomping::Clip) => {
                chomping = Chomping::Keep;
                tail += 1;
            }
            b' ' | b'\t' => tail += 1,
            // A `#` begins a trailing comment; everything after it is ignored,
            // so the sigil is a valid header.
            b'#' => return Some(BlockHeader { chomping, indent }),
            // Any other byte means this sigil is not a block header.
            _ => return None,
        }
    }
    Some(BlockHeader { chomping, indent })
}

/// 依据块标量**内容首字节**在源码中的位置，定位并解析它的头部（`|`/`>`），
/// 返回 chomping 与显式缩进指示符。
///
/// `content_start` 是 granit 报告给该块标量 span 的**内容首字节**偏移——块标量的
/// span 落在内容上而非头部行，头部 `|`/`>` 恒在内容之前的那一物理行。本函数**按
/// 字节**回退到头部所在物理行，再取该行上第一个尾部符合块头部文法的 `|`/`>`。
///
/// 相比早先“按解析器行号向上逐行扫描”的做法，这里有三个由构造保证的性质：
/// - **对 `\r` 免疫**：granit 只把 `\n` 计为换行，源码 `\r` 会把头部行与内容行折进
///   同一逻辑行，基于行号的向上扫描会落到错误的行、在 emit/重读之间翻转 `|N`↔`|`
///   （libFuzzer `yaml_roundtrip` crash-bdf3f15f）。按字节读取源码真实布局则不受影响。
/// - **绝不触碰内容行**：只看内容之前的那一行，内容行里出现的 `|`/`>` 不会被误判为
///   头部（同一 crash 家族的另一形态）。
/// - **尾部文法而非位置启发式**：带引号或普通键里内嵌的 `|`（如 `k:yam  |1: |2` 键内
///   的 `|1`，其后紧跟 `:`）因尾部不合规而被否定，唯一能延伸到行末（或注释）的合法
///   sigil 才是真头部（libFuzzer `yaml_roundtrip` crash-cad17b2b）。头部至多一个尾部
///   合法的 sigil，故“第一个”即“唯一一个”，注释里内嵌的 `|` 也不会被误取。
///
/// 时间复杂度为 O(头部行宽)，不再随块标量所在深度做二次方的 `lines().nth()` 扫描。
///
/// # Arguments
/// * `yaml` - 原始 YAML 文本。
/// * `content_start` - 块标量**内容首字节**的字节偏移。
///
/// # Returns
/// 探测到的块标量头；未找到合法 `|`/`>` 头部时返回默认值（`Clip` + 无缩进指示器）。
///
/// # Examples
/// ```rust
/// use pyrs_yaml_core::parser::yaml::scalar::detect_block_header;
/// // "yaml: |2\n  x\n"：内容首字节 `x` 位于偏移 10。
/// let h = detect_block_header("yaml: |2\n  x\n", 10);
/// assert_eq!(h.indent, Some(2));
/// ```
pub fn detect_block_header(yaml: &str, content_start: usize) -> BlockHeader {
    let bytes = yaml.as_bytes();
    let content_start = content_start.min(bytes.len());

    // Back up over the first content line's leading indentation, then over any
    // (entirely blank) lines above it, to the last non-blank byte before the
    // content — which is the end of the header line.
    let mut end = content_start;
    while end > 0 && matches!(bytes[end - 1], b' ' | b'\t') {
        end -= 1;
    }
    while end > 0 && matches!(bytes[end - 1], b'\n' | b'\r') {
        end -= 1;
        while end > 0 && matches!(bytes[end - 1], b' ' | b'\t' | b'\n' | b'\r') {
            end -= 1;
        }
    }

    // A block scalar with **no content line** is given a span that starts on the header's own
    // sigil, so the backup above walks past the `: ` between the key and the sigil and stops on the
    // key — with no sigil in the scanned range, `strip: >-` reads as Clip and the round trip drops
    // the author's indicator (measured: granit reports 7..11 for `"strip: >-\n\n"`, starting at the
    // `>`; `"keep: |+\n\n"` and `"b: |2\n\n"` lose `+` and the indent the same way). So when the
    // span starts on a sigil and that sigil is not the first byte of its own line, this *is* the
    // header line: scan its indicators up to the line's end. A content line that merely begins with
    // `|` or `>` is preceded by a line break, which the guard below leaves to the normal path.
    if matches!(bytes.get(content_start), Some(b'|') | Some(b'>')) {
        let mut prior = content_start;
        while prior > 0 && matches!(bytes[prior - 1], b' ' | b'\t') {
            prior -= 1;
        }
        if prior == 0 || !matches!(bytes[prior - 1], b'\n' | b'\r') {
            let mut line_end = content_start + 1;
            while line_end < bytes.len() && !matches!(bytes[line_end], b'\n' | b'\r') {
                line_end += 1;
            }
            if let Some(header) = parse_block_header_tail(bytes, content_start + 1, line_end) {
                return header;
            }
        }
    }

    // Start of the header's physical line: just after the preceding line break
    // (granit's `\n`-only rule aside, we split on either break for byte truth).
    let line_start = (0..end)
        .rev()
        .find(|&k| bytes[k] == b'\n' || bytes[k] == b'\r')
        .map_or(0, |k| k + 1);

    // `|` (0x7C) and `>` (0x3E) are ASCII and never occur inside a multi-byte
    // UTF-8 sequence, so a byte scan locates every candidate sigil safely.
    // A header's sigil is a token of its own: it starts its line or follows a blank, and it is
    // never inside a quoted scalar. The position guard alone is not enough — a quoted key such as
    // `"0 >+#"` puts its `>` after a blank and gives it a validating tail (`+#` reads as Keep plus
    // a comment), so the `>` shadowed the real `|` on the next line and the emission gained a `+`
    // the source never wrote (GitHub issue #800, `? 0 >+#: |`). Track the quote the line is in and
    // skip every byte inside it. A quote opens a region only where a node can begin, per
    // `opens_quoted_node`: an apostrophe inside a plain key (`don't: |+`) is that key's own text.
    // A backslash escapes the next byte in a double-quoted scalar, and a doubled single quote is
    // one escaped quote inside a single-quoted scalar.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Quote {
        None,
        Single,
        Double,
    }
    let mut quote = Quote::None;
    let mut idx = line_start;
    while idx < end {
        let byte = bytes[idx];
        match quote {
            Quote::Double => {
                if byte == b'\\' {
                    idx += 1;
                } else if byte == b'"' {
                    quote = Quote::None;
                }
                idx += 1;
                continue;
            }
            Quote::Single => {
                if byte == b'\'' {
                    if bytes.get(idx + 1) == Some(&b'\'') {
                        idx += 2;
                        continue;
                    }
                    quote = Quote::None;
                }
                idx += 1;
                continue;
            }
            Quote::None => {}
        }
        // A quote opens a quoted region only when it actually closes on this header line.
        // `opens_quoted_node` decides where a scalar *could* begin, which is not the same as one
        // beginning here: a `'` after `? ` looks like an explicit-key indicator, but when the line
        // already holds a plain scalar (`< ? ': |+`) the `?` and the apostrophe are that scalar's
        // own text. An unmatched quote used to open a region that swallowed the real `|+` on the
        // same line, so the emission lost its chomping indicator on the next round (issue #852,
        // libFuzzer `yaml_roundtrip` crash-354b3046; the sibling of issue #810 bug B, where the
        // `?` follows a non-blank and `opens_quoted_node`'s run check already refuses it).
        // A quoted key always closes before the sigil, so this guard cannot hide a real one.
        if matches!(byte, b'"' | b'\'') && opens_quoted_node(bytes, line_start, idx) && {
            let mut j = idx + 1;
            let mut closed = false;
            while j < end {
                if byte == b'\'' {
                    if bytes[j] == b'\'' {
                        // A doubled quote is escaped content, not the close.
                        if bytes.get(j + 1) == Some(&b'\'') {
                            j += 2;
                            continue;
                        }
                        closed = true;
                        break;
                    }
                } else if bytes[j] == b'\\' {
                    // A backslash escapes the next byte inside a double-quoted scalar.
                    j += 2;
                    continue;
                } else if bytes[j] == b'"' {
                    closed = true;
                    break;
                }
                j += 1;
            }
            closed
        } {
            quote = if byte == b'"' {
                Quote::Double
            } else {
                Quote::Single
            };
            idx += 1;
            continue;
        }
        // A `#` at the line start or after a blank opens a comment: every byte
        // after it (including a `|`/`>`) is comment text, not a header. Stop the
        // scan so a comment like `# >` above an empty block scalar is not read as
        // the header — its empty tail would validate as Clip and shadow the real
        // `>+` on the next line, which the content-start fallback below recovers
        // (libFuzzer `yaml_roundtrip` crash-4886e2a5 / crash-ea1fdf7a).
        if byte == b'#' && (idx == line_start || matches!(bytes[idx - 1], b' ' | b'\t')) {
            break;
        }
        // The other shadowing shape is an anchor's name: `&>#` has the `>` flush against
        // `&`, so the position guard still rejects it (libFuzzer `yaml_roundtrip`
        // crash-6d0caaa2 / crash-3411a423). Both guards answer one question: is this a sigil
        // token, or a byte embedded in a key, an anchor or a comment?
        if idx != line_start && !matches!(bytes[idx - 1], b' ' | b'\t') {
            idx += 1;
            continue;
        }
        if byte == b'|' || byte == b'>' {
            // The first sigil whose tail reaches the line end (or a comment) as
            // a valid header is the block header — at most one can qualify.
            if let Some(header) = parse_block_header_tail(bytes, idx + 1, end) {
                return header;
            }
        }
        idx += 1;
    }

    // Nothing above the content held a sigil, so the backup stopped on some other line. That is a
    // content-less block scalar whose own line *is* the header, which is what a note in front of it
    // produces: measured on `" #Irrr\n>+4\r#"`, the backup ended on `# Irrr`, no sigil was found
    // there, and the default answered Clip - so the author's `+` survived one emission and not the
    // next, while the same document without the note (`">+4\r#"`) settled. Tried only after the scan
    // above, this leaves a content line that merely begins with a sigil (`"a: |\n  > x"`) on the
    // normal path, because there the header was found on the line before it and already returned.
    if matches!(bytes.get(content_start), Some(b'|') | Some(b'>')) {
        let mut prior = content_start;
        while prior > 0 && matches!(bytes[prior - 1], b' ' | b'\t') {
            prior -= 1;
        }
        if prior == 0 || matches!(bytes[prior - 1], b'\n' | b'\r') {
            let mut line_end = content_start + 1;
            while line_end < bytes.len() && !matches!(bytes[line_end], b'\n' | b'\r') {
                line_end += 1;
            }
            if let Some(header) = parse_block_header_tail(bytes, content_start + 1, line_end) {
                return header;
            }
        }
    }

    // An empty block scalar *inside an explicit key body* gets a span whose start is the `:` that
    // closes the key, one physical line below its header (measured: granit reports 13..13 for
    // `?\n  0?,': |+\n:\n  ~\n`, where the `|+` sits at 10). Neither content-start fallback above
    // fires because byte 13 is `:`. The guard here is deliberately narrow: the span's line must
    // consist only of the explicit-key value marker (indent + `:` + break), and the line above it
    // must end in a valid sigil header. A content line beginning with `|`, a quoted key holding a
    // sigil, and an anchor's `&>` all fail one of those two tests and keep the old default.
    // Cheap gate first: the measured shape starts on `:`, so every other call — including every
    // block scalar with a content line, which already returned from the main scan — leaves this
    // fallback without a single back-scan. That keeps the recovery free on the hot parse path.
    if bytes.get(content_start) != Some(&b':') {
        return BlockHeader::default();
    }
    let span_line_start = (0..content_start)
        .rev()
        .find(|&k| bytes[k] == b'\n' || bytes[k] == b'\r')
        .map_or(0, |k| k + 1);
    let span_line_end = (span_line_start..bytes.len())
        .find(|&k| bytes[k] == b'\n' || bytes[k] == b'\r')
        .unwrap_or(bytes.len());
    let span_line = &bytes[span_line_start..span_line_end];
    let leading = span_line
        .iter()
        .position(|b| !matches!(b, b' ' | b'\t'))
        .unwrap_or(span_line.len());
    let is_explicit_key_close =
        span_line.get(leading) == Some(&b':') && leading + 1 == span_line.len();
    if is_explicit_key_close && span_line_start > 0 {
        let mut prior_end = span_line_start - 1;
        while prior_end > 0 && matches!(bytes[prior_end - 1], b' ' | b'\t') {
            prior_end -= 1;
        }
        let prior_start = (0..prior_end)
            .rev()
            .find(|&k| bytes[k] == b'\n' || bytes[k] == b'\r')
            .map_or(0, |k| k + 1);
        let line = &bytes[prior_start..prior_end];
        // The tail grammar is the guard, not position guessing: a sigil inside a quoted key or
        // an anchor is followed by the quote/colon/name that closes it, so `parse_block_header_tail`
        // refuses it. Only a sigil whose tail reaches this line's end can be the header — the same
        // answer the main scan reaches, without a second quote tracker (GitHub issue #800).
        // Try every sigil, not just the first: an explicit key may itself contain a `|` before
        // the real `|+` at the end of the line (`? 0|,': |+` from issue #814). The first sigil's
        // tail is rejected by the grammar, the trailing header's is not — exactly the same
        // first-legal-tail rule the main scan applies above.
        for k in line
            .iter()
            .enumerate()
            .filter_map(|(i, b)| matches!(b, b'|' | b'>').then_some(i))
        {
            let sigil = prior_start + k;
            if let Some(header) = parse_block_header_tail(bytes, sigil + 1, prior_end) {
                return header;
            }
        }
    }

    BlockHeader::default()
}

#[cfg(test)]
mod tests;
