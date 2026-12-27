"""CLI ↔ Binding parity gate.

Pillar 1 of the objective requires the CLI and the Python Binding to carry
equivalent functionality -- nothing may exist in Core alone. Until now this
invariant was only documented in CHANGELOG ("CLI format parity" +
"load_json completes the load_* family parity"), not enforced.

This module turns the two surfaces into an executable contract:

- Every CLI `to-X` / `from-X` / `load_X` transformation has a callable
  binding-level counterpart (top-level function or `YamlDocument` method)
  for the same X.
- Every `load_*` sibling in the family is present (json / jsonc / json5 / toml)
  so the strict-vs-loose loader matrix is complete.
- Editing verbs (`fmt`, `get`, `set`, `delete`, `rename`, `sort-keys`, `move`,
  `frontmatter`) route through the `Node` / `YamlDocument` API.
- `validate` and `compliance` verbs map to `YamlDocument.validate` and
  `compliance_report`.

Failures here mean the parity claim in `CHANGELOG.md` would be false, so the
release process can no longer silently drift the two surfaces apart.
"""

from __future__ import annotations

import importlib
import importlib.metadata
import importlib.util
import re
import types
from pathlib import Path

import pytest

import pyrs_yaml

REPO_ROOT = Path(__file__).resolve().parent.parent

# ── CLI command inventory ─────────────────────────────────────────────────
# Names of every registered CLI command (see python/pyrs_yaml/cli/app.py).
# Kept literal so the test catches a rename/removal on either side rather
# than silently deriving a smaller set when the CLI module fails to import.
CLI_COMMANDS: frozenset[str] = frozenset(
    {
        "fmt",
        "get",
        "set",
        "delete",
        "rename",
        "sort-keys",
        "move",
        "frontmatter",
        "validate",
        "to-json",
        "from-json",
        "to-toml",
        "from-toml",
        "to-jsonc",
        "from-jsonc",
        "to-json5",
        "from-json5",
        "compliance",
    }
)


@pytest.fixture(scope="module")
def cli_app():
    """Load the CLI app, skipping cleanly when the cyclopts extra is absent.

    `pyrs_yaml.cli` lives behind the optional `cli` extra (cyclopts, Python
    3.10+); CI test venvs on some OS/python-version cells do not install it.
    Probing for cyclopts up front (and guarding the whole import path) makes
    the fixture SKIP rather than raise ModuleNotFoundError -- an unguarded
    fallback import errored the parity test on macos/3.9 when cyclopts was
    missing.
    """
    if importlib.util.find_spec("cyclopts") is None:
        pytest.skip("CLI extra (cyclopts) not installed")
    try:
        mod = importlib.import_module("pyrs_yaml.cli")
        # `app` is both a submodule name and, once anything has run
        # `from pyrs_yaml.cli.app import app`, a package attribute holding that MODULE --
        # so only an object carrying the command table is the cyclopts App.
        app = getattr(mod, "app", None)
        if not hasattr(app, "_commands"):
            app = getattr(importlib.import_module("pyrs_yaml.cli.app"), "app", None)
    except ImportError as exc:  # pragma: no cover - depends on env
        pytest.skip(f"CLI extra unavailable: {exc}")
    if app is None:
        pytest.fail("pyrs_yaml.cli.app exposes no cyclopts App object")
    return app


def test_cli_command_surface_matches_inventory(cli_app):
    """The registered CLI command set is exactly the inventory above."""
    # cyclopts exposes registered commands via `App._commands` (name → Command).
    commands = getattr(cli_app, "_commands", None)
    if commands is None:
        version = importlib.metadata.version("cyclopts")
        pytest.fail(f"cyclopts {version} exposes no App._commands; update the test adapter")
    # cyclopts registers `--help` / `-h` / `--version` as pseudo-commands on the
    # root App; they are not part of the pyrs-yaml surface — filter them out.
    actual = {name for name in commands if not name.startswith("-")}
    assert actual == set(CLI_COMMANDS), (
        f"CLI surface drift: missing={CLI_COMMANDS - actual}, extra={actual - CLI_COMMANDS}"
    )


def test_the_fixture_never_resolves_the_app_to_the_submodule(cli_app):
    """The inventory assertion above must execute, not skip, in a full session.

    Any earlier test that runs `from pyrs_yaml.cli.app import app` binds that attribute to
    the MODULE, and treating the attribute as the App is what skipped the gate silently.
    """
    pkg_attr = getattr(importlib.import_module("pyrs_yaml.cli"), "app", None)
    if isinstance(pkg_attr, types.ModuleType):
        assert cli_app is not pkg_attr, "the package attribute is a module, not the App"
    assert hasattr(cli_app, "_commands"), f"fixture resolved a {type(cli_app).__name__}"


# ── Format conversion parity ────────────────────────────────────────────────
# Every `to-X` / `from-X` verb in `pyq`'s `Command` enum must have a matching
# binding surface: `to-X` routes through `YamlDocument.to_X()` on the AST
# (plus a module-level `to_X(yaml_str)` where declared), `from-X` through the
# top-level `from_X` string-to-string converter. The verb set is *derived*
# from the Rust enum rather than hand-listed: the old four-dialect list in
# this file never covered CSV/INI/XML, so `pyq from-ini` shipped with no
# `pyrs_yaml.from_ini` and `YamlDocument.to_csv/to_ini/to_xml` stayed absent
# while every gate was green.

_EXPECTED_CONVERSIONS = frozenset(
    {
        "to-json",
        "to-toml",
        "to-xml",
        "to-ini",
        "to-csv",
        "from-json",
        "from-toml",
        "from-xml",
        "from-ini",
        "from-csv",
    }
)

_MODULE_TO = {
    "to-toml": "to_toml",
    "to-xml": "to_xml",
    "to-ini": "to_ini",
    "to-csv": "to_csv",
}

