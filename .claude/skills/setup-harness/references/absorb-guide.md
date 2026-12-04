# 把项目经验吸收回 harness

> 本文回答：项目里复盘出的规则，什么时候、怎么升格进 harness 源码

## 门槛

- 同一教训在**第二个项目**出现，才吸收。只出现一次的，留在项目的 `repo-rules`。
- 必须有执行点：某个动作、脚本或检查项能落地。只是感想的不收。
- 能被机器拦的（脚本、lint、测试）优先写成脚本，规则里写怎么跑。

## 步骤

1. **收集**：`python3 <skill>/engine/harness.py harvest --out <scratch>/harvest.md`（默认扫安装登记里的全部仓，`--repo` 只扫指定的）。
   - 「跨仓重复」的簇是首选原料；「项目自荐」的等第二个项目出现；「单仓」只观察，出现次数 ≥2 的卡点提醒该仓处置。
   - ⚑含项目名 的条目去项目化时要特别留意；用户点名的复盘结论不在报告里时手动补上。
   - 报告里是各项目原文，只留在 scratch，不贴到外部。
   - 定完（收或不收）跑 `harvest --mark-seen`。
   - **没有复盘的仓**：没装 harness，或 `traps`、`frictions`、`repo-rules`、`review-log` 都没有时，不要跳过，按原始信号补采：`git log` 的修复/回滚/紧急修复提交（`fix`、`revert`、`hotfix`、`紧急`、`回滚`）、同一文件或同一错误反复修、CI 红的历史、评审里反复出现的意见、变更记录里的修复条目。每条候选必须带证据（提交号或 `文件:行号`），写清现象、根因、本该在哪一层拦住；只读，不改目标仓、不 checkout。只看最近 90 天有提交的仓；每仓每轮最多 30 个提交、5 条候选；vendored 与研究镜像仓跳过。把该仓的复盘成熟度（有复盘 / 仅原始信号 / 无信号）与扫描范围记进收集记录，下一轮不重复扫。
2. **去项目化**：去掉项目名、业务词（换成「订单」「上传」这类中性例子）、个人路径、具体工具名（改成能力名）。按 `rule-authoring.md` 的「可移植性硬约束」逐条过。
3. **找家**：先看报告里「相近的 harness 规则」，再 grep harness 源码确认有没有讲同一件事的规则。
   - 有 → 改那一条（`--replace`），不新增。
   - 没有 → 判断归 core 还是某个包。core 只收任何项目都成立的；红线只收「违反了就废」的。
4. **写草稿**：放在 scratch 目录，文件名就是规则名。引用 core 用 `../../../core/rules/x.md`（包内）或同目录名（core 内）。
5. **吸收**：
   ```bash
   python3 <skill>/engine/harness.py absorb --draft-dir <草稿目录> --pack <core|包名> --bump patch --scenario B-xxx --note "一句话说明"
   ```
   草稿必须有 `> 服务情境：…` 一行，且用 `--scenario`（可重复）附一个已在 `spec/agent-behavior.md` 里的 B- 行为场景：没有场景证明有用的规则不收。
   新规则用 `minor`，修订用 `patch`。lint 不过会撤回，改草稿再来。
5.5 **编号**：absorb 给新规则自动分配下一个编号并写进 `rule-ids.json`；替换已有规则时编号不变。要删一条规则，手工把它的编号移进 `retired`（值写去向，如「并入 C-11」），编号永不复用。
6. **补 must**：要列为该包必读的，手改对应 `pack.json` 的 `must`，再跑 `lint`。
7. **回项目**：项目里那条改成指向 harness 的指针（下次升级后生效），避免两处各写一份。
8. **过门**：吸收进 core 或改了红线，按 `iteration-standard.md` 复跑相关评测场景并对比基线；最后跑 `preflight`。
9. **汇报**：改了哪些文件、版本号、CHANGELOG 条目。skill 目录若在 git 里，不要擅自提交。

## 不要做

- 直接改目标仓的 `.harness/`（下次升级会被旁路或覆盖）。
- 把一次性的偏好写成全局规则。
- 为了吸收而放宽已有规则的判据。
- 把只对某种界面成立的经验写进不带平台标签的规则（加 `> 适用平台：…`）。

## 流程要点（命令）

项目复盘产出先落在项目 `repo-rules`、`traps`、`frictions` 里，换个项目也成立的标 `- 回流：候选`。同一条教训在**第二个项目**也出现，才考虑吸收。流程见 `references/absorb-guide.md`，要点：

0. **收集**：`python3 <skill>/engine/harness.py harvest --out <scratch>/harvest.md`。报告分三类：跨仓重复（够门槛）、项目自荐（等第二个项目）、单仓观察；每簇附相近的 harness 规则。相似按词面算，只是线索，**逐簇读原文**再定。看完跑 `harvest --mark-seen`，原文没变的下次不再出现。仓没装 harness 或没有复盘文件时，按 `references/absorb-guide.md` 的「没有复盘的仓怎么采」从 git 修复/回滚/紧急提交等原始信号补采，不直接跳过。
1. 去项目化（项目名、业务词、个人路径、工具名全去掉），按 `references/rule-authoring.md` 写成规则草稿，放在 scratch 目录。
2. 判断归属：任何项目都成立 → core；只对某类项目成立 → 对应包；都不是 → 留在项目。
3. `python3 <skill>/engine/harness.py absorb --draft-dir <草稿目录> --pack <包> --bump patch|minor --note "<一句话>"`。lint 不过会自动撤回。
4. 新规则由 absorb 自动分配编号（`--replace` 保留原编号）。给用户看改了哪些文件、新编号、版本号、CHANGELOG 条目。各仓升级时会拿到新规则。

**不许**直接改目标仓的 `.harness/` 当作吸收。
