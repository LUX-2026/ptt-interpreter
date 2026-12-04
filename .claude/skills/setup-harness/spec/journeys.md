# 人物与旅程

> 本文回答：谁会用这个 skill 或装好的 harness、各自要走哪几条路，每条路的场景在哪份文件

## 人物

| 人物 | 是谁 | 关心什么 |
|---|---|---|
| 作者 | 懂 harness、给自己的仓装 | 选包、角色映射可控；不覆盖已有内容 |
| 小白 | 只说「帮我装一下」 | 不被问术语；知道装了什么、怎么撤 |
| 接管者 | 仓里已有 AGENTS.md / Cursor 规则 / spec-kit | 已有做法不被冲掉；冲突由人裁定 |
| 队友 | clone 了别人装好的仓 | 不装插件也能用；不被别人的配置坑 |
| 多工具用户 | 团队混用 Claude Code、Cursor、Copilot 等 | 各工具读到同一套规则 |
| 维护者 | 管多个仓、负责升级与经验回流 | 批量升级、不丢项目内容、经验能吸收 |
| 无人值守 | CI、定时任务、后台 agent | 不卡在交互上；该人拍板的不代拍 |
| skill 开发者 | 改 setup-harness 本身 | 改了能证明没改坏 |
| 日常 agent | 在装好的仓里干活的 agent | 知道当前情境走哪条路、做到什么程度 |

## 旅程

| 旅程 | 主要人物 | 场景文件 |
|---|---|---|
| 首次安装 | 作者 | [J-install.md](J-install.md) |
| 安装时确定文档落点 | 作者、接管者 | [J-paths.md](J-paths.md) |
| 小白一条龙 | 小白 | [J-novice.md](J-novice.md) |
| 接管已有规则 | 接管者 | [J-adopt.md](J-adopt.md) |
| 进入别人装好的仓 | 队友 | [J-teammate.md](J-teammate.md) |
| 多工具混用 | 多工具用户 | [J-multitool.md](J-multitool.md) |
| 升级 | 维护者 | [J-upgrade.md](J-upgrade.md) |
| 局部调整与关停 | 作者、队友 | [J-tune.md](J-tune.md) |
| 卸载 | 作者 | [J-uninstall.md](J-uninstall.md) |
| 经验吸收 | 维护者 | [J-absorb.md](J-absorb.md) |
| 无人值守 | 无人值守 | [J-ci.md](J-ci.md) |
| 适配任意仓、和已有体系与 skill 共处 | 接管者、作者 | [J-adapt.md](J-adapt.md) |
| 门禁与防腐检查 | 作者、队友、无人值守 | [J-gate.md](J-gate.md) |
| 日常使用 | 日常 agent | [J-daily.md](J-daily.md)（引擎侧）、[agent-behavior.md](agent-behavior.md)（行为侧） |
| skill 自身迭代 | skill 开发者 | [J-iterate.md](J-iterate.md) |
