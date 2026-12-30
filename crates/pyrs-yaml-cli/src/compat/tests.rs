use super::*;

fn os(args: &[&str]) -> Vec<OsString> {
    args.iter().map(OsString::from).collect()
}

fn translated(args: &[&str]) -> Vec<String> {
    let argv = os(args);
    plan(&argv)
        .map(|(out, _)| {
            out.iter()
                .map(|a| a.to_string_lossy().to_string())
                .collect()
        })
        .unwrap_or_else(|e| panic!("{args:?} refused: {e}"))
}

fn refused(args: &[&str]) -> String {
    let argv = os(args);
    match plan(&argv) {
        Ok((out, _)) => panic!("{args:?}: expected a refusal, got {out:?}"),
        Err(e) => e,
    }
}

#[test]
fn a_slice_path_is_refused_because_the_shell_cannot_answer_it() {
    // `.list[0:2]` is valid jq and valid yq, and neither answer is reachable
    // through this selector grammar. It must be refused by name: sending it
    // downstream made it a key lookup that misses, and the dialect answers a
    // miss with `null` - a wrong document presented as a result.
    for dialect in ["jq", "yq"] {
        let why = refused(&[dialect, ".list[0:2]", "doc.json"]);
        assert!(why.contains("slice"), "{dialect}: {why}");
        assert!(why.contains("path"), "{dialect}: {why}");
    }
    // The colon spelling that *is* a key still translates.
    assert_eq!(
        translated(&["jq", ".a[\"k:v\"]", "doc.json"]),
        vec!["jq", "get", ".a[\"k:v\"]", "--json", "doc.json"]
    );
}

#[test]
fn a_native_subcommand_is_never_touched() {
    let argv = os(&["pyq", "get", ".a", "f.yaml"]);
    let (out, dialect) = plan(&argv).unwrap();
    assert_eq!(out, argv);
    assert_eq!(dialect, None, "a native run owes the native answer");
}

#[test]
fn native_commands_matches_the_clap_command_tree_exactly() {
    // NATIVE_COMMANDS decides, from the argv's first word, whether control
    // goes to clap or to the jq/yq translator. The clap command tree is what
    // clap actually accepts, so the two must name the same set: a verb added
    // to `Command` but missed here would be handed to the translator as an
    // expression - a silent drift every other gate stays green through.
    // Derived from clap's runtime API, never a fourth hand-copied list.
    let cmd = <crate::Cli as clap::CommandFactory>::command();
    let derived: Vec<&str> = cmd
        .get_subcommands()
        .map(|sub| sub.get_name())
        .filter(|name| *name != "help" && *name != "version")
        .collect();
    let listed: Vec<&str> = NATIVE_COMMANDS.to_vec();
    let untranslated: Vec<&str> = derived
        .iter()
        .filter(|name| !listed.contains(name))
        .copied()
        .collect();
    let unreachable: Vec<&str> = listed
        .iter()
        .filter(|name| !derived.contains(name))
        .copied()
        .collect();
    assert!(
        untranslated.is_empty() && unreachable.is_empty(),
        "NATIVE_COMMANDS in crates/pyrs-yaml-cli/src/compat.rs has drifted from \
             the clap command tree (crates/pyrs-yaml-cli/src/lib.rs `pub enum Command`):\n\
             accepted by clap but absent from NATIVE_COMMANDS - the jq/yq shell would \
             translate it as an expression; add it to compat.rs: {untranslated:?}\n\
             listed in NATIVE_COMMANDS but no clap subcommand answers it - drop the \
         entry or add the verb in lib.rs: {unreachable:?}"
    );
}

#[test]
fn help_and_version_reach_clap_unchanged() {
    for arg in ["--help", "-h", "--version", "-V"] {
        let argv = os(&["pyq", arg]);
        assert_eq!(plan(&argv).unwrap().0, argv, "{arg}");
    }
}

#[test]
fn the_dialect_comes_from_the_invoked_name() {
    assert_eq!(dialect_of(OsStr::new("/usr/bin/jq")), Some(Dialect::Jq));
    assert_eq!(dialect_of(OsStr::new("yq")), Some(Dialect::Yq));
    assert_eq!(dialect_of(OsStr::new("pyq")), None);
    // argv[0] carries the executable suffix on Windows, and `file_stem` drops
    // it whatever the case, so the suffix is not what splits the two readings.
    assert_eq!(dialect_of(OsStr::new("jq.exe")), Some(Dialect::Jq));
    assert_eq!(dialect_of(OsStr::new("yq.EXE")), Some(Dialect::Yq));
    // A backslash is a separator only on Windows; there the same spelling is a
    // single odd file name, and reading it as neither tool is correct. Asserted
    // per platform because a test that runs one way on both is the bug this one
    // replaced.
    #[cfg(windows)]
    assert_eq!(
        dialect_of(OsStr::new("C:\\tools\\jq.exe")),
        Some(Dialect::Jq)
    );
    #[cfg(unix)]
    assert_eq!(dialect_of(OsStr::new("C:\\tools\\jq.exe")), None);
}

