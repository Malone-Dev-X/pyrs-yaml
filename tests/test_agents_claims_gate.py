"""AGENTS.md statements about the docs tooling must match the tree that implements it.

Measured before this gate existed: AGENTS.md said `scripts/build-docs.py` "reports zensical's
exit code and nothing else (three functions, no counting of its own)" while the script defines five
top-level functions and runs `nav_findings` before building; it cited 344 typed signature blocks
across 28 pages while `scripts/check_doc_signatures.py` reported 364 across 28; and it said
`python -m pyrs_yaml.compliance` "still exists as a legacy entry point" long after d4d64bc39
removed that `__main__` block when the `compliance` subcommand replaced it.
"""

from __future__ import annotations

import importlib.util
import pathlib
import re
import sys

REPO_ROOT = pathlib.Path(__file__).resolve().parent.parent
AGENTS = REPO_ROOT / "AGENTS.md"
SIGNATURES = REPO_ROOT / "scripts" / "check_doc_signatures.py"
BUILD_DOCS = REPO_ROOT / "scripts" / "build-docs.py"
COMPLIANCE = REPO_ROOT / "python" / "pyrs_yaml" / "compliance.py"

BLOCK_CLAIM = re.compile(r"\((\d+) blocks across (\d+) pages")
FUNCTION_CLAIM = re.compile(r"\((\d+|three|four|five|six|seven) functions")
WORD_NUMBERS = {"three": 3, "four": 4, "five": 5, "six": 6, "seven": 7}


def load_signature_checker():
    spec = importlib.util.spec_from_file_location("check_doc_signatures_for_agents", SIGNATURES)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


def project_block_counts() -> tuple:
    """(typed signature blocks, API pages) the checker reads across the four locales."""
    checker = load_signature_checker()
    pages = sorted(page for locale in checker.LOCALES for page in (checker.DOCS / locale / "api").glob("*.md"))
    return sum(len(checker.typed_blocks(page)) for page in pages), len(pages)


def agent_block_claim(agents_text: str):
    match = BLOCK_CLAIM.search(agents_text)
    return (int(match.group(1)), int(match.group(2))) if match else None


def test_agents_signature_block_count_matches_the_checker() -> None:
    claim = agent_block_claim(AGENTS.read_text(encoding="utf-8"))
    assert claim is not None, "AGENTS.md no longer states the typed-block and page counts"
    actual = project_block_counts()
    assert claim == actual, f"AGENTS.md claims {claim}, the checker reads {actual}"


def test_agents_build_docs_description_matches_the_script() -> None:
    agents = AGENTS.read_text(encoding="utf-8")
    script = BUILD_DOCS.read_text(encoding="utf-8")
    match = FUNCTION_CLAIM.search(agents)
    if match:
        raw = match.group(1)
        claimed = WORD_NUMBERS[raw] if raw in WORD_NUMBERS else int(raw)
        defined = len(re.findall(r"^def ", script, re.M))
        assert claimed == defined, f"AGENTS.md says {claimed} functions, build-docs.py defines {defined}"
    if "def nav_findings(" in script:
        assert "nav_findings" in agents, "AGENTS.md does not name the nav gate build-docs.py runs"
        assert "reports zensical's exit code and nothing else" not in agents


def test_agents_compliance_entry_point_claim_matches_the_module() -> None:
    module = COMPLIANCE.read_text(encoding="utf-8")
    has_main = re.search(r'^if __name__ == "__main__":', module, re.M) is not None
    agents = AGENTS.read_text(encoding="utf-8")
    says_exists = "`python -m pyrs_yaml.compliance` still exists" in agents
    says_gone = "`python -m pyrs_yaml.compliance` entry point is gone" in agents
    assert says_exists != says_gone, (
        "AGENTS.md must state either that the module entry point still exists or that it is gone"
    )
    assert says_exists == has_main, f"AGENTS.md says exists={says_exists}, compliance.py has __main__={has_main}"


def test_the_agent_claim_probes_reject_the_old_sentences() -> None:
    blocks, pages = project_block_counts()
    assert agent_block_claim("(344 blocks across 28 pages measured today)") != (blocks, pages)
    assert agent_block_claim(f"({blocks} blocks across {pages} pages)") == (blocks, pages)
    old_sentence = "reports zensical's exit code and nothing else (three functions, no counting of its own)"
    match = FUNCTION_CLAIM.search(old_sentence)
    assert match is not None and match.group(1) == "three"
    assert WORD_NUMBERS[match.group(1)] != len(re.findall(r"^def ", BUILD_DOCS.read_text(encoding="utf-8"), re.M))
