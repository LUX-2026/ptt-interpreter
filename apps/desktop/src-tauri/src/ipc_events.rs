//! 事件 DTO 与 `UiEvent` → IPC 事件的映射（映射表见 spec/ipc.md「UiEvent 事件名映射」）。
//!
//! 信封同 `state`：`{seq, chain, gen, ts, type, data}`，seq/gen 在 `AppState` 锁内分配（`AppState::env`）。
//! 带识别/翻译文本的事件 `Debug` 会输出文本（DTO 需要序列化到前端），所以**不得把这些结构写进日志**。

use ptt_core::{Chain, UiEvent};
use serde::{Deserialize, Serialize};
use specta::Type;
use tauri::AppHandle;
use tauri_specta::Event;

use crate::ipc::ChainTag;
use crate::listen::ports::{
    BacklogEvent, DraftStage, LangHintEvent, PatchField, SubtitleDraft, SubtitleFinal,
    SubtitlePatch,
};

/// 信封元数据（由 `AppState::env` 分配）。
#[derive(Debug, Clone, Copy)]
pub struct Env {
    pub seq: u64,
    pub chain: ChainTag,
    pub gen: u32,
    pub ts: i64,
}

// ───────────── 字幕 ─────────────

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct HeardWordData {
    pub text: String,
    pub start_ms: u32,
    pub end_ms: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct SubtitleDraftData {
    pub utt_id: u64,
    pub chain: ChainTag,
    pub speaker: String,
    /// 说话人归属不确定（灰区等）：界面在称呼后标 `?`（V2-04）。
    pub speaker_uncertain: bool,
    pub raw: Option<String>,
    pub translated: Option<String>,
    /// `draft` | `stable`
    pub stage: String,
    /// `stable` 阶段 `translated` 为追加块。
    pub append: bool,
    /// 双同传方案字段（ADR-0020；缺省 = 本地腿旧行为，不序列化）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheme: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stable_len: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heard: Option<Vec<HeardWordData>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub person: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct SubtitleFinalData {
    pub utt_id: u64,
    pub chain: ChainTag,
    pub speaker: String,
    /// 说话人归属不确定：界面在称呼后标 `?`（V2-04）。
    pub speaker_uncertain: bool,
    pub raw: String,
    /// `null` = 译文未到：`translation_pending=true` 为译文待补（后续 `subtitle_patch` 补回）；
    /// 缺省 = 管道已明确判定这句翻译失败。
    pub translated: Option<String>,
    /// GC-3：同语言、没调翻译（`translated` 即原文）。界面只上原文并说明这一句为何没有译文。
    pub same_lang: bool,
    /// 翻译引擎：`"system_mt"` = 系统翻译兜底；LLM 译文为 `null`。
    #[serde(default)]
    pub engine: Option<String>,
    pub ts: i64,
    /// 该句说完距发出本事件的毫秒数；前端用自己的 `performance.now()` 减去它还原句尾时刻（同源）。
    pub ended_ago_ms: u32,
    /// 这一句在被打断时收尾（卡 20）；缺省 `false` = 正常句尾。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub interrupted: bool,
    /// 落盘补识别后回填的句子（ORD-4）：前端按 `utt_id` 原位插入并标「补录」。
    /// 缺省 `false` = 普通定稿；`late` 定稿不参与「`utt_id` 严格递增」规则。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub late: bool,
    /// 译文待补（01c:21 逃生口）：`translated=null` 且本字段为 `true` = 译文还在路上，
    /// 等待 `subtitle_patch` 补回；缺省 `false` 且 `translated=null` = 管道已明确判定翻译失败。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub translation_pending: bool,
    /// 双同传方案字段（ADR-0020；缺省 = 本地腿旧行为，不序列化）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheme: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stable_len: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heard: Option<Vec<HeardWordData>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub person: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct SubtitlePatchData {
    pub utt_id: u64,
    /// `raw` | `translated` | `speaker`
    pub field: String,
    /// `field=speaker` 时是稳定标签 `spkN`；其余字段是回填文本。
    pub text: String,
    /// `done` | `failed`：`failed` 只用于逃生口先行定稿的句子最终没有译文（回填通道的失败终态）
    pub status: String,
    /// `field=speaker` 时：归属不确定（界面标 `?`）；其余字段不序列化。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speaker_uncertain: Option<bool>,
    /// 双同传方案字段（ADR-0020；缺省 = 本地腿旧行为，不序列化）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<u32>,
}

/// `link_state`（ADR-0020）：方案级链路状态。生产者 = 本地腿（既有相位派生）/ 云端腿。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct LinkStateData {
    /// `listen` | `speak`
    pub direction: String,
    /// `local` | `cloud`
    pub scheme: String,
    /// `gemini` | `doubao`；本地腿为 `null`
    pub provider: Option<String>,
    /// `translate` | `live` | `s2s` | `s2t`；本地腿为 `null`
    pub mode: Option<String>,
    /// `idle` | `connecting` | `live` | `reconnecting` | `degraded` | `stopped`
    pub phase: String,
    /// 只放 `E_LINK_*` 代号（不带文本）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// `link_recovered`（fix-04）：云端腿断线后自动重建成功的事实（不中断本场，不放文本）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct LinkRecoveredData {
    /// `listen` | `speak`
    pub direction: String,
    /// 本次恢复前重连阶梯失败的次数（0 = 断线后第一拍即恢复）。
    pub attempts: u32,
}

/// `degraded`（ADR-0020）：句边界降级事实（不中断本场）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct DegradedData {
    /// `listen` | `speak`
    pub direction: String,
    /// `E_LINK_AUTH` | `E_LINK_OFFLINE` | `E_LINK_RATE` | `E_LINK_DROP` | `E_LINK_AUDIO`
    /// （未配置 `E_LINK_UNCONFIGURED` 不是降级事实，只走 `link_state{phase:"idle",error}`）
    pub code: String,
    /// `local` | `cloud`
    pub from: String,
    /// `local` | `cloud`
    pub to: String,
    /// 只放代号（`spec/ipc/19-link-schemes.md`）：`reason=<token>` 或 `attempt=<n>`；无则为 `null`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// `lan_captions_state`（ADR-0022，票 07/08）：同网络看字幕三态。命令返回与事件 `data` 同形；
/// `on` 时 `address` = 完整访问链接 `http://<局域网 IPv4>:<实际端口>/?t=<令牌>`（每次启动轮换）；
/// `failed` 时 `error.reason` 为固定原因码。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct LanCaptionsStateData {
    /// `off` | `on` | `failed`
    pub state: String,
    pub address: Option<String>,
    pub error: Option<LanCaptionsErrorData>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct LanCaptionsErrorData {
    /// 恒 `E_LAN_CAPTIONS_FAIL`
    pub code: String,
    /// `port_in_use` | `no_lan_address` | `bind_denied` | `bind_failed` | `token_failed`
    pub reason: String,
}

/// `subtitle_unread`：未念 N / 最早未念句 / 暂停原因（B-P1-01/02、LE-1、BA-6）。
/// 字幕窗与快捷面板读同一个 N；`spoken_utt_id` = 本次因播放成功清掉行内「未念 ▶」的句子。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct SubtitleUnreadData {
    pub count: u32,
    pub first_utt_id: Option<u64>,
    pub first_seq: Option<u64>,
    /// `unread` | `device_unavailable` | `output_volume_zero` | `yield`（可同时多个）。
    pub pause_reasons: Vec<String>,
    pub spoken_utt_id: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct BacklogLevelData {
    /// `L0`..`L5`
    pub level: String,
    pub prev: String,
    pub reason: String,
    pub q_t: u32,
    pub q_s: u32,
    pub lag_sub_s: f32,
    pub lag_tts_s: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct LangHintData {
    pub chain: ChainTag,
    pub expected: String,
    pub detected: String,
    /// 发言链路“这句已是对方语言（设置可能设反）”：前端除“知道了”外提供 [互换]（N-200）。
    pub swap: bool,
}

/// `listen_health`：旁听健康分类变化（T-0050A）。`kind` 取值同 `tray_state.health`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct ListenHealthData {
    pub kind: crate::quick::ListenHealth,
    /// 该状况已持续多久（毫秒）；`ok` 恒 0。
    pub since_ms: u32,
    /// 连续最终翻译失败句数（成功一句清零；事实由 listen actor 计数）。
    #[serde(default, skip_serializing_if = "is_zero")]
    pub tr_fail_streak: u32,
    /// `tr_fail_streak >= 2`：旁听侧已降级到原声（字幕只显原文）。
    #[serde(default, skip_serializing_if = "is_false")]
    pub translate_broken: bool,
}

fn is_zero(v: &u32) -> bool {
    *v == 0
}

fn is_false(v: &bool) -> bool {
    !*v
}

