"""The crate layout gate is proved on both sides, not just on today's clean tree.

`scripts/check_crate_layout.py` enforces the uniform `crates/*` layout recorded in AGENTS.md.
Inherited inline `mod tests { ... }` bodies are registered in `.ci/crate-layout-exemptions.json`
so the rule can be active before an 18k-line migration; the registry is exact, so a new inline
body, an empty optional directory, a nested Rust source under `tests/`, or a stale exemption
all fail. Each rule below is tested by mutation: a checker that cannot fail is the same defect
as a convention nobody measures.
"""

from __future__ import annotations

import json
import pathlib
import subprocess
import sys

REPO = pathlib.Path(__file__).resolve().parent.parent
CHECKER = REPO / "scripts" / "check_crate_layout.py"
EXEMPTIONS = REPO / ".ci" / "crate-layout-exemptions.json"


def run_checker(crates: pathlib.Path, exemptions: pathlib.Path) -> subprocess.CompletedProcess:
    return subprocess.run(
        [sys.executable, str(CHECKER), "--crates", str(crates), "--exemptions", str(exemptions)],
        capture_output=True,
        text=True,
        encoding="utf-8",
    )


def minimal_crate(root: pathlib.Path, name: str = "demo") -> pathlib.Path:
    crates = root / "crates"
    crate = crates / name
    (crate / "src").mkdir(parents=True)
    (crate / "src" / "lib.rs").write_text("pub fn answer() -> u8 { 42 }\n", encoding="utf-8")
    registry = root / "exemptions.json"
    registry.write_text(json.dumps({"exemptions": []}) + "\n", encoding="utf-8")
    return crates


def test_repository_tree_passes_with_its_registered_exemptions():
    result = subprocess.run(
        [sys.executable, str(CHECKER)],
        capture_output=True,
        text=True,
        encoding="utf-8",
    )
    assert result.returncode == 0, result.stderr
    assert "OK:" in result.stdout


def test_declaration_only_test_module_is_the_approved_shape(tmp_path):
    crates = minimal_crate(tmp_path)
    (crates / "demo" / "src" / "lib.rs").write_text("#[cfg(test)]\nmod tests;\n", encoding="utf-8")
    (crates / "demo" / "src" / "tests.rs").write_text("#[test]\nfn it_works() {}\n", encoding="utf-8")
    result = run_checker(crates, tmp_path / "exemptions.json")
    assert result.returncode == 0, result.stderr


def test_inline_test_body_is_refused_unless_registered(tmp_path):
    crates = minimal_crate(tmp_path)
    (crates / "demo" / "src" / "lib.rs").write_text(
        "#[cfg(test)]\nmod tests {\n    #[test]\n    fn it_works() {}\n}\n", encoding="utf-8"
    )
    registry = tmp_path / "exemptions.json"
    assert run_checker(crates, registry).returncode == 1
    registry.write_text(json.dumps({"exemptions": ["crates/demo/src/lib.rs"]}) + "\n", encoding="utf-8")
    assert run_checker(crates, registry).returncode == 0
    # Removing the inline body without removing its entry is also a finding.
    (crates / "demo" / "src" / "lib.rs").write_text("pub fn answer() -> u8 { 42 }\n", encoding="utf-8")
    stale = run_checker(crates, registry)
    assert stale.returncode == 1
    assert "stale" in stale.stderr


def test_empty_optional_directories_are_refused(tmp_path):
    crates = minimal_crate(tmp_path)
    for name in ("tests", "examples", "benches"):
        (crates / "demo" / name).mkdir()
        result = run_checker(crates, tmp_path / "exemptions.json")
        assert result.returncode == 1, name
        assert "empty optional directory" in result.stderr
        (crates / "demo" / name).rmdir()


def test_tests_directory_accepts_top_level_rs_and_fixtures_only(tmp_path):
    crates = minimal_crate(tmp_path)
    tests = crates / "demo" / "tests"
    tests.mkdir()
    (tests / "fixtures").mkdir()
    (tests / "fixtures" / "sample.yaml").write_text("a: 1\n", encoding="utf-8")
    (tests / "integration.rs").write_text("#[test]\nfn ok() {}\n", encoding="utf-8")
    assert run_checker(crates, tmp_path / "exemptions.json").returncode == 0
    (tests / "nested").mkdir()
    (tests / "nested" / "bad.rs").write_text("", encoding="utf-8")
    result = run_checker(crates, tmp_path / "exemptions.json")
    assert result.returncode == 1
    assert "top-level" in result.stderr


def test_missing_inputs_are_a_refusal_not_a_pass(tmp_path):
    registry = tmp_path / "exemptions.json"
    registry.write_text(json.dumps({"exemptions": []}) + "\n", encoding="utf-8")
    assert run_checker(tmp_path / "absent", registry).returncode == 2
    crates = minimal_crate(tmp_path)
    registry.write_text("{not json", encoding="utf-8")
    assert run_checker(crates, registry).returncode == 2
