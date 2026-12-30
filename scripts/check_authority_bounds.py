#!/usr/bin/env python3
"""Assert the reference-authority caps and wheel-leg pins agree with `uv.lock`.

Publish wheel legs resolve `.ci/requirements-test.txt` live from PyPI while the PR matrix installs
from `uv.lock`, so a cap or pin that exists in only one of the two files reopens the exact time
window that reddened publish run 52434567939 (`json5 0.18.0` replacing the locked 0.17.3 between
a green PR and the `v0.20.5` tag) and publish run 45136780406 (`PyYAML 6.0.4`, a patch release
that changed chained merge resolution). #913 aligned the caps; this gate keeps caps and the
lock-exact pins on wheel legs aligned.

Rules, all stdlib-only so the prek hook works on every host Python:

1. `.ci/requirements-test.txt`, `pyproject.toml`'s `[dependency-groups] test`, and `uv.lock`'s
   `[package.metadata.requires-dev]` `dev` / `test` arrays declare the same cap for every
   authority package.
2. No `python_version` marker on those *cap* lines: a marker is read by `scripts/quality_matrix.py`
   as "this oracle is missing on some leg", which changes measured parity verdicts (#913's first
   attempt reddened nine test legs). Version bands belong in the specifier, not the cap marker;
   the lock-exact `==` pin block at the end of `.ci/requirements-test.txt` may carry band markers.
3. Every resolved version recorded in `uv.lock` for an authority satisfies its declared cap.
4. The `==` pins in `.ci/requirements-test.txt` name exactly the versions `uv.lock` resolves for
   each authority, satisfy the cap, and carry band markers precisely when the lock has multiple
   versions - so a patch-level upstream change cannot replace the measured oracle on wheel legs.

Usage:
    python scripts/check_authority_bounds.py
    python scripts/check_authority_bounds.py --requirements <path> --pyproject <path> --lock <path>

Exit code 0 = aligned; 1 = a finding; 2 = nothing was measurable (never a pass).
"""

from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
AUTHORITIES = ("iniconfig", "json5", "jsonschema", "pyyaml", "ruamel-yaml", "tomlkit")
# `>=A.B[.C],<D.E[.F]` in any order; stdlib-only so the hook has no third-party runtime.
VERSION_RE = re.compile(r"^\d+(?:\.\d+)*$")


def norm(name: str) -> str:
    return re.sub(r"[-_.]+", "-", name).lower()


def version_tuple(text: str) -> tuple[int, ...]:
    return tuple(int(part) for part in text.split("."))


def normalise_specifier(text: str) -> tuple[tuple[tuple[int, ...], ...], tuple[tuple[int, ...], ...]] | None:
    """Canonical (sorted floors, sorted ceilings) for the supported `>=A,<B` shape, or None."""
    floors: list[tuple[int, ...]] = []
    ceilings: list[tuple[int, ...]] = []
    for part in (part.strip() for part in text.split(",")):
        match = re.fullmatch(r"(>=|<)\s*(\d+(?:\.\d+)*)", part)
        if match is None:
            return None
        op, value = match.groups()
        (floors if op == ">=" else ceilings).append(version_tuple(value))
    if not floors and not ceilings:
        return None
    return tuple(sorted(floors)), tuple(sorted(ceilings))


def requirement_lines(text: str):
    """Yield (name, specifier text, marker) for every authority line in a requirements-style set."""
    for raw in text.splitlines():
        line = raw.strip()
        if line.startswith('"'):
            line = line.split('"')[1]
        if not line or line.startswith("#"):
            continue
        match = re.match(r"^([A-Za-z0-9][A-Za-z0-9._-]*)\s*([^;]*)(?:;\s*(.*))?$", line)
        if match is None:
            continue
        name, spec_text, marker = match.groups()
        if norm(name) in AUTHORITIES:
            yield name, spec_text.strip(), (marker.strip() if marker else None)


def declared_distributions(text: str) -> dict[str, tuple[tuple, str | None]]:
    """Package -> (normalised cap, marker) from a requirements-style or TOML test-group line set."""
    found: dict[str, tuple[tuple, str | None]] = {}
    for name, spec_text, marker in requirement_lines(text):
        if spec_text.startswith("=="):
            continue  # lock-exact pin block, checked separately
        spec = normalise_specifier(spec_text)
        if spec is None:
            raise ValueError(f"{name}: unsupported specifier {spec_text!r}")
        found[norm(name)] = (spec, marker)
    return found


def declared_pins(text: str) -> dict[str, list[tuple[str, str | None]]]:
    """Package -> [(exact version, marker)] from the lock-exact pin block."""
    found: dict[str, list[tuple[str, str | None]]] = {name: [] for name in AUTHORITIES}
    for name, spec_text, marker in requirement_lines(text):
        if not spec_text.startswith("=="):
            continue
        version = spec_text[2:].strip()
        if not VERSION_RE.fullmatch(version):
            raise ValueError(f"{name}: unsupported pin {spec_text!r}")
        found[norm(name)].append((version, marker))
    return found


def toml_test_group(text: str) -> str:
    match = re.search(r"^test = \[\n(.*?)\n\]\n", text, re.M | re.S)
    if match is None:
        raise ValueError("missing [dependency-groups] test array")
    return match.group(1)


