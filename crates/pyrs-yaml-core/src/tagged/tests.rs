use super::*;

#[test]
fn the_decoder_reads_known_answers() {
    // Every pair here is text another part of this library produced with Python's `b64encode`, or
    // a body both reference libraries decode to the bytes named - so the decoder is checked
    // against the encoders in use, not against itself.
    for (encoded, expected) in [
        ("aGk=", b"hi".as_slice()),
        ("YQ==", b"a".as_slice()),
        ("", b"".as_slice()),
        (
            "AAECAwQFBgcI",
            b"\x00\x01\x02\x03\x04\x05\x06\x07\x08".as_slice(),
        ),
    ] {
        assert_eq!(
            base64_decode(encoded).as_deref(),
            Some(expected),
            "{encoded:?}"
        );
    }
}

#[test]
fn the_tagged_spellings_of_a_known_gif_decode() {
    // Multi-line and wrapped; PyYAML, ruamel and Python's own `b64decode` all give 44 bytes
    // for this body, which is the number measured rather than counted by hand.
    let text = "R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIB\n  RAID7wA=";
    let decoded = base64_decode(text).expect("decodes");
    assert_eq!(&decoded[..6], b"GIF89a");
    assert_eq!(decoded.len(), 44);
}

#[test]
fn padding_is_read_the_way_the_references_read_it() {
    assert_eq!(base64_decode("aGk=").as_deref(), Some("hi".as_bytes()));
    assert_eq!(base64_decode("aG k=").as_deref(), Some("hi".as_bytes()));
    assert_eq!(base64_decode("aGk===").as_deref(), Some("hi".as_bytes()));
    assert_eq!(base64_decode("").as_deref(), Some(&[][..]));
}

#[test]
fn a_body_that_is_not_base64_is_rejected() {
    assert_eq!(base64_decode("!!!"), None);
    assert_eq!(base64_decode("a"), None, "one sextet names no byte");
}

#[test]
fn integer_spellings_cover_the_1_1_tag() {
    assert_eq!(integer_i64("31"), Some(31));
    assert_eq!(integer_i64("0x1F"), Some(31));
    assert_eq!(integer_i64("0X1f"), Some(31));
    assert_eq!(integer_i64("0o17"), Some(15));
    assert_eq!(integer_i64("017"), Some(15), "legacy octal");
    assert_eq!(integer_i64("0b101"), Some(5));
    assert_eq!(integer_i64("-0"), Some(0));
    assert_eq!(integer_i64(""), None);
    assert_eq!(integer_i64("1.0"), None);
}

#[test]
fn a_float_needs_a_digit_and_takes_yamls_own_infinities() {
    assert_eq!(float_value("1"), Some(1.0));
    assert_eq!(float_value("1e3"), Some(1000.0));
    assert_eq!(float_value("1_0.5"), Some(10.5));
    assert_eq!(float_value("-.5"), Some(-0.5));
    assert_eq!(float_value("1."), Some(1.0), "the references read this too");
    assert_eq!(float_value(".inf"), Some(f64::INFINITY));
    assert_eq!(float_value("-.Inf"), Some(f64::NEG_INFINITY));
    assert!(float_value(".nan").is_some_and(|value| value.is_nan()));
    // Rust's `parse` accepts these; YAML's tag does not, so neither may load.
    assert_eq!(float_value("inf"), None);
    assert_eq!(float_value("NaN"), None);
    assert_eq!(float_value("hello"), None);
}