// ───────────── UiEvent 映射出的其余事件 ─────────────

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct HotkeyBusyData {
    /// `processing` | `await_confirm` | `muted` | `cancelled` | `room_mic` | `room_mic_unset` | `cloud_consent` | `cloud_degraded`
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct PlaybackData {
    /// `start` | `end` | `stopped`
    pub state: String,
    pub utt_id: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct PipelineStageData {
    pub chain: ChainTag,
    pub utt_id: u64,
    pub stage: String,
    pub t_start: i64,
    pub t_end: Option<i64>,
    /// 终态（G19，可选）：`cancelled`（用户取消/丢弃）| `undone`（撤回窗口内撤回）；正常走完的阶段没有该字段。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
}

/// `record_changed`（G07，`chain:"global"`）：记录开关变化。开：`record_id/since_ms/count=0`；关：`record_id` + 回执 `count/duration_s`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct RecordChangedData {
    pub on: bool,
    pub record_id: Option<u64>,
    pub since_ms: Option<i64>,
    pub count: Option<u32>,
    pub duration_s: Option<u32>,
}

/// `mute_state`（G50，`chain:"speak"`）：发言静音开/关；`speak_mute` 成功后由发言 actor 的状态变化广播，与 `TrayState.muted`、`hotkey_busy{muted}` 同源。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct MuteStateData {
    pub on: bool,
}

/// `minutes_count`（H9/N-401，`chain:"global"`）：本次会议纪要条数变化（纪要线程每轮写库后；会议开始时 `count=0`）。
/// 字幕窗手柄条纪要徽章 `+N` 的数据源；只有会话 id 与条数，不含任何纪要文本。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct MinutesCountData {
    pub session_id: i64,
    pub count: u32,
}

/// 全停前快照（G08，**全包统一命名**）：`mode`=`off|hold|auto`、`record`=全停前记录是否开、`listen_visible`=全停前字幕窗是否可见。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct StopPrevDto {
    pub mode: String,
    pub record: bool,
    pub listen_visible: bool,
}

/// `panic_resume` 的返回：`resumed=false` = 本来就没在全停；`prev` = 这次还原所依据的快照。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct PanicResumeDto {
    pub resumed: bool,
    pub prev: Option<StopPrevDto>,
}

/// `record_set` 的返回（唯一结构）：开 → `record_id`；关 → 回执 `count/duration_s`（原本就没开记录则全空）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct RecordSetResultDto {
    pub record_id: Option<u64>,
    pub count: Option<u32>,
    pub duration_s: Option<u32>,
}

/// `record_state_get` 的返回。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct RecordStateDto {
    pub on: bool,
    pub since_ms: Option<i64>,
    pub count: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct PowerEventData {
    /// `sleep` | `wake` | `thermal` | `network`
    pub kind: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct LlmStatusData {
    pub task: String,
    pub backend: String,
    /// `ok` | `degraded` | `down` | `switched`
    pub state: String,
    pub mode: String,
    pub detail: Option<String>,
    /// 翻译失败分类（V2 G54，D61①，卡片与按钮见 07 §C-23）。缺字段 = 旧行为（只有 `state/detail`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<LlmFailKind>,
}

/// `llm_status.kind`：翻译失败分类。`key_invalid` 仅 401/403；`quota` = 账号欠费/额度用完（**不当 Key 失效**）；
/// `local_down` = 本地 AI 没运行；`network` 沿用“网络不通”提示。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum LlmFailKind {
    Timeout,
    RateLimit,
    #[serde(rename = "server_5xx")]
    Server5xx,
    BadResponse,
    LocalDown,
    Quota,
    KeyInvalid,
    Network,
}

// ───────────── 字幕窗运行期模式（V2 G14） ─────────────

/// `overlay_mode_changed.mode`：字幕呈现形态（运行期降级，**不写** `subtitle.mode`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum OverlayModeKind {
    /// ① 字幕窗（悬浮）。
    Overlay,
    /// ② 顶部条（形态 D）。
    Bar,
    /// ③ 主窗口内的字幕区（9a）。
    MainArea,
    /// ④ 通知中心（7）。
    Notify,
}

/// `overlay_mode_changed.reason`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum OverlayModeReason {
    /// 因全屏应用而降级。
    Fullscreen,
    /// 用户主动切换。
    User,
}

/// `overlay_mode_changed`：字幕窗运行期降级/恢复（`chain:"global"`）。前端据此切形态，**不写配置**。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct OverlayModeChangedData {
    pub mode: OverlayModeKind,
    pub reason: OverlayModeReason,
}

/// `overlay_minutes_mode`：及时总结开关切换（`chain:"global"`，08 册唯一出处）。
/// `on=true` 把字幕窗带出并恢复展开形态；`on=false` 只收起总结带（字幕开关还开着就留在窗口）。
/// 内容由总结带承载，不再整窗替换；前后端都禁止用窗口 `visible` 反推当前是哪种内容模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct OverlayMinutesModeData {
    /// `true` = 总结打开（带出窗口 / 恢复展开形态）；`false` = 总结关闭（收起总结带，不整窗切回字幕）。
    pub on: bool,
}

/// `perf_warning`：性能/资源提示（只提示，不改用户设置）。`kind="diar_degraded"`：说话人区分运行期降级（`value` 为空，V2-07）。契约见 `spec/ipc/01-rules-commands-events.md`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct PerfWarningData {
    pub kind: String,
    /// 指标值；`None` = 这条提示没有数值（如 `diar_degraded` / `aec_degraded`）。
    /// NaN 绝不出现在 JSON 里。
    pub value: Option<f64>,
    pub threshold: Option<f64>,
    /// 白话说明（可直接显示）。
    pub hint: Option<String>,
}

// ───────────── 发言链路事件（W7：由 `SpeakEvents`/`Notice` 映射，见 `composition::speak_wiring`） ─────────────

/// `phrase_cache`：快捷短语预翻译缓存状态（载荷不含文本）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct PhraseCacheData {
    pub id: String,
    /// `missing` | `pending` | `ready` | `failed`
    pub state: String,
}

/// `tts_skipped`：朗读被略过（字幕仍在，可 `tts_replay`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct TtsSkippedData {
    pub utt_id: u64,
    /// `skip_latest` | `expired` | `paused` | `failed` | `crosstalk` | `synth_failed`（均可 `tts_replay`）
    pub reason: String,
}

/// `tts_listen_failed`：字幕行内「听」合成/播放失败（`subtitle_listen`）。
/// 字幕窗就地提示，不改该行文字、不清「未念」；不含任何文本。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct TtsListenFailedData {
    pub utt_id: u64,
}

/// `speak_failed`：发言单次路终局失败（S4 / N-1121）：整句保留，前端出红色感叹号并调 `speak_retry{utt_id}`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct SpeakFailedData {
    pub utt_id: u64,
    /// errors.md 的既有码，如 `E_TR_TIMEOUT` / `E_TTS_FAIL` / `E_DRIVER_NOT_LOADED`。
    pub code: String,
    pub retryable: bool,
    /// `translate` | `synth` | `write`
    pub stage: String,
}

/// `speak_mic_state`：一直说路的运行事实（票 15，S5 / S7 / WC-5 / WD-2）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct SpeakMicStateData {
    /// `live`（一直说已开）| `fallback`（连续 2 句翻译失败切原声、需用户重开）|
    /// `failed`（虚拟麦写不进去、一直说已停）| `half_discarded`（关闭一直说丢了未进识别的半句）。
    pub state: String,
    /// 仅 `failed`：失败句 id（红叹号据此调 `speak_retry{utt_id,src,dst}`，N-1128）。
    #[specta(optional)]
    pub utt_id: Option<u32>,
    /// 仅 `failed`：失败句原文（供说话条成组显示，不进日志）。
    #[specta(optional)]
    pub raw: Option<String>,
    /// 仅 `failed`：失败句译文（可能缺失）。
    #[specta(optional)]
    pub translated: Option<String>,
}

/// `playback_backlog`：朗读堆积/加速/跳句。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct PlaybackBacklogData {
    pub depth: u32,
    pub rate: f32,
    pub skipped_utt_ids: Vec<u64>,
}

/// `confirm_request`：待确认句上屏（文本只经 IPC 到前端，不进日志；无倒计时，票 11）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct ConfirmRequestData {
    pub utt_id: u64,
    pub raw: String,
    pub translated: String,
    /// 逐句翻译引擎：`"system_mt"` = 系统翻译；LLM 译文缺省。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<String>,
    /// 方向：恒 `mine_to_peer`（我说 → 对方听；旁听链路没有确认面板）。
    pub dir: String,
    /// `number` | `length_ratio` | `low_confidence` | `cross_talk` | `lang_mismatch`（V2 G17 补）；存在 = 强制确认。
    pub forced: Option<String>,
    /// 数字校验差异值，面板高亮。
    pub highlights: Vec<String>,
    /// 预计朗读时长（秒；V2 G17，可选，旧前端忽略）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub est_seconds: Option<f64>,
    /// 将用的音色名/来源标签（V2 G17，可选；不含任何文本内容）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice: Option<String>,
    /// 语速倍率（V2 G17，可选）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate: Option<f64>,
}

/// `speak_off_prompt`：关闭态按发言热键的一次性三选一面板（票 11）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct SpeakOffPromptData {
    /// `true` = 显示面板；`false` = 收起（已选择或已开始录音）。
    pub show: bool,
}

/// `confirm_queue`：确认队列深度与当前 `ready` 句（票 14）。`depth` 是当前句之外还在等待确认的句数。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct ConfirmQueueData {
    /// 当前 `ready`（确认面板对应）的句号；没有当前句时省略。
    pub utt_id: Option<u64>,
    pub depth: u32,
}

