use alloc::string::String;
use alloc::vec::Vec;

/// Pre-compute the byte offset of the start of each line in the given text.
///
/// The returned vector has one entry per line, where `line_offsets[line]`
/// is the byte offset of the first byte of that line in `yaml`.
///
/// # Arguments
/// * `yaml` - The raw YAML text.
///
/// # Returns
/// A vector of byte offsets, one per line. The length is `number_of_lines + 1`
/// (the extra entry is the offset past the final character, for convenience).
pub fn compute_line_offsets(yaml: &str) -> Vec<usize> {
    scan_yaml(yaml).line_offsets
}

/// Result of a single full-text scan over the input.
///
/// Collects everything the parser needs from the raw text in one pass,
/// avoiding separate `contains('#')`/`contains('&')`/`is_ascii()`/line-offset
/// traversals (4 full scans on comment-free documents before the parser runs).
#[derive(Debug)]
pub struct YamlScan {
    /// Byte offset of the start of each line (`len = lines + 1`).
    pub line_offsets: Vec<usize>,
    /// Whether the text contains a `#` (possible comment).
    pub has_hash: bool,
    /// Whether the text contains an `&` (possible anchor).
    pub has_amp: bool,
    /// Whether the text is entirely ASCII.
    pub is_ascii: bool,
}

/// Single pass over `yaml` collecting line offsets and marker presence.
pub fn scan_yaml(yaml: &str) -> YamlScan {
    let mut offsets = Vec::with_capacity(yaml.len() / 16 + 1);
    offsets.push(0);
    let mut has_hash = false;
    let mut has_amp = false;
    let mut is_ascii = true;
    for (i, byte) in yaml.bytes().enumerate() {
        match byte {
            b'\n' => offsets.push(i + 1),
            b'#' => has_hash = true,
            b'&' => has_amp = true,
            0x00..=0x7f => {}
            _ => is_ascii = false,
        }
    }
    YamlScan {
        line_offsets: offsets,
        has_hash,
        has_amp,
        is_ascii,
    }
}

/// Check if a character can continue an unquoted anchor name.
///
/// Mirrors granit's `is_anchor_char` — printable, not `s-space`/break, not a flow
/// indicator, not `z` — so the harvested run is the maximal run the reader
/// stored. `char::is_whitespace` is the wrong vocabulary here: it also matches
/// NBSP, which granit treats as ordinary name content, so a Unicode trim would
/// cut `&a<NBSP>b` down to `a` and silently rename the anchor on re-emission.
/// `is_yaml_document_char` stays on top because the AST must hold text our own
/// reader accepts inside a document (U+FEFF and the noncharacters, #262).
fn is_valid_anchor_char(c: char) -> bool {
    // ASCII fast path, which is every real anchor name: printable ASCII minus the
    // flow indicators and the blanks. The flow indicators are all ASCII, so the
    // non-ASCII arm below needs no test for them.
    if c.is_ascii() {
        return matches!(c, '!'..='~') && !matches!(c, '\t' | '{' | '}' | '[' | ']' | ',');
    }
    pyrs_schema::is_yaml_document_char(c) && !pyrs_schema::is_yaml_blank(c)
}

