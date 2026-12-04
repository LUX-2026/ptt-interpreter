# IPC 契约·窗口管理、诊断与隐私、说话人/纪要/导出、配置导入导出与预设·说话人、纪要、导出与配置导入导出

> 主题：说话人、纪要、导出与配置导入导出｜条数：2｜最后整理：2026-11-28

## 说话人、纪要面板、导出与历史搜索（T-0042 登记；app 层接线待办，接线前一律 `not_ready`）

- 说话人命令沿用上表 `speakers_rename{id, name|null}` / `speakers_merge{from, into}` / 改归属 `speakers_reassign{utt_ids[], to, scope:"one"|"all_same"}`（新增，对应界面“仅这句 / 同类全部”）；返回 `BackfillReceipt`；撤销走 `backfill_undo{op_id}`（界面撤销提示 10 秒内有效，日志可连续撤销/恢复多步，操作栈在前端 `lib/speakers/reducer.ts`，后端只需按回执逐条回退）。`speakers_rename` 的 `name=null` 表示恢复默认称呼；`me` 与 `unknown` 不可合并，`unknown` 不可改名。
- `export_session{session_id, format:"md"|"txt"|"srt", include_raw, include_summary?:bool, scope:"all"|"filtered", filter?}`：在原表“格式(txt,md)”基础上增加 `srt`；**D1（2026-11-11 裁定）增 `include_summary`（默认 `false`，界面「含总结」开关）**——为 `true` 时，md/txt 导出在开头附 `session_summaries.text`（Srt 不附），来源是该表而非及时总结 `minutes_items`；没有总结则不加段落、不报错。**前端已自带纯函数导出**（`apps/desktop/src/lib/export/`：Markdown / 纯文本 / SRT，SRT 时间轴 `HH:MM:SS,mmm`，每句 cue 起点=定稿 `ts` 相对会话开始，终点=下一句起点或按字数估算，取消的发言不进 SRT），后端命令接线后可改由后端写文件；两边的纪要导出须与 `ptt_minutes::export::{to_markdown, to_plain_text}` 逐字一致（前端 `export.test.ts` 用同一组样例守护）。
- `minutes_export{format:"md"|"txt"}`：沿用，`txt` 对应 `to_plain_text`；`minutes_get` 返回条目含 `id,kind,text,state,src_seg_ids[]`，`minutes_updated`（**未实现，当前每 5 秒轮询 `minutes_get`，见 FT-111**）带 `round`（单调）供前端丢弃过期快照并计算“新增/更新/完成”标记（标记由前端对相邻两轮快照做差得到，后端不发标记）。
- `utterances_search{query?, speaker_ids?, from?, to?, include_raw?, limit?}`（新增）：跨会话历史搜索；当前前端只对已载入的一场会话本地过滤（`lib/export/search.ts`），跨会话搜索接线后改走此命令。
- 读屏播报开关为配置键 `ui.announce_subtitles`（默认开），经 `set_config` 写入；字幕区播报策略以实现所在界面行为为准（该开关只控制是否朗读，不改变字幕显示）。
- 前端手写镜像类型：`lib/speakers/reducer.ts`、`lib/minutes-panel/types.ts`、`lib/export/transcript.ts`；生成 bindings 后改为引用（不手改 `bindings.ts`）。

## 配置导入导出与预设（T-0046 登记；app 层接线待办，接线前一律 `not_ready`）

纯逻辑在 `ptt_core::{config_io, preset, llm_compare}`，**不新增配置键**（预设表是 core 常量，随 `preset` 键取值使用）。

