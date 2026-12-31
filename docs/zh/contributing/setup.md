---
title: 开发设置
lang: zh-CN
description: 设置 pyrs-yaml 开发环境的完整指南，包含前提条件、安装步骤和开发工作流。
tags:
  - docs
status: new
---

设置您的环境以贡献 pyrs-yaml。

## 前提条件

- **Python** ≥ 3.8 (CPython)
- **Rust** ≥ 1.96（通过 [rustup](https://rustup.rs/)）— 整个 workspace 的 MSRV，每个 crate
  都在 Cargo.toml 中声明为 `rust-version`
- **Git**
- **uv**（推荐）或 **pip**
- **cargo-nextest** — 项目使用的 Rust 测试运行器（`cargo install cargo-nextest`）
- **prek** — Git hook 运行器（`prek install --prepare-hooks`）
- **NumPy** — 运行 NumPy 序列化测试套件所需 (`uv run pytest tests/test_numpy.py`)

## 克隆和安装

```bash title="克隆并安装"
git clone https://github.com/Malone-Dev-X/pyrs-yaml.git
cd pyrs-yaml

# 使用 uv（推荐）：安装 Python 环境并构建扩展
uv sync
uv run maturin develop --release

# 或使用 pip
pip install maturin
maturin develop --release
```

## 验证安装

```bash title="验证安装"
# 一次性安装 Git hook（prek，不是 pre-commit）
prek install --prepare-hooks

# 使用 nextest 运行 Rust 测试
cargo nextest run --all

# 运行 Python 测试（使用 uv lockfile 确保可重复依赖）
uv run --frozen pytest tests/ -q

# 运行基准测试
cargo bench -p pyrs-yaml-core
```

## 项目结构

```text title="项目布局"
pyrs-yaml/
├── crates/                  # Rust workspace：四个层共十二个 crate
│   ├── pyrs-ast/            # 共享节点模型（CustomNode）与错误 (L0)
│   ├── pyrs-schema/         # 标量解析规则，不依赖任何引擎 (L0)
│   ├── pyrs-direct-gate/    # YAML 直接加载资格过滤 (L0)
│   ├── pyrs-event/          # 事件词表 (L1)
│   ├── pyrs-yaml-core/      # YAML 枢纽：解析、序列化、编辑 (L2)
│   ├── pyrs-json/           # JSON、JSONC 与 JSON5 引擎 (L2)
│   ├── pyrs-toml/           # TOML 引擎 (L2)
│   ├── pyrs-csv/            # CSV 与 TSV 引擎 (L2)
│   ├── pyrs-ini/            # INI 读写引擎 (L2)
│   ├── pyrs-xml/            # 双向 XML 引擎 (L2)
│   ├── pyrs-yaml/           # PyO3 绑定：pyrs_yaml 模块 (L3)
│   └── pyrs-yaml-cli/       # Rust 命令行 pyq (L3)
├── python/
│   └── pyrs_yaml/           # Python 包、CLI、插件与生成的类型桩
├── tests/                   # Python 测试套件
├── docs/                    # 文档源码（en、zh、ja、ko）
├── scripts/                 # 检查器、门禁与发布脚本
├── fuzz/                    # 模糊测试目标与种子语料
├── prek.toml                # Hook 配置（prek）
├── ruff.toml                # Ruff linter 配置
├── pytest.ini               # Pytest 配置
└── pyproject.toml           # Python 打包与依赖分组
```

## 构建命令

```bash title="构建命令"
# 构建并安装 Python 扩展（使用 uv lockfile）
uv run --frozen maturin develop --release

# 构建 wheel
uv run --frozen maturin build --release --out dist

# 带调试信息构建
cargo build
```

## 开发工作流

1. **首先编写测试** (TDD)
2. 在 `crates/`（Rust 引擎或绑定）或 `python/`（Python 层）中**实现变更**
3. **运行 `cargo nextest run --all`** 验证 Rust 测试
4. **运行 `uv run --frozen pytest tests/`** 验证 Python 测试
5. **运行 `cargo clippy --all --all-targets -- -D warnings` 与 `cargo fmt --check`** 检查代码质量
6. **运行 `prek run --all-files`**，在提交 PR 前执行 CI 会跑的全部 hook
