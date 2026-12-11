# tests/fixtures

测试语料目录。音频文件不入库（见 .gitignore），由 `scripts/gen-fixtures.sh`（任务卡 T-0018）生成或下载；约定与 `spec/testing.md` 一致。

| 子目录 | 内容 | 来源 / 许可 |
|---|---|---|
| `listen/` | 英文会议单人/双人/三人各 3–5 分钟 | 公开许可音频（记录 URL 与许可）或本地 TTS 合成；不使用含真实客户信息的录音 |
| `speak/` | 中文短句 20 条（15–30 字）+ 参考文本 | 自写文本 + TTS 合成或自录 |
| `noise/` | 键盘、空调、外放回声样本 | 合成或 CC0 素材 |
| `quality/` | 翻译评测 50 句 + 30 句含 ASR 错误样本及评分 prompt | 合成，不含真实信息 |

## `*.expected.json` schema（占位，T-0018 定稿）
```json
{
  "audio": "listen/two-speakers-01.wav",
  "sample_rate": 16000,
  "language": "en",
  "segments": [
    { "start_ms": 0, "end_ms": 4200, "speaker": "S1", "text": "..." }
  ]
}
```
所有音频统一为 16 kHz 单声道 PCM wav。每个文件需在 `MANIFEST.json` 登记来源 URL、许可、sha256。

## `quick/`（T-0048c，快捷操作体系的共享契约样例）
`TrayState`、`SceneApplied`、`SceneList`、`QuickResult`、`QuickUndoResult`、`scene_changed` 事件数据与 `MenuModel` 的典型/边界 JSON 样例。前端字幕内联（T-0050B）、原生菜单构建（T-0049）与后端（T-0048b）据此**并行开发**，它们是三方之间唯一共享物（契约在 `spec/ipc.md`「快捷操作体系」）。后端测试 `apps/desktop/src-tauri/src/quick/tests.rs` 对每个样例做“解析 → 再序列化”往返比对（多一个/少一个字段都会失败），并校验 `MenuModel` 的 JSON 形状（`kind` 内联标签：`item|check{checked}|submenu{children}|separator`）。改类型 = 先改 spec 与样例，再改代码。样例是合成数据，不含任何真实文本/密钥。

| 文件 | 内容 |
|---|---|
| `tray_state.idle.json` / `.meeting.json` / `.edge.json` | 空闲且未配 AI（可选字段全缺省）/ 会议中（场景已改动、撤销一行、常用语四种缓存状态、健康提示）/ 极端（全停+静音+离线+降级+权限横幅+所有可选字段） |
| `scene_applied.full.json` / `.dry_run.json` | 套用结果（改动、五种跳过原因、回执）/ 预览无改动（无 `receipt`） |
| `scene_list.json` | 内置 + 用户场景（置顶、热键、`null` 叶子）与场景状态 |
| `quick_result.*.json` | 成功+撤销 / 需二次确认 / 不可用+出路 / 最小 `{ok:true}` / 失败但无出路（`blocked_no_open`） |
| `tray_state.perf_vmic.json` / `.model_asr_down.json` | 降级原因 `perf` + 横幅 `vmic` + 健康 `idle`（2026-11-07：`no_stream` 更名/拆分为 `idle`/`perm_lost`/`silent_frames`/`capture_failed`）/ 横幅 `model` + 健康 `asr_down` |
| `quick_receipt.kinds.json` | 回执种类 `scene_save`/`scene_delete`/`toggle` |
| `scene_changed.no_receipt.json` | `scene_changed` 无回执（只是状态变了） |
| `hotkey_busy.muted.json` | `hotkey_busy{reason:"muted"}` 事件载荷 |
| `quick_undo.conflict.json` | 部分恢复、被后改的键列入 `conflicts` |
| `scene_changed.json` | `scene_changed` 事件数据（含回执） |
| `menu_model.full.json` / `.minimal.json` | 增强原生菜单的完整结构（状态行、撤销项、子菜单、勾选）/ 读不到 `tray_state` 时的最小回落菜单 |