- `config_export() -> {text}`：`config_io::config_export(&Config)`，导出为与 `config.json` 同结构的 JSON 文本，**剥除所有密钥类键**（`api_key` 等，口径同诊断包 `diagnostics::redact_config` 的路径脱敏判定；`link.cloud.gemini.auth` 为认证方式枚举 `"adc"|"api_key"`，非密钥，予以保留）并去掉 URL 中的 userinfo 与 `?query`；热词、快捷短语、会议背景属于用户自己的设置，**保留**（与诊断包不同）。前端用 Blob 下载，或由 app 层写文件。
- `config_import{text} | {path}`（二选一，前端文件选择器读出文本时用 `text`）`-> ImportOutcome`：`applied{config, migrated_from?, secrets_ignored, needs_key[]}` 或 `rejected{issues[{path, message}]}`。流程：≤1 MiB → 解析 JSON → 必须是对象 → 丢弃文件里的任何密钥并**沿用当前配置里同名后端及云端同传供应商（`link.cloud.gemini.api_key`、`link.cloud.doubao.{api_key,app_key,access_key}`）的 Key**（导入既不带入也不清除密钥）→ 版本判断（缺失/高于当前版本=拒绝，低于=迁移）→ schema 校验。**任何一步失败：不写盘、当前配置原样保留**，`issues` 逐条给白话原因（未知设置项 / 数值越界 / 取值不在可选范围 / 类型不对 / 格式不对）；`message` 不含错误码，不含用户填写的取值。成功时 app 层先备份旧配置再写入（写入与迁移备份规则同 migrations.md），前端随后重新 `get_config`。`needs_key` 列出导入后需用户重新填写 Key 的云后端名及云端同传供应商（`cloud.gemini`：仅当启用云端且选 `gemini` 且 `auth == "api_key"` 缺 `api_key` 时；`cloud.doubao`：仅当启用云端且选 `doubao` 且 `api_key` 与 `app_key+access_key` 皆缺时）。
- `apply_preset{id: "subtitle_only"|"listen_voice"|"careful"|"fast"} -> PresetApplied{config, changes[{key, before, after}]}`：一键覆盖下表开关并写 `preset=id`；`changes` 只含实际变化项（界面取前 3 项提示“已切换到 X · 下一句生效”）；**不改 `llm.*`（路由）与 `hotkeys.*`**。`custom` 不可选，是状态：`set_config` 改动预设涉及的键后由 `preset::with_detected_preset` 重新判定（不再匹配任何预设=`custom`）。
  | 预设 | `listen.enabled`（翻译字幕） | `listen.voice`（听译文） | `speak.trigger` | `speak.confirm` | `speak.output` |
  |---|---|---|---|---|---|
  | `subtitle_only` | true | false | off | 不改 | 不改 |
  | `listen_voice` | true | true | off | 不改 | 不改 |
  | `careful` | true | false | hold | true | voice |
  | `fast` | true | false | hold | false | voice |
  预设**判定**只看区分四个预设的开关（`listen.voice`、`speak.trigger`、`speak.confirm`、`speak.output`），`listen.enabled` 是翻译字幕的手动意愿（用户随时可开关），四个预设本来就都置 true，不参与判定；因此全新默认配置（`listen.enabled=false`）判为 `careful`。`apply_preset` 仍按下表把 `listen.enabled` 置 true。
- `restore_recommended() -> Config`：以 schema 默认值为底，`perf` 取当前档位（`get_snapshot.tier`；未检测=schema 默认）的 `tier_defaults`，预设取该档推荐（A/B=`careful`，C=`listen_voice`，未检测=`careful`）。**保留不动**：`llm`（后端、Key、路由、预算）、`hotwords`、`speak.phrases`、`voice`（音色包选择）、`lang`（语言与翻译方向）、`subtitle`（字幕显示与窗口偏好）、`ui`（界面与窗口记忆）、`link`（云端同传方案、Provider 凭据、首次告知与听源）、`privacy`（历史保存与保留期）、`hotkeys`、`devices`、`device`、`tier_defaults`、`downloads`、`background`、`onboarding`。不触碰历史库（历史不在配置里）。
- `llm_compare{texts?: string[], backends: [name, name]} -> CompareReport`：对两个后端各翻同一批句子并做差异；`texts` 省略=内置回归样例句（≤20 句，**不发送会议内容**，只在用户手动触发时调用，写 `usage`）。`CompareReport{rows[{index, source, a, b, verdict, numbers_differ}], summary{same, different, a_failed, b_failed, a_avg_ms, b_avg_ms}}`；`verdict ∈ same|different|a_failed|b_failed|both_failed`，`numbers_differ` = 两个译文里的数字序列不一致（提示人工核对）。真实调用由 app 层实现 `CompareBackend` trait 的适配（core 不依赖 translate）。
- 前端手写镜像类型：`apps/desktop/src/lib/settings/types.ts`；生成 bindings 后改为引用（不手改 `bindings.ts`）。