/// `confirm_backtranslation`：确认窗回译核对的结果（`text=None` = 失败/被顶替，前端静默回退为无回译）。
/// 文本只经 IPC 到前端，不进日志。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct ConfirmBacktranslationData {
    pub utt_id: u64,
    pub text: Option<String>,
}

/// `undo_window`：撤回窗口开始（状态条“将发送 ▮▮▮ [撤回 Esc]”）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct UndoWindowData {
    pub remaining_ms: u32,
}

/// `mic_ready`：发言麦克风是否已出第一个采样块（N-038/S1；`chain:"speak"`）。
/// `ready:false` = 刚开始采集、麦克风还没出声（“准备中…”，计时不走）；`ready:true` = 第一个采样块已到，开始计时。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct MicReadyData {
    pub ready: bool,
}

/// `passthrough_state`：原声直通状态（spec/audio-pipeline.md §14.7；`chain:"speak"`，状态变化才发）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct PassthroughStateData {
    /// `off` | `passing` | `translating` | `paused`。
    pub state: String,
    /// `live` | `muted` | `panic`（一键全停，原声也暂停）| `speaker_output` | `self_loop` | `rehearsal`（paused）；`no_vmic` | `no_mic` | `config_off`（off，N-210 起 off 一律带原因；N-121 已裁定直通不需要会话，故无 no_session）；其余无。
    pub reason: Option<String>,
}

impl From<crate::speak::passthrough::PassState> for PassthroughStateData {
    fn from(s: crate::speak::passthrough::PassState) -> Self {
        Self {
            state: s.state_str().into(),
            reason: s.reason().map(|r| r.as_str().into()),
        }
    }
}

/// `audio_levels`（V2 G09）：电平与"检测到你的声音"。**只在有窗口 `levels_watch{on:true}` 时发，≤8Hz**；
/// 取代 03 的 `mic_level`。载荷只含 dBFS/布尔/枚举，不含音频或文本内容。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct AudioLevelsData {
    /// 麦克风帧 RMS，dBFS（-120..0；麦克风没开/无数据 = -120）。
    pub mic_dbfs: f32,
    /// 实际写进虚拟麦的样本 RMS，dBFS（-120..0；无写入 = -120）。
    pub out_dbfs: f32,
    /// 最近 2 秒内检测到你的声音（后端判定，与 `mic_voiced` 同源）。
    pub voiced_recent: bool,
    /// `orig`（直通原声）| `tr`（译音）| `none`（暂停/关闭）。
    pub sending: String,
}

/// `sys_stats`（spec/ipc/01，1Hz，`chain:"global"`）：CPU/内存采样。**仅在 e2e 钩子开启（`PTT_E2E=1`）时发送**，
/// 普通运行不采集（不为常驻指标付 CPU）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct SysStatsData {
    /// 本进程 CPU 占用百分比（多核可 >100，与 `ps %cpu` 同口径）。
    pub cpu_pct: f64,
    /// 本进程 RSS（MB）。
    pub mem_mb: f64,
    /// 识别队列实时深度（`AsrSpill.live` 的大小）。
    pub asr_live_depth: u32,
    /// 识别丢句累计：当前实现从不丢音频（队列满即落盘补识别），恒为 0；e2e 用来证明没丢。
    pub asr_drop_total: u64,
    /// 草稿帧因有界队列满被丢的累计（草稿可丢、定稿不丢）。
    pub draft_drop_total: u64,
}

/// `mic_voiced`（V2 G49）：`voiced_recent` 的边沿事件（上沿立即发，下沿 = 静默满 2 秒），不依赖 `levels_watch` 订阅，不含电平/内容。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct MicVoicedData {
    pub voiced: bool,
    /// 边沿发生时刻（Unix 毫秒）。
    pub at_ms: i64,
}

/// `speak_mode_state`：发言工作模式（spec/audio-pipeline.md §15、ipc/02「发言两种模式」；`chain:"speak"`，有效模式或确认窗口变化才发）。
/// 同时是 `speak_mode_get`/`speak_mode_set` 的返回值。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct SpeakModeStateData {
    /// `off`（不翻译）| `hold`（模式 A）| `auto`（模式 B）。
    pub mode: String,
    /// 模式 B 的发出前确认窗口秒数（0=无窗口）。
    pub auto_confirm_s: f64,
}

impl SpeakModeStateData {
    pub fn of(cfg: &ptt_core::Config) -> Self {
        Self {
            mode: cfg.speak_mode().as_str().into(),
            auto_confirm_s: ptt_core::speak_mode::auto_confirm_s(cfg),
        }
    }
}

/// `disclosure_ask`：克隆声预告语的非模态询问（回答走 `disclosure_answer`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct DisclosureAskData {}

// ───────────── 平台事件（W7：`composition::platform_events`） ─────────────

/// `perm_changed`：权限变更。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct PermChangedData {
    /// `microphone` | `system_audio` | `input_monitoring` | `accessibility`
    pub kind: String,
    /// `granted` | `denied` | `unknown`
    pub state: String,
}

/// `device_changed`：设备热插拔（合并后的一批；设备 id 为系统给的不透明串）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct DeviceChangedData {
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub default_in: Option<String>,
    pub default_out: Option<String>,
}

/// `download_progress`：模型备齐（随包复制/下载）进度。`state`：`queued` | `copying` | `running` | `verifying` |
/// `done` | `failed` | `cancelled`；失败原因（白话）从 `models_status` 的 `job.failure` 取。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct DownloadProgressData {
    /// 清单里的模型 id。
    pub model: String,
    /// 落盘文件/目录名（不是路径）。
    pub file: String,
    pub done_bytes: u64,
    pub total_bytes: u64,
    /// 当前镜像白话名；复制或未开始为空串。
    pub mirror: String,
    pub state: String,
}

/// `bench_step`：真实基准（`bench_run`）逐步进度——**一步开始时发一次**（序号 `index` 从 1 起，`index-1` 步已结束），
/// `step` ∈ `asr|embed|tts|clone|cpu`。≤2Hz（相邻两条至少隔 500ms，过快的步骤直接合并），不含任何内容/数值。
/// `chain=global`、`gen=0`；整个基准的结局以 `bench_run` 的返回值为准（事件只用来画进度）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct BenchStepData {
    pub step: String,
    pub index: u32,
    pub total: u32,
}

macro_rules! event_struct {
    ($(#[$m:meta])* $name:ident, $ev:literal, $data:ty) => {
        $(#[$m])*
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type, Event)]
        #[tauri_specta(event_name = $ev)]
        pub struct $name {
            pub seq: u64,
            pub chain: ChainTag,
            pub gen: u32,
            pub ts: i64,
            #[serde(rename = "type")]
            pub kind: String,
            pub data: $data,
        }
        impl $name {
            pub fn new(env: Env, data: $data) -> Self {
                Self { seq: env.seq, chain: env.chain, gen: env.gen, ts: env.ts, kind: $ev.into(), data }
            }
        }
    };
}