/// Resolve the anchor name granit attached to a node whose content begins at
/// byte offset `byte_start`, without re-scanning the whole document.
///
/// granit's event stream marks a node as anchored (`anchor_id != 0`) but hands
/// back only the numeric id, never the `&name` text — so the display name for
/// round-trip re-emission must be recovered from the source. The id *is*
/// granit's authoritative decision about **which** tokens are anchors, so the
/// recovery does not need to make that decision again: it only reads the name
/// back at the exact site granit pointed to.
///
/// We scan left from `byte_start` for the nearest `&` that (a) sits at a
/// node-start boundary and (b) is followed by a non-empty `is_valid_anchor_char`
/// run ending at or before `byte_start`. That run reproduces the maximal name
/// granit's own `scan_anchor` stored in `TokenType::Anchor`. The lookup is
/// *position-isolated*: because granit tells us an anchored node begins here and
/// its `&name` is the nearest qualifying `&` to the left, a misread of any one
/// byte class can only affect this node's name — it can never shift the naming
/// of any *other* anchor. That shift was the failure mode of the retired whole-
/// text quote-state pre-scan + counter pairing, which regenerated the same drift
/// family every round (libFuzzer `yaml_roundtrip`: apostrophe #68da2420, embedded
/// `&` #83cc68c6, single-quote backslash #12f01ee0).
///
/// Handles every anchored-node shape granit emits:
/// - plain/quoted scalar (`&x v`): the name run ends before the value offset;
/// - anchored null or block collection (`&x` then an empty span): the run ends
///   exactly at `byte_start`;
/// - block scalar (`&x |`): the anchor lives on the header line while
///   `byte_start` is on the content line, and the nearest boundary `&` to its
///   left is still that header anchor.
pub fn anchor_name_before(yaml: &str, byte_start: usize) -> Option<String> {
    anchor_name_within(yaml, byte_start, None)
}

/// The same recovery, told where the node's own text may begin.
///
/// `floor` is the byte offset the parser has already consumed: the end of the previous node in this
/// container, or of the key whose value this node is. granit's event span says the node starts at
/// `byte_start`, and nothing between `floor` and there belongs to any other node - so an `&` left of
/// `floor` cannot be this node's anchor, whichever quoting or comment reading the line suggests.
/// That makes the window the authority rather than a text guess, which is the difference between
/// asking "is this `&` inside a quoted region" (a plain scalar's `,` and `"` make that undecidable
/// from one line, quality-ledger (dr)) and asking "is this `&` inside the node's own start" (which
/// the event answers exactly).
///
/// `None` leaves the unbounded, text-only reading, which is what [`anchor_name_before`] does. Both
/// readers now carry a floor, so only the pins below pass `None` - to show what the window buys.
pub fn anchor_name_within(yaml: &str, byte_start: usize, floor: Option<usize>) -> Option<String> {
    let bytes = yaml.as_bytes();
    let b = byte_start.min(yaml.len());
    let floor = floor.unwrap_or(0).min(b);
    // `&` is 0x26 and can never be a UTF-8 continuation byte (those are
    // 0x80..=0xBF), so a byte scan locates candidate starts without risking a
    // split multibyte sequence; the maximal name run is then read as chars.
    let mut i = b;
    while i > floor {
        i -= 1;
        if bytes[i] != b'&' {
            continue;
        }
        // A `&` only begins an anchor where a node may begin: start of input or
        // after whitespace / a value indicator / a flow opener. Interior `&`
        // characters of a name run (`&&&`) fail this and are skipped, so the
        // leftmost `&` of the token wins and its full run is the name.
        let boundary = i == 0
            || matches!(
                bytes[i - 1],
                b' ' | b'\t' | b'\n' | b'\r' | b':' | b',' | b'[' | b'{' | b'-'
            );
        if !boundary {
            continue;
        }
        // A tag token (`!` followed by ns-uri-char*) may legally contain `&`, and
        // `&` also follows `-` (from `- &a v`) and `:` - so the boundary test alone
        // cannot tell an anchor from an ampersand sitting inside a preceding tag.
        // Walk the whitespace-delimited run leftwards from here: if it opens with
        // `!`, this `&` belongs to that tag and granit never meant it as an anchor.
        // Tags and anchors are always space-separated, so the run's first byte is
        // exactly the token's first byte.
        let mut run = i;
        while run > 0 && !bytes[run - 1].is_ascii_whitespace() {
            run -= 1;
        }
        if bytes[run] == b'!' {
            continue;
        }
        // A `#` that opens a comment anywhere earlier on this line puts everything
        // after it — including this `&` — inside comment text, which granit never
        // treats as an anchor. The earlier form of this guard compared only the
        // token immediately before the `&`, so `# !! &?` donated its `&?` as the
        // name across a comment line sitting between `bg: &b` and the node's content:
        // the anchor was renamed on re-read and every alias pointing at the old name
        // was orphaned (libFuzzer `yaml_roundtrip` crash-68adf94c — the same class as
        // crash-04fddeb8, whose `# &l` shape this still refuses).
        if comment_opens_before_on_line(bytes, i, floor) {
            continue;
        }
        let name: String = yaml[i + 1..]
            .chars()
            .take_while(|c| is_valid_anchor_char(*c))
            .collect();
        if name.is_empty() {
            // `&` followed by whitespace / EOL / flow indicator is not an anchor
            // (matches granit's empty-run rejection).
            continue;
        }
        // The name run must terminate at or before the node's own content start;
        // otherwise this `&` is not the anchor granit pointed to.
        if i + 1 + name.len() <= b {
            return Some(name);
        }
    }
    None
}

