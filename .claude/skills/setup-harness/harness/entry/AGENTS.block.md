<!-- HARNESS:BEGIN v={{VERSION}} -->
## Harness（安装生成）

- 先读 [`.harness/README.md`](.harness/README.md)：装了哪些包、文档角色位置。
- 红线（违反即废，正文见 [`.harness/core/redlines.md`](.harness/core/redlines.md)）：
{{REDLINES}}
- 请求先按 [`.harness/core/rules/情境分流.md`](.harness/core/rules/情境分流.md) 归类；新行为走 [`.harness/core/rules/主链-需求到复盘.md`](.harness/core/rules/主链-需求到复盘.md)。
- 收尾清单（1、3、4、5、9 动手前生效，其余收工前对；细则在情境分流末尾）：
{{TAIL_ACTIONS}}
- 项目规则、命令、对通用规则的覆盖写在 `{{REPO_RULES}}` 与本文件标记块之外，**冲突时项目规则优先**；`.harness/` 是安装件别改，通用规则不对就登记覆盖。
- 命令（`python3 .harness/harness.py <命令>`）：`next` 看下一步，`caps` 看能力对应 skill，`validate` 自检。
<!-- HARNESS:END -->
