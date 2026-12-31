---
title: 사이트 전체 i18n
lang: ko-KR
description: 사이트 전체 i18n — 작동 원리, 디렉토리 구조, 프론트메타데이터, 링크 규칙, 검증, 문제 해결
tags:
  - docs
status: new
---

## 사이트 전체 i18n

pyrs-yaml 문서 사이트는 영어(`en`), 중국어(`zh`), 일본어(`ja`), 한국어(`ko`)의 4개 언어로
제공됩니다. `scripts/build-docs.py`가 각 로케일을 자체 `LOCALE_NAV` 페이지 목록과
`theme.language`를 가진 독립된 Zensical 사이트로 빌드하므로, 각 페이지의 `<html lang>`이 해당
언어와 일치하며 로케일 간에 내비게이션 트리를 공유하지 않습니다.

런타임 에러 메시지 i18n 가이드는 [guides/i18n.md](../guides/i18n.md)에서 `set_language()` / `get_language()`를 참조하세요.

### How It Works

각 로케일은 `site/<code>/`로 빌드되어 `/pyrs-yaml/<code>/` 아래에 게시됩니다(`en`은
`/pyrs-yaml/en/`, `zh`는 `/pyrs-yaml/zh/`). 오른쪽 상단의 언어 전환기는 `zensical.toml`의
`alternate` 목록을 읽습니다:

```toml title="zensical.toml i18n 설정"
[project.extra]
alternate = [
    {name = "English", link = "/pyrs-yaml/en/", lang = "en"},
    {name = "中文", link = "/pyrs-yaml/zh/", lang = "zh"},
    {name = "日本語", link = "/pyrs-yaml/ja/", lang = "ja"},
    {name = "한국어", link = "/pyrs-yaml/ko/", lang = "ko"},
]
```

`build_locale`은 빌드 중인 로케일에 `docs_dir`, `site_dir`, `theme.language`, `edit_uri`,
`nav`를 설정하므로 페이지 목록의 권위는 `LOCALE_NAV` 하나뿐이며, 내비게이션은 공유되지 않고
각 로케일이 자체적으로 가집니다.

### Directory Structure

각 로케일은 `docs/<code>/` 아래에 있으며, 영어 `docs/en/` 트리를 미러링합니다:

```text title="로케일 디렉터리 구조"
docs/en/  (canonical English)
docs/zh/
docs/ja/
docs/ko/
```

### Frontmatter

모든 번역 파일은 `lang` 필드가 포함된 YAML 프론트매터를 **반드시** 가져야 합니다:

```yaml title="번역 파일 프론트매터"
---
title: 文档标题
lang: ko-KR
---
```

태그는 디렉터리별로 `zh-CN`, `ja-JP`, `ko-KR` 중 하나이며, `docs/en/`의 표준 페이지는 `lang`
필드를 갖지 않습니다. `scripts/check_doc_metadata.py`는 태그가 없거나 잘못된 번역 페이지와 이
필드를 가진 영어 페이지를 거부합니다 — 판정은 이 명세를 읽는 사람이 아니라 게이트가 합니다.

### Link Rules

- 내부 링크에 **언어 접두사를 포함하지 마세요** — 상대 경로를 사용하세요(`quick-start.md`).
- 코드 예제는 언어 간에 변경되지 않습니다.
- 라이선스 법률 텍스트는 영어로 유지되며, 제목/설명만 번역됩니다.

### Verification

```bash title="문서 빌드 및 미리보기"
# 4개 언어 모두 빌드
uv run --group docs python scripts/build-docs.py

# 개발용 단일 언어 미리보기
uv run --group docs python -m zensical serve --config-file zensical.toml --dirty
```

### Troubleshooting

| 문제 | 해결 방법 |
|-------|----------|
| 언어 전환기가 표시되지 않음 | `zensical.toml`의 `[project.extra] alternate`에 모든 로케일이 나열되고 각 `link`가 해당 로케일의 빌드된 `/pyrs-yaml/<code>/` 사이트와 일치하는지 확인하세요 |
| 깨진 링크 | 내부 링크가 상대 경로(언어 접두사 없음)를 사용하는지 확인하세요 |
| 프론트매터가 파싱되지 않음 | 모든 파일이 마크다운 콘텐츠 전에 `---`로 시작하는지 확인하세요 |
| 언어별 검색이 작동하지 않음 | `uv run --group docs python scripts/build-docs.py`로 다시 빌드하세요 |