#[test]
fn yq_mode_unwraps_scalars_the_way_v4_defaults() {
    assert_eq!(
        translated(&["yq", ".a.b", "f.yaml"]),
        vec!["yq", "get", ".a.b", "--raw", "--no-doc", "f.yaml"]
    );
    // `pyq` with a shell-shaped argv reads as yq.
    assert_eq!(
        translated(&["pyq", ".a", "f.yaml"]),
        vec!["pyq", "get", ".a", "--raw", "--no-doc", "f.yaml"]
    );
}

#[test]
fn jq_mode_prints_json_and_only_r_prints_bare() {
    assert_eq!(
        translated(&["jq", ".a", "x.json"]),
        vec!["jq", "get", ".a", "--json", "x.json"]
    );
    // `-r` keeps `--json` beside it: jq unwraps a scalar and still renders a
    // container as JSON, so the pair is what tells the emitter which of the two
    // the answer is - dropping one silently re-styled the value.
    assert_eq!(
        translated(&["jq", "-r", ".a", "x.json"]),
        vec!["jq", "get", ".a", "--json", "--raw", "x.json"]
    );
    assert_eq!(
        translated(&["jq", ".", "x.json"]),
        vec!["jq", "to-json", "x.json"]
    );
    assert_eq!(
        translated(&["yq", ".", "f.yaml"]),
        vec!["yq", "fmt", "f.yaml"]
    );
}

#[test]
fn assignment_creates_the_path_and_deletion_removes_it() {
    assert_eq!(
        translated(&["yq", "-i", ".a.b = 3", "f.yaml"]),
        vec![
            "yq",
            "set",
            ".a.b",
            "3",
            "--create-missing",
            "--inplace",
            "f.yaml"
        ]
    );
    assert_eq!(
        translated(&["yq", "del(.a)", "f.yaml"]),
        vec!["yq", "delete", ".a", "f.yaml"]
    );
}

#[test]
fn select_reaches_the_verb_directly() {
    assert_eq!(
        translated(&["yq", "select(.age > 30)", "f.yaml"]),
        vec![
            "yq",
            "get",
            ".",
            "--select",
            ".age > 30",
            "--raw",
            "--no-doc",
            "f.yaml"
        ]
    );
}

#[test]
fn format_flags_map_and_only_reach_get() {
    assert_eq!(
        translated(&["yq", "-o", "json", ".a", "f.yaml"]),
        vec!["yq", "get", ".a", "--json", "--no-doc", "f.yaml"]
    );
    assert_eq!(
        translated(&["yq", "-p", "json", ".a", "f.json"]),
        vec![
            "yq", "get", ".a", "--raw", "--no-doc", "--input", "json", "f.json"
        ]
    );
    // The glued short form yq users write every day.
    assert_eq!(
        translated(&["yq", "-oy", ".a", "f.yaml"]),
        vec!["yq", "get", ".a", "--raw", "--no-doc", "f.yaml"]
    );
    assert!(refused(&["yq", "-o", "json", "del(.a)", "f.yaml"]).contains("--output-format"));
    assert!(refused(&["yq", "-p", "json", ".", "f.json"]).contains("--input-format"));
}