event_struct!(SubtitleDraftEvent, "subtitle_draft", SubtitleDraftData);
event_struct!(SubtitleFinalEvent, "subtitle_final", SubtitleFinalData);
event_struct!(SubtitlePatchEvent, "subtitle_patch", SubtitlePatchData);
// 双同传方案（ADR-0020）：方案级事件；消费者在卡 05/06/08/17。
event_struct!(LinkStateEvent, "link_state", LinkStateData);
event_struct!(DegradedEvent, "degraded", DegradedData);
event_struct!(LinkRecoveredEvent, "link_recovered", LinkRecoveredData);
// 同网络看字幕（ADR-0022，票 07）：消费者 = 票 09 开关/快捷面板 UI。
event_struct!(
    LanCaptionsStateEvent,
    "lan_captions_state",
    LanCaptionsStateData
);
event_struct!(SubtitleUnreadEvent, "subtitle_unread", SubtitleUnreadData);
event_struct!(BacklogLevelEvent, "backlog_level", BacklogLevelData);
event_struct!(LangHintEvt, "lang_hint", LangHintData);
event_struct!(ListenHealthEvt, "listen_health", ListenHealthData);
event_struct!(HotkeyBusyEvent, "hotkey_busy", HotkeyBusyData);
event_struct!(PlaybackEvent, "playback", PlaybackData);
event_struct!(PipelineStageEvent, "pipeline_stage", PipelineStageData);
event_struct!(RecordChangedEvent, "record_changed", RecordChangedData);
event_struct!(MuteStateEvent, "mute_state", MuteStateData);
event_struct!(MinutesCountEvent, "minutes_count", MinutesCountData);
event_struct!(PowerEvent, "power_event", PowerEventData);
event_struct!(LlmStatusEvent, "llm_status", LlmStatusData);
event_struct!(
    OverlayModeChangedEvent,
    "overlay_mode_changed",
    OverlayModeChangedData
);
event_struct!(
    OverlayMinutesModeEvent,
    "overlay_minutes_mode",
    OverlayMinutesModeData
);
event_struct!(PerfWarningEvent, "perf_warning", PerfWarningData);
event_struct!(PhraseCacheEvent, "phrase_cache", PhraseCacheData);
event_struct!(TtsSkippedEvent, "tts_skipped", TtsSkippedData);
event_struct!(
    TtsListenFailedEvent,
    "tts_listen_failed",
    TtsListenFailedData
);
event_struct!(SpeakFailedEvent, "speak_failed", SpeakFailedData);
event_struct!(SpeakMicStateEvent, "speak_mic_state", SpeakMicStateData);
event_struct!(
    PlaybackBacklogEvent,
    "playback_backlog",
    PlaybackBacklogData
);
event_struct!(ConfirmRequestEvent, "confirm_request", ConfirmRequestData);
event_struct!(SpeakOffPromptEvent, "speak_off_prompt", SpeakOffPromptData);
event_struct!(ConfirmQueueEvent, "confirm_queue", ConfirmQueueData);
event_struct!(
    ConfirmBacktranslationEvent,
    "confirm_backtranslation",
    ConfirmBacktranslationData
);
event_struct!(UndoWindowEvent, "undo_window", UndoWindowData);
event_struct!(MicReadyEvent, "mic_ready", MicReadyData);
event_struct!(DisclosureAskEvent, "disclosure_ask", DisclosureAskData);
event_struct!(SpeakModeStateEvent, "speak_mode_state", SpeakModeStateData);
event_struct!(
    PassthroughStateEvent,
    "passthrough_state",
    PassthroughStateData
);
event_struct!(AudioLevelsEvent, "audio_levels", AudioLevelsData);
event_struct!(
    SelftestProgressEvent,
    "selftest_progress",
    crate::selftest::SelftestProgressData
);
event_struct!(
    SelftestDoneEvent,
    "selftest_done",
    crate::selftest::SelftestDoneData
);
event_struct!(
    SelftestFixEvent,
    "selftest_fix",
    crate::selftest::SelftestFixData
);
event_struct!(MicVoicedEvent, "mic_voiced", MicVoicedData);
event_struct!(SysStatsEvent, "sys_stats", SysStatsData);
event_struct!(PermChangedEvent, "perm_changed", PermChangedData);
event_struct!(DeviceChangedEvent, "device_changed", DeviceChangedData);
// 系统声音 tap 的声道探测完成（AC-01）：载荷与 `get_tap_caps` 同形。每次打开 tap 后发一次，
// 成功与失败都发（失败即 `probe_ok=false`，设置页保持“当前设备不支持检测”）。
event_struct!(TapCapsEvent, "tap_caps", crate::ipc_auto::TapCapsDto);
event_struct!(
    DownloadProgressEvent,
    "download_progress",
    DownloadProgressData
);
event_struct!(BenchStepEvent, "bench_step", BenchStepData);
// 快捷操作体系（T-0048）：聚合状态与场景变化，数据形状见 `crate::quick`。
event_struct!(TrayStateEvent, "tray_state", crate::quick::TrayState);
event_struct!(
    SceneChangedEvent,
    "scene_changed",
    crate::quick::SceneChangedData
);

/// 主窗口尚未打开时被请求的落点路由（拉取式）：主窗口按需创建，刚建好时会错过创建前发出的 `quick://open`，
/// 所以先存一份，前端挂载并订阅事件后经 `quick_open_pending` 取走一次（取走即清）。
#[derive(Debug, Default)]
pub struct PendingOpenRoute(std::sync::Mutex<Option<String>>);

impl PendingOpenRoute {
    fn slot(&self) -> std::sync::MutexGuard<'_, Option<String>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    pub fn set(&self, route: String) {
        *self.slot() = Some(route);
    }
    pub fn take(&self) -> Option<String> {
        self.slot().take()
    }
}

pub fn pending_open_route() -> &'static PendingOpenRoute {
    static P: std::sync::OnceLock<PendingOpenRoute> = std::sync::OnceLock::new();
    P.get_or_init(PendingOpenRoute::default)
}

/// 向导窗口尚未打开时被请求的落点（同 [`pending_open_route`]，独立一槽，免得被主窗口取走）。
pub fn pending_wizard_route() -> &'static PendingOpenRoute {
    static P: std::sync::OnceLock<PendingOpenRoute> = std::sync::OnceLock::new();
    P.get_or_init(PendingOpenRoute::default)
}

/// 待发送的 UI 事件（`Outbound::Ui` 的载荷）。
#[derive(Debug, Clone, PartialEq)]
pub enum UiOut {
    PermChanged(PermChangedEvent),
    DeviceChanged(DeviceChangedEvent),
    TapCaps(TapCapsEvent),
    DownloadProgress(DownloadProgressEvent),
    BenchStep(BenchStepEvent),
    PhraseCache(PhraseCacheEvent),
    TtsSkipped(TtsSkippedEvent),
    TtsListenFailed(TtsListenFailedEvent),
    SpeakFailed(SpeakFailedEvent),
    SpeakMicState(SpeakMicStateEvent),
    PlaybackBacklog(PlaybackBacklogEvent),
    ConfirmRequest(ConfirmRequestEvent),
    SpeakOffPrompt(SpeakOffPromptEvent),
    ConfirmQueue(ConfirmQueueEvent),
    ConfirmBacktranslation(ConfirmBacktranslationEvent),
    UndoWindow(UndoWindowEvent),
    MicReady(MicReadyEvent),
    DisclosureAsk(DisclosureAskEvent),
    SpeakModeState(SpeakModeStateEvent),
    RecordChanged(RecordChangedEvent),
    MuteState(MuteStateEvent),
    MinutesCount(MinutesCountEvent),
    PassthroughState(PassthroughStateEvent),
    AudioLevels(AudioLevelsEvent),
    SelftestProgress(SelftestProgressEvent),
    SelftestDone(SelftestDoneEvent),
    SelftestFix(SelftestFixEvent),
    MicVoiced(MicVoicedEvent),
    SysStats(SysStatsEvent),
    SubtitleDraft(SubtitleDraftEvent),
    SubtitleFinal(SubtitleFinalEvent),
    SubtitlePatch(SubtitlePatchEvent),
    LinkState(LinkStateEvent),
    Degraded(DegradedEvent),
    LinkRecovered(LinkRecoveredEvent),
    LanCaptionsState(LanCaptionsStateEvent),
    SubtitleUnread(SubtitleUnreadEvent),
    BacklogLevel(BacklogLevelEvent),
    LangHint(LangHintEvt),
    ListenHealth(ListenHealthEvt),
    HotkeyBusy(HotkeyBusyEvent),
    Playback(PlaybackEvent),
    PipelineStage(PipelineStageEvent),
    Power(PowerEvent),
    LlmStatus(LlmStatusEvent),
    PerfWarning(PerfWarningEvent),
    TrayState(Box<TrayStateEvent>),
    SceneChanged(Box<SceneChangedEvent>),
    OverlayModeChanged(OverlayModeChangedEvent),
    OverlayMinutesMode(OverlayMinutesModeEvent),
}

