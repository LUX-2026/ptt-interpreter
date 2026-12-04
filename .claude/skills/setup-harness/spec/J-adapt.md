# 旅程：适配任意仓、和已有 harness 与 skill 共处

> 本文回答：面对引擎不认识的仓库类型、已有流程体系、用户自己的 skill，skill 怎样借 agent 的判断适配，而不是硬套或冲掉

## 场景

| 编号 | 情境 | 操作 | 结果 | 状态 | 证据 |
|---|---|---|---|---|---|
| J-adapt-01 | 任意仓 | detect | 给出多标签 `kinds`，每个标签附识别依据 | 现行 |  |
| J-adapt-02 | 引擎认不出类型 | survey | `kinds` 为 unknown，survey 里留 TODO 要 agent 描述并选最接近的类型；没填不许 plan | 现行 |  |
| J-adapt-03 | Terraform / Helm 仓 | plan | 分流表与门禁按 iac 取值：证据是 validate / plan / 策略检查，不要求单元测试 | 现行 |  |
| J-adapt-04 | monorepo，子工程类型不同 | detect / plan | 每个子工程各自有 kind 和门禁，不用一个类型套全仓 | 现行 |  |
| J-adapt-05 | 仓里有 OpenSpec（已知体系） | plan | specs 角色映射到 `openspec/specs/`；规格变更规则让位给它的 change 流程；不建 `docs/specs/` | 现行 |  |
| J-adapt-06 | 仓里有引擎不认识的流程体系 | survey | `adapt` 段为它留 TODO：承接哪些角色、哪几段主链、场景怎么认；没填不许 plan | 现行 |  |
| J-adapt-07 | 已有体系的场景没有编号（按标题） | trace | 列为警告并举例原标题，建议把编号写进标题（如 `Scenario: J-xxx-01 …`）；不自造编号 | 现行 |  |
| J-adapt-08 | 本机或仓内有 skill 描述命中 tdd、review、commit 等情境 | survey | `skills` 段列出它们和出处路径，裁定留 TODO | 现行 |  |
| J-adapt-09 | agent 读完对方 skill，裁定 use | plan → apply | 能力映射和分流表对应格写「用 <skill>」，我们的规则不再要求另走一遍 | 现行 |  |
| J-adapt-10 | 对方 skill 的做法违背红线（例：自动提交） | survey 裁定 conflict | 进冲突裁定：项目优先则登记覆盖；否则项目规则写明用它时哪一步改为什么 | 现行 |  |
| J-adapt-11 | 已有流程体系在场 | survey | 建议不再一律是 lite；有 adapter 时建议 full，并说明哪些段由对方承接 | 现行 |  |
| J-adapt-12 | caps 报出某阶段能力缺 skill | plan 后 agent 只读查找 | 候选写进 `caps.suggestions`（名称、出处、可信度、适配理由），不自动安装；用户拒绝记 `declined`；无候选走兜底规则，阶段与门不降级 | 现行 |  |
| J-adapt-13 | 某能力本机没有任何候选 skill，注册表给了来源包 | caps | 列出推荐来源包（仓库、许可、风险）；只打印安装命令，不执行；本机已装的候选永远先用，不再提示来源包 | 现行 |  |
| J-adapt-14 | 同名 skill 同时装在当前项目和全局 | caps | 项目和全局两处都检测；同名时项目优先；输出标明来自项目还是全局；安装范围由用户选，打印的命令把「当前项目」列为推荐 | 现行 |  |
