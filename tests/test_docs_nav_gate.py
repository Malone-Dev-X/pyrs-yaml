"""Guard the per-locale site navigation against dropping or inventing pages.

`scripts/build-docs.py::LOCALE_NAV` is the only navigation authority: `build_locale` replaces
the config's `nav` with it for every locale, and the deployed site is built from that script.
Measured before this gate existed: `docs/<locale>/guides/formats.md` and
`docs/<locale>/guides/pyq.md` existed in all four locales but were listed in neither
`LOCALE_NAV` nor `guides/index.md`, so the built site linked to them from nowhere. The stale
copy in `zensical.toml` still named both, which made the omission invisible to a text search.
"""

from __future__ import annotations

import importlib.util
import pathlib
import sys
import types

REPO_ROOT = pathlib.Path(__file__).resolve().parent.parent
SCRIPT = REPO_ROOT / "scripts" / "build-docs.py"


def load() -> types.ModuleType:
    spec = importlib.util.spec_from_file_location("build_docs", SCRIPT)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


def make_site(root: pathlib.Path, nav) -> pathlib.Path:
    """A minimal tree where every nav entry exists as a page, plus each locale's home page."""
    for locale in nav.LOCALES:
        docs = root / "docs" / locale["code"]
        for page in nav.nav_pages(nav.LOCALE_NAV[locale["code"]]):
            target = docs / page
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text("# page\n", encoding="utf-8")
        (docs / "index.md").write_text("# home\n", encoding="utf-8")
    return root


def test_the_shipped_navigation_covers_every_page():
    nav = load()
    assert nav.nav_findings(REPO_ROOT) == []


def test_a_page_missing_from_the_nav_is_reported_for_its_locale_only(tmp_path):
    nav = load()
    root = make_site(tmp_path, nav)
    orphan = root / "docs" / "en" / "guides" / "unlisted.md"
    orphan.write_text("# unlisted\n", encoding="utf-8")
    findings = nav.nav_findings(root)
    assert findings == ["[en] page missing from nav: guides/unlisted.md"], findings


def test_a_nav_entry_without_a_page_is_reported(tmp_path):
    nav = load()
    root = make_site(tmp_path, nav)
    (root / "docs" / "zh" / "guides" / "parsing.md").unlink()
    findings = nav.nav_findings(root)
    assert findings == ["[zh] nav names a missing page: guides/parsing.md"], findings


def test_section_index_pages_do_not_need_a_nav_entry(tmp_path):
    nav = load()
    root = make_site(tmp_path, nav)
    index = root / "docs" / "ko" / "guides" / "index.md"
    index.write_text("# guide index\n", encoding="utf-8")
    assert nav.nav_findings(root) == []
