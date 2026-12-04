# `.claude/skills/` 中的第三方 skill

这些目录不是本仓原创，是从 [mattpocock/skills](https://github.com/mattpocock/skills)（MIT）按原样复制，供 GitHub Actions 里的 OpenCode agent 读取。OpenCode 会在项目根发现 `.claude/skills/<name>/SKILL.md`。

| 目录 | 用途 | 被谁用 |
|---|---|---|
| `diagnosing-bugs/` | 诊断纪律：先证伪、再定位，不猜 | `.github/workflows/issue-triage.yml` |
| `tdd/` | 红绿循环：先写测试再改代码 | `.github/workflows/issue-fix.yml` |

规则：不改原文。上游更新时整体替换目录，并在提交信息里写清版本。本仓不存在 `GLOSSARY.md`、`docs/adr/`、`.out-of-scope/`，遇到这些引用一律用 `docs/architecture.md` 与 `spec/` 顶替，不要新建。

`setup-harness/` 是本仓原有的可选生成器，与上面两个无关。
