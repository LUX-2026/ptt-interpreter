# 按画像选包

> 本文回答：一个仓库该装哪些场景包，怎么从 detect 输出和读仓结果判断

`detect` 给出 `suggested_packs`，那是按启发式算的起点，不是结论。最终按下表判断，拿不准的问用户。

| 包 | 装的条件（满足即装） | 不装的典型情形 | detect 线索 |
|---|---|---|---|
| coding | 仓里有要写或改的代码，含脚本 | 纯文档仓、纯配置仓 | `has_code` |
| testing | 有自动化测试，或打算加 | 只有文档 | `has_tests`（coding 依赖它，装 coding 会连带装上） |
| planning | 需求要拆成多张票，或要交接给别人或别的 agent | 一次性小脚本 | 默认装 |
| research | 做决定要依赖外部资料、未验证的可行性，或要采信子 agent 报来的结论 | 几乎都装 | 默认装 |
| docs | 要长期维护需求、决定、现状文档 | 临时仓 | 默认装 |
| dispatch | 会把活派给子 agent，或同时跑多个 agent | 只有一个人手工改 | 默认装 |
| release | 会对外发版或部署 | 内部工具、学习仓 | `has_release`（有 CHANGELOG、发布工作流、打包配置） |
| ui-design | 有用户界面（网页、桌面、移动端、可交互终端界面） | 后端服务、库、CLI 只打印 | `has_ui` |
| multi-repo | 一个工作区里有多个独立 git 仓，需要跨仓协调 | 单仓、monorepo | 拓扑 `multi-repo` |

## 常见画像

| 画像 | 建议 |
|---|---|
| 后端服务（有测试、走发版） | coding、testing、planning、research、docs、dispatch、release |
| 前端应用 | 上面一组 + ui-design |
| 库 / SDK | coding、testing、planning、research、docs、release |
| 文档或知识库仓 | planning、research、docs |
| 个人脚本仓 | coding、testing（其余看用户） |
| 多仓工作区根目录 | multi-repo、planning、research、docs、dispatch；各子仓再单独装 |

## 原则

- 宁少勿多：装了不用的包会稀释注意力。默认包在明显用不上时也可以去掉。
- 用户说了算：用户明确不要的包不装，汇报里写明。
- 包可以以后再加：`plan --packs +<包>`。

## 界面平台（规则级按需）

包是粗粒度的；包里只对某种界面成立的规则带 `> 适用平台：web|desktop|mobile` 标签，按仓库平台过滤，不对的不装、不进 README 清单。

| 平台 | detect 依据（任一） |
|---|---|
| desktop | electron、tauri 依赖；`src-tauri/`、`*.xaml`、Qt `*.ui` |
| mobile | react-native、expo、capacitor 依赖；`pubspec.yaml`、`*.storyboard`、`*.xib`、`res/layout`、`AndroidManifest.xml` |
| web | 网页框架依赖或 html 入口；已判为套壳桌面 / 移动应用时，除非有 next、nuxt、astro，不另算 web |

判断写进 `config.json` 的 `platforms`，`detect` 输出 `platform_evidence`。判错了：`plan --platforms auto|none|web,desktop|+mobile|-web`。写带标签的规则：不带标签的规则不许链到它，也不能列进 `must`（lint 会拦）。
