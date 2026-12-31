---
title: 站点级 i18n
lang: zh-CN
description: pyrs-yaml 文档站点级国际化的配置说明，包括目录结构、Frontmatter 要求和链接规则。
tags:
  - docs
status: new
---

## 站点级 i18n

pyrs-yaml 文档站点提供英语（`en`）、中文（`zh`）、日语（`ja`）和韩语（`ko`）四个语言版本。
`scripts/build-docs.py` 把每个语言版本作为独立的 Zensical 站点构建，各自使用自己的
`LOCALE_NAV` 页面表与 `theme.language`，因此每个页面的 `<html lang>` 与语言一致，也不存在
共享的导航树。

运行时错误消息的 i18n 指南请参见 [guides/i18n.md](../guides/i18n.md) 中关于 `set_language()` / `get_language()` 的内容。

### How It Works

每个语言版本构建到 `site/<code>/`，发布在 `/pyrs-yaml/<code>/` 下（如 `en` 位于
`/pyrs-yaml/en/`，`zh` 位于 `/pyrs-yaml/zh/`）。右上角的语言切换器读取 `zensical.toml` 中的
`alternate` 列表：

```toml title="zensical.toml i18n 配置"
[project.extra]
alternate = [
    {name = "English", link = "/pyrs-yaml/en/", lang = "en"},
    {name = "中文", link = "/pyrs-yaml/zh/", lang = "zh"},
    {name = "日本語", link = "/pyrs-yaml/ja/", lang = "ja"},
    {name = "한국어", link = "/pyrs-yaml/ko/", lang = "ko"},
]
```

`build_locale` 会为正在构建的语言设置 `docs_dir`、`site_dir`、`theme.language`、`edit_uri` 与
`nav`，所以页面清单只有 `LOCALE_NAV` 一个权威来源，各语言各自拥有导航，而不是共享一份。

### Directory Structure

每个语言版本位于 `docs/<code>/` 目录下，镜像 `docs/en/` 的树结构：

```text title="语言目录结构"
docs/en/  (规范英文版)
docs/zh/
docs/ja/
docs/ko/
```

### Frontmatter

每个翻译文件**必须**携带 YAML frontmatter，包含 `lang` 字段：

```yaml title="翻译文件 frontmatter"
---
title: 文档标题
lang: zh-CN
---
```

标签按目录分别为 `zh-CN`、`ja-JP`、`ko-KR`；`docs/en/` 下的规范英文页不带 `lang` 字段。
`scripts/check_doc_metadata.py` 会拒绝缺失或写错标签的翻译页，也会拒绝带该字段的英文页——判定权
在门禁，而不是本规范的读者。

### Link Rules

- **不要**在内部链接中包含语言前缀 — 使用相对路径（`quick-start.md`）。
- 代码示例在各语言间保持不变。
- 许可证法律文本保持英文；仅翻译标题/说明。

### Verification

```bash title="构建并预览文档"
# 构建全部 4 种语言
uv run --group docs python scripts/build-docs.py

# 为开发预览单个语言
uv run --group docs python -m zensical serve --config-file zensical.toml --dirty
```

### Troubleshooting

| Issue | 解决方案 |
|-------|----------|
| 语言切换器未显示 | 确保 `zensical.toml` 的 `[project.extra] alternate` 列出每个语言，且其 `link` 与该语言构建出的 `/pyrs-yaml/<code>/` 站点一致 |
| 链接损坏 | 确认内部链接使用相对路径（无语言前缀） |
| Frontmatter 未解析 | 确保每个文件以 `---` 开头，后跟 Markdown 内容 |
| 搜索无法按语言区分 | 使用 `uv run --group docs python scripts/build-docs.py` 重新构建 |
