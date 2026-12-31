"""Contributor docs state the project's real floors, layout and gates, in every locale.

Measured before this gate existed: all four ``contributing/setup.md`` pages declared
``Rust >= 1.70`` while every crate manifest says ``rust-version = "1.96"``; they drew a
pre-monorepo tree (``src/``, ``benches/``) that no longer exists and told contributors to run
``cargo test`` where the project uses nextest; ``contributing/tests.md`` described CI as
"8 Python versions x 3 OSes - 12 cells" (the zh copy said 4 versions), while
``scripts/ci_matrix_plan.py`` derives a planned grid from the ``pyproject.toml`` classifiers
covering 3.8 through 3.15; ``contributing/standards.md`` recommended
``py.allow_threads()``, an API PyO3 0.29 no longer has; and ``contributing/site-i18n.md`` stated
language-tag URLs (``/zh-CN/``, ``/ja-JP/``, ``/ko-KR/``) and ``docs/zh-CN/`` directories the build
does not produce, a shared navigation where each locale is its own site, a config key
(``alternate_languages``) ``zensical.toml`` does not carry, and MkDocs as the generator where
``scripts/build-docs.py`` builds with Zensical.

Each claim is re-derived here from the tree or manifest that would have to change with it.
"""

from __future__ import annotations

import importlib.util
import pathlib
import re
import sys

REPO_ROOT = pathlib.Path(__file__).resolve().parent.parent
LOCALES = ("en", "zh", "ja", "ko")
SETUP = "docs/{}/contributing/setup.md"
TESTS = "docs/{}/contributing/tests.md"
STANDARDS = "docs/{}/contributing/standards.md"
SITE_I18N = "docs/{}/contributing/site-i18n.md"
I18N_GUIDE = "docs/{}/guides/i18n.md"

TREE_ENTRY = re.compile(r"^(?P<indent>(?:│   |    )*)(?:├── |└── )(?P<name>[^\s#]+)")
TEXT_FENCE = re.compile(r"```text[^\n]*\n(.*?)```", re.S)
MSRV_CLAIM = re.compile(r"Rust\*{0,2}\s*[≥>=]+\s*(\d+\.\d+(?:\.\d+)?)")
PYTHON_CLAIM = re.compile(r"Python\*{0,2}\s*[≥>=]+\s*(3\.\d+)")
CLASSIFIER = re.compile(r'^\s*"Programming Language :: Python :: (3\.\d+)",\s*$', re.M)
RUST_VERSION = re.compile(r'^rust-version = "([^"]+)"', re.M)
DOC_DIR = re.compile(r"docs/([A-Za-z0-9-]+)/")
STALE_LOCALE_URL = re.compile(r"/(zh-CN|ja-JP|ko-KR)/")
ALTERNATE_LINK = re.compile(r'link = "(/pyrs-yaml/[^"]+)"')


def workspace_msrv(repo_root: pathlib.Path) -> str:
    """The one ``rust-version`` every crate manifest declares."""
    versions = {}
    for manifest in sorted((repo_root / "crates").glob("*/Cargo.toml")):
        match = RUST_VERSION.search(manifest.read_text(encoding="utf-8"))
        assert match, f"{manifest.relative_to(repo_root)} declares no rust-version"
        versions[manifest.parent.name] = match.group(1)
    assert versions, "no crate manifests under crates/"
    distinct = set(versions.values())
    assert len(distinct) == 1, f"crates disagree on rust-version: {versions}"
    return distinct.pop()


def supported_versions(pyproject_text: str) -> list:
    """Every ``3.x`` declared by the trove classifiers, ascending."""
    found = sorted(
        {match for match in CLASSIFIER.findall(pyproject_text)}, key=lambda v: tuple(int(p) for p in v.split("."))
    )
    assert found, "pyproject.toml declares no Python 3.x classifiers"
    return found


def setup_claims(text: str) -> tuple:
    """The Rust MSRV and Python floor claims a setup page makes."""
    return MSRV_CLAIM.findall(text), PYTHON_CLAIM.findall(text)


