# `.claude/skills/` 中的第三方 skill

`diagnosing-bugs/` 不是本仓原创，从 [mattpocock/skills](https://github.com/mattpocock/skills)（MIT）原样复制，供 GitHub Actions 里的分诊 agent 读取。OpenCode 在项目根发现 `.claude/skills/<name>/SKILL.md`。

规则：不改原文。上游更新时整体替换目录。本仓不存在 `GLOSSARY.md`、`docs/adr/`、`.out-of-scope/`，遇到这些引用用 `docs/architecture.md` 与 `spec/` 顶替，不要新建。

`setup-harness/` 是本仓原有的可选生成器，与此无关。
