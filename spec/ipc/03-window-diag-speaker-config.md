# IPC 契约·窗口管理、诊断与隐私、说话人/纪要/导出、配置导入导出与预设

> 主题：窗口管理、诊断与隐私、说话人/纪要/导出、配置导入导出与预设｜条数：2｜最后整理：2026-10-30

## 窗口管理与最小子集（T-0007 增补）

- `open_window(kind)` / `close_window(kind)`：`kind ∈ main|overlay|confirm|wizard|panel`；仅 overlay 常驻，其余按需创建；除 `panel` 外关闭即销毁。`panel` 是菜单栏快捷面板（非激活 NSPanel），`close_window(panel)` 只 `hide` 不销毁（保留面板内状态，ADR 0019）。窗口管理在 Tauri 侧。
- 已实现的最小子集：`get_snapshot`（字段 `api_version`、`state{listen,speak}`、`seq`、`session_id`）、`state` 事件、`get_platform_caps`；其余命令返回 `E_INTERNAL`，`detail = "not_ready:<命令名>"`，前端据此给出“还没准备好”提示。骨架期 `not_ready` 宏统一返回 `Res<()>`，与规格中 `session_start` 返回 `SessionId` 的差异为临时，业务实现时改回规格签名；`get_snapshot.tier` 骨架期为 `null`（未检测）。
- `api_version` 唯一真源为 `ptt_core::API_VERSION`（`crates/core/src/version.rs`，`check_api_version` 做比对；app 的 `ipc.rs` 仅 re-export）；前端 `EXPECTED_API_VERSION`（`src/lib/ipc.ts`）须同步，`chains.svelte.ts` 启动校验不一致置 `versionMismatch`，主窗口提示“前后端版本不符，请重新安装”。core 测试 `api_version_*` 会读取本文“当前 N”与 `ipc.ts` 守护三处一致；契约有破坏性变更时三处一起 +1。
- `AppError` 的按钮字段在 bindings 中为 `buttons: string[]`（≤2）。
- 前端先订阅 `state` 再取快照；seq ≤ 快照基线的事件丢弃，按 chain 丢弃过期 gen。
- bindings 由 `scripts/gen-bindings.sh` 生成（tauri-specta =2.0.0-rc.26，bigint 转 number）。

## 诊断与隐私命令（T-0038 登记；app 层接线待办，接线前一律 `not_ready`）