/// Whether the quote at `at` opens a quoted node on this line.
///
/// Being after a blank is not enough: a plain scalar's text can end in an apostrophe
/// (`a ': &m6 >-4  # it's`), and a region started there swallows the `#` that really opens
/// the comment. A quoted node *begins* a token, so what precedes it has to be a boundary -
/// the line start, a value or flow indicator, or the anchor/tag property it follows.
pub(super) fn opens_quoted_node(bytes: &[u8], line: usize, at: usize) -> bool {
    let mut before = at;
    while before > line && matches!(bytes[before - 1], b' ' | b'\t') {
        before -= 1;
    }
    if before == line {
        return true;
    }
    if bytes[before - 1] == b',' {
        // A comma separates flow members, so whatever precedes the comma, the token after it is a
        // node: in `[a, " #", &x ~]` the `#` is quoted content and the anchor past it stands.
        return true;
    }
    if matches!(bytes[before - 1], b'[' | b'{') {
        // A bracket opens a node only where the bracket itself begins a token. `/[": &a v` is a
        // plain key whose text holds a `[`, so its `"` is content; reading that bracket as a flow
        // opener started a region that never closed, swallowed the `#` behind it, and handed the
        // `&` written inside the comment back as the node's anchor name.
        let open = before - 1;
        return open == line
            || matches!(
                bytes[open - 1],
                b' ' | b'\t' | b'\n' | b'\r' | b',' | b'[' | b'{' | b']' | b'}' | b':'
            );
    }
    // A value or explicit-key indicator opens a node only across a blank: `- 'x'` and `k: 'x'` do,
    // while the `?` inside a plain key (`A?': &x >-2  # o'k &evil`) is that key's own text.
    // The indicator itself has to *begin a token* too: a `?` or a `-` in the middle of a plain
    // scalar (`0? '` - the `?` follows the token's own `0`) is that scalar's text, and a region
    // started on the quote after it swallowed the rest of the line, so the real `|+` header
    // behind it read as Clip and the round trip lost the Keep (GitHub issue #810, bug B,
    // `? 0? ': |+`). A `:` is exempt: the value separator acts from wherever it stands, so
    // `k: 'x'` keeps answering through the flush-quote test below.
    if matches!(bytes[before - 1], b':' | b'?' | b'-') {
        if bytes[before - 1] == b':' {
            return before != at;
        }
        let indicator = before - 1;
        if indicator == line
            || matches!(
                bytes[indicator - 1],
                b' ' | b'\t' | b'\n' | b'\r' | b',' | b'[' | b']' | b'{' | b'}'
            )
        {
            return before != at;
        }
        // Not a token start, but not automatically text either: the run check below decides by
        // what the longer token IS. Its tail may close an anchor or a tag name (`&a- " #": [&b
        // null]`), which is a property - the quote after it opens the key node, and refusing it
        // made the `#` inside that key read as a comment that swallowed the next node's own
        // `&b`, renaming the item with the key's anchor (proptest round-trip, found by
        // msrv-check on the #810 fix). A plain scalar's tail (`0? '`) is its own text, and the
        // run check answers false for it.
    }
    // A node also follows its own properties, where what precedes the quote is an anchor or a
    // tag and ends in its name or suffix (`&x 'v'`, `!!str "v"`), so the token decides, not the
    // character - and the token stops at a flow indicator, not at the bracket it lives in.
    let mut start = before - 1;
    while start > line
        && !matches!(
            bytes[start - 1],
            b' ' | b'\t' | b'[' | b']' | b'{' | b'}' | b',' | b':'
        )
    {
        start -= 1;
    }
    // A quote flush against the token is that token's own text, not a node after it: granit's
    // anchor name run carries `"` (`&a"b` is one name), so only a blank separates a property from
    // the quoted node it introduces (`&a "b"`). Reading the flush quote as an opener hid the `#` of
    // a trailing comment, and the `&` written inside that comment became the node's anchor
    // (libFuzzer `yaml_roundtrip` crash-abc541ff and crash-c06e8a8f).
    before != at && matches!(bytes[start], b'&' | b'!')
}