impl UiOut {
    /// 向所有窗口广播。
    pub fn emit(&self, app: &AppHandle) -> tauri::Result<()> {
        // e2e 钩子 H1：选定事件落盘（缺省构建为空函数）。文本只进测试落盘文件，不进 tracing。
        crate::e2e_hooks::record_ui(self);
        // P1-3：热键被忽略/设备被拔/自动修复这类“需要用户知道”的反馈，字幕窗没开时也要让用户看到（球 + 系统通知）。
        if let Some(fb) = crate::notify_user::feedback_of_ui(self) {
            crate::notify_user::deliver(app, &fb);
        }
        match self {
            UiOut::PermChanged(e) => e.emit(app),
            UiOut::DeviceChanged(e) => e.emit(app),
            UiOut::TapCaps(e) => e.emit(app),
            UiOut::DownloadProgress(e) => e.emit(app),
            UiOut::BenchStep(e) => e.emit(app),
            UiOut::PhraseCache(e) => e.emit(app),
            UiOut::TtsSkipped(e) => e.emit(app),
            UiOut::TtsListenFailed(e) => e.emit(app),
            UiOut::SpeakFailed(e) => e.emit(app),
            UiOut::SpeakMicState(e) => e.emit(app),
            UiOut::PlaybackBacklog(e) => e.emit(app),
            // 票 17：确认窗已退役，待确认句由字幕窗底部固定区（`mine-fixed`）承载；
            // 这里只广播，不再开第二个窗口。
            UiOut::ConfirmRequest(e) => e.emit(app),
            UiOut::SpeakOffPrompt(e) => {
                // 面板属于字幕窗固定区：窗口收起时也要露出来（与发言字幕同一条保底）。
                if e.data.show {
                    crate::overlay_auto::on_speak(app);
                }
                e.emit(app)
            }
            UiOut::ConfirmQueue(e) => e.emit(app),
            UiOut::ConfirmBacktranslation(e) => e.emit(app),
            UiOut::UndoWindow(e) => e.emit(app),
            UiOut::MicReady(e) => e.emit(app),
            UiOut::DisclosureAsk(e) => {
                // P1-2：字幕默认隐藏，询问必须先让用户看得到（临时显示，不改持久键），再发事件。
                crate::overlay_auto::on_disclosure_ask(app);
                e.emit(app)
            }
            UiOut::SpeakModeState(e) => e.emit(app),
            UiOut::RecordChanged(e) => e.emit(app),
            UiOut::MuteState(e) => e.emit(app),
            UiOut::MinutesCount(e) => e.emit(app),
            UiOut::PassthroughState(e) => e.emit(app),
            UiOut::AudioLevels(e) => e.emit(app),
            UiOut::SelftestProgress(e) => e.emit(app),
            UiOut::SelftestDone(e) => e.emit(app),
            UiOut::SelftestFix(e) => e.emit(app),
            UiOut::MicVoiced(e) => e.emit(app),
            UiOut::SysStats(e) => e.emit(app),
            UiOut::SubtitleDraft(e) => {
                // 发言句（按住说话）：窗口收起也要露出固定区（字幕窗 §3 的保底）；旁听仍按字幕习惯自动出窗。
                if e.data.chain == ChainTag::Speak {
                    crate::overlay_auto::on_speak(app);
                } else {
                    crate::overlay_auto::on_subtitle(app);
                }
                e.emit(app)
            }
            UiOut::SubtitleFinal(e) => {
                if e.data.chain == ChainTag::Speak {
                    crate::overlay_auto::on_speak(app);
                } else {
                    crate::overlay_auto::on_subtitle(app);
                }
                e.emit(app)
            }
            UiOut::SubtitlePatch(e) => e.emit(app),
            UiOut::LinkState(e) => e.emit(app),
            UiOut::Degraded(e) => e.emit(app),
            UiOut::LinkRecovered(e) => e.emit(app),
            UiOut::LanCaptionsState(e) => e.emit(app),
            UiOut::SubtitleUnread(e) => e.emit(app),
            UiOut::BacklogLevel(e) => e.emit(app),
            UiOut::LangHint(e) => e.emit(app),
            UiOut::ListenHealth(e) => e.emit(app),
            UiOut::HotkeyBusy(e) => e.emit(app),
            UiOut::Playback(e) => e.emit(app),
            UiOut::PipelineStage(e) => e.emit(app),
            UiOut::Power(e) => e.emit(app),
            UiOut::LlmStatus(e) => e.emit(app),
            UiOut::PerfWarning(e) => e.emit(app),
            UiOut::TrayState(e) => e.emit(app),
            UiOut::SceneChanged(e) => e.emit(app),
            UiOut::OverlayModeChanged(e) => e.emit(app),
            UiOut::OverlayMinutesMode(e) => e.emit(app),
        }
    }
}

// ───────────── actor 消息 → 事件 ─────────────

fn level_name(l: ptt_core::backlog::BacklogLevel) -> String {
    use ptt_core::backlog::BacklogLevel as L;
    match l {
        L::L0 => "L0",
        L::L1 => "L1",
        L::L2 => "L2",
        L::L3 => "L3",
        L::L4 => "L4",
        L::L5 => "L5",
    }
    .into()
}

pub fn draft_event(env: Env, d: SubtitleDraft) -> UiOut {
    draft_event_for(env, ChainTag::Listen, d)
}

/// 同 [`draft_event`]，但链路可指定（15b：发言方向云端字幕走 `speak` 链）。
pub fn draft_event_for(env: Env, chain: ChainTag, d: SubtitleDraft) -> UiOut {
    let ext = d.ext;
    UiOut::SubtitleDraft(SubtitleDraftEvent::new(
        env,
        SubtitleDraftData {
            utt_id: d.utt_id,
            chain,
            speaker: d.speaker,
            speaker_uncertain: d.speaker_uncertain,
            raw: d.raw.map(|s| s.0),
            translated: d.translated.map(|s| s.0),
            append: d.stage == DraftStage::Stable,
            stage: match d.stage {
                DraftStage::Draft => "draft",
                DraftStage::Stable => "stable",
                DraftStage::Cancel => "cancel",
            }
            .into(),
            scheme: ext.scheme.map(|s| s.as_str().to_owned()),
            origin: ext.origin,
            stable_len: ext.stable_len,
            heard: ext.heard.map(|w| {
                w.into_iter()
                    .map(|h| HeardWordData {
                        text: h.text.into_string(),
                        start_ms: h.start_ms,
                        end_ms: h.end_ms,
                    })
                    .collect()
            }),
            person: ext.person,
        },
    ))
}

/// 发言链路字幕草稿（性能包 A）：`raw` 先出；`translated` 为增量（`append=true`，空串+`append=false` = 清空）；`cancel` 撤行。
pub fn speak_draft_event(
    env: Env,
    utt_id: u64,
    raw: Option<String>,
    translated: Option<String>,
    stage: &str,
) -> UiOut {
    let append = stage == "stable" && translated.as_deref().is_some_and(|t| !t.is_empty());
    UiOut::SubtitleDraft(SubtitleDraftEvent::new(
        env,
        SubtitleDraftData {
            utt_id,
            chain: ChainTag::Speak,
            speaker: String::new(),
            speaker_uncertain: false,
            raw,
            translated,
            append,
            stage: stage.into(),
            scheme: None,
            origin: None,
            stable_len: None,
            heard: None,
            person: None,
        },
    ))
}

/// 发言链路字幕定稿（`translated=None` = 译文待补）。
pub fn speak_final_event(
    env: Env,
    utt_id: u64,
    raw: String,
    translated: Option<String>,
    engine: Option<String>,
) -> UiOut {
    let ts = env.ts;
    UiOut::SubtitleFinal(SubtitleFinalEvent::new(
        env,
        SubtitleFinalData {
            utt_id,
            chain: ChainTag::Speak,
            speaker: String::new(),
            speaker_uncertain: false,
            raw,
            translated,
            same_lang: false,
            engine,
            ts,
            ended_ago_ms: 0,
            interrupted: false,
            late: false,
            translation_pending: false,
            scheme: None,
            origin: None,
            stable_len: None,
            heard: None,
            person: None,
        },
    ))
}

pub fn final_event(env: Env, f: SubtitleFinal) -> UiOut {
    final_event_for(env, ChainTag::Listen, f)
}

/// 同 [`final_event`]，但链路可指定（15b：发言方向云端定稿走 `speak` 链）。
pub fn final_event_for(env: Env, chain: ChainTag, f: SubtitleFinal) -> UiOut {
    let ts = env.ts;
    let ext = f.ext;
    UiOut::SubtitleFinal(SubtitleFinalEvent::new(
        env,
        SubtitleFinalData {
            utt_id: f.utt_id,
            chain,
            speaker: f.speaker,
            speaker_uncertain: f.speaker_uncertain,
            raw: f.raw.0,
            translated: f.translated.map(|s| s.0),
            same_lang: f.same_lang,
            engine: f.engine,
            ts,
            ended_ago_ms: f.ended_ago_ms,
            interrupted: f.interrupted,
            late: f.late,
            translation_pending: f.translation_pending,
            scheme: ext.scheme.map(|s| s.as_str().to_owned()),
            origin: ext.origin,
            stable_len: ext.stable_len,
            heard: ext.heard.map(|w| {
                w.into_iter()
                    .map(|h| HeardWordData {
                        text: h.text.into_string(),
                        start_ms: h.start_ms,
                        end_ms: h.end_ms,
                    })
                    .collect()
            }),
            person: ext.person,
        },
    ))
}

pub fn patch_event(env: Env, p: SubtitlePatch) -> UiOut {
    let origin = p.ext.origin;
    UiOut::SubtitlePatch(SubtitlePatchEvent::new(
        env,
        SubtitlePatchData {
            utt_id: p.utt_id,
            field: match p.field {
                PatchField::Raw => "raw",
                PatchField::Translated => "translated",
                PatchField::Speaker => "speaker",
            }
            .into(),
            text: p.text.0,
            status: p.status.as_str().into(),
            speaker_uncertain: p.speaker_uncertain,
            origin,
        },
    ))
}

/// `link_state`：方案级链路状态（生产者 = 本地/云端腿）。
pub fn link_state_event(env: Env, s: &ptt_core::interpreter::LinkState) -> UiOut {
    UiOut::LinkState(LinkStateEvent::new(
        env,
        LinkStateData {
            direction: s.direction.as_str().to_owned(),
            scheme: s.scheme.as_str().to_owned(),
            provider: s.provider.map(|p| p.as_str().to_owned()),
            mode: s.mode.map(|m| m.as_str().to_owned()),
            phase: s.phase.as_str().to_owned(),
            error: s.error.map(|e| e.as_str().to_owned()),
        },
    ))
}

/// `degraded`：句边界降级事实。`detail` 只放代号（`reason=<token>` / `attempt=<n>`），不带文本。
pub fn degraded_event(env: Env, d: &ptt_core::interpreter::DegradedEvent) -> UiOut {
    let detail = d
        .reason
        .map(|r| format!("reason={}", r.as_str()))
        .or_else(|| d.attempt.map(|n| format!("attempt={n}")));
    UiOut::Degraded(DegradedEvent::new(
        env,
        DegradedData {
            direction: d.direction.as_str().to_owned(),
            code: d.code.as_str().to_owned(),
            from: d.from.as_str().to_owned(),
            to: d.to.as_str().to_owned(),
            detail,
        },
    ))
}

