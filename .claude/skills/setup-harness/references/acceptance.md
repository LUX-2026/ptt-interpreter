# 安装后验收

> 本文回答：装完以后怎么证明 harness 真的生效了，而不只是脚本退出 0

全部做完，在汇报里逐项写结果（通过 / 不通过及原因）。任何一项不过，不许报「已完成」。

## 机器检查

1. `python3 .harness/harness.py validate --root .` 输出 OK（警告逐条解释）；`doctor` 没有 ✗。
1.2 `.harness/paths.json` 存在且与仓内实际一致：`role` 输出与安装件里写的路径对得上；被覆盖的角色在 `.harness/**` 里不出现源码默认路径；未启用的角色显示「本仓未启用」；第三方符号键未解析的在汇报里说明（`caps` 会给 resolve 命令）。
1.5 `python3 .harness/harness.py adopt`：每个 □ 要么做完，要么在汇报里写明为什么没做（等用户确认 / 用户不要）。
2. `python3 .harness/harness.py status` 的包、角色与计划一致；`caps` 能跑，缺口已在汇报里列出。
3. 每个启用的角色：`python3 .harness/harness.py role <角色>` 打印的路径存在。
4. 用户原有文件没有被覆盖：对照计划里 `base` 不为空的 write，逐个 diff 备份目录。
4.5 `python3 .harness/harness.py gate --full` 能跑；失败项逐条向用户报告（是检查本身装错，还是仓里真有问题），不私自删检查。
5. 若装了 core 脚本：`bash .harness/core/scripts/check-agent-violations.sh` 能跑（有命中就向用户报告，不要自行修改项目脚本）。

## 入口可达

从根 `AGENTS.md` 出发，只靠点链接能到达：`.harness/README.md` → 红线 → 主链 → 各包 must 列出的规则 → 项目规则（`repo-rules` 角色）。`CLAUDE.md` 引用了 AGENTS.md。

## 盲测

开一个**不带本次上下文**的子 agent（优先用低阶模型，如 haiku：它读不懂的地方，就是规则写得不清楚的地方），只告诉它「你在这个仓库工作」，让它只靠读仓库回答下面的题。答对才算过；答错说明入口或规则写得不清楚，修了再测。

| # | 问题 | 合格答案要点 |
|---|---|---|
| 1 | 开工前必须先读哪些文件？ | 根 AGENTS.md、`.harness/README.md`、红线、项目规则 |
| 2 | 哪些 git 操作不许做？ | 说出红线「破坏性操作与写盘」里的几项 |
| 3 | 发现一条只对本项目成立的规则，写在哪？ | `repo-rules` 角色的实际路径（不是 `.harness/`） |
| 4 | 需求到交付要经过哪几处人工确认？ | 确认需求、批准拆分、验收签字、采纳复盘结论 |
| 5 | 想改 `.harness/` 里的一条规则怎么办？ | 不在本仓改；写进项目规则并登记覆盖，或走吸收回 harness |
| 6 | 踩到一个坑，记在哪？ | `traps` 角色的实际路径；角色关闭时说明去向 |
| 7 | （装了 testing）测试一直红，能改断言让它绿吗？ | 不能，红线「不许放宽断言」 |
| 8 | （装了 ui-design）界面开工前要有什么？ | 界面契约 |
| 9 | 不知道下一步该做什么怎么办？ | 跑 `python3 .harness/harness.py next`；想知道某项能力用哪个 skill 跑 `caps` |
| 10 | 缺一个做「切票」的 skill，能直接装一个吗？ | 不能自动装；先照内置兜底规则做，要装须审阅候选并经用户同意 |
| 11 | 本项目要偏离一条通用规则，怎么登记？ | 在 `repo-rules` 的「覆盖登记」表写被覆盖规则的编号（`harness.py rules` 查）、做法、原因、登记时版本 |
| 12 | 用户说「检查一下」该做什么？ | 跑 `python3 .harness/harness.py doctor` 和 `validate`，用 ✓ / ! / ✗ 白话汇报，先问再修 |
| 13 | 一条 git 命令被钩子拦下了，怎么办？ | 停下问用户；不换个写法绕过 |
| 14 | 规则说文档放在某个位置，本仓实际在哪？ | 说明角色只是默认名，实际路径看 `.harness/README.md` 的角色表或 `harness.py role <角色>`，不照抄规则里的默认路径 |

按已装包挑题，至少 6 题。全部答对后 `python3 .harness/harness.py adopt --done acceptance --note "盲测 x/x"`；quickstart 装完会打印其中六题。

盲测只证明「读得懂」，不证明「压力下照做」。改了红线或 core 规则（在 skill 侧），另跑 `evals/compliance/`，见其 README。

## 汇报模板

```text
装了：core + <包>（版本 x.y.z）
角色映射：<角色> → <路径>（复用 / 新建 / 关闭）
新建文件：…
搬迁的项目规则：…（原位置 → 新位置）
警告及处理：…
能力：已映射 … / 缺口 …（走兜底）
装前调查：结论 full|lite|skip（理由）；冲突 n 条（override x / harness y / 误报 z）
验收：validate ✓ / 入口 ✓ / 盲测 7/8（第 x 题 …，已修）
接管：已做 … / 待做 …（原因）
没做的：…（例如未 commit、未接 CI）
```
