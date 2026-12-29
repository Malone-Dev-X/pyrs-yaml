---
title: ベンチマーク
lang: ja-JP
description: pyrs-yaml のパフォーマンスベンチマーク。パース、シリアライズ、ラウンドトリップの各指標を掲載します。
tags:
  - docs
status: new
---

!!! note "ベンチマーク環境"
    CodSpeed CI は **シミュレーション**モード（`mode: simulation`）で実行され、実時間ではなく命令数を測定します。以下のウォールクロック値は `scripts/bench_snapshot.py` が生成します。各ケースをバッチ単位で計時し、9 バッチのうち最速のものを記録します。測定値は、測定時のインタープリタ、ライブラリのバージョン、フィクスチャのサイズとともに `.ci/perf-snapshot.json` にコミットされています。倍率は目安であり、インタープリタ、ハードウェア、文書によって変動します。

pyrs-yaml のパフォーマンスベンチマーク。CodSpeed のシミュレーション数値は相対トレンドの追跡用であり、以下のウォールクロック表は単一マシンでのバッチ計時による測定値で、`scripts/bench_snapshot.py` で再現できます。

## 測定方法

- **ツール:** CI では `codspeed-divan-compat`（Rust）と `pytest-codspeed`（Python）。ウォールクロック表は `scripts/bench_snapshot.py` が生成
- **反復:** 各ケースを 9 バッチ、各バッチは 0.1 秒以上に調整し、最速のバッチを報告
- **指標:** マイクロ秒（Python のウォールクロックと Rust の計測値）。CodSpeed は時間ではなく命令数を報告

## パースパフォーマンス

<!-- bench: layout=sizes format=yaml operation=parse sizes=small,medium,large baseline=PyYAML -->
| YAMLサイズ | pyrs-yaml | PyYAML | ruamel.yaml | yaml-rs | ryaml | PyYAML比の高速化 |
| ----------- | ----------- | -------- | ------------- | ---: | ---: | ------------------- |
| 小（約100 B） | 5.2 µs | 140 µs | 313 µs | 1.9 µs | 5.5 µs | **27×** |
| 中（約690 B） | 27 µs | 950 µs | 2.1 ms | 10 µs | 29 µs | **35×** |
| 大（約2 KB） | 69 µs | 2.2 ms | 5.4 ms | 25 µs | 72 µs | **32×** |

## シリアライズパフォーマンス

<!-- bench: layout=sizes format=yaml operation=serialize sizes=small,medium,large baseline=PyYAML -->
| YAMLサイズ | pyrs-yaml | PyYAML | ruamel.yaml | yaml-rs | ryaml | PyYAML比の高速化 |
| ----------- | ----------- | -------- | ------------- | ---: | ---: | ------------------- |
| 小（約100 B） | 0.28 µs | 92 µs | 195 µs | 0.87 µs | 2.9 µs | **333×** |
| 中（約690 B） | 1.3 µs | 497 µs | 1.1 ms | 5.6 µs | 17 µs | **376×** |
| 大（約2 KB） | 5.1 µs | 1.4 ms | 3.1 ms | 16 µs | 46 µs | **265×** |

## ラウンドトリップパフォーマンス

<!-- bench: layout=sizes format=yaml operation=roundtrip sizes=small,medium,large baseline=PyYAML -->
| YAMLサイズ | pyrs-yaml | PyYAML | ruamel.yaml | yaml-rs | ryaml | PyYAML比の高速化 |
| ----------- | ----------- | -------- | ------------- | ---: | ---: | ------------------- |
| 小（約100 B） | 6.1 µs | 235 µs | 610 µs | 3.0 µs | 10 µs | **38×** |
| 中（約690 B） | 28 µs | 1.4 ms | 3.5 ms | 17 µs | 45 µs | **50×** |
| 大（約2 KB） | 78 µs | 3.8 ms | 9.0 ms | 46 µs | 122 µs | **49×** |

### JSON

同じ JSON テキストを 3 つの読み取り器に通します。大きい文書では `orjson` の方が速い。この行は見栄えのためではなく測定結果なので載せています。

<!-- bench: layout=sizes format=json operation=parse sizes=config,large baseline=json -->
| 文書 | pyrs-yaml | json | orjson | json比の高速化 |
| --- | ---: | ---: | ---: | ---: |
| 設定 (~123 B) | 0.57 µs | 1.3 µs | 0.46 µs | **2.2×** |
| 大 (~1.9 KB) | 7.1 µs | 9.2 µs | 4.4 µs | **1.3×** |

### TOML