/// `link_recovered`：云端腿断线后自动重建成功（fix-04）。只记事实，不含文本。
pub fn link_recovered_event(env: Env, r: &ptt_core::interpreter::LinkRecoveredEvent) -> UiOut {
    UiOut::LinkRecovered(LinkRecoveredEvent::new(
        env,
        LinkRecoveredData {
            direction: r.direction.as_str().to_owned(),
            attempts: r.attempts,
        },
    ))
}

pub fn subtitle_unread_event(env: Env, e: crate::listen::ports::UnreadEvent) -> UiOut {
    UiOut::SubtitleUnread(SubtitleUnreadEvent::new(
        env,
        SubtitleUnreadData {
            count: e.count,
            first_utt_id: e.first_utt_id,
            first_seq: e.first_seq,
            pause_reasons: e.pause_reasons.into_iter().map(String::from).collect(),
            spoken_utt_id: e.spoken_utt_id,
        },
    ))
}

pub fn backlog_event(env: Env, b: BacklogEvent) -> UiOut {
    UiOut::BacklogLevel(BacklogLevelEvent::new(
        env,
        BacklogLevelData {
            level: level_name(b.level),
            prev: level_name(b.prev),
            reason: b.reason.into(),
            q_t: b.q_t,
            q_s: b.q_s,
            lag_sub_s: b.lag_sub_s,
            lag_tts_s: b.lag_tts_s,
        },
    ))
}

pub fn lang_hint_event(env: Env, h: LangHintEvent) -> UiOut {
    UiOut::LangHint(LangHintEvt::new(
        env,
        LangHintData {
            chain: if h.swap {
                ChainTag::Speak
            } else {
                ChainTag::Listen
            },
            expected: h.expected,
            detected: h.detected,
            swap: h.swap,
        },
    ))
}

pub fn listen_health_event(env: Env, h: crate::listen::ports::ListenHealthEvent) -> UiOut {
    UiOut::ListenHealth(ListenHealthEvt::new(
        env,
        ListenHealthData {
            kind: h.kind,
            since_ms: h.since_ms,
            tr_fail_streak: h.tr_fail_streak,
            translate_broken: h.translate_broken,
        },
    ))
}

pub fn download_progress_event(env: Env, data: DownloadProgressData) -> UiOut {
    UiOut::DownloadProgress(DownloadProgressEvent::new(env, data))
}

pub fn bench_step_event(env: Env, data: BenchStepData) -> UiOut {
    UiOut::BenchStep(BenchStepEvent::new(env, data))
}

pub fn phrase_cache_event(env: Env, id: &str, state: &str) -> UiOut {
    UiOut::PhraseCache(PhraseCacheEvent::new(
        env,
        PhraseCacheData {
            id: id.into(),
            state: state.into(),
        },
    ))
}

pub fn tts_skipped_event(env: Env, utt_id: u64, reason: &str) -> UiOut {
    UiOut::TtsSkipped(TtsSkippedEvent::new(
        env,
        TtsSkippedData {
            utt_id,
            reason: reason.into(),
        },
    ))
}

/// `tts_listen_failed`（`subtitle_listen`）：行内「听」合成/播放失败，字幕窗就地提示。
pub fn tts_listen_failed_event(env: Env, utt_id: u64) -> UiOut {
    UiOut::TtsListenFailed(TtsListenFailedEvent::new(
        env,
        TtsListenFailedData { utt_id },
    ))
}

/// `speak_mic_state`（票 15）：一直说路的运行事实。
pub fn speak_mic_state_event(env: Env, state: &str) -> UiOut {
    UiOut::SpeakMicState(SpeakMicStateEvent::new(
        env,
        SpeakMicStateData {
            state: state.into(),
            utt_id: None,
            raw: None,
            translated: None,
        },
    ))
}

/// `speak_mic_state{state:"failed"}` 带失败句上下文（N-1128）：红叹号与单次 `failed` 共用 `speak_retry`。
pub fn speak_mic_failed_event(env: Env, utt_id: u64, raw: &str, translated: Option<&str>) -> UiOut {
    UiOut::SpeakMicState(SpeakMicStateEvent::new(
        env,
        SpeakMicStateData {
            state: "failed".into(),
            utt_id: Some(u32::try_from(utt_id).unwrap_or(u32::MAX)),
            raw: Some(raw.to_string()),
            translated: translated.map(str::to_string),
        },
    ))
}

pub fn playback_backlog_event(
    env: Env,
    depth: usize,
    rate: f32,
    skipped_utt_ids: Vec<u64>,
) -> UiOut {
    UiOut::PlaybackBacklog(PlaybackBacklogEvent::new(
        env,
        PlaybackBacklogData {
            depth: u32::try_from(depth).unwrap_or(u32::MAX),
            rate,
            skipped_utt_ids,
        },
    ))
}

/// `forced` 的 IPC 取值。
pub const fn risk_str(r: ptt_core::state::RiskReason) -> &'static str {
    use ptt_core::state::RiskReason as R;
    match r {
        R::Number => "number",
        R::LengthRatio => "length_ratio",
        R::LowConfidence => "low_confidence",
        R::CrossTalk => "cross_talk",
        R::LangMismatch => "lang_mismatch",
        R::Discarded => "discarded",
    }
}

/// 关闭态一次性三选一面板（票 11）。
pub fn speak_off_prompt_event(env: Env, show: bool) -> UiOut {
    UiOut::SpeakOffPrompt(SpeakOffPromptEvent::new(env, SpeakOffPromptData { show }))
}

/// 确认窗请求（`engine` 让说话条标「系统翻译」，与 `ConfirmRequestData.engine` 同一口径）。
#[allow(clippy::too_many_arguments)]
pub fn confirm_request_event(
    env: Env,
    utt_id: u64,
    raw: String,
    translated: String,
    engine: Option<String>,
    forced: Option<ptt_core::state::RiskReason>,
    highlights: Vec<String>,
    extras: (Option<f64>, Option<String>, Option<f64>),
) -> UiOut {
    UiOut::ConfirmRequest(ConfirmRequestEvent::new(
        env,
        ConfirmRequestData {
            utt_id,
            raw,
            translated,
            engine,
            dir: "mine_to_peer".into(),
            forced: forced.map(|r| risk_str(r).to_string()),
            highlights,
            est_seconds: extras.0,
            voice: extras.1,
            rate: extras.2,
        },
    ))
}

pub fn confirm_backtranslation_event(env: Env, utt_id: u64, text: Option<String>) -> UiOut {
    UiOut::ConfirmBacktranslation(ConfirmBacktranslationEvent::new(
        env,
        ConfirmBacktranslationData { utt_id, text },
    ))
}

pub fn perm_changed_event(env: Env, kind: &str, state: &str) -> UiOut {
    UiOut::PermChanged(PermChangedEvent::new(
        env,
        PermChangedData {
            kind: kind.into(),
            state: state.into(),
        },
    ))
}

pub fn device_changed_event(
    env: Env,
    added: Vec<String>,
    removed: Vec<String>,
    default_in: Option<String>,
    default_out: Option<String>,
) -> UiOut {
    UiOut::DeviceChanged(DeviceChangedEvent::new(
        env,
        DeviceChangedData {
            added,
            removed,
            default_in,
            default_out,
        },
    ))
}

pub fn tap_caps_event(env: Env, c: ptt_platform::TapCaps) -> UiOut {
    UiOut::TapCaps(TapCapsEvent::new(
        env,
        crate::ipc_auto::TapCapsDto {
            tap_channels: c.tap_channels,
            mic_channels: c.mic_channels,
            probe_ok: c.probe_ok,
        },
    ))
}

pub fn power_note_event(env: Env, kind: &str, value: &str) -> UiOut {
    UiOut::Power(PowerEvent::new(
        env,
        PowerEventData {
            kind: kind.into(),
            value: value.into(),
        },
    ))
}

pub fn confirm_queue_event(env: Env, utt_id: Option<u64>, depth: u32) -> UiOut {
    UiOut::ConfirmQueue(ConfirmQueueEvent::new(
        env,
        ConfirmQueueData { utt_id, depth },
    ))
}

pub fn undo_window_event(env: Env, remaining_ms: u32) -> UiOut {
    UiOut::UndoWindow(UndoWindowEvent::new(env, UndoWindowData { remaining_ms }))
}

pub fn mic_ready_event(env: Env, ready: bool) -> UiOut {
    UiOut::MicReady(MicReadyEvent::new(env, MicReadyData { ready }))
}

pub fn audio_levels_event(env: Env, f: crate::speak::passthrough::levels::LevelsFrame) -> UiOut {
    UiOut::AudioLevels(AudioLevelsEvent::new(
        env,
        AudioLevelsData {
            mic_dbfs: f.mic_dbfs,
            out_dbfs: f.out_dbfs,
            voiced_recent: f.voiced_recent,
            sending: f.sending.into(),
        },
    ))
}

pub fn selftest_progress_event(env: Env, d: crate::selftest::SelftestProgressData) -> UiOut {
    UiOut::SelftestProgress(SelftestProgressEvent::new(env, d))
}

pub fn selftest_done_event(env: Env, d: crate::selftest::SelftestDoneData) -> UiOut {
    UiOut::SelftestDone(SelftestDoneEvent::new(env, d))
}

