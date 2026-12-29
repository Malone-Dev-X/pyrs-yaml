use super::*;
use crate::parser::yaml::types::YamlType;

#[test]
fn test_builtins_registered() {
    assert!(exists("core"));
    assert!(exists("json"));
    assert!(exists("failsafe"));
    assert!(exists("yaml1.1"));
    assert!(!exists("nope"));
}

#[test]
fn test_register_custom() {
    #[derive(Debug, Clone, Copy)]
    struct UpperResolver;
    impl SchemaResolver for UpperResolver {
        fn resolve<'a>(&self, value: &'a str) -> YamlType<'a> {
            fn inner(v: &str) -> YamlType<'_> {
                YamlType::Str(std::borrow::Cow::Owned(v.to_uppercase()))
            }
            inner(value)
        }
    }
    register("test_upper", UpperResolver);
    let s = get("test_upper").expect("registered");
    match s.resolve("hello") {
        YamlType::Str(v) => assert_eq!(v.as_ref(), "HELLO"),
        other => panic!("expected Str, got {other:?}"),
    }
}

#[test]
fn test_override_builtin() {
    register("core", CoreResolver); // re-register same — no-op behavior preserved
    assert!(get("core").is_some());
}