def layout_entries(setup_text: str) -> list:
    """Relative paths named by the ``text`` layout tree, in drawing order."""
    blocks = TEXT_FENCE.findall(setup_text)
    assert blocks, "setup.md has no ```text layout block"
    stack = []
    entries = []
    for line in blocks[0].splitlines():
        match = TREE_ENTRY.match(line)
        if not match:
            continue
        depth = len(match.group("indent")) // 4
        name = match.group("name")
        stack = stack[:depth]
        parent = "/".join(part.rstrip("/") for part in stack)
        entries.append(f"{parent}/{name}" if parent else name)
        stack.append(name)
    return entries


def missing_layout_paths(repo_root: pathlib.Path, setup_text: str) -> list:
    """Entries the page lists whose path the tree does not contain."""
    return [entry for entry in layout_entries(setup_text) if not (repo_root / entry.rstrip("/")).exists()]


def test_setup_docs_state_the_manifest_msrv() -> None:
    msrv = workspace_msrv(REPO_ROOT)
    for locale in LOCALES:
        text = (REPO_ROOT / SETUP.format(locale)).read_text(encoding="utf-8")
        claims, _ = setup_claims(text)
        assert claims == [msrv], f"{locale}: setup.md claims {claims}, manifests say {msrv}"


def test_setup_docs_state_the_supported_python_floor() -> None:
    versions = supported_versions((REPO_ROOT / "pyproject.toml").read_text(encoding="utf-8"))
    for locale in LOCALES:
        text = (REPO_ROOT / SETUP.format(locale)).read_text(encoding="utf-8")
        _, claims = setup_claims(text)
        assert claims == [versions[0]], f"{locale}: setup.md claims {claims}, classifiers start at {versions[0]}"


def test_setup_layout_lists_real_paths_and_every_crate() -> None:
    crates = sorted(path.name for path in (REPO_ROOT / "crates").iterdir() if path.is_dir())
    assert crates, "no crates under crates/"
    for locale in LOCALES:
        text = (REPO_ROOT / SETUP.format(locale)).read_text(encoding="utf-8")
        entries = layout_entries(text)
        assert missing_layout_paths(REPO_ROOT, text) == [], f"{locale}: layout names paths that do not exist"
        listed = {entry.rstrip("/") for entry in entries}
        for crate in crates:
            assert f"crates/{crate}" in listed, f"{locale}: layout omits crate {crate}"


def test_tests_docs_describe_the_planned_matrix() -> None:
    versions = supported_versions((REPO_ROOT / "pyproject.toml").read_text(encoding="utf-8"))
    for locale in LOCALES:
        text = (REPO_ROOT / TESTS.format(locale)).read_text(encoding="utf-8")
        assert "ci_matrix_plan.py" in text, f"{locale}: tests.md does not name the matrix planner"
        assert "cargo nextest run --all" in text, f"{locale}: tests.md does not name nextest"
        assert versions[0] in text and versions[-1] in text, (
            f"{locale}: tests.md does not state the supported range {versions[0]}-{versions[-1]}"
        )


def test_standards_docs_name_the_current_gil_api_and_commit_gate() -> None:
    for locale in LOCALES:
        text = (REPO_ROOT / STANDARDS.format(locale)).read_text(encoding="utf-8")
        assert "py.detach" in text, f"{locale}: standards.md does not document py.detach"
        assert "py.allow_threads" not in text, f"{locale}: standards.md still recommends py.allow_threads"
        assert "prek run --all-files" in text, f"{locale}: standards.md does not name the commit gate"
        assert "cargo clippy -- -D warnings" not in text, f"{locale}: standards.md keeps the stale clippy scope"


