"""Every local checker hook must fire when its own script changes.

`prek` runs a hook only when its `files:` regex matches the staged path. Five hooks whose entry
is `python scripts/check_*.py` and which set `pass_filenames = false` - the ones whose script
path is safe to match because prek passes no filenames - omitted that script from their own
`files:` pattern, so editing the checker's logic could be committed locally without the hook
ever running. CI's `prek run --all-files` still catches it, but the local feedback the hook
exists for was missing. Hooks with no `files:` key run on every file and need no entry.
"""

from __future__ import annotations

import pathlib
import re

REPO_ROOT = pathlib.Path(__file__).resolve().parent.parent
PREK = REPO_ROOT / "prek.toml"


def missing_self_triggers(text: str) -> list[str]:
    """Ids of local hooks that set `pass_filenames = false` but whose `files` omits their script."""
    missing = []
    for block in text.split("[[repos.hooks]]")[1:]:
        hook_id = re.search(r'^id = "([^"]+)"', block, re.M)
        entry = re.search(r'^entry = "([^"]+)"', block, re.M)
        files = re.search(r'^files = "([^"]+)"', block, re.M)
        if not (hook_id and entry and files) or not re.search(r"^pass_filenames = false", block, re.M):
            continue
        script = re.search(r"scripts/([A-Za-z0-9_.-]+\.py)", entry.group(1))
        if not script:
            continue
        pattern = files.group(1).encode("utf-8").decode("unicode_escape")
        if not re.search(pattern, f"scripts/{script.group(1)}"):
            missing.append(hook_id.group(1))
    return missing


def test_every_pass_filenames_false_checker_hook_triggers_on_its_own_script():
    text = PREK.read_text(encoding="utf-8")
    assert "pass_filenames = false" in text, "prek.toml shape changed: no hook sets pass_filenames"
    assert missing_self_triggers(text) == []


def test_the_probe_reports_a_hook_whose_files_pattern_omits_its_script():
    synthetic = """
[[repos.hooks]]
id = "demo-check"
entry = "python scripts/check_demo.py"
files = "^docs/.*\\\\.md$"
pass_filenames = false
"""
    assert missing_self_triggers(synthetic) == ["demo-check"]
