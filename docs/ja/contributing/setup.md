---
title: 開発環境のセットアップ
lang: ja-JP
description: pyrs-yaml に貢献するための開発環境のセットアップ手順を説明します。
tags:
  - docs
status: new
---

pyrs-yaml に貢献するための環境をセットアップします。

## 前提条件

- **Python** ≥ 3.8 (CPython)
- **Rust** ≥ 1.96 ([rustup](https://rustup.rs/) 経由) — ワークスペース全体の MSRV で、各 crate が
  Cargo.toml の `rust-version` に宣言しています
- **Git**
- **uv**（推奨）または **pip**
- **cargo-nextest** — プロジェクトが使う Rust テストランナー（`cargo install cargo-nextest`）
- **prek** — Git hook ランナー（`prek install --prepare-hooks`）
- **NumPy** — NumPy シリアライゼーションテストスイートの実行に必要 (`uv run --frozen pytest tests/test_numpy.py`)

## クローンとインストール

```bash title="クローンしてインストール"
git clone https://github.com/Malone-Dev-X/pyrs-yaml.git
cd pyrs-yaml

# uv を使用（推奨）：Python 環境を用意し拡張をビルド
uv sync
uv run maturin develop --release

# または pip を使用
pip install maturin
maturin develop --release
```

## インストールの確認

```bash title="インストールの確認"
# Git hook を一度だけインストール（pre-commit ではなく prek）
prek install --prepare-hooks

# nextest で Rust テストを実行
cargo nextest run --all

# Python テストの実行（再現可能な依存のため uv lockfile を使用）
uv run --frozen pytest tests/ -q

# ベンチマークの実行
cargo bench -p pyrs-yaml-core
```

## プロジェクト構造

```text title="プロジェクト構成"
pyrs-yaml/
├── crates/                  # Rust workspace：4 層 12 クレート
│   ├── pyrs-ast/            # 共有ノードモデル（CustomNode）とエラー (L0)
│   ├── pyrs-schema/         # エンジンに依存しないスカラー解決規則 (L0)
│   ├── pyrs-direct-gate/    # YAML 直接ロード適格性フィルター (L0)
│   ├── pyrs-event/          # イベント語彙 (L1)
│   ├── pyrs-yaml-core/      # YAML ハブ：パース、シリアライズ、編集 (L2)
│   ├── pyrs-json/           # JSON・JSONC・JSON5 エンジン (L2)
│   ├── pyrs-toml/           # TOML エンジン (L2)
│   ├── pyrs-csv/            # CSV・TSV エンジン (L2)
│   ├── pyrs-ini/            # INI 読み書きエンジン (L2)
│   ├── pyrs-xml/            # 双方向 XML エンジン (L2)
│   ├── pyrs-yaml/           # PyO3 バインディング：pyrs_yaml モジュール (L3)
│   └── pyrs-yaml-cli/       # Rust コマンド pyq (L3)
├── python/
│   └── pyrs_yaml/           # Python パッケージ、CLI、プラグイン、生成スタブ
├── tests/                   # Python テストスイート
├── docs/                    # ドキュメントソース（en、zh、ja、ko）
├── scripts/                 # チェッカー、ゲート、リリーススクリプト
├── fuzz/                    # ファズターゲットとシードコーパス
├── prek.toml                # Hook 設定（prek）
├── ruff.toml                # Ruff linter 設定
├── pytest.ini               # Pytest 設定
└── pyproject.toml           # Python パッケージングと依存グループ
```

## ビルドコマンド

```bash title="ビルドコマンド"
# Python 拡張のビルドとインストール（uv lockfile を使用）
uv run --frozen maturin develop --release

# wheel のビルド
uv run --frozen maturin build --release --out dist

# デバッグ情報付きビルド
cargo build
```

## 開発ワークフロー

1. **まずテストを書く** (TDD)
2. `crates/`（Rust エンジンまたはバインディング）または `python/`（Python 層）で**変更を実装**
3. **`cargo nextest run --all` を実行**して Rust テストを確認
4. **`uv run --frozen pytest tests/` を実行**して Python テストを確認
5. **`cargo clippy --all --all-targets -- -D warnings` と `cargo fmt --check` を実行**してコード品質を確認
6. **`prek run --all-files` を実行**して、PR を出す前に CI と同じ hook をすべて通す
