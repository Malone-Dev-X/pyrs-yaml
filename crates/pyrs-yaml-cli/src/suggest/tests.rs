use super::*;

#[test]
fn edit_distance_counts_scalars_and_edits() {
    assert_eq!(edit_distance("", ""), 0);
    assert_eq!(edit_distance("from-xml", "from-xml"), 0);
    assert_eq!(edit_distance("fro-xml", "from-xml"), 1);
    assert_eq!(edit_distance("from-xm", "from-xml"), 1);
    assert_eq!(edit_distance("frmo-xml", "from-xml"), 2);
    assert_eq!(edit_distance("get", "set"), 1);
    assert_eq!(edit_distance("é", "e"), 1);
}

#[test]
fn closest_refuses_a_tie() {
    assert_eq!(closest("se", &["set", "get", "fmt"], 2), Some("set"));
    assert_eq!(closest("x", &["a", "b"], 1), None);
    assert_eq!(closest("get", &["get", "set"], 2), Some("get"));
}

#[test]
fn only_bare_words_are_command_typos() {
    let cmds = ["get", "set", "fmt", "to-toml"];
    assert!(
        native_command("gte", &cmds)
            .unwrap()
            .contains("did you mean 'get'")
    );
    assert_eq!(native_command(".a.b", &cmds), None);
    assert_eq!(native_command("--help", &cmds), None);
    assert_eq!(native_command("del(.a)", &cmds), None);
}

#[test]
fn to_xml_is_no_longer_exempt_from_command_hints() {
    assert!(
        native_command("to-xm", &["to-toml", "to-xml"])
            .unwrap()
            .contains("did you mean 'to-xml'")
    );
}

#[test]
fn to_ini_is_eligible_for_command_hints() {
    assert!(
        native_command("to-in", &["to-toml", "to-xml", "to-ini"])
            .unwrap()
            .contains("did you mean 'to-ini'")
    );
}
