<!-- HARNESS:BEGIN v={{VERSION}} -->
## Harness（安装生成）

- 先读 [`.harness/README.md`](.harness/README.md)：装了哪些包、角色位置。
- 红线（违反即废，见 [`.harness/core/redlines.md`](.harness/core/redlines.md)）：
{{REDLINES}}
- 请求先按 [`.harness/core/rules/情境分流.md`](.harness/core/rules/情境分流.md) 归类；新行为走 [`.harness/core/rules/主链-需求到复盘.md`](.harness/core/rules/主链-需求到复盘.md)。
- 收尾清单（细则见分流表；1、3、4、5、9 动手前生效，其余收工前对）：
{{TAIL_ACTIONS}}
- 项目规则写在 `{{REPO_RULES}}` 与标记块之外，**冲突时项目规则优先**；`.harness/` 别改，通用规则不对就登记覆盖。
- 仓根有 `AGENTS.local.md` / `CLAUDE.local.md` 就先读：只在本机生效、不入库，冲突时以仓库为准。
- 命令：`python3 .harness/harness.py` 下 `next`（下一步）、`caps`（能力）、`validate`（自检）。
<!-- HARNESS:END -->