#[test]
fn a_filter_file_is_read_and_then_classified() {
    static SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let serial = SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("pyq-compat-{}-{serial}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let good = dir.join("path.jq");
    std::fs::write(&good, ".a.b\n").unwrap();
    let bad = dir.join("program.jq");
    std::fs::write(&bad, ".a | map(.b)\n").unwrap();
    assert_eq!(
        translated(&["jq", "-f", good.to_str().unwrap(), "x.json"]),
        vec!["jq", "get", ".a.b", "--json", "x.json"]
    );
    assert!(refused(&["jq", "-f", bad.to_str().unwrap(), "x.json"]).contains("map"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn anything_needing_the_engine_is_refused_by_name() {
    for expr in [
        ".a | .b",
        "map(.a)",
        ".a[] | select(.b)",
        "to_entries",
        ".a // 1",
        "has(\"a\")",
        "keys",
        "env(HOME)",
        ".a |= 1",
        ".a += 1",
        "del(.a, .b)",
        "select(.a > 1 and .b < 2)",
        "..a",
        "length",
        ".a = env(X)",
        ".a = .b | .c",
    ] {
        let why = refused(&["yq", expr, "f.yaml"]);
        assert!(why.contains("does not implement"), "{expr} -> {why}");
    }
}

#[test]
fn flags_off_the_allowlist_are_refused_not_ignored() {
    // A flag the shell cannot honour must never be dropped silently: the
    // output would then be a document the real tool would not print.
    for flag in [
        "-e",
        "--exit-status",
        "-n",
        "--null-input",
        "-P",
        "-C",
        "-M",
        "-c",
        "-I",
        "--indent",
        "--tab",
        "-j",
        "-0",
        "-a",
        "-R",
        "-s",
        "--stream",
        "--seq",
        "-L",
        "--arg",
        "--argjson",
        "--args",
        "--slurpfile",
        "--rawfile",
        "-v",
        "--expression",
        "--split-exp",
        "--front-matter",
        "--string-interpolation",
        "--xml-attribute-prefix",
        "--xml-content-name",
        "--xml-directive-name",
        "--xml-keep-namespace",
        "--xml-proc-inst-prefix",
        "--xml-raw-token",
        "--xml-skip-directives",
        "--xml-skip-proc-inst",
        "--xml-strict-mode",
        "--lua-globals",
        "--security-disable-file-ops",
        "--csv-separator",
        "--nul-output",
    ] {
        let why = refused(&["pyq", flag, "x", ".a", "f.yaml"]);
        assert!(why.contains(flag), "{flag} -> {why}");
    }
}

#[test]
fn an_unsupported_format_is_named() {
    assert!(refused(&["yq", "-o", "csv", ".a", "f.yaml"]).contains("csv"));
    assert!(refused(&["yq", "-p", "xml", ".a", "f.yaml"]).contains("xml"));
}

#[test]
fn more_than_one_input_file_is_refused() {
    assert!(refused(&["yq", ".a", "one.yaml", "two.yaml"]).contains("2 input files"));
}

#[test]
fn stdin_stays_the_default_input() {
    assert_eq!(
        translated(&["pyq", ".a"]),
        vec!["pyq", "get", ".a", "--raw", "--no-doc"]
    );
    // A bare `pyq` is clap's own usage screen, not a refusal.
    let bare = os(&["pyq"]);
    assert_eq!(plan(&bare).unwrap().0, bare);
    assert!(refused(&["pyq", "-r"]).contains("no expression"));
}

#[test]
fn a_misspelled_native_subcommand_gets_a_command_hint() {
    let argv = os(&["pyq", "fro-xml"]);
    assert_eq!(
        plan(&argv).unwrap_err(),
        "unknown command 'fro-xml'; did you mean 'from-xml'?"
    );
    let argv = os(&["pyq", "from-xm"]);
    assert_eq!(
        plan(&argv).unwrap_err(),
        "unknown command 'from-xm'; did you mean 'from-xml'?"
    );
}

#[test]
fn to_xml_is_a_native_command() {
    // XML is bidirectional: `to-xml` is a native verb, so the
    // compatibility shell passes it straight through without translating
    // it into a jq/yq expression.
    assert_eq!(translated(&["pyq", "to-xml", "-"]), ["pyq", "to-xml", "-"]);
    assert_eq!(translated(&["yq", "to-xml", "-"]), ["yq", "to-xml", "-"]);
}

#[test]
fn to_ini_is_a_native_command() {
    // INI is bidirectional now: `to-ini` is a native verb, so the
    // compatibility shell passes it straight through without translating
    // it into a jq/yq expression.
    assert_eq!(translated(&["pyq", "to-ini", "-"]), ["pyq", "to-ini", "-"]);
    assert_eq!(translated(&["yq", "to-ini", "-"]), ["yq", "to-ini", "-"]);
}

#[test]
fn an_invoked_yq_keeps_the_shell_wording() {
    // The native command hint belongs to `pyq`; an invoked `yq` speaks the
    // compatibility grammar and is not answered in pyq's terms.
    let why = refused(&["yq", "fro-xml", "f.yaml"]);
    assert!(why.contains("does not implement"), "{why}");
    assert!(!why.contains("did you mean"), "{why}");
}

#[test]
fn a_typo_of_a_supported_call_gets_a_concrete_hint() {
    let why = refused(&["yq", "delet(.a)", "f.yaml"]);
    assert!(why.contains("did you mean 'del(.a)'"), "{why}");
    let why = refused(&["yq", "slect(.a > 1)", "f.yaml"]);
    assert!(why.contains("did you mean 'select(.a > 1)'"), "{why}");
}

#[test]
fn a_wrong_predicate_operator_gets_a_concrete_hint() {
    let why = refused(&["yq", "select(.a = 1)", "f.yaml"]);
    assert!(why.contains("did you mean 'select(.a == 1)'"), "{why}");
}

#[test]
fn a_missing_pipe_space_is_a_spelling_hint() {
    let why = refused(&["yq", ".a|select(.b > 1)", "f.yaml"]);
    assert!(why.contains("did you mean '.a | select(.b > 1)'"), "{why}");
}

#[test]
fn a_legal_path_is_never_rewritten_into_a_hint() {
    assert_eq!(
        translated(&["yq", ".a.b", "f.yaml"]),
        vec!["yq", "get", ".a.b", "--raw", "--no-doc", "f.yaml"]
    );
    // A two-path delete needs two edits the shell cannot compose; that is
    // a capability refusal, not a spelling slip.
    let why = refused(&["yq", "del(.a, .b)", "f.yaml"]);
    assert!(!why.contains("did you mean"), "{why}");
}