_MODULE_LOAD = {
    "from-json": "load_json",
    "from-jsonc": "load_jsonc",
    "from-json5": "load_json5",
    "from-toml": "load_toml",
    "from-ini": "load_ini",
    "from-csv": "load_csv",
    "from-xml": "load_xml",
}


def _pyq_conversion_verbs() -> set[str]:
    """Read the `to-*` / `from-*` subcommands off `pyq`'s `Command` enum."""
    source = (REPO_ROOT / "crates" / "pyrs-yaml-cli" / "src" / "lib.rs").read_text(encoding="utf-8")
    match = re.search(r"pub enum Command \{(.*?)\n\}", source, re.DOTALL)
    assert match is not None, "crates/pyrs-yaml-cli/src/lib.rs: no Command enum to measure"
    variants = re.findall(r"^    ([A-Z][A-Za-z0-9]*)\b", match.group(1), re.MULTILINE)
    assert variants, "Command enum has no variants to measure"
    kebab = [re.sub(r"(?<!^)(?=[A-Z])", "-", name).lower() for name in variants]
    return {name for name in kebab if name.startswith(("to-", "from-"))}


def test_cli_format_verb_has_binding_counterpart():
    """Every CLI conversion verb, derived from Command, has a binding counterpart."""
    verbs = _pyq_conversion_verbs()
    assert verbs == _EXPECTED_CONVERSIONS, (
        f"conversion verb drift: missing={sorted(_EXPECTED_CONVERSIONS - verbs)}, "
        f"new={sorted(verbs - _EXPECTED_CONVERSIONS)}"
    )
    for cli_name in sorted(verbs):
        stem = cli_name.replace("-", "_")
        if cli_name.startswith("to-"):
            assert hasattr(pyrs_yaml.YamlDocument, stem), f"`YamlDocument.{stem}` missing (CLI: {cli_name})"
            module_name = _MODULE_TO.get(cli_name)
            if module_name:
                assert hasattr(pyrs_yaml, module_name) and module_name in pyrs_yaml.__all__, (
                    f"`pyrs_yaml.{module_name}` missing (CLI: {cli_name})"
                )
        else:
            assert hasattr(pyrs_yaml, stem) and stem in pyrs_yaml.__all__, (
                f"`pyrs_yaml.{stem}` missing (CLI: {cli_name})"
            )
            load_name = _MODULE_LOAD[cli_name]
            assert hasattr(pyrs_yaml, load_name) and load_name in pyrs_yaml.__all__, (
                f"`pyrs_yaml.{load_name}` missing (CLI: {cli_name})"
            )


def test_load_family_symmetry():
    """Every load_* sibling in the conversion family coexists."""
    for name in sorted(set(_MODULE_LOAD.values())):
        assert hasattr(pyrs_yaml, name), f"{name} missing from module"
        assert name in pyrs_yaml.__all__, f"{name} missing from __all__"


# ── Editing / validate / compliance verbs ──────────────────────────────────


@pytest.mark.parametrize(
    ("cli_name", "binding_symbol"),
    [
        ("fmt", "safe_dump"),
        ("get", "Node"),
        ("set", "Node"),
        ("delete", "Node"),
        ("rename", "Node"),
        ("sort-keys", "Node"),
        ("move", "Node"),
        ("frontmatter", "read_markdown"),
        ("validate", "YamlDocument"),
        ("compliance", "compliance_report"),
    ],
)
def test_cli_editing_verb_has_binding_counterpart(cli_name, binding_symbol):
    """Editing / validate / compliance CLI verbs route through live Python API."""
    assert hasattr(pyrs_yaml, binding_symbol), (
        f"CLI `{cli_name}` expects `pyrs_yaml.{binding_symbol}` on the binding side, but the symbol is missing"
    )


# ── Round-trip: format conversion works via binding alone ────────────────────


def test_binding_round_trip_covers_every_cli_format_pair():
    """Every format the CLI converts to/from is reachable through the binding
    without subprocess invocation — the substantive parity claim, executed."""
    src_yaml = "a: 1\nb: [1, 2, 3]\n"
    doc = pyrs_yaml.parse(src_yaml)
    # to-X emits text; from-X re-parses text back into YAML on the hub side.
    for meth in ("to_json", "to_jsonc", "to_json5", "to_toml"):
        text = getattr(doc, meth)()
        assert isinstance(text, str) and text
    # The AST-direct methods for the newer spokes agree with the module-level
    # helpers that parse YAML text before writing.
    for shape_yaml, method, helper in (
        ('s:\n  a: "1"\n', "to_ini", "to_ini"),
        ('r:\n  +@a: "1"\n', "to_xml", "to_xml"),
        ('- a: "1"\n  b: "2"\n', "to_csv", "to_csv"),
    ):
        shape_doc = pyrs_yaml.parse(shape_yaml)
        assert getattr(shape_doc, method)() == getattr(pyrs_yaml, helper)(shape_yaml)
    # from-X returns YAML text that parse() re-accepts byte-for-byte.
    json_text = doc.to_json()
    assert pyrs_yaml.parse(pyrs_yaml.from_json(json_text)).to_json() == json_text
    toml_text = doc.to_toml()
    assert pyrs_yaml.parse(pyrs_yaml.from_toml(toml_text)).to_toml() == toml_text
    ini_text = pyrs_yaml.parse('s:\n  a: "1"\n').to_ini()
    assert pyrs_yaml.parse(pyrs_yaml.from_ini(ini_text)).to_ini() == ini_text
    # load_* siblings produce the same Python values as `from_X -> safe_load`.
    assert pyrs_yaml.load_json(json_text) == pyrs_yaml.safe_load(pyrs_yaml.from_json(json_text))
