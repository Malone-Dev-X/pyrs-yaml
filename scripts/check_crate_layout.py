#!/usr/bin/env python3
"""Assert the `crates/*` directory layout stays uniform as crates are added or refactored.

The convention, recorded in AGENTS.md under "Crate layout":

- Every crate has `src/`. `tests/` (integration tests, top-level `.rs`), `examples/` and
  `benches/` are optional and exist only when they hold files - never an empty directory.
- Unit tests are sibling modules: `src/tests.rs` at the crate root or `src/<dir>/tests.rs`
  inside a submodule. Logic files stay pure: they declare `#[cfg(test)] mod tests;` and hold
  no inline `mod tests { ... }` body. A file with no tests declares nothing.
- Tests that need private fields live in the `src/` sibling module, not in a top-level
  `tests/` integration crate, where private access is lost.

Existing inline test bodies are registered in `.ci/crate-layout-exemptions.json` so the gate
can be enforced today without an 18k-line flag day. The registry is exact: a new inline
`mod tests {` is a finding, and an entry whose inline body was migrated out is also a
finding, so every migrated crate shrinks the list rather than leaving dead exemptions.

Usage:
    python scripts/check_crate_layout.py
    python scripts/check_crate_layout.py --crates <path> --exemptions <path>

Exit code 0 = layout uniform; 1 = a finding; 2 = nothing was measurable (never a pass).
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
DEFAULT_CRATES = REPO / "crates"
DEFAULT_EXEMPTIONS = REPO / ".ci" / "crate-layout-exemptions.json"
OPTIONAL_DIRS = ("tests", "examples", "benches")
# `mod tests {` anywhere in a logic file; `#[cfg(test)] mod tests;` is the approved shape.
INLINE_TESTS = re.compile(r"^\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+tests\s*\{", re.M)
ALLOWED_TEST_SUBDIRS = {"fixtures"}


def short(path: Path, base: Path = REPO) -> str:
    """Repo-relative spelling, or relative to a caller-supplied `--crates` parent."""
    try:
        return path.relative_to(base).as_posix()
    except ValueError:
        return path.as_posix()


def inline_test_files(src: Path) -> list[Path]:
    """Every `.rs` file under `src/` carrying an inline `mod tests { ... }` body."""
    found = []
    for path in sorted(src.rglob("*.rs")):
        if INLINE_TESTS.search(path.read_text(encoding="utf-8")):
            found.append(path)
    return found


def check_dirs(crates: Path, base: Path) -> list[str]:
    problems: list[str] = []
    entries = sorted(p for p in crates.iterdir() if p.is_dir())
    if not entries:
        return [f"{short(crates, base)} holds no crates, so the rule measured nothing"]
    for crate in entries:
        src = crate / "src"
        if not src.is_dir() or not list(src.rglob("*.rs")):
            problems.append(f"{short(crate, base)}: missing or empty src/")
        for name in OPTIONAL_DIRS:
            directory = crate / name
            if not directory.exists():
                continue
            if not directory.is_dir():
                problems.append(f"{short(directory, base)}: expected a directory")
                continue
            files = [p for p in directory.iterdir() if p.is_file()]
            if not files:
                problems.append(f"{short(directory, base)}: empty optional directory (remove it)")
            for item in sorted(directory.iterdir()):
                if item.is_file() and item.suffix != ".rs":
                    problems.append(f"{short(item, base)}: {name}/ holds only top-level .rs files")
                elif item.is_dir() and not (name == "tests" and item.name in ALLOWED_TEST_SUBDIRS):
                    problems.append(
                        f"{short(item, base)}: {name}/ holds only top-level .rs files"
                        + (" and fixtures/" if name == "tests" else "")
                    )
                elif item.is_dir() and name == "tests" and item.name in ALLOWED_TEST_SUBDIRS:
                    nested_rs = [p for p in item.rglob("*.rs")]
                    if nested_rs:
                        problems.append(
                            f"{short(item, base)}: Rust sources belong at tests/ top level, "
                            f"found {short(nested_rs[0], base)}"
                        )
    return problems


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--crates", type=Path, default=DEFAULT_CRATES)
    parser.add_argument("--exemptions", type=Path, default=DEFAULT_EXEMPTIONS)
    args = parser.parse_args(argv)

    try:
        registry = json.loads(args.exemptions.read_text(encoding="utf-8"))
        exempt = set(registry["exemptions"])
    except (OSError, KeyError, TypeError, ValueError) as exc:
        print(f"cannot read exemption registry {args.exemptions}: {exc}", file=sys.stderr)
        return 2
    if not args.crates.is_dir():
        print(f"cannot read {args.crates}: no such directory", file=sys.stderr)
        return 2

    try:
        base = args.crates.parent
        problems = check_dirs(args.crates, base)
        inline = {
            short(p, base)
            for crate in sorted(args.crates.iterdir())
            if crate.is_dir()
            for p in inline_test_files(crate / "src")
            if (crate / "src").is_dir()
        }
    except OSError as exc:
        print(f"cannot measure crate layout: {exc}", file=sys.stderr)
        return 2

    new_inline = sorted(inline - exempt)
    stale = sorted(exempt - inline)
    for path in new_inline:
        problems.append(
            f"{path}: inline `mod tests` body; move it to a sibling tests.rs "
            "and leave `#[cfg(test)] mod tests;` in the logic file"
        )
    for path in stale:
        problems.append(f"{path}: exemption is stale, remove it from {short(args.exemptions, REPO)}")

    if problems:
        print(f"{len(problems)} crate layout finding(s):", file=sys.stderr)
        for problem in problems:
            print(f"  {problem}", file=sys.stderr)
        return 1
    print(f"OK: {len(list(args.crates.iterdir()))} crate(s), {len(exempt)} inherited inline-test exemption(s)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