- `get_data_flow() -> DataFlowReport`：由 `ptt_core::privacy::data_flow(&Config)` 生成（任务×目的地×内容类型 + `realtime` 实时同传方向）。**`audio_leaves_device` 不得是常量（VB-2，2026-11-11 裁定；双方案复盘 M1 补齐）**：除校验各外联 writer 外，必须按 `link.listen.scheme`、`link.speak.scheme`、`link.cloud.provider`、`link.cloud.consent.{gemini,doubao}` 推导 `realtime: RealtimeFlow { listen, speak, audio_leaves_device }`（`RealtimeLeg { scheme:"local"|"cloud", active:bool, provider?:string, host?:string, consent:bool }`）与顶层 `audio_leaves_device`（=`realtime.audio_leaves_device`，仅当任一方向 `scheme == "cloud"` 且对应供应商 `consent == true` 时为 `true`；`scheme == "cloud"` 且 `consent == false` 时 `active=false`、`audio_leaves_device=false`，界面提示「已选云端，首次确认后音频才会离开本机」；主机名：`gemini` 在 `location=="global"`/空时为 `aiplatform.googleapis.com`、否则 `{location}-aiplatform.googleapis.com`，`doubao` 为 `openspeech.bytedance.com`）。配置缺项/无 primary 的 LLM 任务带 `unresolved=true`，总览 `summary="unknown"`，一律按会发往云端保守处理，绝不报“没有内容离开电脑”；`summary` 在音频离开本机时为 `"audio_and_text_to_cloud"`（若任一 LLM 任务 `unresolved` 仍保留 `"unknown"`）。`cloud_hosts` 与表外域名比对（`privacy::unlisted_hosts`）均计入激活的云端实时主机（去重），避免正常连线被误报为表外域名。
- `run_erase{items[], confirm_text} -> EraseReport`：`items` 取 `audio_cache|usage_stats|history_and_minutes|voice_packs|settings`；含不可恢复项（历史与纪要/音色包/设置）须 `confirm_text == "清除"`，否则返回错误且不执行任何清除；选中 `history_and_minutes` 且有运行中会话时同样返回错误（`EraseError::SessionRunning`，由 app 层把运行状态传给 `run_erase(running)`，前端不传）且不执行任何清除；单项失败不阻断其余项，`failed[].residual` 列出残留。app 层实现 `privacy::Eraser` 端口。
- `run_self_check() -> [{id, ok, message}]` 与 `fix_check{id}`：`id ∈ virtual_mic|listen|mic|hotkeys|ai|models`；`message` 为一句白话（取自错误文案表，不含错误码）。
- `health_check() -> {overall, findings[{id,level,title,detail,next}], summary_md}`（2026-11-06 起；**一键体检**，设置·高级·诊断页）：实时采集并判定——权限/虚拟麦/默认设备/网络/快捷键 = 复用会前自检 `preflight::collect + evaluate`；虚拟麦写入通道 = 被动 `passive_health`（不出声）；语音模型 = `model_rows`（必需模型做 sha256 校验）；翻译配置 = `privacy_svc::ai_check`，最近一次翻译探测 = 日志 `translate_test` 事件；窗口创建/可见与悬浮球/字幕开关；自测五阶段 = `selftest_explain`；磁盘剩余/机器档位；日志里的延迟分位、错误、崩溃。`level ∈ ok|warn|bad|unknown`（探测不到 = `unknown`，不冒充通过），`overall ∈ ok|warn|bad`（unknown 并入 warn）。只读、不弹授权框、不写盘；`summary_md` = `诊断摘要.md` 全文（界面“复制摘要”）。
- `diag_metrics() -> {scheme, direction, first_text, first_translated, first_audio, reconnects, degrades, session_lines}`（v2 卡 16；设备状态页「本场延迟」）：读活动日志，只取最后一次 `app started` 之后的样本；三个延迟各给 `{p50_ms, p95_ms, n, last_ms}`（少于 3 个样本时 p50/p95/last 为 `null`，**不补 0**）；`ms` 原样取真实链路写下的值，不按时间戳另算。首译口径 = 第一段译文**草稿**上屏（`latency_speak_translated_draft_first`），不是定稿。只读、不出声、不联网、不读文本；定义见 `spec/testing.md` §三方方案评测与实时延迟指标。
- `export_diagnostics() -> {path, location, overall, revealed, summary_md}`（改：原只返回 JSON 路径）：打 **zip** `同传箱诊断包-v<版本>-<时间>.zip`，优先写用户“下载”文件夹，不可写时回落数据目录 `diagnostics/`（只有回落目录会清理旧包，保留 5 个；绝不删用户“下载”里的文件）；写完自动在访达/资源管理器中选中（`revealed`）。包内 4 个文件：`诊断摘要.md`（顶部“结论/疑似问题”，其后环境/运行状态/窗口开关/设备类型/模型/翻译/自测五阶段/错误码计数/各阶段延迟 p50·p95/错误与告警时间线/崩溃记录/最近 60 条管线事件时序（仅事件名·耗时·错误码）/被省略内容条数）、`bundle.json`（既有白名单 `DiagnosticBundle`：版本、`PROMPT_VERSION`、设备/档位摘要、错误码计数、剥除密钥/热词/会议背景的配置、日志计数）、`日志.txt`（最近 ≤1500 行，本就只含字段白名单，再经 `redact_line` 脱敏并抹掉 `/Users/<名>` 路径）、`体检结论.json`。**隐私红线**：不含识别/译文文本、音频、密钥、设备名、热词/常用语/会议背景原文（只给条数）、用户名路径；自动化断言见 `composition::diag_svc::tests::zip_never_contains_*` 与 `apps/desktop/src-tauri/tests/e2e_wiring_diag.rs`。
- `diagnostics_reveal{path} -> bool`：再次在访达中显示已导出的包；只接受“下载”夹或数据目录 `diagnostics/` 下、名字以 `同传箱诊断包-` 开头的 `.zip`（`ipc_diag::is_own_export`），其余一律 `false`。
- 导出前界面说明包内容（4 个文件 + “绝不包含”清单），导出后显示完整路径、保存位置白话、文件名，并给 [在访达中显示]/[复制路径]/[复制摘要]（`lib/privacy/DiagExportBox.svelte`，设置诊断页与会前准备页自测卡共用）。`diagnostics_preview` 保持纯静态清单。
- 前端暂在 `apps/desktop/src/lib/privacy/types.ts` 手写镜像类型；接线并生成 bindings 后改为引用 bindings（不手改 `bindings.ts`）。

