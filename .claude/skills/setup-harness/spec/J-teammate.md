# 旅程：进入别人装好的仓

> 本文回答：队友 clone 了已装 harness 的仓，没有装插件、也没跑过 skill 时，必须做到什么

## 场景

| 编号 | 情境 | 操作 | 结果 | 状态 | 证据 |
|---|---|---|---|---|---|
| J-teammate-01 | `.harness/` 已提交，队友没装插件 | 开会话 | 只靠 AGENTS.md 入口就能读到红线、主链和项目规则位置 | 现行 | 手工：clone 后用无插件会话做盲测题 1–6 |
| J-teammate-02 | 同上 | 在仓里跑 `.harness/harness.py doctor` | 报告「钩子未启用」及启用方法；不当作错误 | 现行 |  |
| J-teammate-03 | 队友第一次在这个 clone 开会话（装了插件） | SessionStart | 出现一次首次引导，说明装了什么；之后不再重复 | 现行 |  |
| J-teammate-04 | 队友手改了 `.harness/` 里的规则 | validate / 下次升级 | validate 警告；升级时生成旁路文件，不覆盖也不丢 | 现行 |  |
| J-teammate-05 | 队友想偏离一条规则 | 读入口 | 能找到「写进项目规则并登记覆盖」这条路 | 现行 | 手工：盲测题 5、11 |
| J-teammate-06 | 公共仓用本地模式安装（`.harness/` 不入库） | 队友 clone 后开会话 | 没有入口、没有 `.harness/`，照常工作不受影响；要规则就自己本地装（默认 local），不往仓库提交任何安装件 | 现行 |  |

## 未决

1. `.harness/` 是否必须提交：没有定论，安装方式给了两个答案。仓库模式（`--entry repo`，默认）提交 `.harness/` 与 AGENTS.md 标记块，队友 clone 即得，代价是升级产生 diff；本地模式（`--entry local`）只写 `.harness/ENTRY.md`，不改任何跟踪文件，代价是队友各自安装。公共/开源仓、非 owner 的共享者倾向本地模式；`.harness/` 已被 gitignore 时新装默认 local。