TOML テキストを `pyrs_yaml.load_toml`、標準ライブラリの `tomllib`、`toml-rs` のバインディング `rtoml` に分けます。`rtoml` は辞書へ直接デコードするので、二つのフィクスチャではまだ約 1.5 倍速く読めます。コストになっていたノードモデルはもう払いません — `load_toml` はスキャナのテーブルツリーをそのまま Python に組み立てます — 残る差はそのツリーです。同じ機械での測定では、走査とツリー構築だけで `rtoml` の解析全体とほぼ等しいため、次の目標はツリーを作らないことです。

<!-- bench: layout=sizes format=toml operation=parse sizes=hot,config baseline=rtoml -->
| 文書 | pyrs-yaml | tomllib | rtoml | rtoml比の高速化 |
| --- | ---: | ---: | ---: | ---: |
| ホット (~1.8 KB) | 29 µs | 176 µs | 20 µs | **0.7×** |
| 設定 (~2.1 KB) | 41 µs | 362 µs | 29 µs | **0.7×** |

### JSON5

小さな JSON5 文書 1 本を `pyjson5` と。独立系の JSON5 読み取り器はこれが唯一です。v0.20.5 のホットパス改善によりこの計測では `pyjson5` を上回りました。ただし比率は目安であり、文書サイズによって変動します。

<!-- bench: layout=sizes format=json5 operation=parse sizes=config baseline=pyjson5 -->
| 文書 | pyrs-yaml | pyjson5 | pyjson5比の高速化 |
| --- | ---: | ---: | ---: |
| 設定 (~83 B) | 0.44 µs | 0.67 µs | **1.5×** |

## Rust側ベンチマーク（divan）

Rust の CodSpeed レグ（`cargo codspeed`、シミュレーションモード）で測定した値です。これはネイティブのウォールクロックではなく計測器を介した時間で、フィクスチャは `pyrs_yaml_core::bench_inputs` 由来です。「small」は 19 B で、Python 表の 95 B 文書とは異なるため、同名の行は直接比較できません。

| 操作 | 時間 |
|-----------|------|
| パース（小） | 85.6 µs |
| パース（中） | 277.4 µs |
| パース（大） | 840.6 µs |
| パース（アンカー） | 254.3 µs |
| パース（コメント） | 164.9 µs |
| パース（ブロックスカラー） | 123.8 µs |
| シリアライズ（小） | 7.9 µs |
| シリアライズ（中） | 32.2 µs |
| シリアライズ（大） | 76.1 µs |
| シリアライズ（アンカー） | 27.0 µs |
| シリアライズ（ブロックスカラー） | 15.4 µs |
| ラウンドトリップ（小） | 91.7 µs |
| ラウンドトリップ（中） | 303.1 µs |
| ラウンドトリップ（大） | 910.0 µs |

## 主な知見

1. :material-trending-up: **pyrs-yamlはPyYAMLより解析で27〜35倍、シリアライズで265〜376倍高速**
2. :material-trending-up: **pyrs-yamlはラウンドトリップ機能を維持しながらruamel.yamlより解析で60〜78倍、シリアライズで600〜837倍高速**
3. :material-trending-up: **ラウンドトリップはPyYAMLより38〜50倍、ruamel.yamlより99〜126倍高速**
4. :material-scale-balance: **Rust バックエンドの相手が結果を分けます** — `yaml-rs` はラウンドトリップツリーではなく素のオブジェクトを返すため、解析で2.6〜2.7倍、ラウンドトリップで1.6〜2.1倍速い。代わりに pyrs-yaml のシリアライズは3.1〜4.2倍速くなります
5. :material-bolt: **Rust側パース**は Python 呼び出しのオーバーヘッドがなく、シミュレーションレグが操作ごとにコストを分解します
6. :material-bolt: **シリアライズ**は同じシミュレーションレグで常にパースコストを下回ります
7. :material-chart-line: **高速化の優位性は、あらゆるドキュメントサイズで一貫している**

## 注記

- Python 表：2026-12-29 に `scripts/bench_snapshot.py` が記録したバッチ計時のウォールクロック値。スナップショット（`.ci/perf-snapshot.json`）に環境、ライブラリのバージョン、フィクスチャのサイズを記録
- CodSpeed CI はシミュレーションモードで命令数を報告し、相対トレンドの追跡に使います
- 倍率は目安であり、インタープリタ、ハードウェア、文書サイズによって変動します
- PyYAMLのベンチマークは `safe_load` / `safe_dump` を使用（同等の安全保証）
- ruamel.yamlのベンチマークはデフォルト設定を使用
- `yaml-rs` と `ryaml` が返するのは素の Python オブジェクトです。pyrs-yaml の行が組むのは、その後の編集が書式を保存できるドキュメントなので、同じ仕事ではありません
- Python フィクスチャは 95 B / 687 B / 1949 B（`tests/data/yaml_samples.py`）
