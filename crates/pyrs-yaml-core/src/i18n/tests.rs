use super::*;

#[test]
fn test_default_language_is_english() {
    let _ = set_language("en");
    assert_eq!(get_language(), "en");
}

#[test]
fn test_set_language_zh() {
    let _ = set_language("zh-CN");
    assert_eq!(get_language(), "zh-CN");
    let _ = set_language("en");
}

#[test]
fn test_set_language_unsupported() {
    let result = set_language("fr");
    assert!(result.is_err());
    assert_eq!(result.unwrap_err(), "Unsupported language");
}

#[test]
fn test_list_languages() {
    let langs = list_languages();
    assert!(langs.contains(&"en"));
    assert!(langs.contains(&"zh-CN"));
    assert!(langs.contains(&"ja-JP"));
    assert!(langs.contains(&"ko-KR"));
    assert_eq!(langs.len(), 4);
}

#[test]
fn test_format_message_english() {
    let _ = set_language("en");
    let msg = format_message("yaml-parse-error", &[("detail", "test error")]);
    assert_eq!(msg, "test error");
}

#[test]
fn test_format_message_chinese() {
    let _ = set_language("zh-CN");
    let msg = format_message("yaml-parse-error", &[("detail", "test error")]);
    assert_eq!(msg, "test error");
    let _ = set_language("en");
}

#[test]
fn test_format_message_missing_key() {
    let msg = format_message("nonexistent-key", &[]);
    assert!(!msg.is_empty());
}

#[test]
fn test_format_message_no_args() {
    let msg = format_message("key-not-string", &[]);
    assert!(!msg.is_empty());
}

#[test]
fn test_negotiate_language_exact_match() {
    assert_eq!(negotiate_language(&["zh-CN"], "en"), "zh-CN");
    assert_eq!(negotiate_language(&["en"], "zh-CN"), "en");
}

#[test]
fn test_negotiate_language_prefix_match() {
    // "zh" 应该匹配 "zh-CN"
    assert_eq!(negotiate_language(&["zh"], "en"), "zh-CN");
}

#[test]
fn test_negotiate_language_fallback() {
    // "fr" 不在支持列表中，应该回退到默认值
    assert_eq!(negotiate_language(&["fr"], "en"), "en");
    assert_eq!(negotiate_language(&["fr"], "zh-CN"), "zh-CN");
}

#[test]
fn test_negotiate_language_priority() {
    // 第一个匹配的语言优先
    assert_eq!(negotiate_language(&["zh-CN", "en"], "fr"), "zh-CN");
    assert_eq!(negotiate_language(&["en", "zh-CN"], "fr"), "en");
}

#[test]
fn test_parse_language_list() {
    let locales = parse_language_list("zh-CN:zh,en");
    assert_eq!(locales, vec!["zh-cn", "zh", "en"]);

    let locales = parse_language_list("en");
    assert_eq!(locales, vec!["en"]);

    let locales = parse_language_list("");
    assert_eq!(locales, Vec::<String>::new());
}

#[test]
fn test_validate_translations() {
    let result = validate_translations();
    assert!(
        result.is_ok(),
        "Translation validation failed: {:?}",
        result.err()
    );
}