/// True when a comment starts on `byte`'s line before `byte` itself, which makes
/// `byte` comment text rather than node syntax.
///
/// YAML opens a comment at a `#` in the first column or after a blank, so a `#`
/// embedded in a scalar (`x#y`) does not count and cannot hide an anchor. The `#`
/// must be found *outside* quoting: inside `{a: &x "x # y", b: &y 2}` the first half
/// of the line is a quoted scalar, and a flow collection puts the second anchor after
/// it on the same line. Reading that `#` as a comment opener made the recovery skip
/// `&y` and return the previous node's name, so `b` came back anchored as `x` and the
/// re-emitted document carried one anchor name twice - orphaning every alias to `&y`.
/// (The claim this had no reachable form - `&anchor` always precedes its own value -
/// holds for a node's properties and not for a node after another node.)
///
/// Quotes are only tracked where a scalar can begin, and a quote begins a scalar only at a
/// node-start boundary: granit's grammar lets an anchor *name* carry `"` (`&"q` is the name
/// `"q`), and a plain key's text can end in an apostrophe (`a ':`). Reading either of those as
/// a string opener hides a real comment, which costs more than the case it guards - the `&`
/// written inside that comment then becomes the node's anchor name.
fn comment_opens_before_on_line(bytes: &[u8], byte: usize, floor: usize) -> bool {
    let mut line = 0usize;
    for at in (0..byte).rev() {
        if matches!(bytes[at], b'\n' | b'\r') {
            line = at + 1;
            break;
        }
    }
    // Inside a node's own window there is no earlier text to read: a `#` left of the window belongs
    // to whatever came before, and the window's own `&` was the parser's candidate anyway.
    let line = line.max(floor);
    let mut quote: Option<u8> = None;
    let mut at = line;
    while at < byte {
        let marker = bytes[at];
        match quote {
            Some(b'\'') => {
                if marker == b'\'' {
                    // `''` is an escaped quote inside a single-quoted scalar.
                    if at + 1 < byte && bytes[at + 1] == b'\'' {
                        at += 1;
                    } else {
                        quote = None;
                    }
                }
            }
            Some(b'"') => {
                if marker == b'\\' {
                    at += 1;
                } else if marker == b'"' {
                    quote = None;
                }
            }
            _ => {
                if (marker == b'\'' || marker == b'"') && opens_quoted_node(bytes, line, at) {
                    quote = Some(marker);
                } else if marker == b'#' && (at == line || matches!(bytes[at - 1], b' ' | b'\t')) {
                    return true;
                }
            }
        }
        at += 1;
    }
    false
}

#[cfg(test)]
mod tests;
