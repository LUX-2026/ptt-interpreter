# 状态机转移表 v1

两条链路各一个实例，共用同一状态集，行为由配置参数化。代际号 `gen` 在 取消/结束 时加 1。


> **本文已切成小文件**：正文（一字未改）见下方分册一览；节标题不变。分册原文拼接与切分前逐字节相同。

<!-- SM-INDEX:BEGIN -->
**11 个分册，共 36 条（分册索引；增删分册时同步本表）**

| 分册 | 主题 | 条数 | 体积 |
|---|---|---|---|
| [01-states-chains.md](state-machine/01-states-chains.md) | 状态与运行总闸（前段；speak/listen/互斥/附录见本目录 01a…01e-*.md） | 4 | 6.3K |
| [01a-speak-table-confirm.md](state-machine/01a-speak-table-confirm.md) | speak 链路转移表与确认队列 | 1 | 14.7K |
| [01b-speak-notes.md](state-machine/01b-speak-notes.md) | speak 失败态、门禁与 mic-echo | 0 | 14.1K |
| [01c-listen-fallback.md](state-machine/01c-listen-fallback.md) | listen 链路、听源与双侧降级 | 3 | 8.7K |
| [01d-output-locks.md](state-machine/01d-output-locks.md) | 播报让路、锁屏休眠、互斥与设备 | 7 | 9.1K |
| [01e-appendices.md](state-machine/01e-appendices.md) | 附：准同传、长会话与发言提速增补 | 7 | 7.0K |
| [02-matrix-events.md](state-machine/02-matrix-events.md) | 事件×状态矩阵、并发与模型共享、核心事件与动作 | 3 | 11.7K |
| [03-backlog-ux.md](state-machine/03-backlog-ux.md) | 积压阶梯与新增状态事件 | 2 | 9.2K |
| [04-phrases-mute.md](state-machine/04-phrases-mute.md) | 常用语、快捷短语与发言静音 | 2 | 6.4K |
| [05-link-phases.md](state-machine/05-link-phases.md) | 双同传方案（ADR-0020）：云端方案相位、与本地链路的关系、句边界切换、在听原因 | 6 | 14.8K |
| [06-history-edit.md](state-machine/06-history-edit.md) | 历史译文编辑与同源（ADR-0021） | 1 | 2.1K |

**节标题 → 分册**（原各节标题，代码注释与文档按标题引用）：

## 状态 → [01-states-chains.md](state-machine/01-states-chains.md)
## 运行总闸（`run.enabled`，2026-11-11 用户裁定 R5；口径见斟酌记录 U-12~U-14/U-18/U-36） → [01-states-chains.md](state-machine/01-states-chains.md)
### 一句话 → [01-states-chains.md](state-machine/01-states-chains.md)
### 状态语义（原文表，三行即全部） → [01-states-chains.md](state-machine/01-states-chains.md)
## speak 链路（hold/toggle/live） → [01a-speak-table-confirm.md](state-machine/01a-speak-table-confirm.md)
## listen 链路 → [01c-listen-fallback.md](state-machine/01c-listen-fallback.md)
## 听源与同室收音（ADR-0023，2026-11-27；票 A1） → [01c-listen-fallback.md](state-machine/01c-listen-fallback.md)
## 双侧降级相位（R10，2026-11-11；阈值统一为连续 2 句） → [01c-listen-fallback.md](state-machine/01c-listen-fallback.md)
## 播报让路（GA-1，2026-11-11 裁定） → [01d-output-locks.md](state-machine/01d-output-locks.md)
## 人不在场与锁屏（GE-2，2026-11-11 裁定，必须修） → [01d-output-locks.md](state-machine/01d-output-locks.md)
## 休眠唤醒与设备中断（GA-5，2026-11-11 裁定） → [01d-output-locks.md](state-machine/01d-output-locks.md)
## 链路间互斥与抑制 → [01d-output-locks.md](state-machine/01d-output-locks.md)
## 自听监听 → [01d-output-locks.md](state-machine/01d-output-locks.md)
## 设备热插拔 → [01d-output-locks.md](state-machine/01d-output-locks.md)
## 系统默认输入跟随（`devices.auto_default_input`，票 16，2026-11-28；默认关） → [01d-output-locks.md](state-machine/01d-output-locks.md)
## 附：准同传增补（产品定位=句级延迟的准同传） → [01e-appendices.md](state-machine/01e-appendices.md)
### 草稿态（听链路，仅当 listen.draft_asr 生效） → [01e-appendices.md](state-machine/01e-appendices.md)
### 稳定前缀与只追加（listen.stable_prefix） → [01e-appendices.md](state-machine/01e-appendices.md)
### 朗读堆积与追赶（voice.catchup） → [01e-appendices.md](state-machine/01e-appendices.md)
### TTS 分块 → [01e-appendices.md](state-machine/01e-appendices.md)
## 附：长会话资源管理 → [01e-appendices.md](state-machine/01e-appendices.md)
## 附：发言链路提速增补（性能审计包 A/C/E，2026-11-06；代码 `speak/mod.rs`、`ptt_translate::stream`） → [01e-appendices.md](state-machine/01e-appendices.md)
## 事件×状态矩阵（异常与外部事件；开发与测试逐行实现） → [02-matrix-events.md](state-machine/02-matrix-events.md)
## 并发与模型共享规则 → [02-matrix-events.md](state-machine/02-matrix-events.md)
## 核心事件与动作（Rust 草案；`core` crate，纯函数式状态迁移，便于单测） → [02-matrix-events.md](state-machine/02-matrix-events.md)
## 附：积压阶梯 BacklogLevel（ADR-0008；数值为初值，D18/D31 校准） → [03-backlog-ux.md](state-machine/03-backlog-ux.md)
## 附：新增状态与事件（ux-meeting / ux-reliability，ADR-0008） → [03-backlog-ux.md](state-machine/03-backlog-ux.md)
## 附：常用语与快捷短语（T-0043；实现 `core::state::phrase`、`core::quick_phrase`） → [04-phrases-mute.md](state-machine/04-phrases-mute.md)
## 附：发言静音（快捷操作体系，T-0048 登记；实现在发言 actor，AppState 只持镜像） → [04-phrases-mute.md](state-machine/04-phrases-mute.md)
## 云端方案相位 → [05-link-phases.md](state-machine/05-link-phases.md)
## 与本地链路的关系 → [05-link-phases.md](state-machine/05-link-phases.md)
## 句边界切换 → [05-link-phases.md](state-machine/05-link-phases.md)
### 句边界切换·端点裁决与打断（卡 20） → [05-link-phases.md](state-machine/05-link-phases.md)
## 云端发言与本地用户闸门（票 79，15b 修复） → [05-link-phases.md](state-machine/05-link-phases.md)
## 在听原因（展示层） → [05-link-phases.md](state-machine/05-link-phases.md)
## 附：历史译文编辑与纪要/导出同源（ADR-0021，票 11） → [06-history-edit.md](state-machine/06-history-edit.md)
<!-- SM-INDEX:END -->
