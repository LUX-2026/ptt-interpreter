# 旅程：skill 自身迭代

> 本文回答：改 setup-harness 本身时，怎样证明没改坏。细则见 references/iteration-standard.md

## 场景

| 编号 | 情境 | 操作 | 结果 | 状态 | 证据 |
|---|---|---|---|---|---|
| J-iterate-01 | 改了规则源码 | lint | 格式、编号、断链、平台标签、入口预算全过 | 现行 |  |
| J-iterate-02 | 平台标签写错，或入口块超预算 | lint | 报错 | 现行 |  |
| J-iterate-03 | 准备发版 | preflight | lint、测试、CHANGELOG 与 VERSION、评测指纹四项不过就退出码 1 | 现行 |  |
| J-iterate-04 | 要打插件 | pack-plugin | 产出含命令、钩子和 skill 的插件目录 | 现行 |  |
| J-iterate-05 | 改了红线或 core 规则 | run.py --compare | 跟基线比，退步非零退出 | 现行 | 手工：真调 claude -p，有费用 |
| J-iterate-06 | 改了引擎或规则行为 | preflight（trace --self） | spec/ 和测试都没动时不过；有场景没测试、有孤儿测试时不过 | 现行 |  |
| J-iterate-07 | SKILL.md 越写越长 | preflight | SKILL.md 超过 8000 字节不过：它每次触发都整份读，细节要移进 references/；加规则先找一条能删或合并的 | 现行 |  |
| J-iterate-08 | 维护文档越拆越散 | preflight | `references/` 超过 12 个文件、有文件没被 SKILL.md 点名、`iteration-standard.md` 超过 9000 字节都不过；维护规则只写进 `iteration-standard.md`，不新建维护文档 | 现行 |  |
| J-iterate-09 | 来源包注册表久未核对 | preflight | `sources.*` 缺 `verified_at` 不过，超过 90 天警告；评测基线里样本不足 3 次的格给警告 | 现行 |  |
