---
title: Development Setup
description: Set up your environment to contribute to pyrs-yaml, including prerequisites, installation, and build commands.
tags:
  - docs
status: new
---

## Development Setup

Set up your environment to contribute to pyrs-yaml.

### Prerequisites

- **Python** ≥ 3.8 (CPython)
- **Rust** ≥ 1.96 (via [rustup](https://rustup.rs/)) — the workspace MSRV that every crate
  declares as `rust-version`
- **Git**
- **uv** (recommended) or **pip**
- **cargo-nextest** — the Rust test runner the project uses (`cargo install cargo-nextest`)
- **prek** — the Git hook runner (`prek install --prepare-hooks`)
- **NumPy** — required for running the NumPy serialization test suite (`uv run pytest tests/test_numpy.py`)

### Clone and Install

```bash title="Clone and install"
git clone https://github.com/Malone-Dev-X/pyrs-yaml.git
cd pyrs-yaml

# Using uv (recommended): install the Python environment and build the extension
uv sync
uv run maturin develop --release

# Or using pip (without uv)
pip install maturin
maturin develop --release
```

### Verify Installation

```bash title="Verify installation"
# Install the Git hooks once (prek, not pre-commit)
prek install --prepare-hooks

# Run Rust tests with nextest
cargo nextest run --all

# Run Python tests (with uv lockfile for reproducible deps)
uv run --frozen pytest tests/ -q

# Run benchmarks
cargo bench -p pyrs-yaml-core
```

### Project Structure

```text title="Project layout"
pyrs-yaml/
├── crates/                  # Rust workspace: twelve crates in four layers
│   ├── pyrs-ast/            # Shared node model (CustomNode) and errors (L0)
│   ├── pyrs-schema/         # Scalar resolution rules, engine-free (L0)
│   ├── pyrs-direct-gate/    # YAML direct-load eligibility filters (L0)
│   ├── pyrs-event/          # Event vocabulary (L1)
│   ├── pyrs-yaml-core/      # YAML hub: parser, serializer, editing (L2)
│   ├── pyrs-json/           # JSON, JSONC and JSON5 engine (L2)
│   ├── pyrs-toml/           # TOML engine (L2)
│   ├── pyrs-csv/            # CSV and TSV engine (L2)
│   ├── pyrs-ini/            # INI reader and writer (L2)
│   ├── pyrs-xml/            # Bidirectional XML engine (L2)
│   ├── pyrs-yaml/           # PyO3 binding: the pyrs_yaml module (L3)
│   └── pyrs-yaml-cli/       # The pyq Rust CLI (L3)
├── python/
│   └── pyrs_yaml/           # Python package, CLI, plugins and generated stubs
├── tests/                   # Python test suite
├── docs/                    # Documentation source (en, zh, ja, ko)
├── scripts/                 # Checkers, gates and release scripts
├── fuzz/                    # Fuzz targets and seed corpus
├── prek.toml                # Hook configuration (prek)
├── ruff.toml                # Ruff linter config
├── pytest.ini               # Pytest config
└── pyproject.toml           # Python packaging and dependency groups
```

### Build Commands

```bash title="Build commands"
# Build and install the Python extension (with uv lockfile)
uv run --frozen maturin develop --release

# Build wheel
uv run --frozen maturin build --release --out dist

# Build with debug info
cargo build
```

### Development Workflow

1. **Write tests first** (TDD)
2. **Implement changes** in `crates/` (Rust engine or binding) or `python/` (Python layer)
3. **Run `cargo nextest run --all`** to verify Rust tests
4. **Run `uv run --frozen pytest tests/`** to verify Python tests
5. **Run `cargo clippy --all --all-targets -- -D warnings` and `cargo fmt --check`** to check quality
6. **Run `prek run --all-files`** to execute every hook CI runs before opening a pull request
