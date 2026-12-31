---
title: Site-wide i18n
description: How the documentation site supports internationalization, including directory structure and link rules.
tags:
  - docs
status: new
---

## Site-wide i18n

The pyrs-yaml documentation site ships in four locales — English (`en`), Chinese (`zh`),
Japanese (`ja`) and Korean (`ko`). `scripts/build-docs.py` builds each locale as its own
Zensical site with its own `LOCALE_NAV` page list and `theme.language`, so every page's
`<html lang>` matches its language and no two locales share a navigation tree.

See the runtime error-message i18n guide at [guides/i18n.md](../guides/i18n.md) for `set_language()` / `get_language()`.

### How It Works

Each locale is built into `site/<code>/` and published under `/pyrs-yaml/<code>/` (so `en` is
`/pyrs-yaml/en/`, `zh` is `/pyrs-yaml/zh/`, and so on). The language switcher in the top-right
corner reads the `alternate` list in `zensical.toml`:

```toml title="zensical.toml i18n config"
[project.extra]
alternate = [
    {name = "English", link = "/pyrs-yaml/en/", lang = "en"},
    {name = "中文", link = "/pyrs-yaml/zh/", lang = "zh"},
    {name = "日本語", link = "/pyrs-yaml/ja/", lang = "ja"},
    {name = "한국어", link = "/pyrs-yaml/ko/", lang = "ko"},
]
```

`build_locale` sets `docs_dir`, `site_dir`, `theme.language`, `edit_uri` and `nav` for the locale
it is building, so the page list has one authority (`LOCALE_NAV`) and each locale owns its
navigation instead of sharing one.

### Directory Structure

Each locale lives under `docs/<code>/` mirroring the English `docs/en/` tree:

```text title="Locale directory structure"
docs/en/  (canonical English)
docs/zh/
docs/ja/
docs/ko/
```

### Frontmatter

Every translated file **must** carry YAML frontmatter with the `lang` field:

```yaml title="Translated frontmatter"
---
title: 文档标题
lang: zh-CN
---
```

The tags are `zh-CN`, `ja-JP` and `ko-KR`, one per locale directory; the canonical pages under
`docs/en/` carry no `lang` field. `scripts/check_doc_metadata.py` refuses a translated page with a
missing or wrong tag, and an English page that carries one - the gate, not a reader of this spec,
decides.

### Link Rules

- **Do NOT** include language prefixes in internal links — use relative paths (`quick-start.md`).
- Code examples stay unchanged across languages.
- License legal text stays English; only headings/explanations are translated.

### Verification

```bash title="Build and serve the docs"
# Build all 4 locales
uv run --group docs python scripts/build-docs.py

# Serve a single locale for development
uv run --group docs python -m zensical serve --config-file zensical.toml --dirty
```

### Troubleshooting

| Issue | Solution |
|-------|----------|
| Language switcher not showing | Ensure `[project.extra] alternate` in `zensical.toml` lists every locale with a `link` matching its built `/pyrs-yaml/<code>/` site |
| Broken links | Verify internal links use relative paths (no lang prefix) |
| Frontmatter not parsed | Every file starts with `---` before any markdown content |
| Search not per-language | Rebuild with `uv run --group docs python scripts/build-docs.py` |
