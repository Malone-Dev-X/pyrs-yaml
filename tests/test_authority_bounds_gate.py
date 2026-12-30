"""The authority-cap alignment gate is proved by mutation on all four declaration surfaces.

PR #913 aligned six reference authorities across `.ci/requirements-test.txt`, `pyproject.toml`
and both `uv.lock` metadata arrays. Publish wheel legs resolve the thin requirements file live
from PyPI while the PR matrix installs from the lock, so a cap edited on only one surface reopens
the drift window that reddened publish run 52434567939. A `python_version` marker on those lines
also changes `scripts/quality_matrix.py`'s measured parity verdicts. Every rule below is tested
by mutation: a checker that cannot fail is the same defect as an unenforced convention.
"""

from __future__ import annotations

import shutil
import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
CHECKER = REPO / "scripts" / "check_authority_bounds.py"


def copy_sources(tmp_path: Path) -> tuple[Path, Path, Path]:
    paths = []
    for src in (".ci/requirements-test.txt", "pyproject.toml", "uv.lock"):
        dst = tmp_path / src
        dst.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(REPO / src, dst)
        paths.append(dst)
    return paths[0], paths[1], paths[2]


def run_checker(ci: Path, pyproject: Path, lock: Path) -> subprocess.CompletedProcess:
    return subprocess.run(
        [sys.executable, str(CHECKER), "--requirements", str(ci), "--pyproject", str(pyproject), "--lock", str(lock)],
        capture_output=True,
        text=True,
        encoding="utf-8",
    )


def test_repository_declarations_are_aligned():
    result = subprocess.run([sys.executable, str(CHECKER)], capture_output=True, text=True, encoding="utf-8")
    assert result.returncode == 0, result.stderr


def test_a_cap_changed_on_one_surface_only_is_refused(tmp_path):
    ci, pyproject, lock = copy_sources(tmp_path)
    ci.write_text(ci.read_text(encoding="utf-8").replace("PyYAML>=6.0,<6.0.4", "PyYAML>=6.0,<6.1"), encoding="utf-8")
    assert "caps disagree" in run_checker(ci, pyproject, lock).stderr
    ci, pyproject, lock = copy_sources(tmp_path)
    pyproject.write_text(
        pyproject.read_text(encoding="utf-8").replace('"json5>=0.17.3,<0.18"', '"json5>=0.17.3"'), encoding="utf-8"
    )
    assert run_checker(ci, pyproject, lock).returncode == 1
    ci, pyproject, lock = copy_sources(tmp_path)
    lock.write_text(
        lock.read_text(encoding="utf-8").replace(
            '{ name = "pyyaml", specifier = ">=6.0,<6.0.4" }', '{ name = "pyyaml", specifier = ">=6.0,<6.1" }'
        ),
        encoding="utf-8",
    )
    assert run_checker(ci, pyproject, lock).returncode == 1


def test_a_python_version_marker_on_an_authority_is_refused(tmp_path):
    ci, pyproject, lock = copy_sources(tmp_path)
    ci.write_text(
        ci.read_text(encoding="utf-8").replace("tomlkit>=0.12,<0.16", "tomlkit>=0.12,<0.16; python_version < '3.9'"),
        encoding="utf-8",
    )
    result = run_checker(ci, pyproject, lock)
    assert result.returncode == 1
    assert "marker" in result.stderr


def test_a_locked_version_outside_the_cap_is_refused(tmp_path):
    ci, pyproject, lock = copy_sources(tmp_path)
    text = lock.read_text(encoding="utf-8")
    text = text.replace('name = "iniconfig"\nversion = "2.1.0"', 'name = "iniconfig"\nversion = "2.2.0"', 1)
    lock.write_text(text, encoding="utf-8")
    result = run_checker(ci, pyproject, lock)
    assert result.returncode == 1
    assert "violates the declared cap" in result.stderr


def test_wheel_leg_pins_must_match_lock_bands_and_caps(tmp_path):
    ci, pyproject, lock = copy_sources(tmp_path)
    text = ci.read_text(encoding="utf-8")
    mutations = (
        ("PyYAML==6.0.3", "PyYAML==6.0.2"),  # drifted from the locked version
        ('jsonschema==4.26.0; python_version >= "3.10"\n', ""),  # missing band
        ("PyYAML==6.0.3", 'PyYAML==6.0.3; python_version >= "3.9"'),  # spurious marker
        ('ruamel-yaml==0.18.16; python_version < "3.9"', "ruamel-yaml==0.18.16"),  # missing marker
    )
    for old, new in mutations:
        assert old in text
        ci.write_text(text.replace(old, new), encoding="utf-8")
        result = run_checker(ci, pyproject, lock)
        assert result.returncode == 1, f"mutation {old!r} passed: {result.stdout}"
        ci.write_text(text, encoding="utf-8")


def test_unreadable_or_unsupported_inputs_are_refusals(tmp_path):
    ci, pyproject, lock = copy_sources(tmp_path)
    assert run_checker(tmp_path / "absent.txt", pyproject, lock).returncode == 2
    ci.write_text(ci.read_text(encoding="utf-8").replace("PyYAML>=6.0,<6.0.4", "PyYAML~=6.0.3"), encoding="utf-8")
    assert run_checker(ci, pyproject, lock).returncode == 2
