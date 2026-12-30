use super::*;

/// The gate is the engine's only check for these shapes, so pin one case of each kind here
/// instead of relying solely on the engine crate's integration tests.
#[test]
fn filters_keep_innocuous_ampersands_and_real_single_document_ends() {
    assert!(has_implicit_key_candidate(":\na: 1\n"));
    assert!(!has_implicit_key_candidate("a: 1\n"));
    assert!(!ampersand_could_be_anchor("url: \"?a=1&b=2\"\n"));
    assert!(ampersand_could_be_anchor("a: &x 1\n"));
    assert!(!document_separator_is_real("a: 1\n...\n"));
    assert!(document_separator_is_real("a: 1\n---\nb: 2\n"));
}
