#!/usr/bin/env python3
"""Same-session paired measurement of `load_json5`'s direct route against its AST fallback.

The fixtures and the protocol come from `scripts/bench_snapshot.py`: nine batches, a 0.1 s
target per batch, fastest batch reported in microseconds. Each fixture is measured three ways
in one process so a clock drift between runs cannot be mistaken for a code change:

- `direct`: unmodified document through `pyrs_yaml.load_json5`.
- `forced_ast`: the same document with a member carrying a line continuation (`\\` + LF),
  which the byte scanner refuses while the AST decodes it to `"A"`. This forces the real
  AST settlement (`resolve_tags` + `node_to_pyobject_resolving_anchors`).
- `pyjson5`: the C reference reader, as a second opinion where the wheel exists.

The reported ratios (forced_ast / direct, pyjson5 / direct) are the claim, not the absolute
microsecond clocks. Only top-level object fixtures take the forced-AST column.
"""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "scripts"))

import pyrs_yaml  # noqa: E402

try:
    import pyjson5
except ImportError:  # pragma: no cover - platform without a wheel
    pyjson5 = None

from bench_snapshot import (  # noqa: E402
    BENCHMARK_CONFIG_JSON5,
    ROUNDS,
    TARGET_SECONDS,
    measure,
    warm_up,
)

# Deliberately a line continuation, not `\uXXXX`: line continuations stay outside the
# direct route's subset, so this member always forces the AST settlement.
GUARD_MEMBER = ', __guard__: "' + chr(92) + "\n" + 'A"'


def fixtures():
    """Return the (label, document) pairs in the canonical order."""
    small = BENCHMARK_CONFIG_JSON5
    trailing = small.replace("ssl: true}", "ssl: true,}")
    unicode_doc = "{server: {host: '0.0.0.0', name: '配置中心', port: 8080}, items: [{name: '测试数据', value: .5}]}"
    esc_doc = "{a: 'hello\\u4e16\\u754c', b: 1}"
    medium = (
        "{items: ["
        + ", ".join(f'{{name: "item_{i}", value: {i * 0.5:.1f}, tags: ["a", "b"]}}' for i in range(120))
        + "]}"
    )
    return [
        ("small_83b", small),
        ("trailing_84b", trailing),
        ("unicode_values", unicode_doc),
        ("u_escape", esc_doc),
        ("medium_120", medium),
    ]


def forced_ast_doc(doc: str) -> str:
    """Insert the bail trigger immediately before a top-level object's closing brace."""
    close = doc.rfind("}")
    assert close != -1, doc
    head = doc[:close].rstrip()
    if head.endswith(","):
        head = head[:-1].rstrip()
    return head + GUARD_MEMBER + doc[close:]


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--only", nargs="*", help="fixture labels to measure (default: all)")
    args = parser.parse_args()

    warm_up()
    print(f"protocol: {ROUNDS} rounds, {TARGET_SECONDS}s target per batch, fastest batch in us")
    header = f"{'fixture':16} {'bytes':>6} {'direct':>10} {'forced_ast':>11} {'ast/direct':>11} {'pyjson5':>10} {'pyj/direct':>11}  same"
    print(header)
    print("-" * len(header))
    for label, doc in fixtures():
        if args.only and label not in args.only:
            continue
        forced = forced_ast_doc(doc)
        direct = pyrs_yaml.load_json5(doc)
        fallback = pyrs_yaml.load_json5(forced)
        assert fallback.pop("__guard__") == "A", label
        same = repr(direct) == repr(fallback)
        t_direct = measure(lambda doc=doc: pyrs_yaml.load_json5(doc))
        t_forced = measure(lambda forced=forced: pyrs_yaml.load_json5(forced))
        t_pyjson5 = measure(lambda doc=doc: pyjson5.loads(doc)) if pyjson5 is not None else float("nan")
        pyj_same = "n/a" if pyjson5 is None else str(repr(direct) == repr(pyjson5.loads(doc)))
        print(
            f"{label:16} {len(doc.encode('utf-8')):6} "
            f"{t_direct:10.3f} {t_forced:11.3f} {t_forced / t_direct:10.2f}x "
            f"{t_pyjson5:10.3f} {t_pyjson5 / t_direct:10.2f}x  {same}/{pyj_same}"
        )


if __name__ == "__main__":
    main()