def test_the_layout_probe_reports_a_stale_path_and_ignores_a_real_one(tmp_path) -> None:
    (tmp_path / "crates" / "demo").mkdir(parents=True)
    (tmp_path / "prek.toml").write_text("", encoding="utf-8")
    block = (
        "```text\nrepo/\n├── crates/\n│   └── demo/   # real\n├── src/\n│   └── lib.rs  # stale\n└── prek.toml\n```\n"
    )
    assert layout_entries(block) == ["crates/", "crates/demo/", "src/", "src/lib.rs", "prek.toml"]
    assert missing_layout_paths(tmp_path, block) == ["src/", "src/lib.rs"]


def test_the_claim_probe_falsifies_a_wrong_msrv_and_python_floor() -> None:
    msrv = workspace_msrv(REPO_ROOT)
    versions = supported_versions((REPO_ROOT / "pyproject.toml").read_text(encoding="utf-8"))
    stale = "**Rust** ≥ 1.70\n**Python** ≥ 3.8\n"
    msrv_claims, python_claims = setup_claims(stale)
    assert msrv_claims != [msrv]
    assert python_claims == [versions[0]]


def build_docs_locales() -> list:
    """The locale codes ``scripts/build-docs.py`` builds, in its declared order."""
    spec = importlib.util.spec_from_file_location("build_docs_for_gate", REPO_ROOT / "scripts" / "build-docs.py")
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return [entry["code"] for entry in module.LOCALES]


def missing_site_dirs(repo_root: pathlib.Path, text: str) -> list:
    """``docs/<name>/`` references whose directory does not exist under ``docs/``."""
    return [name for name in DOC_DIR.findall(text) if not (repo_root / "docs" / name).is_dir()]


def test_site_i18n_docs_match_the_build_layout() -> None:
    codes = build_docs_locales()
    alternates = set(ALTERNATE_LINK.findall((REPO_ROOT / "zensical.toml").read_text(encoding="utf-8")))
    assert alternates == {f"/pyrs-yaml/{code}/" for code in codes}, (
        "zensical.toml alternate links disagree with scripts/build-docs.py::LOCALES"
    )
    for locale in LOCALES:
        text = (REPO_ROOT / SITE_I18N.format(locale)).read_text(encoding="utf-8")
        assert missing_site_dirs(REPO_ROOT, text) == [], (
            f"{locale}: site-i18n.md names docs/ directories that do not exist"
        )
        for code in codes:
            assert f"docs/{code}/" in text, f"{locale}: site-i18n.md omits docs/{code}/"
        assert STALE_LOCALE_URL.findall(text) == [], (
            f"{locale}: site-i18n.md states language-tag URLs the build does not produce"
        )
        assert "LOCALE_NAV" in text and "build-docs.py" in text, (
            f"{locale}: site-i18n.md does not name the nav authority"
        )
        assert "[project.extra]" in text and "alternate" in text, (
            f"{locale}: site-i18n.md does not name the real config"
        )
        assert "alternate_languages" not in text, (
            f"{locale}: site-i18n.md names a config key zensical.toml does not carry"
        )
        assert "Zensical" in text and "MkDocs" not in text, f"{locale}: site-i18n.md names the wrong site generator"


def test_i18n_guides_route_site_scope_to_the_zencical_page() -> None:
    for locale in LOCALES:
        text = (REPO_ROOT / I18N_GUIDE.format(locale)).read_text(encoding="utf-8")
        assert "site-i18n.md" in text, f"{locale}: guides/i18n.md does not link the site-wide page"
        assert "MkDocs" not in text, f"{locale}: guides/i18n.md still names MkDocs as the site generator"


def test_the_site_i18n_probes_report_the_pre_change_claims(tmp_path) -> None:
    (tmp_path / "docs" / "zh").mkdir(parents=True)
    stale = "docs/zh-CN/ (or docs/zh/)\nURL: /zh-CN/\n"
    assert missing_site_dirs(tmp_path, stale) == ["zh-CN"]
    assert STALE_LOCALE_URL.findall(stale) == ["zh-CN", "zh-CN"]
    assert "alternate_languages" in "i18n block and alternate_languages.lang"