pub fn selftest_fix_event(env: Env, d: crate::selftest::SelftestFixData) -> UiOut {
    UiOut::SelftestFix(SelftestFixEvent::new(env, d))
}

pub fn mic_voiced_event(env: Env, voiced: bool, at_ms: i64) -> UiOut {
    UiOut::MicVoiced(MicVoicedEvent::new(env, MicVoicedData { voiced, at_ms }))
}

/// `sys_stats`（N-1050）：1Hz 采样，只在 e2e 钩子开启时由组合根驱动。
pub fn sys_stats_event(env: Env, d: SysStatsData) -> UiOut {
    UiOut::SysStats(SysStatsEvent::new(env, d))
}

pub fn passthrough_state_event(env: Env, s: crate::speak::passthrough::PassState) -> UiOut {
    UiOut::PassthroughState(PassthroughStateEvent::new(env, s.into()))
}

pub fn mute_state_event(env: Env, on: bool) -> UiOut {
    UiOut::MuteState(MuteStateEvent::new(env, MuteStateData { on }))
}

pub fn minutes_count_event(env: Env, session_id: i64, count: u32) -> UiOut {
    UiOut::MinutesCount(MinutesCountEvent::new(
        env,
        MinutesCountData { session_id, count },
    ))
}

pub fn record_changed_event(env: Env, d: RecordChangedData) -> UiOut {
    UiOut::RecordChanged(RecordChangedEvent::new(env, d))
}

/// 一句的终态（G19）：取消/撤回 → `pipeline_stage{stage, t_end, outcome}`。
pub fn stage_outcome_event(
    env: Env,
    chain: ChainTag,
    utt_id: u64,
    stage: &str,
    outcome: &str,
) -> UiOut {
    let ts = env.ts;
    UiOut::PipelineStage(PipelineStageEvent::new(
        env,
        PipelineStageData {
            chain,
            utt_id,
            stage: stage.into(),
            t_start: ts,
            t_end: Some(ts),
            outcome: Some(outcome.into()),
        },
    ))
}

pub fn speak_mode_state_event(env: Env, d: SpeakModeStateData) -> UiOut {
    UiOut::SpeakModeState(SpeakModeStateEvent::new(env, d))
}

pub fn disclosure_ask_event(env: Env) -> UiOut {
    UiOut::DisclosureAsk(DisclosureAskEvent::new(env, DisclosureAskData {}))
}

// ───────────── UiEvent 映射 ─────────────

