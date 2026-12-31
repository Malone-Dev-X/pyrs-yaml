---
title: 개발 환경 설정
lang: ko-KR
description: pyrs-yaml에 기여하기 위한 개발 환경 설정 — 사전 요구사항, 설치, 빌드 명령어
tags:
  - docs
status: new
---

pyrs-yaml에 기여하기 위한 환경을 설정합니다.

## 사전 요구사항

- **Python** ≥ 3.8 (CPython)
- **Rust** ≥ 1.96 ([rustup](https://rustup.rs/) 경유) — 워크스페이스 전체의 MSRV이며, 모든 crate가
  Cargo.toml의 `rust-version`에 선언합니다
- **Git**
- **uv** (권장) 또는 **pip**
- **cargo-nextest** — 프로젝트가 쓰는 Rust 테스트 러너 (`cargo install cargo-nextest`)
- **prek** — Git hook 러너 (`prek install --prepare-hooks`)
- **NumPy** — NumPy 직렬화 테스트 스위트 실행에 필요 (`uv run --frozen pytest tests/test_numpy.py`)

## 클론 및 설치

```bash title="클론 및 설치"
git clone https://github.com/Malone-Dev-X/pyrs-yaml.git
cd pyrs-yaml

# uv 사용 (권장): Python 환경 설치 및 확장 빌드
uv sync
uv run maturin develop --release

# 또는 pip 사용
pip install maturin
maturin develop --release
```

## 설치 확인

```bash title="설치 확인"
# Git hook을 한 번만 설치 (pre-commit이 아니라 prek)
prek install --prepare-hooks

# nextest로 Rust 테스트 실행
cargo nextest run --all

# Python 테스트 실행 (재현 가능한 의존성을 위해 uv lockfile 사용)
uv run --frozen pytest tests/ -q

# 벤치마크 실행
cargo bench -p pyrs-yaml-core
```

## 프로젝트 구조

```text title="프로젝트 구조"
pyrs-yaml/
├── crates/                  # Rust 워크스페이스: 4개 계층, 12개 crate
│   ├── pyrs-ast/            # 공유 노드 모델(CustomNode)과 오류 (L0)
│   ├── pyrs-schema/         # 엔진에 의존하지 않는 스칼라 해석 규칙 (L0)
│   ├── pyrs-direct-gate/    # YAML 직접 로드 적격성 필터 (L0)
│   ├── pyrs-event/          # 이벤트 어휘 (L1)
│   ├── pyrs-yaml-core/      # YAML 허브: 파싱, 직렬화, 편집 (L2)
│   ├── pyrs-json/           # JSON·JSONC·JSON5 엔진 (L2)
│   ├── pyrs-toml/           # TOML 엔진 (L2)
│   ├── pyrs-csv/            # CSV·TSV 엔진 (L2)
│   ├── pyrs-ini/            # INI 리더·라이터 (L2)
│   ├── pyrs-xml/            # 양방향 XML 엔진 (L2)
│   ├── pyrs-yaml/           # PyO3 바인딩: pyrs_yaml 모듈 (L3)
│   └── pyrs-yaml-cli/       # Rust CLI pyq (L3)
├── python/
│   └── pyrs_yaml/           # Python 패키지, CLI, 플러그인, 생성된 스텁
├── tests/                   # Python 테스트 스위트
├── docs/                    # 문서 소스 (en, zh, ja, ko)
├── scripts/                 # 검사기, 게이트, 릴리스 스크립트
├── fuzz/                    # 퍼즈 타깃과 시드 코퍼스
├── prek.toml                # Hook 설정 (prek)
├── ruff.toml                # Ruff linter 설정
├── pytest.ini               # Pytest 설정
└── pyproject.toml           # Python 패키징과 의존성 그룹
```

## 빌드 명령어

```bash title="빌드 명령어"
# Python 확장 빌드 및 설치 (uv lockfile 사용)
uv run --frozen maturin develop --release

# wheel 빌드
uv run --frozen maturin build --release --out dist

# 디버그 정보 포함 빌드
cargo build
```

## 개발 워크플로우

1. **먼저 테스트 작성** (TDD)
2. `crates/`(Rust 엔진 또는 바인딩) 또는 `python/`(Python 계층)에서 **변경 구현**
3. **`cargo nextest run --all` 실행**하여 Rust 테스트 확인
4. **`uv run --frozen pytest tests/` 실행**하여 Python 테스트 확인
5. **`cargo clippy --all --all-targets -- -D warnings`와 `cargo fmt --check` 실행**하여 코드 품질 확인
6. **`prek run --all-files` 실행**하여 PR 전에 CI가 돌리는 모든 hook 통과시키기
