# 旅程：卸载

> 本文回答：用户不要 harness 了，怎样干净撤掉又不丢项目内容

## 场景

| 编号 | 情境 | 操作 | 结果 | 状态 | 证据 |
|---|---|---|---|---|---|
| J-uninstall-01 | 装前已有 AGENTS.md | uninstall → apply | AGENTS.md 回到装前内容 | 现行 |  |
| J-uninstall-02 | 装前什么都没有 | 卸载 | 不留下 harness 的任何文件（规格目录除外，见 05） | 现行 |  |
| J-uninstall-03 | 装后项目往项目规则、坑记录里写了内容 | 卸载 | 这些项目内容保留 | 现行 |  |
| J-uninstall-04 | 卸载完成 | registry | 该仓从登记里移除 | 现行 |  |
| J-uninstall-05 | v2 新建过 specs 目录 | 卸载 | specs 归项目，保留不删 | 现行 |  |
| J-uninstall-06 | 个人规则目录里已有内容 | uninstall → apply | 保留个人规则目录及其内容，并警告「个人规则，卸载不删」；其余安装件照常删除，项目内容不动 | 现行 | `tests/test_stage2_features.py`（`personal` 卸载用例） |
