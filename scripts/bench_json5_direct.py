#!/usr/bin/env python3
"""Same-session paired measurement of `load_json5`'s direct route and the JSON5 writers.

The fixtures and the protocol come from `scripts/bench_snapshot.py`: nine batches, a 0.1 s
target per batch, fastest batch reported in microseconds. Each fixture is measured in one
process so a clock drift between runs cannot be mistaken for a code change:

- `direct`: unmodified document through `pyrs_yaml.load_json5`.
- `forced_ast`: the same document with a member carrying a line continuation (`\\` + LF),
  which the byte scanner refuses while the AST decodes it to `"A"`. This forces the real
  AST settlement (`resolve_tags` + `node_to_pyobject_resolving_anchors`).
- `pyjson5`: the C reference reader, as a second opinion where the wheel exists.

The reported ratios (forced_ast / direct, pyjson5 / direct) are the claim, not the absolute
microsecond clocks. Only top-level object fixtures take the forced-AST column.

A second pair of tables prices writing from one Python object (`obj = load_json5(doc)`):
`pyrs`'s writers take `parse(from_dict(obj))` (its native AST), while `json.dumps`,
`pyjson5.dumps` and `orjson.dumps` take `obj` directly. These columns are local diagnosis
only — the snapshot's `unpublished_writers` record remains unchanged. `pyjson5.dumps`
ignores keyword arguments, so its pretty column is the same compact output.
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "scripts"))

import pyrs_yaml  # noqa: E402

try:
    import orjson
except ImportError:  # pragma: no cover - platform without a wheel
    orjson = None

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

    for indent in (0, 2):
        print()
        print(f"writers (indent={indent}, same Python object -> node/AST for pyrs):")
        header = (
            f"{'fixture':16} {'bytes':>6} {'to_json5':>10} {'to_json':>10} "
            f"{'json.dumps':>11} {'pyjson5.dumps':>14} {'orjson':>10} "
            f"{'j5/json':>9} {'orj/j5':>9}  same"
        )
        print(header)
        print("-" * len(header))
        if args.only and not any(label in args.only for label, _ in fixtures()):
            continue
        for label, doc in fixtures():
            if args.only and label not in args.only:
                continue
            obj = pyrs_yaml.load_json5(doc)
            node = pyrs_yaml.parse(pyrs_yaml.from_dict(obj))
            compact = json.dumps(obj, ensure_ascii=False, separators=(",", ":"))
            pretty_json = json.dumps(obj, ensure_ascii=False, indent=2)
            expected = compact if indent == 0 else pretty_json
            out_j5 = node.to_json5(indent=indent)
            out_j = node.to_json(indent=indent)
            out_pyjson5 = pyjson5.dumps(obj) if pyjson5 is not None else ""
            out_orjson = (
                orjson.dumps(obj, option=orjson.OPT_INDENT_2 if indent else 0).decode("utf-8")
                if orjson is not None
                else ""
            )
            assert json.loads(out_j5) == obj, f"{label} to_json5 object mismatch"
            assert json.loads(out_j) == obj, f"{label} to_json object mismatch"
            same = (
                json.loads(out_pyjson5) == obj
                and (not out_orjson or json.loads(out_orjson) == obj)
                and (indent == 0 or out_j5 == expected)
            )
            t_j5 = measure(lambda node=node, indent=indent: node.to_json5(indent=indent))
            t_j = measure(lambda node=node, indent=indent: node.to_json(indent=indent))
            t_json = measure(
                lambda obj=obj, indent=indent: json.dumps(
                    obj,
                    ensure_ascii=False,
                    separators=(",", ":") if indent == 0 else None,
                    indent=2 if indent else None,
                )
            )
            t_pyj = measure(lambda obj=obj: pyjson5.dumps(obj)) if pyjson5 is not None else float("nan")
            t_orj = (
                measure(lambda obj=obj, indent=indent: orjson.dumps(obj, option=orjson.OPT_INDENT_2 if indent else 0))
                if orjson is not None
                else float("nan")
            )
            print(
                f"{label:16} {len(doc.encode('utf-8')):6} "
                f"{t_j5:10.3f} {t_j:10.3f} {t_json:11.3f} "
                f"{t_pyj:14.3f} {t_orj:10.3f} "
                f"{t_j5 / t_j:8.2f}x {t_orj / t_j5:8.2f}x  {same}"
            )


if __name__ == "__main__":
    main()