def lock_metadata_groups(text: str) -> list[str]:
    match = re.search(r"^\[package\.metadata\.requires-dev\]\n(.*?)(?=^\[\[package\]\]|\Z)", text, re.M | re.S)
    if match is None:
        raise ValueError("missing [package.metadata.requires-dev]")
    body = match.group(1)
    groups = []
    for name in ("dev", "test"):
        block = re.search(rf"^{name} = \[\n(.*?)\n\]\n", body, re.M | re.S)
        if block is None:
            raise ValueError(f"missing {name} array in [package.metadata.requires-dev]")
        groups.append(block.group(1))
    return groups


def declared_from_lock_toml(text: str) -> dict[str, tuple[tuple, str | None]]:
    """Only the six authority lines of one lock metadata array."""
    lines = []
    for raw in text.splitlines():
        match = re.match(r'^\s*\{ name = "([^"]+)"(?:, marker = "([^"]+)")?, specifier = "([^"]+)" \},?\s*$', raw)
        if match and norm(match.group(1)) in AUTHORITIES:
            name, marker, spec_text = match.groups()
            spec = normalise_specifier(spec_text)
            if spec is None:
                raise ValueError(f"{name}: unsupported specifier {spec_text!r}")
            lines.append((name, spec, marker))
    return {norm(name): (spec, marker) for name, spec, marker in lines}


def locked_versions(text: str) -> dict[str, list[str]]:
    out: dict[str, list[str]] = {name: [] for name in AUTHORITIES}
    for name, version in re.findall(r'\[\[package\]\]\nname = "([^"]+)"\nversion = "([^"]+)"', text, re.I):
        key = norm(name)
        if key in out and VERSION_RE.fullmatch(version):
            out[key].append(version)
    return out


def satisfies(version: str, spec: tuple) -> bool:
    floors, ceilings = spec
    v = version_tuple(version)
    return all(v >= f for f in floors) and all(v < c for c in ceilings)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--requirements", type=Path, default=REPO / ".ci" / "requirements-test.txt")
    parser.add_argument("--pyproject", type=Path, default=REPO / "pyproject.toml")
    parser.add_argument("--lock", type=Path, default=REPO / "uv.lock")
    args = parser.parse_args(argv)

    try:
        requirements_text = args.requirements.read_text(encoding="utf-8")
        ci = declared_distributions(requirements_text)
        pins = declared_pins(requirements_text)
        project = declared_distributions(toml_test_group(args.pyproject.read_text(encoding="utf-8")))
        lock_text = args.lock.read_text(encoding="utf-8")
        groups = lock_metadata_groups(lock_text)
        lock_dev, lock_test = (declared_from_lock_toml(group) for group in groups)
        versions = locked_versions(lock_text)
    except (OSError, ValueError) as exc:
        print(f"cannot measure authority bounds: {exc}", file=sys.stderr)
        return 2

    problems: list[str] = []
    sources = {
        "requirements-test.txt": ci,
        "pyproject.toml test": project,
        "uv.lock dev": lock_dev,
        "uv.lock test": lock_test,
    }
    for name in AUTHORITIES:
        specs = {label: data[name][0] for label, data in sources.items() if name in data}
        if len(specs) != len(sources):
            problems.append(f"{name}: missing from {', '.join(label for label in sources if label not in specs)}")
        elif len(set(specs.values())) != 1:

            def show(spec: tuple) -> str:
                floors, ceilings = spec
                return ",".join(
                    [*(f">={'.'.join(map(str, f))}" for f in floors), *(f"<{'.'.join(map(str, c))}" for c in ceilings)]
                )

            problems.append(
                f"{name}: caps disagree - " + "; ".join(f"{label}={show(spec)}" for label, spec in specs.items())
            )
        for label, data in sources.items():
            if name in data and data[name][1]:
                problems.append(
                    f"{label}: {name} carries a {data[name][1]!r} marker; "
                    "express bands in the version specifier instead"
                )
        for version in versions[name]:
            if specs and not any(satisfies(version, spec) for spec in set(specs.values())):
                problems.append(f"uv.lock: resolved {name} {version} violates the declared cap")

        pin_rows = pins[name]
        pinned = {version for version, _ in pin_rows}
        locked = set(versions[name])
        if pinned != locked:
            problems.append(f"requirements-test.txt: {name} pins {sorted(pinned)} != uv.lock resolved {sorted(locked)}")
        for version in pinned:
            if specs and not any(satisfies(version, spec) for spec in set(specs.values())):
                problems.append(f"requirements-test.txt: {name} pin {version} violates the declared cap")
        multi_band = len(locked) > 1
        for version, marker in pin_rows:
            has_band = bool(marker and "python_version" in marker)
            if has_band != multi_band:
                problems.append(
                    f"requirements-test.txt: {name} pin {version} marker={marker!r}, "
                    f"expected {'a python_version band' if multi_band else 'no marker'}"
                )

    if problems:
        print(f"{len(problems)} authority bound finding(s):", file=sys.stderr)
        for problem in problems:
            print(f"  {problem}", file=sys.stderr)
        return 1
    print(
        f"OK: {len(AUTHORITIES)} reference authorities aligned across four cap surfaces "
        "and pinned to the exact uv.lock versions on wheel legs"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