/// 状态机 `UiEvent` → IPC 事件。返回 `None` = 该 `UiEvent` 不经此路径外发，原因：
/// - `SubtitleFinal` / `TranslationPending`：字幕正文在旁听 actor 手里，由 actor 发 `subtitle_final`；
/// - `BacklogLevel`：由旁听 actor 带全字段（prev/reason/q_*）发 `backlog_level`；
/// - `OutputLocked` / `OutputUnlocked`：`AppState::publish` 已发 `output_lock`；
/// - `ConfigApplied`：`set_config` 的返回值即确认，不发事件；
/// - `PerfWarning`：载荷（kind/value/hint）来自性能采样，状态机侧没有，由采样任务发 `perf_warning`。
///
/// `env` 只在确定要发时才调用（分配 seq）。
pub fn map_ui_event(chain: Chain, ev: &UiEvent, mut env: impl FnMut() -> Env) -> Option<UiOut> {
    let tag = match chain {
        Chain::Listen => ChainTag::Listen,
        Chain::Speak => ChainTag::Speak,
    };
    let playback = |state: &str, utt: u64, e: Env| {
        UiOut::Playback(PlaybackEvent::new(
            e,
            PlaybackData {
                state: state.into(),
                utt_id: utt,
            },
        ))
    };
    Some(match ev {
        UiEvent::HotkeyBusy { reason } => {
            use ptt_core::state::BusyReason;
            UiOut::HotkeyBusy(HotkeyBusyEvent::new(
                env(),
                HotkeyBusyData {
                    reason: match reason {
                        BusyReason::Processing => "processing",
                        BusyReason::AwaitConfirm => "await_confirm",
                        BusyReason::Muted => "muted",
                        BusyReason::Cancelled => "cancelled",
                        BusyReason::RoomMic => "room_mic",
                        BusyReason::RoomMicUnset => "room_mic_unset",
                        BusyReason::CloudConsent => "cloud_consent",
                        BusyReason::CloudDegraded => "cloud_degraded",
                    }
                    .into(),
                },
            ))
        }
        // 打断：朗读被停（`playback.stopped`）。
        UiEvent::Interrupted { utt_id } => playback("stopped", utt_id.0, env()),
        // 重播开始。
        UiEvent::Replayed { utt_id } => playback("start", utt_id.0, env()),
        // 试听开始/结束（S15）：与正常朗读共用 `playback` 的 ON AIR 指示。
        UiEvent::PreviewStarted { utt_id } => playback("start", utt_id.0, env()),
        UiEvent::PreviewEnded { utt_id } => playback("end", utt_id.0, env()),
        // 发言单次路终局失败（S4 / N-1121）：句子保留，界面据此出红色感叹号与“整句重发”。
        UiEvent::SpeakFailed {
            utt_id,
            code,
            retryable,
            stage,
        } => UiOut::SpeakFailed(SpeakFailedEvent::new(
            env(),
            SpeakFailedData {
                utt_id: utt_id.0,
                code: code.as_str().into(),
                retryable: *retryable,
                stage: (*stage).into(),
            },
        )),
        // 丢弃：确认阶段结束且不再往下走（`pipeline_stage` 的 `confirm` 阶段带 `t_end`）。
        UiEvent::Discarded { utt_id } | UiEvent::DiscardedForRerecord { utt_id } => {
            let rerecord = matches!(ev, UiEvent::DiscardedForRerecord { .. });
            let e = env();
            let ts = e.ts;
            UiOut::PipelineStage(PipelineStageEvent::new(
                e,
                PipelineStageData {
                    chain: tag,
                    utt_id: utt_id.0,
                    stage: "confirm".into(),
                    t_start: ts,
                    t_end: Some(ts),
                    // 确认窗口里丢弃 = 用户取消了这一句（G19）。
                    // 被“重录”顶替且已开始新录音 = `rerecord`：确认窗保持、内容切“正在录音…”（N-865）。
                    outcome: Some(if rerecord { "rerecord" } else { "cancelled" }.into()),
                },
            ))
        }
        UiEvent::NetworkStatus { online } => UiOut::Power(PowerEvent::new(
            env(),
            PowerEventData {
                kind: "network".into(),
                value: if *online { "online" } else { "offline" }.into(),
            },
        )),
        UiEvent::BackendSwitched { task, from, to } => UiOut::LlmStatus(LlmStatusEvent::new(
            env(),
            LlmStatusData {
                task: task.clone(),
                backend: to.clone(),
                state: "switched".into(),
                mode: "auto".into(),
                detail: Some(from.clone()),
                kind: None,
            },
        )),
        UiEvent::BreakerChanged { open } => UiOut::LlmStatus(LlmStatusEvent::new(
            env(),
            LlmStatusData {
                task: "translate".into(),
                backend: String::new(),
                state: if *open { "down" } else { "ok" }.into(),
                mode: "breaker".into(),
                detail: None,
                kind: None,
            },
        )),
        UiEvent::TtsSkipped { utt_id, reason } => tts_skipped_event(env(), utt_id.0, reason),
        // 票 15：一直说路事实（S5 / S7 / WC-5）。`half_discarded` 即 spec 里的 `HalfDiscarded`。
        UiEvent::MicLive => speak_mic_state_event(env(), "live"),
        UiEvent::MicFallback => speak_mic_state_event(env(), "fallback"),
        UiEvent::MicFailed => speak_mic_state_event(env(), "failed"),
        UiEvent::MicStopped => speak_mic_state_event(env(), "half_discarded"),
        // 票 16（WC-17）：首次真要送译音但同传箱麦克风没装 → 说话条安装卡。
        UiEvent::VirtualMicSetup => speak_mic_state_event(env(), "vmic_setup"),
        UiEvent::ConfirmQueue { depth, utt_id } => {
            confirm_queue_event(env(), utt_id.map(|u| u.0), *depth)
        }
        UiEvent::SubtitleFinal { .. }
        | UiEvent::TranslationPending { .. }
        | UiEvent::BacklogLevel(_)
        | UiEvent::OutputLocked
        | UiEvent::OutputUnlocked
        | UiEvent::SpeakMuteChanged { .. }
        | UiEvent::ConfigApplied
        | UiEvent::PerfWarning => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ptt_core::UtteranceId;

    #[test]
    fn live_mic_facts_map_to_speak_mic_state_event() {
        // 票 15：核心四个事实各映射成同一个 `speak_mic_state{state}`（前端唯一订阅源）。
        for (ev, want) in [
            (UiEvent::MicLive, "live"),
            (UiEvent::MicFallback, "fallback"),
            (UiEvent::MicFailed, "failed"),
            (UiEvent::MicStopped, "half_discarded"),
            (UiEvent::VirtualMicSetup, "vmic_setup"),
        ] {
            let mut seq = 0;
            let out = map_ui_event(Chain::Speak, &ev, || {
                seq += 1;
                Env {
                    seq,
                    chain: ChainTag::Speak,
                    gen: 0,
                    ts: 0,
                }
            })
            .expect("一直说事实要外发");
            match out {
                UiOut::SpeakMicState(e) => {
                    assert_eq!(e.kind, "speak_mic_state");
                    assert_eq!(e.data.state, want);
                }
                other => panic!("期望 speak_mic_state，得到 {other:?}"),
            }
        }
    }

    #[test]
    fn perf_warning_without_value_serializes_as_null_and_never_nan() {
        // AC-02：`aec_degraded` 没有数值；NaN 绝不出现在 JSON 里（旧 `diar_degraded` 的 NaN 也改 None）。
        let e = PerfWarningEvent::new(
            env(),
            PerfWarningData {
                kind: "aec_degraded".into(),
                value: None,
                threshold: None,
                hint: Some("hint".into()),
            },
        );
        let s = serde_json::to_string(&e).unwrap();
        assert!(!s.contains("NaN"), "{s}");
        let v: serde_json::Value = serde_json::from_str(&s).unwrap();
        assert!(v["data"]["value"].is_null(), "{s}");
        assert_eq!(v["data"]["kind"], "aec_degraded");
    }

    #[test]
    fn tts_listen_failed_event_is_sentence_scoped() {
        // `subtitle_listen` 失败只报这一句（字幕窗就地提示），消息体只带 utt_id，不带全局横幅字段。
        let UiOut::TtsListenFailed(e) = tts_listen_failed_event(env(), 42) else {
            panic!("期望 tts_listen_failed");
        };
        assert_eq!(e.kind, "tts_listen_failed");
        assert_eq!(e.data.utt_id, 42);
        let v = serde_json::to_value(&e).unwrap();
        // 序列化名是 `type`（serde rename），前端按此分发到 `tts_listen_failed` 监听。
        assert_eq!(v["type"], "tts_listen_failed");
        assert_eq!(v["data"]["utt_id"], 42);
    }

    #[test]
    fn patch_event_carries_status_done_and_failed() {
        use crate::listen::ports::{PatchStatus, Secret, SubtitleExtras};
        // 逃生口句最终失败的收尾 patch：status=failed、正文为空；其余 patch 仍是 done。
        let failed = patch_event(
            env(),
            SubtitlePatch {
                utt_id: 7,
                field: PatchField::Translated,
                text: Secret(String::new()),
                status: PatchStatus::Failed,
                speaker_uncertain: None,
                ext: SubtitleExtras::default(),
            },
        );
        let UiOut::SubtitlePatch(e) = failed else {
            panic!("期望 subtitle_patch");
        };
        assert_eq!(e.data.utt_id, 7);
        assert_eq!(e.data.field, "translated");
        assert_eq!(e.data.text, "");
        assert_eq!(e.data.status, "failed");
        let done = patch_event(
            env(),
            SubtitlePatch {
                utt_id: 8,
                field: PatchField::Translated,
                text: Secret("补上".into()),
                status: PatchStatus::Done,
                speaker_uncertain: None,
                ext: SubtitleExtras::default(),
            },
        );
        let UiOut::SubtitlePatch(e) = done else {
            panic!("期望 subtitle_patch");
        };
        assert_eq!(e.data.status, "done");
        assert_eq!(e.data.text, "补上");
    }

    #[test]
    fn pending_open_route_is_taken_once_and_latest_wins() {
        let p = PendingOpenRoute::default();
        assert_eq!(p.take(), None);
        p.set("settings/ai".into());
        p.set("settings/hotkeys".into());
        assert_eq!(p.take().as_deref(), Some("settings/hotkeys"));
        assert_eq!(p.take(), None); // 取走即清：重开主窗口不会重复导航
    }

    #[test]
    fn stage_outcome_is_optional_and_present_for_cancelled_and_undone() {
        // G19：正常阶段不带 outcome 字段（旧前端不受影响）；取消/撤回带。
        let plain = PipelineStageData {
            chain: ChainTag::Speak,
            utt_id: 1,
            stage: "tts".into(),
            t_start: 1,
            t_end: None,
            outcome: None,
        };
        assert!(serde_json::to_value(&plain)
            .unwrap()
            .get("outcome")
            .is_none());
        let UiOut::PipelineStage(e) =
            stage_outcome_event(env(), ChainTag::Speak, 9, "confirm", "undone")
        else {
            panic!("not a pipeline_stage");
        };
        assert_eq!(e.data.outcome.as_deref(), Some("undone"));
        assert!(e.data.t_end.is_some());
        let m = |ev: UiEvent| map_ui_event(Chain::Speak, &ev, env).unwrap();
        let UiOut::PipelineStage(d) = m(UiEvent::Discarded {
            utt_id: UtteranceId(3),
        }) else {
            panic!("not a pipeline_stage");
        };
        assert_eq!(d.data.outcome.as_deref(), Some("cancelled"));
        // N-865：被“重录”顶替且已开始新录音 → `rerecord`（同样带 confirm t_end，pending 照常清）。
        let UiOut::PipelineStage(d) = m(UiEvent::DiscardedForRerecord {
            utt_id: UtteranceId(3),
        }) else {
            panic!("not a pipeline_stage");
        };
        assert_eq!(d.data.outcome.as_deref(), Some("rerecord"));
        assert_eq!(d.data.stage, "confirm");
        assert!(d.data.t_end.is_some());
    }

    fn env() -> Env {
        Env {
            seq: 1,
            chain: ChainTag::Listen,
            gen: 2,
            ts: 100,
        }
    }

    #[test]
    fn listen_health_carries_translate_facts_only_when_non_default() {
        // B-P1-03：0/false 不序列化（老样例与老前端照旧）；断了才带事实。
        let plain = crate::listen::ports::ListenHealthEvent {
            kind: crate::quick::ListenHealth::Ok,
            since_ms: 0,
            tr_fail_streak: 0,
            translate_broken: false,
        };
        let UiOut::ListenHealth(p) = listen_health_event(env(), plain) else {
            panic!("not a listen_health");
        };
        let v = serde_json::to_value(&p.data).unwrap();
        assert!(v.get("tr_fail_streak").is_none());
        assert!(v.get("translate_broken").is_none());
        let broken = crate::listen::ports::ListenHealthEvent {
            kind: crate::quick::ListenHealth::Ok,
            since_ms: 0,
            tr_fail_streak: 2,
            translate_broken: true,
        };
        let UiOut::ListenHealth(b) = listen_health_event(env(), broken) else {
            panic!("not a listen_health");
        };
        let v = serde_json::to_value(&b.data).unwrap();
        assert_eq!(v["tr_fail_streak"], 2);
        assert_eq!(v["translate_broken"], true);
    }

    #[test]
    fn mapped_ui_events_cover_the_spec_table_and_skip_the_rest() {
        let u = UtteranceId(9);
        let m = |ev: UiEvent| map_ui_event(Chain::Speak, &ev, env);
        assert!(matches!(
            m(UiEvent::Interrupted { utt_id: u }),
            Some(UiOut::Playback(e)) if e.data.state == "stopped" && e.data.utt_id == 9
        ));
        assert!(matches!(
            m(UiEvent::Replayed { utt_id: u }),
            Some(UiOut::Playback(e)) if e.data.state == "start"
        ));
        assert!(matches!(
            m(UiEvent::Discarded { utt_id: u }),
            Some(UiOut::PipelineStage(e)) if e.data.stage == "confirm" && e.data.t_end.is_some()
        ));
        assert!(matches!(
            m(UiEvent::NetworkStatus { online: false }),
            Some(UiOut::Power(e)) if e.data.kind == "network" && e.data.value == "offline"
        ));
        assert!(matches!(
            m(UiEvent::BreakerChanged { open: true }),
            Some(UiOut::LlmStatus(e)) if e.data.state == "down"
        ));
        assert!(matches!(
            m(UiEvent::BackendSwitched { task: "translate".into(), from: "a".into(), to: "b".into() }),
            Some(UiOut::LlmStatus(e)) if e.data.state == "switched" && e.data.backend == "b"
        ));
        for skipped in [
            UiEvent::SubtitleFinal { utt_id: u },
            UiEvent::TranslationPending { utt_id: u },
            UiEvent::ConfigApplied,
            UiEvent::PerfWarning,
            UiEvent::OutputLocked,
            UiEvent::OutputUnlocked,
        ] {
            assert!(m(skipped.clone()).is_none(), "{skipped:?}");
        }
    }

    #[test]
    fn final_event_carries_relative_end_time_and_null_translation() {
        let UiOut::SubtitleFinal(e) = final_event(
            env(),
            SubtitleFinal {
                utt_id: 3,
                speaker: String::new(),
                speaker_uncertain: false,
                raw: crate::listen::ports::Secret("hi".into()),
                translated: None,
                same_lang: false,
                engine: None,
                ended_ago_ms: 420,
                interrupted: false,
                late: false,
                translation_pending: false,
                ext: Default::default(),
            },
        ) else {
            panic!("final");
        };
        assert_eq!(e.kind, "subtitle_final");
        assert_eq!(e.data.ended_ago_ms, 420);
        assert!(e.data.translated.is_none());
        assert_eq!(e.gen, 2);
    }
}
