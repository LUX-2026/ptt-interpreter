//! IPC 薄层（spec/ipc.md，T-0007 + W1 组合根接线）：命令与事件经 tauri-specta 注册并生成 `bindings.ts`。
//!
//! DTO 在此/`dto.rs` 镜像 `ptt-core` / `ptt-platform` 的类型（核心 crate 不依赖 specta/tauri）；
//! 业务未就绪的命令返回 `AppErrorDto`，`detail` 以 `not_ready:` 开头，前端据此识别。
//! 会话命令（session_start/end、listen_pause/resume、speak_cancel、panic_stop）在 `AppState` 里走状态机
//! （`composition::session::SessionCore`），状态变化经事件广播并驱动托盘；旁听/发言实际链路经
//! `composition::pipeline::PipelineHandle` 句柄（后续 agent 注入）。配置/诊断/用量命令在 `ipc_settings.rs`。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use ptt_core::{
    Action, AppError, Chain, Config, ErrorCode, Event as CoreEvent, Lang, Phase, UiEvent,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use specta::Type;
use specta_typescript::Typescript;
use tauri::{AppHandle, State};
use tauri_specta::{collect_commands, collect_events, Builder, Event};

use crate::composition::pipeline::SerialQueue;
use crate::composition::session::{Dispatch, SessionCore, SpeakObs};
use crate::composition::Services;
use crate::dto::{PhraseSent, ReplaySource, TtsReplayResult, UsageUpdateData};
use crate::ipc_events::{self, Env, RecordSetResultDto, RecordStateDto, UiOut};
use crate::speak::commands as speak_cmds;
use crate::speak::ports::{SinkKind, SpeakError};
use crate::speak::runtime::SpeakRuntime;
use crate::tray::TrayInputs;
use crate::windows::{self, WindowKind};

/// 契约版本（spec/ipc.md get_snapshot）；唯一真源在 `ptt_core::API_VERSION`，前端内置期望值。
pub use ptt_core::API_VERSION;

// ───────────── DTO ─────────────

/// 错误（spec/ipc.md AppError）。`buttons` 为按钮文案（≤2 个）；无错误码展示。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct AppErrorDto {
    pub code: String,
    pub user_message: String,
    pub buttons: Vec<String>,
    pub retryable: bool,
    pub detail: Option<String>,
}

impl From<AppError> for AppErrorDto {
    fn from(e: AppError) -> Self {
        AppErrorDto {
            code: e.code.as_str().to_string(),
            user_message: e.user_message().to_string(),
            buttons: e.buttons().iter().map(|s| (*s).to_string()).collect(),
            retryable: e.retryable(),
            detail: e.detail,
        }
    }
}

/// `quit_request` 的返回（P-03 / 票 27）：四路退出共用的判定结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct QuitDecisionDto {
    /// `quit` = 直接退出；`confirm` = 打开统一确认块。
    pub action: String,
    /// `record` / `speak_auto` / `speak_hold`（可同时含 record + speak_auto）。
    pub reasons: Vec<String>,
    /// WB-1：确认里追加「这次的字幕不会保存」。
    pub subtitle_notice: bool,
}

/// `quit_save` 的返回（P-04）：`done` 成功（随后退出）；`failed` 就地「没保存上」。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct QuitSaveResultDto {
    pub state: String,
    pub error: Option<AppErrorDto>,
}

/// `recovery_abnormal_get` 的返回（WD-5）：首页崩溃恢复行数据。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct RecoveryAbnormalDto {
    pub count: u32,
    pub at: i64,
    pub session_id: Option<i64>,
    /// 启动时是否因「崩溃前在记录」把运行恢复为开（GC-2）。
    pub run_restored: bool,
}

impl AppErrorDto {
    /// 后端能力尚未实现：用 E_INTERNAL + `not_ready:<命令名>`。
    pub fn not_ready(cmd: &str) -> Self {
        AppError::with_detail(ErrorCode::Internal, format!("not_ready:{cmd}")).into()
    }

    /// 含占位符文案的填充版（`E_TR_TIMEOUT` 的 `{X}`、`E_DISK_FULL` 的 `{X}` 等，见 spec/errors.md）。
    pub fn with_subs(code: ErrorCode, detail: Option<String>, subs: &[(&str, &str)]) -> Self {
        let e = match &detail {
            Some(d) => AppError::with_detail(code, d.clone()),
            None => AppError::new(code),
        };
        AppErrorDto {
            code: code.as_str().to_string(),
            user_message: e.user_message_with(subs),
            buttons: e.buttons().iter().map(|s| (*s).to_string()).collect(),
            retryable: e.retryable(),
            detail,
        }
    }

    /// 指定白话文案（不带占位符）：按钮与可重试性仍取错误码本身。
    pub fn with_user_message(code: ErrorCode, user_message: &str) -> Self {
        let e = AppError::new(code);
        AppErrorDto {
            code: code.as_str().to_string(),
            user_message: user_message.to_string(),
            buttons: e.buttons().iter().map(|s| (*s).to_string()).collect(),
            retryable: e.retryable(),
            detail: None,
        }
    }

    /// 带当前配置的错误：`E_TR_TIMEOUT` 的 `{X}` 填 `llm.tasks.translate.timeout_s`（夹 3..=60，默认 8）。
    pub fn for_code(code: ErrorCode, detail: Option<String>, cfg: &Config) -> Self {
        match code {
            ErrorCode::TrTimeout => {
                let secs = ptt_translate::tuning::translate_timeout(cfg)
                    .as_secs()
                    .to_string();
                Self::with_subs(code, detail, &[("X", &secs)])
            }
            _ => Self::with_subs(code, detail, &[]),
        }
    }

    /// 按链路填充：发言链路的 `E_TR_TIMEOUT` 填发言翻译的总预算秒数（不随 `timeout_s` 配置，那是旁听/其它任务的单次超时）；
    /// `E_TR_RATE` 的终态文案按链路给真实出口（默认句只描述退避重试窗口，见 spec/errors.md 注）。
    pub fn for_chain_code(chain: ptt_core::Chain, code: ErrorCode, cfg: &Config) -> Self {
        match (code, chain) {
            (ErrorCode::TrTimeout, ptt_core::Chain::Speak) => {
                let secs = ptt_translate::SpeakStreamPolicy::SPEAK
                    .budget_secs()
                    .to_string();
                Self::with_subs(code, None, &[("X", &secs)])
            }
            // 票 18：发言重试预算耗尽后不再自动重试，唯一出口是失败句红点手动重发。
            (ErrorCode::TrRate, ptt_core::Chain::Speak) => {
                Self::with_user_message(code, "翻译接口请求过多，这句没翻成；点红点重试")
            }
            // 旁听终态：该句标「这句没翻成」，后台按定时自动补译，成功后原位换译文。
            (ErrorCode::TrRate, ptt_core::Chain::Listen) => {
                Self::with_user_message(code, "翻译接口请求过多，稍后补齐译文")
            }
            _ => Self::for_code(code, None, cfg),
        }
    }

    /// `E_DISK_FULL`：`{X}` 填还差多少 GB（一位小数，向上取到 0.1）。
    pub fn disk_full(missing_gb: f64) -> Self {
        let gb = ((missing_gb.max(0.0) * 10.0).ceil() / 10.0).to_string();
        Self::with_subs(ErrorCode::DiskFull, None, &[("X", &gb)])
    }

    /// 被拒绝的操作（白话原因，不带错误码展示）：`detail=rejected:<标签>`。
    pub fn rejected(tag: &str, user_message: &str) -> Self {
        AppErrorDto {
            code: ErrorCode::Internal.as_str().to_string(),
            user_message: user_message.to_string(),
            buttons: Vec::new(),
            retryable: false,
            detail: Some(format!("rejected:{tag}")),
        }
    }

    /// 功能暂时用不了，但要白话告诉用户原因与下一步（不带错误码、不显示“还没准备好”）：
    /// `E_INTERNAL` 的既有按钮（导出诊断）+ `detail=unavailable:<标签>`。
    pub fn unavailable(tag: &str, user_message: &str) -> Self {
        let e = AppError::new(ErrorCode::Internal);
        AppErrorDto {
            code: ErrorCode::Internal.as_str().to_string(),
            user_message: user_message.to_string(),
            buttons: e.buttons().iter().map(|s| (*s).to_string()).collect(),
            retryable: e.retryable(),
            detail: Some(format!("unavailable:{tag}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ChainTag {
    Speak,
    Listen,
    Global,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum PhaseDto {
    Idle,
    Capturing,
    Locked,
    Recognizing,
    Translating,
    AwaitConfirm,
    Synthesizing,
    Holding,
    Outputting,
}

impl From<Phase> for PhaseDto {
    fn from(p: Phase) -> Self {
        match p {
            Phase::Idle => PhaseDto::Idle,
            Phase::Capturing => PhaseDto::Capturing,
            Phase::Locked => PhaseDto::Locked,
            Phase::Recognizing => PhaseDto::Recognizing,
            Phase::Translating => PhaseDto::Translating,
            Phase::AwaitConfirm => PhaseDto::AwaitConfirm,
            Phase::Synthesizing => PhaseDto::Synthesizing,
            Phase::Holding => PhaseDto::Holding,
            Phase::Outputting => PhaseDto::Outputting,
        }
    }
}

/// 两条链路当前状态（`chain` 事件字段之外的快照形态）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ChainsDto {
    pub listen: PhaseDto,
    pub speak: PhaseDto,
}

/// 两条链路当前的代际号（快照基线：前端据此初始化“丢弃 gen 更小的事件”的阈值，
/// 否则晚打开的窗口会把快照之前的旧 gen 事件当成有效）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct GensDto {
    pub listen: u32,
    pub speak: u32,
}

/// 启动同步快照（spec/ipc.md 最小子集；config/tier/perms/devices 待后续卡补齐，配置走 `get_config`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct Snapshot {
    pub api_version: u32,
    pub state: ChainsDto,
    /// 各链路代际号（spec/ipc.md 通用规则）。
    pub gen: GensDto,
    /// 事件序号基线：快照之后收到的 `seq <= seq` 的事件应丢弃。
    pub seq: u64,
    pub session_id: Option<u64>,
    /// 机型档位 "A"/"B"/"C"；骨架期尚未检测为 None（前端显示“未检测”）。
    pub tier: Option<String>,
}

/// 事件信封 + `state` 事件数据（spec/ipc.md：`{seq, chain, gen, ts, type, data}`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct StateData {
    pub chain: ChainTag,
    pub state: PhaseDto,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type, Event)]
#[tauri_specta(event_name = "state")]
pub struct StateEvent {
    pub seq: u64,
    pub chain: ChainTag,
    /// 该 chain 的代际号；前端丢弃 gen 小于当前的事件。
    pub gen: u32,
    pub ts: i64,
    #[serde(rename = "type")]
    pub kind: String,
    pub data: StateData,
}

/// `output_lock` 事件数据（一键全停后锁定/PTT 再按解除；横幅“已全部停止…按说话键恢复”）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct OutputLockData {
    pub locked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type, Event)]
#[tauri_specta(event_name = "output_lock")]
pub struct OutputLockEvent {
    pub seq: u64,
    pub chain: ChainTag,
    pub gen: u32,
    pub ts: i64,
    #[serde(rename = "type")]
    pub kind: String,
    pub data: OutputLockData,
}

/// `error` 事件（状态机 `ShowBanner`：通用错误横幅）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type, Event)]
#[tauri_specta(event_name = "error")]
pub struct ErrorEvent {
    pub seq: u64,
    pub chain: ChainTag,
    pub gen: u32,
    pub ts: i64,
    #[serde(rename = "type")]
    pub kind: String,
    pub data: AppErrorDto,
}

/// `usage_update` 事件（用量/预算快照；`global`，gen 恒 0）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type, Event)]
#[tauri_specta(event_name = "usage_update")]
pub struct UsageUpdateEvent {
    pub seq: u64,
    pub chain: ChainTag,
    pub gen: u32,
    pub ts: i64,
    #[serde(rename = "type")]
    pub kind: String,
    pub data: UsageUpdateData,
}

/// 修饰键展示名（热键规则用）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ModifierSetDto {
    pub ctrl: String,
    pub alt: String,
    pub shift: String,
    pub cmd: String,
}

/// 系统/会议软件保留键。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ReservedHotkeyDto {
    pub spec: String,
    pub why: String,
}

/// 热键平台规则（保留键与展示/朗读名）；前端唯一来源，票 bl-13。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct HotkeyRulesDto {
    pub reserved: Vec<ReservedHotkeyDto>,
    pub rejects_option_only: bool,
    pub glyphs: ModifierSetDto,
    pub words: ModifierSetDto,
    pub key_labels: std::collections::BTreeMap<String, String>,
    pub spoken_keys: std::collections::BTreeMap<String, String>,
}

impl From<ptt_platform::ModifierSet> for ModifierSetDto {
    fn from(m: ptt_platform::ModifierSet) -> Self {
        Self {
            ctrl: m.ctrl,
            alt: m.alt,
            shift: m.shift,
            cmd: m.cmd,
        }
    }
}

impl From<ptt_platform::HotkeyRules> for HotkeyRulesDto {
    fn from(r: ptt_platform::HotkeyRules) -> Self {
        Self {
            reserved: r
                .reserved
                .into_iter()
                .map(|e| ReservedHotkeyDto {
                    spec: e.spec,
                    why: e.why,
                })
                .collect(),
            rejects_option_only: r.rejects_option_only,
            glyphs: r.glyphs.into(),
            words: r.words.into(),
            key_labels: r.key_labels,
            spoken_keys: r.spoken_keys,
        }
    }
}

/// 平台能力（spec/platform-abstraction.md §4 的前端需要的子集）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct PlatformCapsDto {
    pub platform: String,
    pub needs_virtual_mic_driver: bool,
    pub permissions_required: Vec<String>,
    pub system_audio_perm_precheck: bool,
    pub supports_nonactivating_overlay: bool,
    pub overlay_hidden_from_capture: bool,
    /// "menu_bar" | "system_tray"
    pub tray_kind: String,
    pub modifier_ctrl_alt: String,
    pub secret_store_name: String,
    /// 热键的保留键与展示/朗读规则（前端不再写死 macOS 规则）。
    pub hotkey_rules: HotkeyRulesDto,
    /// 系统音频捕获能否排除本进程（影响旁听回声保护与“戴耳机”提示）。
    pub can_exclude_self_audio: bool,
    /// 能否按应用采集系统声音（「只翻译这些应用」，票 A6）。
    pub can_per_app_audio: bool,
    /// 能否检测虚拟麦被其他进程占用（未验证，见 platform-abstraction §4）。
    pub virtual_mic_in_use: bool,
    /// e2e 专用：自测抑制开关（spec/ipc/18-e2e-hooks.md 的 H6）。
    /// 为真时前端跳过页面进入的 `if_stale` 自动自测；发布构建（无 e2e-hooks 特性）恒为 `false`。
    pub e2e_no_selftest: bool,
}

fn snake<T: Serialize>(v: &T) -> String {
    serde_json::to_value(v)
        .ok()
        .and_then(|j| j.as_str().map(str::to_owned))
        .unwrap_or_default()
}

impl From<ptt_platform::PlatformCaps> for PlatformCapsDto {
    fn from(c: ptt_platform::PlatformCaps) -> Self {
        PlatformCapsDto {
            platform: snake(&c.platform),
            needs_virtual_mic_driver: c.needs_virtual_mic_driver,
            permissions_required: c.permissions_required.iter().map(snake).collect(),
            system_audio_perm_precheck: c.system_audio_perm_precheck,
            supports_nonactivating_overlay: c.supports_nonactivating_overlay,
            overlay_hidden_from_capture: c.overlay_hidden_from_capture,
            tray_kind: snake(&c.tray_kind),
            modifier_ctrl_alt: c.modifier_labels.ctrl_alt,
            secret_store_name: c.secret_store_name,
            hotkey_rules: c.hotkey_rules.into(),
            can_exclude_self_audio: c.can_exclude_self_audio,
            can_per_app_audio: c.can_per_app_audio,
            virtual_mic_in_use: c.virtual_mic_in_use,
            // 平台能力本身没有 e2e 概念；真值只在 `get_platform_caps` 里按钩子状态覆盖。
            e2e_no_selftest: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct ConfirmSendArgs {
    pub utt_id: u32,
    pub raw: Option<String>,
    pub translated: Option<String>,
    /// 本句音色覆盖：`fixed` | `system` | `pack:<声音包id>`；缺省/空 = 按设置（只影响这一句，不写配置）。
    pub voice: Option<String>,
    /// 本句语速覆盖（0.7–1.5，替换 `voice.speed`）；缺省 = 按设置。
    pub rate: Option<f64>,
}

// ───────────── 状态 ─────────────

fn tag_of(c: Chain) -> ChainTag {
    match c {
        Chain::Listen => ChainTag::Listen,
        Chain::Speak => ChainTag::Speak,
    }
}

#[derive(Debug)]
struct Inner {
    seq: u64,
    gen_listen: u32,
    gen_speak: u32,
    /// 已对外发布的相位（快照读它）；与 `session` 里状态机的相位同步，差异即产生 `state` 事件。
    listen: Phase,
    speak: Phase,
    session: SessionCore,
    /// 记录开始时刻（毫秒；`None` = 记录关）。
    record_since: Option<i64>,
    /// 全停前快照（G08）：全停时记下，恢复（⌃⌥X 再按/[恢复]/下一次说话键/打字发送）时一次还原后清掉。
    stop_prev: Option<StopPrev>,
    /// 上一次对外宣告的“活动中”（记录开 ∨ 翻译开 ∨ 字幕收听开，D57）。
    activity: bool,
    /// 发言确认队列镜像（票 14）：当前 ready 句与队尾深度（`tray_state.speak` 读）。
    speak_confirm_utt: Option<u64>,
    speak_confirm_depth: u32,
    /// 一直说送出失败（票 15 WD-2）：菜单栏图标留痕的事实源；重开一直说 / 降级 / 会话结束清除。
    speak_mic_failed: bool,
    /// 及时总结自动建的「总结」记录 id（WB-2，票 28）：记录开关关着，只做落库；没有它会随总结条目一起消失。
    summary_id: Option<u64>,
    /// 最近一次识别结果（非空 `AsrOk`）的墙钟毫秒；15 分钟无识别自动停记录（WB-14）。
    last_asr_ms: Option<i64>,
    /// 人不在场自动停记录留下的菜单栏事实痕迹（GE-2，仅 GD-2「都没有」落点）。
    record_stop_trace: Option<AwayReason>,
    /// 休眠/锁屏停过记录，等醒来/解锁后补一次「设备已重新检查，记录仍停止」。
    pending_resume: Option<AwayReason>,
    /// 本次运行是否已有定稿字幕内容（WB-1：退出 / 关运行告知「这次的字幕不会保存」）。
    subtitle_seen: bool,
    /// 退出保存握手（P-04）：`(op_id, done)`；同一 `op_id` 重试幂等。
    quit_save: Option<(u64, bool)>,
    /// 收尾写库失败、仍待重试结束的会话 id（D8）：`record_set{on:false}` / `quit_save` 重试时对同一场再收尾。
    pending_end: Option<u64>,
}

/// 人不在场 / 设备中断的原因（GE-2；休眠与锁屏共用同一处理与同一文案）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AwayReason {
    Idle,
    Locked,
    Sleep,
}

impl AwayReason {
    fn receipt_key(self) -> &'static str {
        match self {
            Self::Idle => "quick.toast.record_idle_stopped",
            Self::Locked | Self::Sleep => "quick.toast.record_locked_stopped",
        }
    }
    fn trace_reason(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Locked => "locked",
            Self::Sleep => "sleep",
        }
    }
}

/// 自动停记录回执落点（GD-2）：有字幕窗 → 字幕窗；只听 → 系统通知；都没有 → 菜单栏留痕。
/// 三种落点不叠加，只取第一个可用的。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceiptLane {
    Subtitle,
    SystemNotification,
    Tray,
}

/// 纯选择：GD-2 三分支。
pub fn receipt_lane(overlay_visible: bool, listening: bool) -> ReceiptLane {
    if overlay_visible {
        ReceiptLane::Subtitle
    } else if listening {
        ReceiptLane::SystemNotification
    } else {
        ReceiptLane::Tray
    }
}

impl Inner {
    fn gen_of(&self, c: Chain) -> u32 {
        match c {
            Chain::Listen => self.gen_listen,
            Chain::Speak => self.gen_speak,
        }
    }
    fn next_seq(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }
}

/// 待发送的事件（保持产生顺序，seq 在锁内分配）。
#[derive(Debug, Clone, PartialEq)]
pub enum Outbound {
    State(StateEvent),
    OutputLock(OutputLockEvent),
    Error(ErrorEvent),
    Usage(UsageUpdateEvent),
    /// 字幕/积压/语种提示/`UiEvent` 映射出的事件（见 `ipc_events`）。
    Ui(UiOut),
    /// 一行用户可见的反馈（`quick://toast`，字幕状态栏显示 3 秒）；不经 specta 事件信封（载荷 = `QuickToast`）。
    QuickToast(crate::quick::QuickToast),
    /// 只听（字幕窗不可见）时的一次系统通知（GD-2）；`key` 仅作节流键，`text` 为用户可见白话。
    PresenceNotice {
        key: &'static str,
        text: String,
    },
}

/// 一次操作的对外结果：要发的事件 + 托盘状态源。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Applied {
    pub events: Vec<Outbound>,
    pub tray: TrayInputs,
    /// 该次 `dispatch` 的事件是否被状态机受理（过期/非法状态下为 false）。其它操作恒 false，勿依赖。
    pub handled: bool,
}

/// 会话收尾结果：`(事件, 回执 已保存句数/时长秒, 写库错误, 被结束的会话 id)`（D8 / P-04 重试用）。
type SessionEndOutcome = (
    Applied,
    Option<(u32, u32)>,
    Option<ptt_store::StoreError>,
    Option<u64>,
);

/// 收尾写库重试成功后的结果：`(事件, 回执)`。
type EndRetryOutcome = (Applied, (u32, u32));

/// 应用状态：seq/gen/快照 + 会话状态机 + 全部服务（配置、会话库、链路句柄…）。
///
/// `Clone` 廉价（共享同一份内部状态与服务）：旁听 actor 的回灌/事件出口持有一份克隆（`listen::glue`）。
#[derive(Clone)]
pub struct AppState {
    inner: std::sync::Arc<Mutex<Inner>>,
    svc: std::sync::Arc<Services>,
    /// 链路调用的串行分发队列（见 `schedule_pipeline`）。
    queue: std::sync::Arc<SerialQueue>,
    /// 托盘「上一场会话」缓存（P2-24）：全表 `list_sessions` 只在过期/显式失效后做。
    /// 会话起止会显式失效（见 `session_start_noted` / `session_end_outcome` / `retry_pending_end`）；
    /// 其它改库路径（如历史删除）最多晚 [`TRAY_LAST_SESSION_TTL`] 反映。
    tray_cache: std::sync::Arc<Mutex<TrayLastSessionCache>>,
    /// 托盘状态构建次数（每次 dispatch 应只 +1；测试与诊断用）。
    tray_builds: std::sync::Arc<AtomicU64>,
    /// 托盘缓存真正做全表扫描的次数（测试用）。
    tray_last_session_scans: std::sync::Arc<AtomicU64>,
    /// 本会话用户点过「知道了」的横幅种类（票 133 MIC-5）：跨主窗重开有效，不落盘。
    dismissed_banners: std::sync::Arc<Mutex<std::collections::BTreeSet<String>>>,
}

/// 托盘「上一场会话」缓存的存活时间。短到用户无感，长到连续 dispatch 不再全表扫描。
const TRAY_LAST_SESSION_TTL: std::time::Duration = std::time::Duration::from_millis(1000);

#[derive(Default)]
struct TrayLastSessionCache {
    at: Option<std::time::Instant>,
    value: Option<crate::quick::LastSession>,
}

/// 全停前快照（`prev{mode,record,listen_visible}`，G08）。
#[derive(Debug, Clone, PartialEq)]
struct StopPrev {
    mode: ptt_core::SpeakMode,
    record: bool,
    listen_visible: bool,
}

fn mode_str(m: ptt_core::SpeakMode) -> &'static str {
    match m {
        ptt_core::SpeakMode::Off => "off",
        ptt_core::SpeakMode::Hold => "hold",
        ptt_core::SpeakMode::Auto => "auto",
    }
}

fn merge_applied(into: &mut Applied, more: Applied) {
    into.events.extend(more.events);
    into.tray = more.tray;
    into.handled |= more.handled;
}

/// 与一次分发绑定的会话起止通知（须与动作处于同一个串行顺序里）。
#[derive(Debug, Clone, Copy)]
enum PipelineExtra {
    None,
    /// 先 `session_started`，再配置/动作。
    Started(u64),
    /// 先配置/动作，再 `session_ended`。
    Ended(u64),
    /// 应用启动旁听常开：先 `live_started`，再配置/动作。
    Live,
}

/// 一次分发在串行队列里的凭据。
enum PipelineTurn {
    Queued {
        done: std::sync::mpsc::Receiver<()>,
        /// 会话收尾（`end_session`）的写库结果；D8 由 `record_set` 透传。
        result: EndResult,
    },
    Inline(Dispatch, PipelineExtra),
}

/// 分发线程回传写库收尾错误（`E_DB` / `E_DISK_FULL`）。
type EndResult = std::sync::Arc<Mutex<Option<ptt_store::StoreError>>>;

/// 实际把一次分发交给链路：（会话开始）→ 配置快照 → UI 事件（字幕先上屏）→ 动作（落库/朗读）→（会话结束）。
/// 返回会话收尾写库的错误（非 `Ended` / 成功 = `None`）。
fn deliver_to_pipeline(
    svc: &Services,
    d: &Dispatch,
    extra: PipelineExtra,
) -> Option<ptt_store::StoreError> {
    let mut end_err: Option<ptt_store::StoreError> = None;
    match extra {
        PipelineExtra::Started(id) => svc.pipeline.session_started(id),
        PipelineExtra::Live => svc.pipeline.live_started(),
        // 会话库收尾（含 no_save 会话的清除/VACUUM）在分发线程里做，不占状态锁（评审 P2 #10），
        // 且先于链路收尾（纪要等读库的动作看到的是已结束的会话）。
        PipelineExtra::Ended(id) => {
            let ended = svc
                .store
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .end_session(i64::try_from(id).unwrap_or(0), now_ms());
            if let Err(e) = &ended {
                // D8：写库收尾失败不吞（返回给 record_set / quit_save），仍继续停链路收尾。
                end_err = Some(e.clone());
            }
            let orphans = ended.unwrap_or_default();
            // no_save 会话清除的正文带走了音频路径：这些文件必须一并删（评审 P2 #5，否则成为孤儿文件）。
            if !orphans.is_empty() {
                let root = svc
                    .data_dir
                    .as_ref()
                    .map(|d| d.join(crate::composition::privacy_svc::AUDIO_DIR));
                let residual =
                    crate::composition::privacy_svc::delete_audio_files(root.as_deref(), &orphans);
                if !residual.is_empty() {
                    tracing::warn!(target: "ptt::app", count = residual.len(), "no_save audio cleanup incomplete");
                }
            }
            // 保留期清理（W-02）：到期历史/音频随每次会话结束顺带清（启动时另跑一次）；失败只记计数。
            // R-B6：放后台线程（到期会话多/文件多时不卡分发线程与 store 锁）；R-C2：此刻仍有会话在跑则不扫磁盘。
            let root = svc
                .data_dir
                .as_ref()
                .map(|d| d.join(crate::composition::privacy_svc::AUDIO_DIR));
            let (cfg, store) = (svc.config.get(), std::sync::Arc::clone(&svc.store));
            let active = svc.session_marker.load(Ordering::Relaxed) != 0;
            let job = move || {
                let r = crate::composition::startup::run_retention_sweep_shared(
                    &cfg,
                    root.as_deref(),
                    now_ms(),
                    active,
                    &store,
                );
                if !r.residual.is_empty() {
                    tracing::warn!(target: "ptt::app", count = r.residual.len(), "retention: audio cleanup incomplete");
                }
            };
            if std::thread::Builder::new()
                .name("ptt-retention".into())
                .spawn(job)
                .is_err()
            {
                tracing::warn!(target: "ptt::app", "retention: cannot spawn worker");
            }
        }
        PipelineExtra::None => {}
    }
    svc.pipeline.configure(&svc.config.get());
    if !d.ui.is_empty() {
        svc.pipeline.run_ui(&d.ui);
    }
    for chain in [Chain::Speak, Chain::Listen] {
        let acts: Vec<_> = d
            .pipeline_actions
            .iter()
            .filter(|(c, _)| *c == chain)
            .map(|(_, a)| a.clone())
            .collect();
        if !acts.is_empty() {
            svc.pipeline.run_actions(chain, &acts);
        }
    }
    if let PipelineExtra::Ended(id) = extra {
        svc.pipeline.session_ended(id);
    }
    end_err
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}

pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

impl AppState {
    /// 全内存装配（测试 / 目录不可用降级）。
    pub fn new() -> Self {
        Self::with_services(Services::in_memory())
    }

    pub fn with_services(svc: Services) -> Self {
        AppState {
            inner: std::sync::Arc::new(Mutex::new(Inner {
                seq: 0,
                gen_listen: 0,
                gen_speak: 0,
                listen: Phase::Idle,
                speak: Phase::Idle,
                session: SessionCore::new(),
                record_since: None,
                stop_prev: None,
                activity: false,
                speak_confirm_utt: None,
                speak_confirm_depth: 0,
                speak_mic_failed: false,
                summary_id: None,
                last_asr_ms: None,
                record_stop_trace: None,
                pending_resume: None,
                subtitle_seen: false,
                quit_save: None,
                pending_end: None,
            })),
            svc: std::sync::Arc::new(svc),
            queue: std::sync::Arc::new(SerialQueue::new()),
            tray_cache: std::sync::Arc::new(Mutex::new(TrayLastSessionCache::default())),
            tray_builds: std::sync::Arc::new(AtomicU64::new(0)),
            tray_last_session_scans: std::sync::Arc::new(AtomicU64::new(0)),
            dismissed_banners: std::sync::Arc::new(Mutex::new(std::collections::BTreeSet::new())),
        }
    }

    pub fn services(&self) -> &Services {
        &self.svc
    }

    /// 本会话把某类横幅「知道了」收起（票 133 MIC-5）：不落盘，关闭主窗再打开仍有效。
    pub fn dismiss_banner(&self, kind: &str) {
        self.dismissed_banners
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(kind.to_string());
    }

    /// 该类横幅本会话是否已被「知道了」收起。
    pub fn banner_dismissed(&self, kind: &str) -> bool {
        self.dismissed_banners
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(kind)
    }

    /// 托盘「上一场已保存会话」（FT-106）：缓存命中（≤1s）直接返回，避免每次 dispatch 全表扫描。
    pub(crate) fn cached_last_session(&self) -> Option<crate::quick::LastSession> {
        let now = std::time::Instant::now();
        {
            let g = self
                .tray_cache
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if let Some(at) = g.at {
                if now.duration_since(at) < TRAY_LAST_SESSION_TTL {
                    return g.value;
                }
            }
        }
        let value = {
            let store = self
                .svc
                .store
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            store
                .list_sessions()
                .into_iter()
                .filter(|s| !s.no_save)
                .filter_map(|s| s.ended_at.map(|at| (at, s.id)))
                .max()
                .map(|(ended_at, id)| crate::quick::LastSession { id, ended_at })
        };
        self.tray_last_session_scans.fetch_add(1, Ordering::Relaxed);
        let mut g = self
            .tray_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        g.at = Some(now);
        g.value = value;
        value
    }

    /// 会话库可能变了（开始/结束/历史删除）：下次托盘构建重新取「上一场会话」。
    pub(crate) fn invalidate_tray_cache(&self) {
        let mut g = self
            .tray_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        g.at = None;
    }

    /// 每次托盘状态构建 +1（测试断言「一次 dispatch 只构建一次」）。
    pub(crate) fn count_tray_build(&self) {
        self.tray_builds.fetch_add(1, Ordering::Relaxed);
    }

    #[cfg(test)]
    pub(crate) fn tray_build_count(&self) -> u64 {
        self.tray_builds.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(crate) fn tray_last_session_scan_count(&self) -> u64 {
        self.tray_last_session_scans.load(Ordering::Relaxed)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn snapshot(&self) -> Snapshot {
        let g = self.lock();
        Snapshot {
            api_version: API_VERSION,
            state: ChainsDto {
                listen: g.listen.into(),
                speak: g.speak.into(),
            },
            gen: GensDto {
                listen: g.gen_listen,
                speak: g.gen_speak,
            },
            seq: g.seq,
            session_id: g.session.session_id(),
            tier: None,
        }
    }

    /// 发言确认队列镜像（票 14）：当前 ready 句与当前句之外还在等待确认的句数。
    pub fn set_speak_confirm(&self, utt_id: Option<u64>, depth: u32) {
        let mut g = self.lock();
        g.speak_confirm_utt = utt_id;
        g.speak_confirm_depth = depth;
    }

    /// 读发言确认队列镜像（`(utt_id, depth)`）。
    pub fn speak_confirm(&self) -> (Option<u64>, u32) {
        let g = self.lock();
        (g.speak_confirm_utt, g.speak_confirm_depth)
    }

    /// 一直说送出失败的图标留痕（票 15 WD-2）：`tray_state.speak.mic_failed` 读它。
    pub fn set_speak_mic_failed(&self, failed: bool) {
        self.lock().speak_mic_failed = failed;
    }

    pub fn speak_mic_failed(&self) -> bool {
        self.lock().speak_mic_failed
    }

    /// 旁听链在途句数（已送识别、尚未出字幕）：`tray_state.phase` 用它把「旁听中」推进到「翻译中」。
    pub fn listen_inflight(&self) -> u32 {
        self.lock().session.listen_inflight()
    }

    /// 记录一次链路状态变化并生成待发送的 `state` 事件（seq 全局单调递增）。
    ///
    /// 直接改“已发布相位”的占位入口：会话命令与后续 actor 请走 [`AppState::dispatch`]（经状态机），
    /// 否则下一次分发会把状态机相位当作真值重新发布。
    pub fn apply_phase(&self, chain: Chain, phase: Phase, detail: Option<String>) -> StateEvent {
        let mut g = self.lock();
        Self::state_event(&mut g, chain, phase, detail)
    }

    fn state_event(
        g: &mut Inner,
        chain: Chain,
        phase: Phase,
        detail: Option<String>,
    ) -> StateEvent {
        match chain {
            Chain::Listen => g.listen = phase,
            Chain::Speak => g.speak = phase,
        }
        let seq = g.next_seq();
        let tag = tag_of(chain);
        StateEvent {
            seq,
            chain: tag,
            gen: g.gen_of(chain),
            ts: now_ms(),
            kind: "state".into(),
            data: StateData {
                chain: tag,
                state: phase.into(),
                detail,
            },
        }
    }

    /// 取消/会话结束等使该链路过期事件失效：代际号 +1。
    pub fn bump_gen(&self, chain: Chain) {
        let mut g = self.lock();
        match chain {
            Chain::Listen => g.gen_listen += 1,
            Chain::Speak => g.gen_speak += 1,
        }
    }

    /// 把一次状态机分发的结果落成对外事件：代际号 → 相位差异 → 输出锁定 → 错误横幅（顺序固定）。
    fn publish(&self, g: &mut Inner, d: &Dispatch) -> Vec<Outbound> {
        let mut out = Vec::new();
        for c in &d.gen_bumps {
            match c {
                Chain::Listen => g.gen_listen += 1,
                Chain::Speak => g.gen_speak += 1,
            }
        }
        for chain in [Chain::Listen, Chain::Speak] {
            let now = g.session.phase(chain);
            let published = match chain {
                Chain::Listen => g.listen,
                Chain::Speak => g.speak,
            };
            if now != published {
                out.push(Outbound::State(Self::state_event(g, chain, now, None)));
            }
        }
        for (chain, ev) in &d.ui {
            let locked = match ev {
                UiEvent::OutputLocked => true,
                UiEvent::OutputUnlocked => false,
                other => {
                    // 其余 UiEvent 按 spec/ipc.md「UiEvent 事件名映射」外发（无映射的返回 None）。
                    if let Some(u) =
                        ipc_events::map_ui_event(*chain, other, || Self::env_of(g, *chain))
                    {
                        out.push(Outbound::Ui(u));
                    }
                    continue;
                }
            };
            let seq = g.next_seq();
            out.push(Outbound::OutputLock(OutputLockEvent {
                seq,
                chain: tag_of(*chain),
                gen: g.gen_of(*chain),
                ts: now_ms(),
                kind: "output_lock".into(),
                data: OutputLockData { locked },
            }));
        }
        if !d.banners.is_empty() {
            let cfg = self.svc.config.get();
            for (chain, code) in &d.banners {
                self.svc
                    .error_counts
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .record(*code);
                let seq = g.next_seq();
                out.push(Outbound::Error(ErrorEvent {
                    seq,
                    chain: tag_of(*chain),
                    gen: g.gen_of(*chain),
                    ts: now_ms(),
                    kind: "error".into(),
                    // `{X}` 类占位符按当前配置填（E_TR_TIMEOUT 的秒数随 `llm.tasks.translate.timeout_s`）；
                    // 发言链路的翻译是“流式 + 降级重试、总预算封顶”，用户实际等待的上限是那个预算（N-744）。
                    data: AppErrorDto::for_chain_code(*chain, *code, &cfg),
                }));
            }
        }
        out
    }

    /// 非链路绑定的错误事件（`chain=global`，gen 恒 0）：热键冲突、TTS 降级等。
    /// 同时计入错误码计数（诊断包）。`detail` 只放固定标签，不含文本/路径。
    pub fn error_out(&self, code: ErrorCode, detail: Option<&str>) -> Outbound {
        let cfg = self.svc.config.get();
        self.svc
            .error_counts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .record(code);
        // "没声音没字幕"类错误 → 静默自测一次（同因 10 分钟 ≤ 1 次，G27）；异步上报，不在本锁内求锁。
        if let (Some(t), Some(cause)) = (
            self.svc.auto_selftest.get(),
            crate::selftest::trigger::error_cause(code.as_str()),
        ) {
            t.post(crate::selftest::trigger::Source::Error(cause.to_string()));
        }
        let mut g = self.lock();
        let seq = g.next_seq();
        Outbound::Error(ErrorEvent {
            seq,
            chain: ChainTag::Global,
            gen: 0,
            ts: now_ms(),
            kind: "error".into(),
            data: AppErrorDto::for_code(code, detail.map(str::to_string), &cfg),
        })
    }

    /// `global` 事件（gen 恒 0，前端不过滤）：分配信封并构造待发送事件。
    pub fn global_out(&self, f: impl FnOnce(Env) -> UiOut) -> Outbound {
        let mut g = self.lock();
        let seq = g.next_seq();
        Outbound::Ui(f(Env {
            seq,
            chain: ChainTag::Global,
            gen: 0,
            ts: now_ms(),
        }))
    }

    /// 分配一个事件信封（seq 在锁内单调递增，gen 取该链路当前代际）。
    fn env_of(g: &mut Inner, chain: Chain) -> Env {
        let seq = g.next_seq();
        Env {
            seq,
            chain: tag_of(chain),
            gen: g.gen_of(chain),
            ts: now_ms(),
        }
    }

    /// 旁听 actor 的事件出口用：分配信封并构造待发送事件。
    pub fn ui_out(&self, chain: Chain, f: impl FnOnce(Env) -> UiOut) -> Outbound {
        let mut g = self.lock();
        Outbound::Ui(f(Self::env_of(&mut g, chain)))
    }

    /// 锁释放后把动作交给实际链路（按链路分组，保持组内顺序）。
    /// 顺序：配置快照 → UI 事件（字幕先上屏）→ 动作（落库/朗读）。
    ///
    /// 评审 P2 #9：多线程（热键/命令/actor 回灌）并发调用时，“锁内步进 → 锁外交付”的顺序会被打乱。
    /// 现在 [`Self::schedule_pipeline`] 在**持状态锁时**入串行队列（交付顺序 = 状态机步进顺序），
    /// [`Self::finish_pipeline`] 在释放状态锁后等待交付完成（调用返回时动作已交付，语义不变）。
    fn schedule_pipeline(&self, d: &Dispatch, extra: PipelineExtra) -> PipelineTurn {
        if self.queue.on_worker() {
            // 链路句柄里同步重入：就地执行（不能排到自己后面等自己）。
            return PipelineTurn::Inline(d.clone(), extra);
        }
        let (svc, d2) = (std::sync::Arc::clone(&self.svc), d.clone());
        let result: EndResult = std::sync::Arc::new(Mutex::new(None));
        let slot = std::sync::Arc::clone(&result);
        match self.queue.submit(move || {
            let err = deliver_to_pipeline(&svc, &d2, extra);
            *slot.lock().unwrap_or_else(PoisonError::into_inner) = err;
        }) {
            Ok(done) => PipelineTurn::Queued { done, result },
            Err(_) => PipelineTurn::Inline(d.clone(), extra),
        }
    }

    /// 等待分发完成；返回会话收尾写库错误（若有）。
    fn finish_pipeline(&self, turn: PipelineTurn) -> Option<ptt_store::StoreError> {
        match turn {
            PipelineTurn::Queued { done, result } => {
                SerialQueue::wait(&done);
                result.lock().unwrap_or_else(PoisonError::into_inner).take()
            }
            PipelineTurn::Inline(d, extra) => deliver_to_pipeline(&self.svc, &d, extra),
        }
    }

    fn applied(&self, g: &Inner, events: Vec<Outbound>) -> Applied {
        Applied {
            events,
            tray: g.session.tray_inputs(),
            handled: false,
        }
    }

    /// 给**旁听**链路的状态机一个事件（旁听 actor 把识别、翻译、采集结果回灌时用）。
    ///
    /// 发言链路不经这里：它的状态机在发言 actor 里（FT-72），要给它事件用 [`Self::broadcast_event`]（外部事件）
    /// 或 `speak::commands`（用户操作）；对 `Chain::Speak` 调用本函数是编程错误，记一条警告并忽略。
    pub fn dispatch(&self, chain: Chain, ev: CoreEvent) -> Applied {
        if chain == Chain::Speak {
            tracing::warn!(target: "ptt::app", "dispatch on speak chain ignored (speak actor is authoritative)");
            return self.dispatch_none();
        }
        let cfg = self.svc.config.get();
        let is_speech = matches!(&ev, CoreEvent::AsrOk { text, .. } if !text.trim().is_empty());
        let (mut applied, handled, turn) = {
            let mut g = self.lock();
            // WB-14：15 分钟无识别计时以识别结果为准（空识别不算“有声音”）。
            if is_speech {
                g.last_asr_ms = Some(now_ms());
            }
            let d = g.session.dispatch(chain, ev, &cfg.step_cfg());
            let events = self.publish(&mut g, &d);
            let turn = self.schedule_pipeline(&d, PipelineExtra::None);
            (self.applied(&g, events), d.handled, turn)
        };
        applied.handled = handled;
        self.finish_pipeline(turn);
        applied
    }

    fn new_session_row(cfg: &Config) -> ptt_store::NewSession {
        ptt_store::NewSession {
            started_at: now_ms(),
            preset: cfg.get_str("preset").unwrap_or("careful").to_string(),
            // 档位检测未接线：先记 B（中档），接入 capability 实测后改读实测档位。
            tier: ptt_store::Tier::B,
            peer_lang: cfg.get_str("lang.peer").unwrap_or("en").to_string(),
            my_lang: cfg.get_str("lang.mine").unwrap_or("zh").to_string(),
            title: None,
            no_save: cfg.get_bool("privacy.no_save_session").unwrap_or(false),
        }
    }

    /// 开始会话：建库行（按保留策略）→ 状态机 `SessionStart` → 通知链路。返回会话 id。
    /// 已有会话时返回 E_INTERNAL(`session_already_active`)，且不建库行。
    pub fn session_start(&self) -> Result<(u64, Applied), AppError> {
        self.session_start_noted().map(|(id, a, _)| (id, a))
    }

    /// 同 [`Self::session_start`]，另返回 `scene_on_start` 的套用结果（`quick_run{cmd.session.start}` 用它写一行反馈）。
    ///
    /// `scene_on_start` 在**会话状态机启动之前**套用（偏离卡里“session_start 后”的字面顺序，见 TASKS T-0048 完成记录）：
    /// 这样 `listen.enabled`/`speak.trigger` 等键对**本场**立即生效；场景的撤销回执 10 秒内仍可用。
    pub fn session_start_noted(
        &self,
    ) -> Result<(u64, Applied, crate::quick_run::OnStart), AppError> {
        if self.lock().session.session_id().is_some() {
            return Err(AppError::internal("session_already_active"));
        }
        // D57：`scene_on_start` 在应用启动（`listen_boot`）时套用；已常开则记录开始不再套用（旧路径未 boot 时保持原行为）。
        let (note, pre) = if self.lock().session.live() {
            (crate::quick_run::OnStart::None, self.dispatch_none())
        } else {
            self.apply_scene_on_start()
        };
        let cfg = self.svc.config.get();
        // 建库行（可能含保留策略清理，磁盘 I/O）放在状态锁之外（评审 P2 #10）；
        // 进锁后若被并发抢先开了会话，状态机拒绝并回滚这一行。
        let row_id = {
            let mut store = self
                .svc
                .store
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let policy = ptt_store::retention::RetentionPolicy::from_config(&cfg);
            ptt_store::retention::create_session_with_policy(
                &mut **store,
                &policy,
                Self::new_session_row(&cfg),
            )
            .map_err(|e| AppError::with_detail(ErrorCode::Db, format!("{e}")))?
        };
        let (id, mut applied, turn) = {
            let mut g = self.lock();
            if g.session.session_id().is_some() {
                let _ = self
                    .svc
                    .store
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .delete_session(row_id);
                return Err(AppError::internal("session_already_active"));
            }
            let id = u64::try_from(row_id).unwrap_or(0);
            let d = match g.session.session_start(&cfg, id) {
                Ok(d) => d,
                Err(e) => {
                    // 状态机拒绝（并发抢先开了会话）：回滚库行。
                    let _ = self
                        .svc
                        .store
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .delete_session(row_id);
                    return Err(e);
                }
            };
            self.svc.session_marker.store(id, Ordering::Relaxed);
            // N-1181：开新场 = 重新计「本次运行」，旧场字幕不再算未保存。
            g.subtitle_seen = false;
            let mut events = self.publish(&mut g, &d);
            let since = now_ms();
            g.record_since = Some(since);
            // WB-14：新记录从开始时刻重新计 15 分钟。
            g.last_asr_ms = Some(since);
            // GE-2：用户显式开始新记录，自动停留下的痕迹与待补回执一并清掉。
            g.record_stop_trace = None;
            g.pending_resume = None;
            events.push(Self::record_event(
                &mut g,
                true,
                Some(id),
                Some(since),
                Some(0),
                None,
            ));
            let turn = self.schedule_pipeline(&d, PipelineExtra::Started(id));
            (id, self.applied(&g, events), turn)
        };
        self.finish_pipeline(turn);
        self.refresh_activity();
        // 新会话行/保留策略清理都可能改变「上一场已保存会话」，托盘缓存立即失效。
        self.invalidate_tray_cache();
        // 开会前套用场景产生的事件（配置变化、`scene_changed` 含回执）排在会话事件之前。
        if !pre.events.is_empty() {
            let mut events = pre.events;
            events.append(&mut applied.events);
            applied.events = events;
        }
        Ok((id, applied, note))
    }

    /// 结束会话（幂等；无会话返回空结果）。同时用于“会议中确认退出”。
    /// 退出时也会收掉自动建的「总结」记录（WB-2），让它正常结束并留在历史里。
    pub fn session_end(&self) -> Applied {
        let (mut applied, _) = self.session_end_receipt();
        let stopped = self.summary_record_stop();
        applied.events.extend(stopped.events);
        // 收尾与「总结」记录结束都会改「上一场已保存会话」。
        self.invalidate_tray_cache();
        applied
    }

    /// 同 [`Self::session_end`]，另返回回执（`(已保存句数, 时长秒)`；原本就没有记录 → `None`）。
    /// 回执在库收尾**之前**取（`no_save` 记录收尾会清正文），并写 `state.json` 的 `record.last_receipt`。
    pub fn session_end_receipt(&self) -> (Applied, Option<(u32, u32)>) {
        let (applied, receipt, _, _) = self.session_end_outcome();
        (applied, receipt)
    }

    /// 同 [`Self::session_end_receipt`]，另返回会话收尾写库的错误与被结束的会话 id（D8 / P-04 重试用）。
    fn session_end_outcome(&self) -> SessionEndOutcome {
        let cfg = self.svc.config.get();
        let before = {
            let g = self.lock();
            g.session
                .session_id()
                .map(|id| (id, g.record_since.unwrap_or_else(now_ms)))
        };
        let receipt = before.map(|(id, since)| {
            let count = self
                .svc
                .store
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .list_utterances(i64::try_from(id).unwrap_or(0))
                .len();
            let secs = (now_ms() - since).max(0) / 1000;
            (
                u32::try_from(count).unwrap_or(u32::MAX),
                u32::try_from(secs).unwrap_or(u32::MAX),
            )
        });
        let (mut applied, turn, ended) = {
            let mut g = self.lock();
            let ended = g.session.session_id();
            let d = g.session.session_end(&cfg);
            // 票 15（WD-2）：会话结束，一直说的失败留痕随之收掉（下个会话从干净图标开始）。
            g.speak_mic_failed = false;
            // N-1317：刚结束的会话交给发言落库的排队句（`drain`），见 `AppSpeakEvents::persist_text`。
            // 票 05：无会话（`prev == 0`）时也要写回 0，清掉上一次会话的残留 id；
            // 否则之后到达的排队句会被归到错误的旧会话。
            let prev = self.svc.session_marker.swap(0, Ordering::Relaxed);
            self.svc.drain_session.store(prev, Ordering::Relaxed);
            let events = self.publish(&mut g, &d);
            let extra = ended.map_or(PipelineExtra::None, PipelineExtra::Ended);
            let turn = self.schedule_pipeline(&d, extra);
            (self.applied(&g, events), turn, ended)
        };
        let end_err = self.finish_pipeline(turn);
        // 会话结束（成功或失败重试中）都会改变「上一场已保存会话」的候选集。
        self.invalidate_tray_cache();
        // 写库收尾成功才算记录结束（D8：失败不返回假回执、不把记录标成已结束）。
        if end_err.is_none() {
            if let Some(id) = ended {
                let mut g = self.lock();
                g.record_since = None;
                // N-1181：本场字幕已随记录保存，退出时不再提示「字幕不会保存」。
                g.subtitle_seen = false;
                let (c, s) = receipt.unwrap_or((0, 0));
                let ev = Self::record_event(&mut g, false, Some(id), None, Some(c), Some(s));
                applied.events.push(ev);
                applied.tray = g.session.tray_inputs();
            }
        }
        // D8：收尾写库失败 → 记住这场，供 `record_set{on:false}` / `quit_save` 用同一会话重试。
        {
            let mut g = self.lock();
            match (end_err.is_some(), ended) {
                (true, Some(id)) => g.pending_end = Some(id),
                (false, _) => g.pending_end = None,
                _ => {}
            }
        }
        // 会话结束：把 `quick_mru` 写盘（防抖写入的收尾，避免丢最近一次使用）。
        self.svc.quick.flush();
        if end_err.is_none() {
            if let Some((c, s)) = receipt {
                self.svc.ui_state.write_record_receipt(c, s, now_ms());
            }
        }
        self.refresh_activity();
        (applied, receipt, end_err, ended)
    }

    /// 收尾写库失败后重试（D8）：对同一场再写一次库；成功才广播 `record_changed(on=false)` 并写回执。
    /// 没有待重试的场 → `Ok(None)`；仍失败 → `Err`（继续留在失败态）。
    fn retry_pending_end(&self) -> Result<Option<EndRetryOutcome>, AppError> {
        let Some(sid) = self.lock().pending_end else {
            return Ok(None);
        };
        let receipt = self.record_receipt_for(sid);
        let r = self
            .svc
            .store
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .end_session(i64::try_from(sid).unwrap_or(0), now_ms());
        r.map_err(|e| crate::quit::map_store_error(&e))?;
        self.svc
            .ui_state
            .write_record_receipt(receipt.0, receipt.1, now_ms());
        // 重试收尾成功：这一场成为新的「上一场已保存会话」。
        self.invalidate_tray_cache();
        let applied = {
            let mut g = self.lock();
            g.record_since = None;
            g.pending_end = None;
            // N-1181：重试收尾成功 = 记录已保存，字幕事实复位。
            g.subtitle_seen = false;
            let ev = Self::record_event(
                &mut g,
                false,
                Some(sid),
                None,
                Some(receipt.0),
                Some(receipt.1),
            );
            self.applied(&g, vec![ev])
        };
        self.minutes_capture_sync();
        Ok(Some((applied, receipt)))
    }

    /// `record_changed` 事件（global 链，gen 恒 0）。
    fn record_event(
        g: &mut Inner,
        on: bool,
        id: Option<u64>,
        since_ms: Option<i64>,
        count: Option<u32>,
        duration_s: Option<u32>,
    ) -> Outbound {
        let seq = g.next_seq();
        Outbound::Ui(ipc_events::record_changed_event(
            Env {
                seq,
                chain: ChainTag::Global,
                gen: 0,
                ts: now_ms(),
            },
            ipc_events::RecordChangedData {
                on,
                record_id: id,
                since_ms,
                count,
                duration_s,
            },
        ))
    }

    /// 应用启动：起旁听常开（内存态，不建库行）并套用 `scene_on_start`（D57）。幂等；返回需要广播的事件。
    pub fn listen_boot(&self) -> Applied {
        if self.lock().session.live() {
            self.minutes_capture_sync();
            return self.dispatch_none();
        }
        let (_, pre) = self.apply_scene_on_start();
        let cfg = self.svc.config.get();
        let (mut applied, turn) = {
            let mut g = self.lock();
            let d = g.session.listen_boot(&cfg);
            let events = self.publish(&mut g, &d);
            let turn = self.schedule_pipeline(&d, PipelineExtra::Live);
            (self.applied(&g, events), turn)
        };
        self.finish_pipeline(turn);
        if !pre.events.is_empty() {
            let mut events = pre.events;
            events.append(&mut applied.events);
            applied.events = events;
        }
        self.refresh_activity();
        // WB-2（票 28）：旁听已常开且及时总结开着、又没有记录 → 自动建「总结」记录。
        self.minutes_capture_sync();
        applied
    }

    /// “记录”开关（G07 唯一入口）：开 → 建库行并开始落库；关 → 回执。已开再开 / 已关再关幂等。
    pub fn record_set(&self, on: bool) -> Result<(RecordSetResultDto, Applied), AppError> {
        if on {
            let existing = self.lock().session.session_id();
            if let Some(id) = existing {
                return Ok((
                    RecordSetResultDto {
                        record_id: Some(id),
                        count: None,
                        duration_s: None,
                    },
                    self.dispatch_none(),
                ));
            }
            // 用户显式开记录：先收掉自动建的「总结」记录，让本场只有一条来源为 record 的真实记录。
            let _ = self.summary_record_stop();
            let (id, a) = self.session_start()?;
            Ok((
                RecordSetResultDto {
                    record_id: Some(id),
                    count: None,
                    duration_s: None,
                },
                a,
            ))
        } else {
            // GE-2：用户显式停记录，自动停留下的痕迹与待补回执一并清掉。
            self.lock().record_stop_trace = None;
            self.lock().pending_resume = None;
            // D8：上次收尾写库失败 → 先对同一场重试，成功后返回真实回执。
            if let Some((a, (c, s))) = self.retry_pending_end()? {
                return Ok((
                    RecordSetResultDto {
                        record_id: None,
                        count: Some(c),
                        duration_s: Some(s),
                    },
                    a,
                ));
            }
            let (a, r, end_err, _) = self.session_end_outcome();
            // 记录停止后，若及时总结仍开着，后半场继续由「总结」记录承接（WB-2）。
            self.minutes_capture_sync();
            // D8：写库收尾失败 → 透传错误，不返回假回执、不把记录标成已结束。
            if let Some(e) = end_err {
                return Err(crate::quit::map_store_error(&e));
            }
            Ok((
                RecordSetResultDto {
                    record_id: None,
                    count: r.map(|x| x.0),
                    duration_s: r.map(|x| x.1),
                },
                a,
            ))
        }
    }

    /// 及时总结开启且**没有记录**时，建一条来源为「总结」的会话（WB-2，票 28）。
    ///
    /// 记录开关保持关着：不写 `record_since`、不发 `record_changed`，`record_state.on` 仍为 `false`；
    /// 只把会话 id 交给链路（旁听继续落库、纪要线程开始跑），历史列表在该场产生第一条总结条目后才显示它。
    /// 已存在/已记录/纪要关着/旁听未启动时返回 `None`。
    pub fn summary_record_start(&self) -> Option<u64> {
        let cfg = self.svc.config.get();
        if !cfg.get_bool("llm.tasks.minutes.enabled").unwrap_or(false) {
            return None;
        }
        if !self.lock().session.live() {
            return None;
        }
        {
            let g = self.lock();
            if g.session.session_id().is_some() {
                return None;
            }
            if let Some(id) = g.summary_id {
                return Some(id);
            }
        }
        let row_id = {
            let mut store = self
                .svc
                .store
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let policy = ptt_store::retention::RetentionPolicy::from_config(&cfg);
            ptt_store::retention::create_summary_session_with_policy(
                &mut **store,
                &policy,
                Self::new_session_row(&cfg),
            )
            .ok()?
        };
        let id = u64::try_from(row_id).unwrap_or(0);
        let turn = {
            let mut g = self.lock();
            if g.session.session_id().is_some() || g.summary_id.is_some() {
                drop(g);
                let _ = self
                    .svc
                    .store
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .delete_session(row_id);
                return None;
            }
            g.summary_id = Some(id);
            g.last_asr_ms = Some(now_ms());
            g.record_stop_trace = None;
            g.pending_resume = None;
            drop(g);
            self.schedule_pipeline(&Dispatch::default(), PipelineExtra::Started(id))
        };
        self.finish_pipeline(turn);
        self.refresh_activity();
        Some(id)
    }

    /// 当前自动建的「总结」记录 id（WB-2）：历史页据此禁止删除正在写入的总结记录。
    pub fn summary_record_id(&self) -> Option<u64> {
        self.lock().summary_id
    }

    /// 结束自动建的「总结」记录（切到真记录、关及时总结、退出、15 分钟无识别都走这里）。
    /// 不发 `record_changed`：记录开关从未打开，用户那边不该看到一次“停止记录”。
    pub fn summary_record_stop(&self) -> Applied {
        let id = self.lock().summary_id.take();
        let Some(id) = id else {
            return self.dispatch_none();
        };
        let turn = self.schedule_pipeline(&Dispatch::default(), PipelineExtra::Ended(id));
        self.finish_pipeline(turn);
        self.refresh_activity();
        Applied::default()
    }

    /// 配置/启动变化后同步“及时总结自动落库”的开关（幂等）：
    /// 开 → 没有记录时自动建「总结」记录；关 → 结束它。记录本身不因此改变。
    pub fn minutes_capture_sync(&self) {
        if self
            .svc
            .config
            .get()
            .get_bool("llm.tasks.minutes.enabled")
            .unwrap_or(false)
        {
            let _ = self.summary_record_start();
        } else {
            let _ = self.summary_record_stop();
        }
    }

    /// 15 分钟无识别自动停（WB-14，票 28）：由心跳定时器每 5 秒调用。
    ///
    /// 计时以**识别结果**（非空 `AsrOk`）为准，不是音频帧；暂停/恢复/会话起止都会重置（`last_asr_ms`）。
    /// 到点时停记录（或自动建的总结记录）、保留已记内容，并给一行可见回执「长时间没有声音，记录已停止」。
    pub fn tick_no_speech_stop(&self, now: i64) -> Option<Applied> {
        /// 连续多久没有识别结果就自动停（15 分钟，墙钟；GA-5 睡眠期间照常累计）。
        const NO_SPEECH_LIMIT_MS: i64 = 15 * 60_000;
        let (record, summary, last) = {
            let g = self.lock();
            (g.session.session_id(), g.summary_id, g.last_asr_ms)
        };
        if record.is_none() && summary.is_none() {
            return None;
        }
        let last = last?;
        if now.saturating_sub(last) < NO_SPEECH_LIMIT_MS {
            return None;
        }
        let mut applied = if record.is_some() {
            self.session_end_receipt().0
        } else {
            self.summary_record_stop()
        };
        applied
            .events
            .push(Outbound::QuickToast(crate::quick::QuickToast {
                text: crate::tray::text("quick.toast.record_no_sound_stopped"),
                undo: None,
                action: None,
            }));
        self.lock().last_asr_ms = Some(now);
        self.refresh_activity();
        Some(applied)
    }

    /// 人不在场自动停记录（GE-2，心跳约 500ms 调用）：键鼠空闲达到 `record.idle_stop_min`（墙钟分钟）
    /// 或屏幕已锁定 → 停记录（正式记录或自动建的总结记录）、保留全部内容、给一次回执（GD-2 落点由调用方选）。
    /// 人回来不自动续录。返回值 `None` = 未触发或本就没有记录。
    pub fn tick_presence_stop(
        &self,
        now: i64,
        idle_seconds: Option<u64>,
        locked: bool,
        lane: ReceiptLane,
    ) -> Option<Applied> {
        let limit_min = self
            .svc
            .config
            .get()
            .get_i64("record.idle_stop_min")
            .unwrap_or(15)
            .max(1);
        let limit_secs = u64::try_from(limit_min.saturating_mul(60)).unwrap_or(u64::MAX);
        let idle_hit = idle_seconds.is_some_and(|s| s >= limit_secs);
        let reason = if locked {
            AwayReason::Locked
        } else if idle_hit {
            AwayReason::Idle
        } else {
            return None;
        };
        self.stop_for_presence(now, reason, lane)
    }

    /// 休眠与锁屏共用同一处理（GE-2 / GA-5）：停记录 + 一次回执；醒来后补一次「设备已重新检查」。
    pub fn presence_sleep(&self, now: i64, lane: ReceiptLane) -> Option<Applied> {
        self.stop_for_presence(now, AwayReason::Sleep, lane)
    }

    /// 醒来/解锁：重查设备由 `SystemWake` / 平台层负责；这里只补一次回执，记录保持关闭（不自动续录）。
    pub fn presence_wake(&self, lane: ReceiptLane) -> Option<Applied> {
        let reason = self.lock().pending_resume.take()?;
        let (record, summary) = {
            let g = self.lock();
            (g.session.session_id(), g.summary_id)
        };
        // 用户已手动重新开始：不再说“记录仍停止”。
        if record.is_some() || summary.is_some() {
            return None;
        }
        let mut applied = Applied::default();
        match lane {
            ReceiptLane::Subtitle => {
                applied
                    .events
                    .push(Outbound::QuickToast(crate::quick::QuickToast {
                        text: crate::tray::text("quick.toast.record_resume_checked"),
                        undo: None,
                        action: None,
                    }))
            }
            ReceiptLane::SystemNotification => applied.events.push(Outbound::PresenceNotice {
                key: "presence.wake",
                text: crate::tray::text("quick.toast.record_resume_checked"),
            }),
            // 没有可见表面：菜单栏事实痕迹继续留着（停记录时已写入）。
            ReceiptLane::Tray => self.lock().record_stop_trace = Some(reason),
        }
        Some(applied)
    }

    fn stop_for_presence(
        &self,
        now: i64,
        reason: AwayReason,
        lane: ReceiptLane,
    ) -> Option<Applied> {
        let (record, summary) = {
            let g = self.lock();
            (g.session.session_id(), g.summary_id)
        };
        if record.is_none() && summary.is_none() {
            return None;
        }
        // 票 72：休眠自动停记录是“确实发生过”的中断，先把原因落库再收尾（历史页据此标「休眠中断」）。
        // 不推断其它原因：锁屏 / 久无操作 / 用户停止仍按既有回执呈现，`end_reason` 保持 NULL。
        if reason == AwayReason::Sleep {
            if let Some(id) = record.or(summary) {
                let _ = self
                    .svc
                    .store
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .set_end_reason(i64::try_from(id).unwrap_or(0), ptt_store::EndReason::Sleep);
            }
        }
        let mut applied = if record.is_some() {
            self.session_end_receipt().0
        } else {
            self.summary_record_stop()
        };
        let text = crate::tray::text(reason.receipt_key());
        match lane {
            ReceiptLane::Subtitle => {
                applied
                    .events
                    .push(Outbound::QuickToast(crate::quick::QuickToast {
                        text: text.clone(),
                        undo: None,
                        action: None,
                    }));
            }
            ReceiptLane::SystemNotification => applied.events.push(Outbound::PresenceNotice {
                key: reason.receipt_key(),
                text: text.clone(),
            }),
            ReceiptLane::Tray => self.lock().record_stop_trace = Some(reason),
        }
        if lane != ReceiptLane::Tray {
            self.lock().record_stop_trace = None;
        }
        if matches!(reason, AwayReason::Locked | AwayReason::Sleep) {
            self.lock().pending_resume = Some(reason);
        }
        // 与 WB-14 一致：停记录后计时从此刻重新起算，避免下一次心跳重复触发。
        self.lock().last_asr_ms = Some(now);
        self.refresh_activity();
        Some(applied)
    }

    /// 菜单栏事实痕迹（GD-2「都没有」落点）：点开面板/首页看到原因；无痕迹为 `None`。
    pub fn record_stopped(&self) -> Option<crate::quick::RecordStopped> {
        let reason = self.lock().record_stop_trace?;
        Some(crate::quick::RecordStopped {
            reason: reason.trace_reason().into(),
            text: crate::tray::text(reason.receipt_key()),
        })
    }

    /// 本次运行是否已有定稿字幕内容（WB-1）。
    pub fn subtitle_seen(&self) -> bool {
        self.lock().subtitle_seen
    }

    /// 收到一句定稿字幕（旁听 / 发言）：记录「本次运行有字幕」事实（WB-1）。
    pub fn mark_subtitle_seen(&self) {
        self.lock().subtitle_seen = true;
    }

    /// 四路退出共用的判定（P-03 / 票 27）。
    pub fn quit_request(&self) -> QuitDecisionDto {
        let (recording, phase, mode) = {
            let g = self.lock();
            (
                g.session.session_id().is_some(),
                g.speak,
                self.svc.config.get().speak_mode(),
            )
        };
        let speak_auto = mode == ptt_core::SpeakMode::Auto;
        let speak_hold = mode == ptt_core::SpeakMode::Hold && phase != Phase::Idle;
        let d = crate::quit::decide(recording, speak_auto, speak_hold, self.subtitle_seen());
        QuitDecisionDto {
            action: if d.confirm { "confirm" } else { "quit" }.to_string(),
            reasons: d.reasons.iter().map(|r| r.as_str().to_string()).collect(),
            subtitle_notice: d.subtitle_notice,
        }
    }

    /// 退出保存握手（P-04）：结束记录并保存；成功后由前端调 `quit_now`。
    /// 同一 `op_id` 重试幂等；失败不返回假回执（D8），重试时对**同一个会话**再收尾一次。
    pub fn quit_save(&self, op_id: u64) -> (QuitSaveResultDto, Option<Applied>) {
        if self.lock().quit_save == Some((op_id, true)) {
            return (
                QuitSaveResultDto {
                    state: "done".into(),
                    error: None,
                },
                None,
            );
        }
        match self.retry_pending_end() {
            Ok(Some((applied, _))) => {
                self.lock().quit_save = Some((op_id, true));
                return (
                    QuitSaveResultDto {
                        state: "done".into(),
                        error: None,
                    },
                    Some(applied),
                );
            }
            Ok(None) => {}
            Err(e) => {
                self.lock().quit_save = Some((op_id, false));
                return (
                    QuitSaveResultDto {
                        state: "failed".into(),
                        error: Some(AppErrorDto::from(e)),
                    },
                    None,
                );
            }
        }
        let (applied, _receipt, end_err, _) = self.session_end_outcome();
        self.minutes_capture_sync();
        match end_err {
            None => {
                self.lock().quit_save = Some((op_id, true));
                (
                    QuitSaveResultDto {
                        state: "done".into(),
                        error: None,
                    },
                    Some(applied),
                )
            }
            Some(e) => {
                self.lock().quit_save = Some((op_id, false));
                (
                    QuitSaveResultDto {
                        state: "failed".into(),
                        error: Some(AppErrorDto::from(crate::quit::map_store_error(&e))),
                    },
                    None,
                )
            }
        }
    }

    /// 某场当前已落库句数与时长（秒）；无 `record_since` 时时长为 0。
    fn record_receipt_for(&self, sid: u64) -> (u32, u32) {
        let since = self.lock().record_since;
        let count = self
            .svc
            .store
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .list_utterances(i64::try_from(sid).unwrap_or(0))
            .len();
        let secs = since.map_or(0, |s| (now_ms() - s).max(0) / 1000);
        (
            u32::try_from(count).unwrap_or(u32::MAX),
            u32::try_from(secs).unwrap_or(u32::MAX),
        )
    }

    /// 首页崩溃恢复行数据（WD-5）：读 `state.json` 的 `recovery.last_abnormal`。
    /// N-1104：`session_id` 必须仍存在——`DiscardEmpty` 或用户丢弃后该场可能已删；
    /// 保留旧 id 会让「查看这一场」跳到无关旧场，故不存在时回落为 `None`（界面不显示该动作）。
    pub fn recovery_abnormal_get(&self) -> Option<RecoveryAbnormalDto> {
        let v = self.svc.ui_state.read_recovery_abnormal()?;
        let count = v.get("count").and_then(Value::as_u64).unwrap_or(0);
        let at = v.get("at").and_then(Value::as_i64).unwrap_or(0);
        let session_id = v.get("session_id").and_then(Value::as_i64).filter(|id| {
            self.svc
                .store
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get_session(*id)
                .is_ok()
        });
        Some(RecoveryAbnormalDto {
            count: u32::try_from(count).unwrap_or(u32::MAX),
            at,
            session_id,
            run_restored: v
                .get("run_restored")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        })
    }

    /// 点进该场后清除恢复行（同一场只提示一次）。
    pub fn recovery_abnormal_dismiss(&self) {
        self.svc.ui_state.clear_recovery_abnormal();
    }

    /// 记录状态（`record_state_get`）：`on`、开始时刻、已记句数。
    pub fn record_state(&self) -> RecordStateDto {
        let (id, since) = {
            let g = self.lock();
            (g.session.session_id(), g.record_since)
        };
        let count = id.map_or(0, |id| {
            self.svc
                .store
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .list_utterances(i64::try_from(id).unwrap_or(0))
                .len()
        });
        RecordStateDto {
            on: id.is_some(),
            since_ms: since,
            count: u32::try_from(count).unwrap_or(u32::MAX),
        }
    }

    /// 清除/卸载/删模型是否被拒（D57 体验修正）：只有 **记录开 ∨ 翻译开（发言方式不是「不翻译」）** 才拒绝；
    /// 仅字幕收听在跑时不拒——由 [`Self::cleanup_pause`] 自动暂停收听、做完恢复。
    pub fn cleanup_busy(&self) -> bool {
        let cfg = self.svc.config.get();
        self.lock().session.session_id().is_some() || cfg.speak_mode() != ptt_core::SpeakMode::Off
    }

    /// 仅当字幕收听正在跑时暂停它（返回暂停产生的事件）；没在跑 → `None`（无需恢复）。
    pub fn cleanup_pause_begin(&self) -> Option<Applied> {
        if self.tray_inputs().listen != crate::tray::ListenMode::On {
            return None;
        }
        self.listen_pause().ok()
    }

    /// 清理前自动暂停字幕收听（仅当它正在跑）；返回的守卫在 drop 时恢复收听并给一条提示。
    pub fn cleanup_pause(&self, app: &AppHandle) -> CleanupPause {
        let begun = self.cleanup_pause_begin();
        let paused = begun.is_some();
        if let Some(a) = begun {
            emit_applied(app, &a);
        }
        CleanupPause {
            state: self.clone(),
            app: app.clone(),
            paused,
        }
    }

    /// “活动中”（D57）：记录开 ∨ 翻译开（发言方式不是「不翻译」）∨ 字幕收听开（旁听常开且未暂停）。
    pub fn activity_active(&self) -> bool {
        let cfg = self.svc.config.get();
        Self::activity_of(&self.lock(), &cfg)
    }

    fn activity_of(g: &Inner, cfg: &Config) -> bool {
        g.session.session_id().is_some()
            || cfg.speak_mode() != ptt_core::SpeakMode::Off
            || (g.session.live()
                && !g.session.listen_paused()
                && cfg.get_bool("listen.enabled").unwrap_or(true))
    }

    /// 重算“活动中”，变了就通知链路句柄（防睡眠等挂在这里）。锁外调用。
    pub fn refresh_activity(&self) {
        let cfg = self.svc.config.get();
        let changed = {
            let mut g = self.lock();
            let now = Self::activity_of(&g, &cfg);
            (now != g.activity).then(|| {
                g.activity = now;
                now
            })
        };
        if let Some(a) = changed {
            self.svc.pipeline.activity_changed(a);
        }
    }

    pub fn listen_pause(&self) -> Result<Applied, AppError> {
        self.listen_op(SessionCore::listen_pause)
    }

    pub fn listen_resume(&self) -> Result<Applied, AppError> {
        self.listen_op(SessionCore::listen_resume)
    }

    /// 系统/故障暂停旁听（V2-8c：自测自动修复只恢复这种暂停；用户自己点的暂停走 [`Self::listen_pause`]，不自动恢复，D55）。
    pub fn listen_pause_by_system(&self) -> Result<Applied, AppError> {
        self.listen_op(SessionCore::listen_pause_by_system)
    }

    fn listen_op(
        &self,
        op: fn(&mut SessionCore, &Config) -> Result<Dispatch, AppError>,
    ) -> Result<Applied, AppError> {
        let cfg = self.svc.config.get();
        let (applied, turn) = {
            let mut g = self.lock();
            let d = op(&mut g.session, &cfg)?;
            let events = self.publish(&mut g, &d);
            let turn = self.schedule_pipeline(&d, PipelineExtra::None);
            (self.applied(&g, events), turn)
        };
        self.finish_pipeline(turn);
        // WB-14：暂停/恢复重置 15 分钟无识别计时。
        self.lock().last_asr_ms = Some(now_ms());
        self.refresh_activity();
        Ok(applied)
    }

    /// 一键全停：先让链路句柄立即停（旁听停朗读 + 发言 actor 收到 `PanicStop`），
    /// 再走旁听状态机（锁定输出）；发言侧的“锁定/解锁”事件稍后经 [`Self::speak_observe`] 回来（FT-72）。
    pub fn panic_stop(&self) -> Applied {
        self.panic_stop_with(self.svc.speak.get().is_some())
    }

    /// 同 [`Self::panic_stop`]，`speak_present` 明确指定“发言运行时是否存在”（不存在 = 没有 PTT 可解锁，旁听锁定立即解除）。
    pub fn panic_stop_with(&self, speak_present: bool) -> Applied {
        // G08：全停（尚未处于全停时）先记下快照 `prev{mode,record,listen_visible}` 并停记录（保存本场，回执随 `record_changed`）。
        // 已在全停时再来一次（按钮/命令）不覆盖快照。
        let mut stop_events: Applied = Applied::default();
        // N-1317：下面的记录收尾会清 `session_marker`，先把将被结束的会话记到 `drain_session`，排队句落库时按它归属。
        // 已在全停时的重复全停不覆盖（首次全停的排队句可能还没落库）。
        let cur_session = self.svc.session_marker.load(Ordering::Relaxed);
        if cur_session != 0 || !self.tray_inputs().emergency_stop {
            self.svc.drain_session.store(cur_session, Ordering::Relaxed);
        }
        if !self.tray_inputs().emergency_stop && self.lock().stop_prev.is_none() {
            let cfg = self.svc.config.get();
            let prev = StopPrev {
                mode: cfg.speak_mode(),
                // 未 boot 的旧路径里“会话”就是旁听本身：结束它会连带停采集，全停不能这么做（全停不关字幕与识别）。
                record: {
                    let g = self.lock();
                    g.session.session_id().is_some() && g.session.record_independent()
                },
                listen_visible: self.svc.quick.host().is_none_or(|h| h.overlay_visible()),
            };
            let had_record = prev.record;
            self.lock().stop_prev = Some(prev);
            if had_record {
                stop_events = self.session_end_receipt().0;
            }
        }
        let cfg = self.svc.config.get();
        self.svc.pipeline.panic_stop();
        let (applied, turn) = {
            let mut g = self.lock();
            let d = g.session.panic_stop(&cfg);
            let events = self.publish(&mut g, &d);
            let turn = self.schedule_pipeline(&d, PipelineExtra::None);
            (self.applied(&g, events), turn)
        };
        self.finish_pipeline(turn);
        let mut applied = applied;
        // 没有发言运行时 = 没有 PTT 会来解锁：全停动作批**之后**单独补一批旁听解锁。
        // 不能并进上面同一批——`deliver_to_pipeline` 先跑 UI 事件再跑动作，同批的 `CloseGate`
        // 会把刚解除的 `gate_closed` / `voice_muted` 又关回去（NEW-B4）。
        if !speak_present {
            let (unlock_applied, turn) = {
                let mut g = self.lock();
                let d = g.session.listen_unlock(&cfg);
                let events = self.publish(&mut g, &d);
                let turn = self.schedule_pipeline(&d, PipelineExtra::None);
                (self.applied(&g, events), turn)
            };
            self.finish_pipeline(turn);
            merge_applied(&mut applied, unlock_applied);
        }
        if !stop_events.events.is_empty() {
            let tray = applied.tray;
            let mut merged = stop_events;
            merged.events.append(&mut applied.events);
            applied.events = merged.events;
            applied.tray = tray;
        }
        // 没有发言运行时 = 没人能“恢复”（旁听锁定已立即解除）：快照当场还原，不留悬空的全停态。
        if !speak_present {
            if let Some((_, a)) = self.stop_restore() {
                merge_applied(&mut applied, a);
            }
        }
        applied
    }

    /// "活动中"（自动触发据此让路，02 §4.3b）：麦克风近 2 秒有声（`voiced_recent`）、或发言链路不在空闲（在途发言/识别/翻译/朗读）。只读。
    pub fn selftest_busy(&self) -> bool {
        self.svc.levels.get().is_some_and(|l| l.voiced_recent())
            || self.snapshot().state.speak != PhaseDto::Idle
    }

    /// 当前旁听暂停是系统/故障造成的（非用户；自测自动修复只恢复这种）。只读。
    pub fn selftest_listen_paused_by_system(&self) -> bool {
        self.lock().session.listen_paused_by_system()
    }

    /// 自测阶段③用：`(字幕收听在跑, 用户已暂停)`。只读。
    pub fn selftest_listen(&self) -> (bool, bool) {
        let cfg = self.svc.config.get();
        let g = self.lock();
        let live = g.session.live() && cfg.get_bool("listen.enabled").unwrap_or(true);
        let paused = g.session.live() && g.session.listen_paused();
        (live && !paused, paused)
    }

    /// 是否处于全停（输出锁定中，G08 `TrayState.stopped` 的来源）。
    pub fn stopped(&self) -> bool {
        self.tray_inputs().emergency_stop
    }

    /// `selftest_start` 的前置闸门（G08/§D）：全停期间返回 `Err("stopped")`（命令层映射为 `rejected:'stopped'`）。
    /// 自测命令由 V2-8a-1 提供，落地时第一行调用本函数。
    pub fn selftest_gate(&self) -> Result<(), &'static str> {
        if self.stopped() {
            Err("stopped")
        } else {
            Ok(())
        }
    }

    /// 一次还原全停前的状态（`prev{mode,record,listen_visible}`）并清掉快照；没有快照 → `None`。
    /// 发言方式变了才写回、记录原本开着而现在关着才重开、字幕可见性不同才切换。幂等（取走即清）。
    pub fn stop_restore(&self) -> Option<(ipc_events::StopPrevDto, Applied)> {
        let prev = self.lock().stop_prev.take()?;
        let mut applied = self.dispatch_none();
        merge_applied(&mut applied, self.listen_restart_after_stop());
        if self.svc.config.get().speak_mode() != prev.mode {
            if let Ok((_, a)) = self.speak_mode_set(prev.mode) {
                merge_applied(&mut applied, a);
            }
        }
        if prev.record && self.lock().session.session_id().is_none() {
            if let Ok((_, a)) = self.record_set(true) {
                merge_applied(&mut applied, a);
            }
        }
        if let Some(h) = self.svc.quick.host() {
            if h.overlay_visible() != prev.listen_visible {
                let _ = h.toggle_overlay();
            }
        }
        let dto = ipc_events::StopPrevDto {
            mode: mode_str(prev.mode).into(),
            record: prev.record,
            listen_visible: prev.listen_visible,
        };
        Some((dto, applied))
    }

    /// 全停恢复后重新开始旁听（G08，2026-11-29）：全停前旁听在跑则再发 `ListenResume`；无标记 = 空操作。
    fn listen_restart_after_stop(&self) -> Applied {
        let cfg = self.svc.config.get();
        let (applied, turn) = {
            let mut g = self.lock();
            let d = g.session.panic_resume_listen(&cfg);
            let events = self.publish(&mut g, &d);
            let turn = self.schedule_pipeline(&d, PipelineExtra::None);
            (self.applied(&g, events), turn)
        };
        self.finish_pipeline(turn);
        applied
    }

    /// 全停恢复（`panic_resume`；⌃⌥X 再按/[恢复]/`cmd.stop.resume`/`cmd.output.unlock` 共用，G08）：
    /// 解除输出锁定（原声直通与模式 B 监听随之恢复）并一次还原 `prev`。没在全停 → `resumed=false`。
    pub fn panic_resume(&self) -> (ipc_events::PanicResumeDto, Applied) {
        if !self.stopped() && self.lock().stop_prev.is_none() {
            return (
                ipc_events::PanicResumeDto {
                    resumed: false,
                    prev: None,
                },
                self.dispatch_none(),
            );
        }
        self.output_unlock();
        match self.stop_restore() {
            Some((dto, a)) => (
                ipc_events::PanicResumeDto {
                    resumed: true,
                    prev: Some(dto),
                },
                a,
            ),
            None => {
                let mut a = self.dispatch_none();
                merge_applied(&mut a, self.listen_restart_after_stop());
                (
                    ipc_events::PanicResumeDto {
                        resumed: true,
                        prev: None,
                    },
                    a,
                )
            }
        }
    }

    /// 发言 actor 的观测（`Notice` 的映射）→ 镜像状态与对外事件（相位、代际、输出锁定、横幅、`UiEvent`）。
    /// 发言链路是它自己状态机的唯一决策者，这里只镜像，不反向驱动它。
    pub fn speak_observe(&self, obs: SpeakObs) -> Applied {
        let cfg = self.svc.config.get();
        let (mut applied, handled, turn) = {
            let mut g = self.lock();
            let d = g.session.speak_observe(obs, &cfg.step_cfg());
            let events = self.publish(&mut g, &d);
            let turn = self.schedule_pipeline(&d, PipelineExtra::None);
            (self.applied(&g, events), d.handled, turn)
        };
        applied.handled = handled;
        self.finish_pipeline(turn);
        applied
    }

    /// 发言侧要求旁听朗读暂停/恢复（发言开始录音到确认期间旁听朗读让路，字幕不停）。
    pub fn listen_tts_paused(&self, paused: bool) {
        let a = if paused {
            Action::PauseListenTts
        } else {
            Action::ResumeListenTts
        };
        self.svc.pipeline.run_actions(Chain::Listen, &[a]);
    }

    /// 试听优先（N-1127 / Q98）：停掉当前朗读并把队列暂存，试听结束后续播；与 GA-1 的 yield 分开。
    pub fn listen_preview_paused(&self, paused: bool) {
        if let Some(l) = self.services().listen_replay.get() {
            l.preview_paused(paused);
        }
    }

    /// 字幕行内「听」已起播：旁听侧把该句从未念缓冲清掉（行内「未念 ▶」只由播放成功清除）。
    pub fn listen_mark_spoken(&self, utt_id: u64) {
        if let Some(l) = self.services().listen_replay.get() {
            l.mark_spoken(utt_id);
        }
    }

    /// LE-1 / BA-6：输出设备不可用 / 系统输出音量为 0 的**独立**暂停原因（互不覆盖）。
    pub fn listen_tts_pause_reason(&self, reason: &str, on: bool) {
        let Some(reason) = ptt_core::listen_unread::TtsPauseReason::parse(reason) else {
            return;
        };
        if let Some(l) = self.services().listen_replay.get() {
            l.set_pause_reason(reason, on);
        }
    }

    /// 外部事件（网络/睡眠唤醒/热管理/后端切换/预算上限…）同时交给两条链路：旁听走 `AppState` 的状态机，
    /// 发言走发言 actor（`Input::External`）。
    pub fn broadcast_event(&self, ev: CoreEvent) -> Applied {
        if let Some(rt) = self.svc.speak.get() {
            rt.handle
                .send(crate::speak::Input::External(Box::new(ev.clone())));
        }
        self.dispatch(Chain::Listen, ev)
    }

    /// 取消发言（任意阶段，不发声）：投给发言 actor；非活动时状态机不受理，无事件。
    pub fn speak_cancel(&self) -> Applied {
        if let Some(rt) = self.svc.speak.get() {
            crate::speak::commands::speak_cancel(rt);
        }
        self.dispatch_none()
    }

    /// 配置键变化：喂给两条链路的状态机（`devices.*` 在采集/输出中会产生 `RebuildDevices`）。
    pub fn config_changed(&self, keys: Vec<String>) -> Applied {
        let cfg = self.svc.config.get();
        // 运行总闸（票 10）：翻转时立即通知发言 actor（关 = 停采集/丢弃在途句并提示）；与旁听侧同一次配置变更。
        if keys.iter().any(|k| k == "run.enabled") {
            if let Some(rt) = self.svc.speak.get() {
                rt.handle.send(crate::speak::Input::RunChanged {
                    enabled: cfg.get_bool("run.enabled").unwrap_or(true),
                });
            }
        }
        // 关运行丢弃旁听在途句：按 WB-1 给一次可见告知（发言链路在途句由发言 actor 自己提示）。
        let run_off =
            keys.iter().any(|k| k == "run.enabled") && !cfg.get_bool("run.enabled").unwrap_or(true);
        let (applied, turn) = {
            let mut g = self.lock();
            let listen_was_busy = g.session.listen_busy();
            let d = g.session.config_changed(&cfg, keys);
            let events = self.publish(&mut g, &d);
            let mut applied = self.applied(&g, events);
            if run_off && listen_was_busy {
                applied
                    .events
                    .push(Outbound::QuickToast(crate::quick::toast_for(
                        "run_discarded",
                        None,
                    )));
            }
            let turn = self.schedule_pipeline(&d, PipelineExtra::None);
            (applied, turn)
        };
        self.finish_pipeline(turn);
        self.refresh_activity();
        applied
    }

    /// 无事件、只带最新托盘状态源（配置变化但没有键变化等）。
    pub fn dispatch_none(&self) -> Applied {
        let g = self.lock();
        self.applied(&g, Vec::new())
    }

    /// 托盘“开始旁听”：无会话则开会话；会话在但旁听未运行（被关/暂停）则继续。
    pub fn listen_start(&self) -> Result<Applied, AppError> {
        // 旁听常开（或已由旧会话起过）→ 只需继续；没起过（旧路径/未 boot）→ 走会话开始。
        let had = self.lock().session.live();
        if had {
            return self.listen_resume();
        }
        let (_, mut a) = self.session_start()?;
        // `listen.enabled=false` 时会话已开但未采集；用户明确点了“开始旁听”，显式继续。
        if let Ok(b) = self.listen_resume() {
            a.events.extend(b.events);
            a.tray = b.tray;
        }
        Ok(a)
    }

    /// 原声直通当前状态（未装配/测试 = `Off`）。
    pub fn passthrough_state(&self) -> crate::speak::passthrough::PassState {
        self.services()
            .passthrough
            .get()
            .map_or(crate::speak::passthrough::PassState::Off(None), |c| {
                c.state()
            })
    }

    pub fn tray_inputs(&self) -> TrayInputs {
        let mut inputs = self.lock().session.tray_inputs();
        // 云端同传降级（票 06）：仍属「有问题」，菜单栏三角 + 面板结论沿用既有降级口径。
        if self.svc.cloud_degraded.any() {
            inputs.degraded = true;
            inputs.degraded_reason = Some("cloud_link");
        }
        inputs
    }

    /// 会议/发言进行中（退出需确认）。
    pub fn meeting_active(&self) -> bool {
        self.lock().session.meeting_active()
    }

    /// 定时心跳（崩溃恢复判中断依据）；无会话/未到期返回 false。
    pub fn tick_heartbeat(&self, now_ms: i64) -> bool {
        let Some(id) = self.lock().session.session_id() else {
            return false;
        };
        let mut store = self
            .svc
            .store
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut ticker = self
            .svc
            .heartbeat
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        ptt_store::recovery::tick_heartbeat(
            &mut **store,
            &mut ticker,
            i64::try_from(id).unwrap_or(0),
            now_ms,
        )
        .unwrap_or(false)
    }

    /// 用量/预算快照事件（`usage_update`）。
    pub fn usage_update_event(&self) -> Outbound {
        let cfg = self.svc.config.get();
        let sid = self.lock().session.session_id();
        let snap = {
            let store = self
                .svc
                .store
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            crate::composition::usage::usage_snapshot(
                &**store,
                &cfg,
                sid.and_then(|s| i64::try_from(s).ok()),
                now_ms(),
                crate::composition::usage::local_tz_offset_min(),
            )
        };
        let seq = self.lock().next_seq();
        Outbound::Usage(UsageUpdateEvent {
            seq,
            chain: ChainTag::Global,
            gen: 0,
            ts: now_ms(),
            kind: "usage_update".into(),
            data: snap.into(),
        })
    }
}

/// 清理期间暂停字幕收听的守卫（[`AppState::cleanup_pause`]）：drop 时恢复收听并发一条白话提示；没暂停过则什么都不做。
pub struct CleanupPause {
    state: AppState,
    app: AppHandle,
    paused: bool,
}

impl Drop for CleanupPause {
    fn drop(&mut self) {
        if !self.paused {
            return;
        }
        if let Ok(a) = self.state.listen_resume() {
            emit_applied(&self.app, &a);
        }
        emit_outbound(
            &self.app,
            &Outbound::QuickToast(crate::quick::toast_for("cleanup_listen_paused", None)),
        );
    }
}

/// 向所有窗口广播事件并刷新托盘（命令层统一出口）。
pub fn emit_applied(app: &AppHandle, applied: &Applied) {
    for ev in &applied.events {
        emit_outbound(app, ev);
    }
    // `tray_state` 聚合事件（≤10Hz 合并、变化后 ≤300ms；原生菜单/字幕工具条/角标共用，T-0048）。
    // P2-24：一次 dispatch 只构建一次 `TrayState`，图标与事件共用同一份快照。
    crate::refresh_tray(app);
}

/// 广播一条待发送事件（失败只记日志）。
pub fn emit_outbound(app: &AppHandle, ev: &Outbound) {
    // P1-3：需要用户知道的一次性反馈在没有应用窗口时走球上注意点 + 系统通知（`UiOut` 另一条入口 `UiOut::emit` 自己调）。
    if matches!(ev, Outbound::Error(_)) {
        crate::notify_user::on_outbound(app, ev);
    }
    let r = match ev {
        Outbound::State(e) => e.emit(app),
        Outbound::OutputLock(e) => e.emit(app),
        Outbound::Error(e) => e.emit(app),
        Outbound::Usage(e) => e.emit(app),
        Outbound::Ui(e) => {
            // 按住说话时被静音挡住：除了事件，再给一行白话（不然只听到“没反应”）。
            if let Some(toast) = crate::quick::toast_for_ui(e) {
                if let Err(err) = tauri::Emitter::emit(app, crate::quick::QUICK_TOAST_EVENT, &toast)
                {
                    tracing::warn!(target: "ptt::app", err = %err, "quick toast emit failed");
                }
            }
            e.emit(app)
        }
        Outbound::QuickToast(t) => tauri::Emitter::emit(app, crate::quick::QUICK_TOAST_EVENT, t),
        Outbound::PresenceNotice { key, text } => {
            crate::notify_user::deliver_presence(app, key, text);
            Ok(())
        }
    };
    if let Err(e) = r {
        tracing::warn!(target: "ptt::app", err = %e, "event emit failed");
    }
}

// ───────────── 命令 ─────────────

pub(crate) type Res<T> = Result<T, AppErrorDto>;

#[tauri::command]
#[specta::specta]
pub fn get_snapshot(state: State<'_, AppState>) -> Res<Snapshot> {
    let mut s = state.snapshot();
    // 档位按需计算（见 ipc_auto 模块头）：快照自己不保存档位。
    s.tier = crate::ipc_auto::detected_tier(
        &state.services().config.get(),
        state.services().bench.cached().as_ref(),
    );
    Ok(s)
}

#[tauri::command]
#[specta::specta]
pub fn get_platform_caps() -> Res<PlatformCapsDto> {
    let mut dto: PlatformCapsDto = crate::platform::caps().into();
    // H6 / N-1134：e2e 抑制标志经这条既有的一次性状态下发给前端（发布构建恒 false）。
    dto.e2e_no_selftest = crate::e2e_hooks::auto_selftest_suppressed();
    Ok(dto)
}

/// 窗口管理（增补，见 spec/ipc.md「窗口管理」）。
#[tauri::command]
#[specta::specta]
pub fn open_window(app: AppHandle, kind: WindowKind) -> Res<()> {
    let r = windows::open(&app, kind);
    if kind == WindowKind::Overlay {
        crate::overlay_visibility_changed(&app);
    }
    r.map_err(|e| AppError::internal(e.to_string()).into())
}

#[tauri::command]
#[specta::specta]
pub fn close_window(app: AppHandle, kind: WindowKind) -> Res<()> {
    let r = windows::close(&app, kind);
    if kind == WindowKind::Overlay {
        crate::overlay_visibility_changed(&app);
    }
    r.map_err(|e| AppError::internal(e.to_string()).into())
}

/// 四路退出共用的判定（P-03 / 票 27）。`confirm` 时与托盘/⌘Q 同路：打开主窗口并广播 `quit_confirm`。
#[tauri::command]
#[specta::specta]
pub fn quit_request(app: AppHandle, state: State<'_, AppState>) -> Res<QuitDecisionDto> {
    let d = state.quit_request();
    if d.action == "confirm" {
        crate::show_quit_confirm(&app, &d);
    }
    Ok(d)
}

/// 退出保存握手（P-04）：成功 `done`，失败 `failed`（界面就地「没保存上 · 重试 / 仍要退出」）。
#[tauri::command]
#[specta::specta]
pub fn quit_save(app: AppHandle, state: State<'_, AppState>, op_id: u64) -> Res<QuitSaveResultDto> {
    let (r, applied) = state.quit_save(op_id);
    if let Some(applied) = applied {
        emit_applied(&app, &applied);
    }
    Ok(r)
}

/// 用户在确认块明确选择「退出」/「仍要退出」后结束应用。
#[tauri::command]
#[specta::specta]
pub fn quit_now(app: AppHandle) -> Res<()> {
    app.exit(0);
    Ok(())
}

/// 首页崩溃恢复行（WD-5）。
#[tauri::command]
#[specta::specta]
pub fn recovery_abnormal_get(state: State<'_, AppState>) -> Res<Option<RecoveryAbnormalDto>> {
    Ok(state.recovery_abnormal_get())
}

/// 点进该场后清除恢复行（同一场只提示一次）。
#[tauri::command]
#[specta::specta]
pub fn recovery_abnormal_dismiss(state: State<'_, AppState>) -> Res<()> {
    state.recovery_abnormal_dismiss();
    Ok(())
}

/// 本次运行是否已有定稿字幕内容（WB-1）。
#[tauri::command]
#[specta::specta]
pub fn unsaved_subtitle_has_content(state: State<'_, AppState>) -> Res<bool> {
    Ok(state.subtitle_seen())
}

/// 原声直通当前状态（只读；页面打开时取一次，之后跟 `passthrough_state` 事件，spec/audio-pipeline §14.7）。
#[tauri::command]
#[specta::specta]
pub fn passthrough_state_get(state: State<'_, AppState>) -> Res<ipc_events::PassthroughStateData> {
    Ok(state.passthrough_state().into())
}

/// 订阅/退订电平事件 `audio_levels`（V2 G09；按调用窗口的 label 计数，同窗口重复 on 只算一个，窗口关闭自动 off）。
/// 只在至少一个窗口订阅时后端才发事件（≤8Hz）；`mic_voiced`（G49）不依赖本订阅。
#[tauri::command]
#[specta::specta]
pub fn levels_watch(window: tauri::Window, state: State<'_, AppState>, on: bool) -> Res<()> {
    levels_watch_for(&state, window.label(), on);
    Ok(())
}

/// `levels_watch` 与窗口销毁钩子共用的内层（可测：命令层只剩取窗口 label 这一行）。
pub fn levels_watch_for(state: &AppState, label: &str, on: bool) {
    if let Some(m) = state.services().levels.get() {
        m.watch(label, on);
    }
}

/// 发言工作模式当前值（只读；页面打开时取一次，之后跟 `speak_mode_state` 事件，spec/audio-pipeline §15）。
#[tauri::command]
#[specta::specta]
pub fn speak_mode_get(state: State<'_, AppState>) -> Res<ipc_events::SpeakModeStateData> {
    Ok(state.speak_mode_get())
}

/// 切换发言工作模式（`"off"` 不翻译 | `"hold"` 模式 A | `"auto"` 模式 B；会话中即时生效，spec/audio-pipeline §15；V2 G01 放行 `off`）。
#[tauri::command]
#[specta::specta]
pub fn speak_mode_set(
    app: AppHandle,
    state: State<'_, AppState>,
    mode: String,
) -> Res<ipc_events::SpeakModeStateData> {
    let mode = match mode.as_str() {
        "off" | "hold" | "auto" => ptt_core::SpeakMode::parse(&mode),
        _ => {
            return Err(AppErrorDto::from(AppError::with_detail(
                ErrorCode::Internal,
                "invalid_mode",
            )))
        }
    };
    let (data, applied) = state.speak_mode_set(mode)?;
    emit_applied(&app, &applied);
    Ok(data)
}

/// 关闭态按发言热键后的一次性三选一（票 11）：`"once"` 翻译这一句（不改配置）；
/// `"always"` 以后都翻译（写 `speak.mode=hold`）；`"keep"` 保持关闭（本会话不再弹）。
#[tauri::command]
#[specta::specta]
pub fn speak_off_choice(app: AppHandle, state: State<'_, AppState>, choice: String) -> Res<()> {
    let rt = speak_rt(&state)?;
    match choice.as_str() {
        "once" => speak_cmds::off_prompt_choose(rt, crate::speak::OffPromptChoice::Once),
        "always" => {
            let (_, applied) = state.speak_mode_set(ptt_core::SpeakMode::Hold)?;
            emit_applied(&app, &applied);
            speak_cmds::off_prompt_choose(rt, crate::speak::OffPromptChoice::Always);
        }
        "keep" => speak_cmds::off_prompt_choose(rt, crate::speak::OffPromptChoice::Keep),
        _ => {
            return Err(AppErrorDto::from(AppError::with_detail(
                ErrorCode::Internal,
                "invalid_choice",
            )))
        }
    }
    Ok(())
}

/// 开始会话（返回会话 id）。
#[tauri::command]
#[specta::specta]
pub fn session_start(app: AppHandle, state: State<'_, AppState>) -> Res<u64> {
    let (id, applied) = state.session_start()?;
    emit_applied(&app, &applied);
    Ok(id)
}

/// 结束会话（幂等）。
#[tauri::command]
#[specta::specta]
pub fn session_end(app: AppHandle, state: State<'_, AppState>) -> Res<()> {
    let applied = state.session_end();
    emit_applied(&app, &applied);
    Ok(())
}

/// “记录”开关（G07）：`on=true` 开始记录（建历史行并开始落库）；`on=false` 结束并返回回执 `{count,duration_s}`。
/// 旁听/字幕/发言不以记录为前提（应用启动即常开）。`session_start/session_end` 是它的包装。
#[tauri::command]
#[specta::specta]
pub fn record_set(
    app: AppHandle,
    state: State<'_, AppState>,
    on: bool,
) -> Res<ipc_events::RecordSetResultDto> {
    let (r, applied) = state.record_set(on)?;
    emit_applied(&app, &applied);
    Ok(r)
}

/// 全停恢复（G08）：解除输出锁定并一次还原全停前的发言方式/记录/字幕（`prev{mode,record,listen_visible}`）。
#[tauri::command]
#[specta::specta]
pub fn panic_resume(app: AppHandle, state: State<'_, AppState>) -> Res<ipc_events::PanicResumeDto> {
    let (r, applied) = state.panic_resume();
    emit_applied(&app, &applied);
    Ok(r)
}

/// 记录状态（只读）：`{on, since_ms?, count}`；变化跟 `record_changed` 事件。
#[tauri::command]
#[specta::specta]
pub fn record_state_get(state: State<'_, AppState>) -> Res<ipc_events::RecordStateDto> {
    Ok(state.record_state())
}

#[tauri::command]
#[specta::specta]
pub fn listen_pause(app: AppHandle, state: State<'_, AppState>) -> Res<()> {
    let applied = state.listen_pause()?;
    emit_applied(&app, &applied);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn listen_resume(app: AppHandle, state: State<'_, AppState>) -> Res<()> {
    let applied = state.listen_resume()?;
    emit_applied(&app, &applied);
    Ok(())
}

/// 取消发言（任意阶段，不发声）。
#[tauri::command]
#[specta::specta]
pub fn speak_cancel(app: AppHandle, state: State<'_, AppState>) -> Res<()> {
    let applied = state.speak_cancel();
    emit_applied(&app, &applied);
    Ok(())
}

/// 一键全停（热键 `hotkeys.panic` 与托盘“全部停止”共用）。
#[tauri::command]
#[specta::specta]
pub fn panic_stop(app: AppHandle, state: State<'_, AppState>) -> Res<()> {
    let applied = state.panic_stop();
    emit_applied(&app, &applied);
    Ok(())
}

// ───────────── 发言链路命令（W7）：薄转发到 `speak::commands`，运行时在 `Services::speak` ─────────────
// 发言运行时没起来（热键配置非法等装配失败，`composition/root.rs` 的 `speak: None`）时返回白话 `unavailable:speak`，
// 其余错误只来自输入校验（白话原因，不带错误码）。

fn speak_rt(state: &AppState) -> Result<&std::sync::Arc<SpeakRuntime>, AppErrorDto> {
    state
        .services()
        .speak
        .get()
        .ok_or_else(|| AppErrorDto::unavailable("speak", SPEAK_UNAVAILABLE_MSG))
}

/// 发言运行时未装配时的白话文案（`unavailable:speak`，见 spec/errors.md）。
pub const SPEAK_UNAVAILABLE_MSG: &str =
    "发言功能没能启动，多半是快捷键设置有误，请检查快捷键后重启应用";

/// 装配期功能不可用（`unavailable:<标签>`）的可见错误事件；错误码计数同 [`AppState::error_out`]。
pub fn unavailable_out(state: &AppState, tag: &str, user_message: &str) -> Outbound {
    state
        .svc
        .error_counts
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .record(ErrorCode::Internal);
    let mut g = state.lock();
    let seq = g.next_seq();
    Outbound::Error(ErrorEvent {
        seq,
        chain: ChainTag::Global,
        gen: 0,
        ts: now_ms(),
        kind: "error".into(),
        data: AppErrorDto::unavailable(tag, user_message),
    })
}

/// PTT 按下（hold 模式；toggle/live 用 `speak_toggle`）。
#[tauri::command]
#[specta::specta]
pub fn speak_press(state: State<'_, AppState>) -> Res<()> {
    speak_cmds::speak_press(speak_rt(&state)?);
    Ok(())
}

/// PTT 松开（hold 模式）。
#[tauri::command]
#[specta::specta]
pub fn speak_release(state: State<'_, AppState>) -> Res<()> {
    speak_cmds::speak_release(speak_rt(&state)?);
    Ok(())
}

/// toggle 模式按一次；live 模式开/关连续发言。
#[tauri::command]
#[specta::specta]
pub fn speak_toggle(state: State<'_, AppState>) -> Res<()> {
    speak_cmds::speak_toggle(speak_rt(&state)?);
    Ok(())
}

/// 停止正在播的译音（不关字幕与识别）。
#[tauri::command]
#[specta::specta]
pub fn stop_playback(state: State<'_, AppState>) -> Res<()> {
    speak_cmds::stop_playback(speak_rt(&state)?);
    Ok(())
}

/// 试听某句译文（`speak_preview{utt_id,text?}`，S15）：用该句将用的声音合成，只播到本机耳机/系统输出，
/// 绝不写虚拟麦；`text` 非空时用前端当前编辑后的译文（N-1129），缺省按后端快照。
/// 异步返回，结果走 `playback{state:"start"/"end",utt_id}`。
/// `utt_id` 不在当前可试听句（已淘汰/已发送/不是当前 ready）→ `rejected:utt_gone`。
#[tauri::command]
#[specta::specta]
pub fn speak_preview(state: State<'_, AppState>, utt_id: u32, text: Option<String>) -> Res<()> {
    let rt = speak_rt(&state)?;
    let ctx = rt
        .handle
        .preview_ctx(u64::from(utt_id))
        .ok_or_else(|| AppErrorDto::rejected("utt_gone", "这句已经没了，没法试听"))?;
    speak_cmds::preview(rt, ctx, text);
    Ok(())
}

/// 声音页「当前音色」（`voice_effective_get`，N-332/N-370）：返回发言目标语言
/// （`lang.peer`）此刻真实会用的来源与音色，以及降级原因码；不是配置里的期望值。
/// 解析出的来源缺模型时正式合成会退到系统声音，这里同样返回 `engine=system` 与
/// `reason=model_missing`，界面据此给一行可见原因。
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct VoiceEffectiveDto {
    /// 实际判定的目标语言（`zh`/`en`，其它语种会走系统声音）。
    pub lang: String,
    /// 真实生效来源：`melo` / `vctk` / `kokoro` / `system`。
    pub engine: String,
    /// VCTK 的 `pNNN` 数字串或 Kokoro 音色 id；melo/system/默认音色为空。
    pub voice: Option<String>,
    pub degraded: bool,
    /// `unsupported_lang` | `vctk_for_zh` | `model_missing` | `unavailable`。
    pub reason: Option<String>,
    /// 这个来源现在能否试听（`voice_preview` 会先做同一探测）。
    pub previewable: bool,
}

#[tauri::command]
#[specta::specta]
pub fn voice_effective_get(state: State<'_, AppState>) -> Res<VoiceEffectiveDto> {
    use ptt_tts::engine::hub::VoiceConfig;
    let rt = speak_rt(&state)?;
    let cfg = state.services().config.get();
    let vc = VoiceConfig::from_config(&cfg);
    let lang = cfg.get_str("lang.peer").unwrap_or("en").to_string();
    let base = lang
        .split(['-', '_'])
        .next()
        .unwrap_or("en")
        .to_ascii_lowercase();
    let (engine, mut degraded, mut reason, voice) = if !matches!(base.as_str(), "zh" | "en") {
        ("system".to_string(), true, Some("unsupported_lang"), None)
    } else if vc.requested_source(&lang).token() == "vctk" && base == "zh" {
        ("system".to_string(), true, Some("vctk_for_zh"), None)
    } else {
        let source = vc.resolve_source(&lang);
        if !rt.handle.preview_available(source.token(), &lang) {
            ("system".to_string(), true, Some("model_missing"), None)
        } else {
            let voice = match source.token() {
                "vctk" => Some(vc.vctk_sid.to_string()),
                "kokoro" => vc.kokoro_voice_for(&lang),
                _ => None,
            };
            (source.token().to_string(), false, None, voice)
        }
    };
    let previewable = rt.handle.preview_available(&engine, &lang);
    if !previewable && reason.is_none() {
        degraded = true;
        reason = Some("unavailable");
    }
    Ok(VoiceEffectiveDto {
        lang: base,
        engine,
        voice,
        degraded,
        reason: reason.map(str::to_string),
        previewable,
    })
}

/// 声音列表试听（`voice_preview{lang,engine,voice?,text?}`，N-1155）：用列表里那一项的显式来源/音色
/// 合成一句内置示例（`text` 缺省时用样本），只播到本机耳机/系统输出，绝不写虚拟麦、不发往会议；
/// 与听译文同时发生时按 N-1127/Q98「试听优先」暂停朗读、结束续播。
/// 结果走既有 `playback{state:"start"/"end",utt_id}`（`utt_id` 固定哨兵 `999999999`）。
/// 模型缺失（如 Kokoro 未下载）→ `rejected:voice_unavailable`；`lang`/`engine` 非法 → `rejected:voice_preview_invalid`。
#[tauri::command]
#[specta::specta]
pub fn voice_preview(
    state: State<'_, AppState>,
    lang: String,
    engine: String,
    voice: Option<String>,
    text: Option<String>,
) -> Res<()> {
    let rt = speak_rt(&state)?;
    let lang = match lang.trim().to_ascii_lowercase().as_str() {
        "zh" => Lang::new("zh"),
        "en" => Lang::new("en"),
        _ => {
            return Err(AppErrorDto::rejected(
                "voice_preview_invalid",
                "这个声音现在不能试听",
            ))
        }
    };
    let engine = engine.trim().to_ascii_lowercase();
    if !matches!(engine.as_str(), "melo" | "vctk" | "kokoro" | "system") {
        return Err(AppErrorDto::rejected(
            "voice_preview_invalid",
            "这个声音现在不能试听",
        ));
    }
    if !rt.handle.preview_available(&engine, &lang.0) {
        return Err(AppErrorDto::rejected(
            "voice_unavailable",
            "这个声音现在还不能用，先下载声音包",
        ));
    }
    speak_cmds::voice_preview(rt, lang, engine, voice, text);
    Ok(())
}

/// 设备试音（`voice_test_tone`，2026-11-25）：在当前「朗读输出设备」上放一段约 0.4 秒的温和测试音，
/// **只到本机耳机/系统输出，绝不写虚拟麦、不发往会议**；播完才返回，失败给可操作的白话原因。
/// 与 `voice_preview` 共用试听出口（同一耳机 sink 与回声门控），开播前先作废在途试听。
#[tauri::command]
#[specta::specta]
pub async fn voice_test_tone(state: State<'_, AppState>) -> Res<()> {
    let rt = std::sync::Arc::clone(speak_rt(&state)?);
    speak_cmds::test_tone(&rt).await.map_err(test_tone_error)?;
    Ok(())
}

/// 设备试音失败 → 就地可操作的白话（不弹全局 Banner；不显示错误码）。
fn test_tone_error(e: SpeakError) -> AppErrorDto {
    match e {
        SpeakError::Sink(SinkKind::OutputIsVirtual, _) => AppErrorDto::unavailable(
            "output_is_virtual",
            "现在的声音输出是虚拟麦克风，测试音会进会议；先在系统设置里换成耳机或扬声器。",
        ),
        SpeakError::Sink(SinkKind::DeviceLost, _) => AppErrorDto::unavailable(
            "output_device",
            "声音输出设备好像被拔掉了：接回去，或在「朗读输出设备」里换一个再试。",
        ),
        _ => AppErrorDto::unavailable(
            "output_device",
            "放不出声音：检查一下声音输出设备，或先在「朗读输出设备」里换一个再试。",
        ),
    }
}

/// 整句重发（`speak_retry{utt_id,src?,dst?}`，S4）：仅对当前失败句受理；从发送阶段重走，不重新识别。
/// `src`/`dst` 是用户当前编辑后的原文/译文（缺省 = 失败瞬间快照）：原文变了先按新原文重翻。
/// 非当前失败句/链路不在失败态 → `E_INTERNAL detail=rejected:speak_retry_state`（不静默）。
#[tauri::command]
#[specta::specta]
pub fn speak_retry(
    state: State<'_, AppState>,
    utt_id: u32,
    src: Option<String>,
    dst: Option<String>,
) -> Res<()> {
    let rt = speak_rt(&state)?;
    let ctx = speak_cmds::retry_edited(rt, u64::from(utt_id), src.as_deref(), dst.as_deref())
        .ok_or_else(|| AppErrorDto::rejected("speak_retry_state", "这句现在不能重发"))?;
    speak_cmds::retry_failed(rt, ctx);
    Ok(())
}

/// 确认面板：发送（`translated` 为用户编辑后的译文，缺省采用翻译结果）。
#[tauri::command]
#[specta::specta]
pub fn confirm_send(state: State<'_, AppState>, args: ConfirmSendArgs) -> Res<()> {
    let rt = speak_rt(&state)?;
    let over = confirm_override(args.voice.as_deref(), args.rate)?;
    speak_cmds::confirm_send_with(rt, Some(u64::from(args.utt_id)), args.translated, over);
    Ok(())
}

/// 校验确认窗给本句指定的音色/语速（非法 → `rejected:confirm_voice_invalid|confirm_rate_invalid`，不发送也不丢弃）。
fn confirm_override(
    voice: Option<&str>,
    rate: Option<f64>,
) -> Result<crate::speak::UttOverride, AppErrorDto> {
    use crate::speak::UttOverride;
    let bad_voice =
        || AppErrorDto::rejected("confirm_voice_invalid", "选的音色用不了，请换一个再发送");
    let voice = UttOverride::parse_voice(voice).map_err(|_| bad_voice())?;
    let rate = UttOverride::parse_rate(rate)
        .map_err(|_| AppErrorDto::rejected("confirm_rate_invalid", "语速要在 0.7 到 1.5 之间"))?;
    Ok(UttOverride { voice, rate })
}

/// 确认面板：回译核对（`speak.backtranslate` 打开时）。异步：立即返回，结果经 `confirm_backtranslation` 事件；
/// 失败/被顶替时事件的 `text=null`，前端静默回退为无回译。
#[tauri::command]
#[specta::specta]
pub fn confirm_backtranslate(state: State<'_, AppState>, utt_id: u32, text: String) -> Res<()> {
    let n = text.trim().chars().count();
    if n == 0 || n > 500 {
        return Err(AppErrorDto::rejected(
            "backtranslate_text",
            "没有可核对的译文，或译文太长",
        ));
    }
    speak_cmds::backtranslate(speak_rt(&state)?, u64::from(utt_id), text);
    Ok(())
}

/// 确认面板：放弃。
#[tauri::command]
#[specta::specta]
pub fn confirm_discard(state: State<'_, AppState>, utt_id: u32) -> Res<()> {
    let _ = utt_id; // 发言链路同一时刻只有一句待确认
    speak_cmds::confirm_discard(speak_rt(&state)?, Some(u64::from(utt_id)));
    Ok(())
}

/// 确认面板：重录（丢弃本句并回到待说话；hold=免按住的锁定录音，toggle=直接开始，live=连续监听本来就在继续）。
#[tauri::command]
#[specta::specta]
pub fn confirm_rerecord(state: State<'_, AppState>, utt_id: u32) -> Res<()> {
    let _ = utt_id; // 发言链路同一时刻只有一句待确认
    speak_cmds::confirm_rerecord(speak_rt(&state)?, Some(u64::from(utt_id)));
    Ok(())
}

/// 确认面板：用（可能被编辑过的）原文重新翻译；结果经新的 `confirm_request` 回到面板。
#[tauri::command]
#[specta::specta]
pub fn retranslate(state: State<'_, AppState>, utt_id: u32, raw: String) -> Res<()> {
    speak_cmds::retranslate(speak_rt(&state)?, Some(u64::from(utt_id)), raw);
    Ok(())
}

/// 发送快捷短语：命中预翻译缓存直发，否则现翻。
#[tauri::command]
#[specta::specta]
pub fn speak_phrase(state: State<'_, AppState>, id: String) -> Res<PhraseSent> {
    speak_cmds::speak_phrase(speak_rt(&state)?, &id)
        .map(|s| PhraseSent {
            direct: s == crate::speak::quick_speak::Sent::Direct,
        })
        .map_err(|_| AppErrorDto::rejected("phrase_unknown", "没有找到这条常用语"))
}

/// 撤回窗口内撤回（= 取消本句）。
#[tauri::command]
#[specta::specta]
pub fn speak_undo(state: State<'_, AppState>) -> Res<()> {
    speak_cmds::speak_undo(speak_rt(&state)?);
    Ok(())
}

/// 重发我说的上一句译音（热键 `hotkeys.replay` 同路径）。
#[tauri::command]
#[specta::specta]
pub fn replay_last(state: State<'_, AppState>) -> Res<()> {
    speak_cmds::replay_last(speak_rt(&state)?);
    Ok(())
}

/// 补读/重播某句译音：发言缓存里有 → 走虚拟麦重发（`speak`）；否则旁听补读缓存里有 → 重新排队朗读到自己耳机（`listen`）；
/// 都没有 → `none`（T-0056）。发言运行时没起来时仍可补读旁听句。
pub(crate) fn replay_source(svc: &Services, utt_id: u64) -> ReplaySource {
    if let Some(rt) = svc.speak.get() {
        if matches!(
            speak_cmds::tts_replay(rt, utt_id),
            speak_cmds::ReplayOutcome::Replayed
        ) {
            return ReplaySource::Speak;
        }
    }
    match svc.listen_replay.get() {
        Some(l) if l.replay(utt_id) => ReplaySource::Listen,
        _ => ReplaySource::None,
    }
}

#[tauri::command]
#[specta::specta]
pub fn tts_replay(state: State<'_, AppState>, utt_id: u64) -> Res<TtsReplayResult> {
    Ok(TtsReplayResult {
        source: replay_source(state.services(), utt_id),
    })
}

/// 字幕行内「听」（`subtitle_listen{utt_id, chain, text}`）：把这一句的译文**只合成并播到本机耳机**，
/// 绝不写虚拟麦、不重发、不产生新字幕；点即合成、不落盘。播放期间按既有回声门控抑制自采。
/// `chain` 决定译文语言（listen → `lang.mine`，speak → `lang.peer`）；`text` 是前端当前这一句的完整译文。
/// 异步返回，起播/结束走既有 `playback{state:"start"/"end",utt_id}`；合成失败发 `tts_listen_failed{utt_id}`。
/// 非法 `chain` / 空文本 → `rejected:subtitle_listen_invalid`；发言运行时未装配 → `unavailable:speak`。
#[tauri::command]
#[specta::specta]
pub fn subtitle_listen(
    state: State<'_, AppState>,
    utt_id: u32,
    chain: String,
    text: String,
) -> Res<()> {
    let chain = match chain.trim().to_ascii_lowercase().as_str() {
        "speak" => Chain::Speak,
        "listen" => Chain::Listen,
        _ => {
            return Err(AppErrorDto::rejected(
                "subtitle_listen_invalid",
                "这句现在不能听",
            ))
        }
    };
    let text = text.trim();
    if utt_id == 0 || text.is_empty() {
        return Err(AppErrorDto::rejected(
            "subtitle_listen_invalid",
            "这句没有译文，不能听",
        ));
    }
    let rt = speak_rt(&state)?;
    speak_cmds::subtitle_listen(rt, u64::from(utt_id), chain, text.to_string());
    Ok(())
}

/// 未念快照（`listen_unread_count`；与 `subtitle_unread` 同源）。字幕窗与面板读同一个 N。
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize, specta::Type)]
pub struct ListenUnreadSnapshot {
    /// N = 尚未播过的句子数。
    pub count: u32,
    pub first_utt_id: Option<u64>,
    pub first_seq: Option<u64>,
    /// `unread` | `device_unavailable` | `output_volume_zero` | `yield`（可同时多个）。
    pub pause_reasons: Vec<String>,
}

#[tauri::command]
#[specta::specta]
pub fn listen_unread_count(state: State<'_, AppState>) -> Res<ListenUnreadSnapshot> {
    let s = state
        .services()
        .listen_replay
        .get()
        .map(|l| l.unread_snapshot())
        .unwrap_or_default();
    Ok(ListenUnreadSnapshot {
        count: s.count,
        first_utt_id: s.first_utt_id,
        first_seq: s.first_seq,
        pause_reasons: s.pause_reasons.into_iter().map(String::from).collect(),
    })
}

/// 从最早未念句开始回放到耳机（不写虚拟麦）。返回是否排上了队。
#[tauri::command]
#[specta::specta]
pub fn listen_replay_unread(state: State<'_, AppState>, from: Option<String>) -> Res<bool> {
    // 契约只允许 `earliest`（省略同义）；其他值不另造行为。
    let _ = from;
    Ok(state
        .services()
        .listen_replay
        .get()
        .is_some_and(|l| l.replay_unread()))
}

/// 暂停旁听译音朗读（S15；只停“把译文念出来”，字幕/识别/翻译照常）。
#[tauri::command]
#[specta::specta]
pub fn listen_voice_pause(state: State<'_, AppState>) -> Res<()> {
    if let Some(l) = state.services().listen_replay.get() {
        l.set_pause_reason(ptt_core::listen_unread::TtsPauseReason::Yield, true);
    }
    Ok(())
}

/// 恢复旁听译音朗读（面板「继续听译文」：立即恢复，不补念积压旧句）。
#[tauri::command]
#[specta::specta]
pub fn listen_voice_resume(state: State<'_, AppState>) -> Res<()> {
    if let Some(l) = state.services().listen_replay.get() {
        l.manual_resume();
    }
    Ok(())
}

/// 回答克隆声预告语询问（`play=true` 则下一句合成前先播一句说明）。
#[tauri::command]
#[specta::specta]
pub fn disclosure_answer(state: State<'_, AppState>, play: bool) -> Res<()> {
    speak_cmds::disclosure_answer(speak_rt(&state)?, play);
    // P1-2：询问时若字幕窗是为它临时显示的（`subtitle.enabled=false`），答复后收起；不改持久键。
    crate::overlay_auto::release_temp_show_installed();
    Ok(())
}

// ───────────── 快捷操作体系命令（T-0048b；契约 spec/ipc.md「快捷操作体系」） ─────────────

fn app_err(e: AppError) -> AppErrorDto {
    e.into()
}

#[tauri::command]
#[specta::specta]
pub fn scene_list(state: State<'_, AppState>) -> Res<crate::quick::SceneList> {
    Ok(state.scene_list())
}

/// 从当前配置截取白名单子集另存为场景（`groups` 缺省=全部；`name` 缺省=自动命名“场景 N”）。
#[tauri::command]
#[specta::specta]
pub fn scene_save(
    app: AppHandle,
    state: State<'_, AppState>,
    name: Option<String>,
    groups: Option<Vec<crate::quick::SceneGroup>>,
    overwrite_id: Option<String>,
) -> Res<crate::quick::SceneDto> {
    let (scene, applied) = state
        .scene_save(&crate::quick::SceneSaveArgs {
            name,
            groups,
            overwrite_id,
        })
        .map_err(app_err)?;
    emit_applied(&app, &applied);
    Ok(scene)
}

/// 重命名/置顶/绑定热键（清除热键请传空串 `""`；不传 = 保持不变；内置场景拒绝）。
#[tauri::command]
#[specta::specta]
pub fn scene_update(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    name: Option<String>,
    pinned: Option<bool>,
    hotkey: Option<String>,
) -> Res<crate::quick::SceneDto> {
    let (scene, applied) = state
        .scene_update(&crate::quick::SceneUpdateArgs {
            id,
            name,
            pinned,
            hotkey,
        })
        .map_err(app_err)?;
    emit_applied(&app, &applied);
    Ok(scene)
}

/// 删除用户场景（10 秒内可 `quick_undo`）。
#[tauri::command]
#[specta::specta]
pub fn scene_delete(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Res<crate::quick::QuickReceipt> {
    let (receipt, applied) = state.scene_delete(&id).map_err(app_err)?;
    emit_applied(&app, &applied);
    Ok(receipt)
}

/// 套用场景（`dry_run=true` 只预览，不写盘、无回执）。
#[tauri::command]
#[specta::specta]
pub fn scene_apply(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    dry_run: Option<bool>,
) -> Res<crate::quick::SceneApplied> {
    let (done, applied) = state
        .scene_apply(&id, dry_run.unwrap_or(false))
        .map_err(app_err)?;
    emit_applied(&app, &applied);
    Ok(done)
}

/// 互换语言方向（清空翻译上下文，可撤销）。
#[tauri::command]
#[specta::specta]
pub fn lang_swap(app: AppHandle, state: State<'_, AppState>) -> Res<crate::quick::QuickReceipt> {
    let (receipt, applied) = state.lang_swap().map_err(app_err)?;
    emit_applied(&app, &applied);
    Ok(receipt)
}

/// 撤销最近一次可撤销操作（10 秒内；被之后改动的键不覆盖）。
#[tauri::command]
#[specta::specta]
pub fn quick_undo(
    app: AppHandle,
    state: State<'_, AppState>,
    op_id: u64,
) -> Res<crate::quick::QuickUndoResult> {
    let (res, applied) = state.quick_undo(op_id).map_err(app_err)?;
    emit_applied(&app, &applied);
    Ok(res)
}

/// 发言静音（运行态，不改配置、不翻转预设）。
#[tauri::command]
#[specta::specta]
pub fn speak_mute(state: State<'_, AppState>, muted: bool) -> Res<()> {
    state.speak_mute(muted).map_err(app_err)
}

/// 冷启动补一次聚合状态快照，之后订阅 `tray_state` 事件。
#[tauri::command]
#[specta::specta]
pub fn tray_state_get(state: State<'_, AppState>) -> Res<crate::quick::TrayState> {
    Ok(state.tray_state())
}

/// 唯一动作执行器（原生菜单、字幕内联、热键共用）。
#[tauri::command]
#[specta::specta]
pub fn quick_run(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    arg: Option<Value>,
) -> Res<crate::quick::QuickResult> {
    let run = state.quick_run(&id, arg.as_ref());
    emit_applied(&app, &run.applied);
    // 出路是向导窗口（虚拟麦横幅）：后端直接开，不依赖前端按 route 自己导航。
    if run
        .result
        .open
        .as_ref()
        .is_some_and(|o| o.window == "wizard")
    {
        open_wizard_window(&app, run.result.open.as_ref().map(|o| o.route.as_str()));
    }
    Ok(run.result)
}

/// 打开向导窗口并（可选）落到某一步（`route` 形如 `wizard/vmic`、`wizard/permissions`，B436/B364②）：
/// 窗口已开→发 `quick://open` 给 `wizard` 窗口；未开→先存 `pending_wizard_route`，向导挂载后经
/// `wizard_open_pending` 取一次。
fn open_wizard_window(app: &AppHandle, route: Option<&str>) {
    let label = WindowKind::Wizard.spec().label;
    let existed = tauri::Manager::get_webview_window(app, label).is_some();
    if let (Some(r), false) = (route, existed) {
        ipc_events::pending_wizard_route().set(r.to_string());
    }
    if let Err(e) = windows::open(app, WindowKind::Wizard) {
        tracing::warn!(target: "ptt::app", err = %e, "quick open wizard failed");
    }
    if let (Some(r), true) = (route, existed) {
        if let Err(e) = tauri::Emitter::emit_to(app, label, crate::quick::QUICK_OPEN_EVENT, r) {
            tracing::warn!(target: "ptt::app", err = %e, "quick open wizard route emit failed");
        }
    }
}

/// Rust 侧入口（原生菜单点击、热键）：同 `quick_run`，另把不可用项的“出路”（打开主窗口）直接办了。
pub fn run_quick(
    app: &AppHandle,
    state: &AppState,
    id: &str,
    arg: Option<&Value>,
) -> crate::quick::QuickResult {
    let run = state.quick_run(id, arg);
    emit_applied(app, &run.applied);
    if let Some(open) = &run.result.open {
        if open.window == "wizard" {
            open_wizard_window(app, Some(open.route.as_str()));
        } else {
            open_main_route(app, &open.route);
        }
    }
    run.result
}

/// 打开主窗口并导航到 `route`：主窗口已开则直接发 `quick://open` 事件；
/// 还没开（按需创建、前端尚未订阅，事件会丢）则先存为待取落点，前端挂载后经 `quick_open_pending` 取走。
pub fn open_main_route(app: &AppHandle, route: &str) {
    let label = WindowKind::Main.spec().label;
    let existed = tauri::Manager::get_webview_window(app, label).is_some();
    if !existed {
        ipc_events::pending_open_route().set(route.to_string());
    }
    if let Err(e) = windows::open(app, WindowKind::Main) {
        tracing::warn!(target: "ptt::app", err = %e, "quick open main failed");
    }
    if existed {
        if let Err(e) = tauri::Emitter::emit_to(app, label, crate::quick::QUICK_OPEN_EVENT, route) {
            tracing::warn!(target: "ptt::app", err = %e, "quick open route emit failed");
        }
    }
}

/// 字幕窗等非主窗口：打开主窗口并去某落点（主窗口未开时落点存为待取，见 `open_main_route`）。
#[tauri::command]
#[specta::specta]
pub fn quick_open_main(app: AppHandle, route: String) -> Res<()> {
    open_main_route(&app, &route);
    Ok(())
}

/// 主窗口挂载并订阅 `quick://open` 之后取一次“创建前被请求的落点”（取走即清）；没有则 `None`。
#[tauri::command]
#[specta::specta]
pub fn quick_open_pending() -> Res<Option<String>> {
    Ok(ipc_events::pending_open_route().take())
}

/// 向导窗口挂载并订阅 `quick://open` 之后取一次“创建前被请求的落点”（取走即清，同 `quick_open_pending`）。
#[tauri::command]
#[specta::specta]
pub fn wizard_open_pending() -> Res<Option<String>> {
    Ok(ipc_events::pending_wizard_route().take())
}

pub fn builder() -> Builder<tauri::Wry> {
    use crate::ipc_settings as s;
    Builder::<tauri::Wry>::new()
        .commands(collect_commands![
            crate::ipc_window::window_request_key,
            crate::ipc_window::window_release_key,
            crate::ipc_window::overlay_set_interactive_regions,
            crate::ipc_window::overlay_handle_state,
            crate::ipc_window::overlay_persist_size,
            crate::ipc_preflight::preflight_run,
            crate::ipc_preflight::preflight_loopback,
            crate::ipc_selftest::selftest_start,
            crate::ipc_selftest::selftest_cancel,
            crate::ipc_selftest::selftest_last_get,
            crate::ipc_selftest::selftest_explain,
            crate::ipc_diag::health_check,
            crate::ipc_diag::pack_plan_get,
            crate::ipc_diag::diag_metrics,
            crate::ipc_diag::diagnostics_reveal,
            crate::ipc_selftest::output_device_get,
            crate::ipc_selftest::selftest_device_revert,
            crate::ipc_settings::diagnostics_preview,
            passthrough_state_get,
            crate::ipc_lan_captions::lan_captions_set,
            crate::ipc_lan_captions::lan_captions_status,
            levels_watch,
            speak_mode_get,
            speak_mode_set,
            speak_off_choice,
            s::ui_state_get,
            s::ui_state_set,
            get_snapshot,
            get_platform_caps,
            open_window,
            close_window,
            session_start,
            session_end,
            record_set,
            record_state_get,
            quit_request,
            quit_save,
            quit_now,
            recovery_abnormal_get,
            recovery_abnormal_dismiss,
            unsaved_subtitle_has_content,
            panic_resume,
            listen_pause,
            listen_resume,
            speak_cancel,
            panic_stop,
            speak_press,
            speak_release,
            speak_toggle,
            stop_playback,
            speak_preview,
            voice_effective_get,
            voice_preview,
            voice_test_tone,
            speak_retry,
            confirm_send,
            confirm_discard,
            retranslate,
            speak_phrase,
            speak_undo,
            replay_last,
            tts_replay,
            subtitle_listen,
            listen_unread_count,
            listen_replay_unread,
            listen_voice_pause,
            listen_voice_resume,
            disclosure_answer,
            scene_list,
            scene_save,
            scene_update,
            scene_delete,
            scene_apply,
            lang_swap,
            quick_undo,
            speak_mute,
            tray_state_get,
            quick_run,
            s::local_llm_probe,
            s::llm_list_models,
            s::llm_test,
            crate::ipc_wizard::translate_test,
            crate::ipc_wizard::bench_run,
            crate::ipc_wizard::bench_cancel,
            crate::ipc_auto::capability_report,
            crate::ipc_auto::audio_devices_list,
            crate::ipc_auto::mic_routing_facts,
            crate::ipc_auto::system_audio_apps,
            crate::ipc_auto::get_tap_caps,
            crate::ipc_auto::probe_tap_caps,
            crate::ipc_auto::translate_route_status,
            crate::ipc_auto::translate_route_reset,
            crate::ipc_sysmt::system_mt_status,
            crate::ipc_sysmt::system_mt_prepare,
            crate::ipc_sysmt::retry_system_mt,
            crate::ipc_wizard::driver_status,
            crate::ipc_wizard::driver_install,
            crate::ipc_wizard::driver_repair,
            crate::ipc_wizard::driver_loopback_test,
            crate::ipc_wizard::models_disk_check,
            crate::ipc_models::models_status,
            crate::ipc_models::open_storage_settings,
            crate::ipc_models::pack_status,
            crate::ipc_models::models_verify,
            crate::ipc_models::models_repair,
            crate::ipc_models::models_download,
            crate::ipc_models::models_cancel,
            crate::ipc_models::models_delete,
            crate::ipc_models::models_leftovers,
            crate::ipc_models::models_delete_leftover,
            crate::ipc_models::models_set_plan,
            crate::ipc_models::models_set_preference,
            crate::ipc_models::uninstall_plan,
            crate::ipc_models::uninstall_run,
            s::get_config,
            s::set_config,
            s::apply_preset,
            s::restore_recommended,
            s::config_export,
            s::config_import,
            s::onboarding_set,
            s::perms_check,
            s::perms_request,
            s::perms_open_settings,
            s::notify_permission_denied,
            crate::ipc_vmic::virtual_mic_status,
            crate::ipc_vmic::virtual_mic_set_target,
            crate::ipc_vmic::virtual_mic_acknowledge,
            crate::ipc_vmic::virtual_mic_open_installer,
            s::licenses_open,
            s::app_version,
            crate::build_info::build_info,
            s::app_restart,
            confirm_rerecord,
            confirm_backtranslate,
            quick_open_main,
            quick_open_pending,
            wizard_open_pending,
            s::hotkeys_check,
            crate::ipc_hotkey_test::hotkey_test,
            crate::ipc_hotkey_test::hotkeys_suspend,
            s::hotwords_set,
            s::hotword_add,
            s::hotword_pinyin,
            s::glossary_list,
            s::glossary_create,
            s::glossary_rename,
            s::glossary_set_enabled,
            s::glossary_add_word,
            s::glossary_update_word,
            s::glossary_set_word,
            s::glossary_remove_word,
            s::glossary_delete,
            s::rehearsal_set,
            s::get_data_flow,
            s::get_outbound_log,
            s::clear_outbound_log,
            s::get_network_peers,
            s::run_erase,
            s::run_self_check,
            s::fix_check,
            crate::ipc_diag::export_diagnostics,
            s::usage_get,
            s::cloud_status,
            s::cloud_usage_get,
            s::clear_usage,
            s::list_sessions,
            s::rename_session,
            s::clear_history,
            s::delete_session,
            s::history_disk_usage,
            s::history_scrub,
            crate::ipc_replay::replay_probe,
            crate::ipc_replay::replay_pick_wav,
            crate::ipc_replay::replay_start,
            crate::ipc_replay::replay_current,
            crate::ipc_replay::replay_status,
            crate::ipc_replay::replay_cancel,
            crate::ipc_replay::replay_resume,
            crate::ipc_replay::replay_abandon,
            crate::ipc_replay::replay_discard,
            crate::ipc_history::get_session,
            crate::ipc_history::list_interruptions,
            crate::ipc_history::history_edit_translation,
            crate::ipc_history::history_undo,
            crate::ipc_history::history_replace_preview,
            crate::ipc_history::history_replace,
            crate::ipc_history::session_summary_generate,
            crate::ipc_history::search_history,
            crate::ipc_history::minutes_get,
            crate::ipc_history::minutes_refresh,
            crate::ipc_history::minutes_item_edit,
            crate::ipc_history::minutes_item_pin,
            crate::ipc_history::minutes_item_delete,
            crate::ipc_history::minutes_topic_rename,
            crate::ipc_history::minutes_topic_delete,
            crate::ipc_history::minutes_export,
            crate::ipc_history::minutes_copy,
            crate::ipc_history::speakers_view,
            crate::ipc_history::speakers_known,
            crate::ipc_history::speakers_rename,
            crate::ipc_history::speakers_merge,
            crate::ipc_history::speakers_reassign,
            crate::ipc_history::speakers_split,
            crate::ipc_history::utt_edit_translation,
            crate::ipc_history::asr_retry,
            crate::ipc_history::utt_store_id,
            crate::ipc_history::backfill_undo,
            crate::ipc_history::backfill_recent,
        ])
        .events(collect_events![
            crate::ipc_hotkey_test::HotkeyTestResult,
            StateEvent,
            OutputLockEvent,
            ErrorEvent,
            UsageUpdateEvent,
            ipc_events::SubtitleDraftEvent,
            ipc_events::SubtitleFinalEvent,
            ipc_events::SubtitlePatchEvent,
            ipc_events::SubtitleUnreadEvent,
            ipc_events::LinkStateEvent,
            ipc_events::DegradedEvent,
            ipc_events::LinkRecoveredEvent,
            ipc_events::LanCaptionsStateEvent,
            ipc_events::BacklogLevelEvent,
            ipc_events::LangHintEvt,
            ipc_events::ListenHealthEvt,
            ipc_events::HotkeyBusyEvent,
            ipc_events::PlaybackEvent,
            ipc_events::PipelineStageEvent,
            ipc_events::PowerEvent,
            ipc_events::LlmStatusEvent,
            ipc_events::PerfWarningEvent,
            ipc_events::PhraseCacheEvent,
            ipc_events::TtsSkippedEvent,
            ipc_events::TtsListenFailedEvent,
            ipc_events::SpeakFailedEvent,
            ipc_events::SpeakMicStateEvent,
            ipc_events::PlaybackBacklogEvent,
            ipc_events::ConfirmRequestEvent,
            ipc_events::SpeakOffPromptEvent,
            ipc_events::ConfirmQueueEvent,
            ipc_events::ConfirmBacktranslationEvent,
            ipc_events::UndoWindowEvent,
            ipc_events::MicReadyEvent,
            ipc_events::DisclosureAskEvent,
            ipc_events::SpeakModeStateEvent,
            ipc_events::RecordChangedEvent,
            ipc_events::MuteStateEvent,
            ipc_events::MinutesCountEvent,
            ipc_events::PassthroughStateEvent,
            ipc_events::AudioLevelsEvent,
            ipc_events::SelftestProgressEvent,
            ipc_events::SelftestDoneEvent,
            ipc_events::SelftestFixEvent,
            ipc_events::MicVoicedEvent,
            ipc_events::SysStatsEvent,
            ipc_events::PermChangedEvent,
            ipc_events::DeviceChangedEvent,
            ipc_events::TapCapsEvent,
            ipc_events::DownloadProgressEvent,
            ipc_events::BenchStepEvent,
            ipc_events::TrayStateEvent,
            ipc_events::SceneChangedEvent,
            ipc_events::OverlayModeChangedEvent,
            ipc_events::OverlayMinutesModeEvent
        ])
        // seq/ts 为 u64/i64，取值远小于 2^53，按 number 导出
        .dangerously_cast_bigints_to_number()
        .disable_serde_phases()
}

/// 导出 TypeScript 绑定（确定性输出，不含时间戳）。
pub fn export_bindings(path: &str) -> Result<(), String> {
    builder()
        .export(
            Typescript::default()
                .header("// 由 tauri-specta 生成（scripts/gen-bindings.sh），前端不得手改。"),
            path,
        )
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::composition::pipeline::testing::{Call, RecordingPipeline};
    use ptt_core::Action;
    use std::sync::Arc;

    fn state_with(p: Arc<RecordingPipeline>) -> AppState {
        AppState::with_services(Services::in_memory().with_pipeline(p))
    }

    struct FakeReplay(u64);
    impl crate::listen::ports::ListenReplay for FakeReplay {
        fn replay(&self, utt_id: u64) -> bool {
            utt_id == self.0
        }
        fn replay_latest(&self) -> bool {
            true
        }
    }

    /// 票 133 MIC-5：横幅「知道了」是 AppState 的会话状态——关主窗再开仍有效，重启才清零。
    #[test]
    fn banner_dismissal_is_session_state_shared_across_clones() {
        let s = AppState::new();
        assert!(!s.banner_dismissed("default_input"));
        s.dismiss_banner("default_input");
        assert!(s.banner_dismissed("default_input"));
        assert!(!s.banner_dismissed("model"), "只收起点过的那一类");
        assert!(
            s.clone().banner_dismissed("default_input"),
            "关主窗再开复用同一 AppState（Clone 共享内部状态）"
        );
    }

    /// T-0056：发言缓存没有 → 转旁听补读；都没有 → none；发言运行时未就绪也不影响旁听补读。
    #[test]
    fn tts_replay_falls_through_to_listen_chain_then_none() {
        let svc = Services::in_memory();
        assert_eq!(
            replay_source(&svc, 7),
            ReplaySource::None,
            "未装配旁听补读 → none"
        );
        // 允许丢弃：测试装配注入，返回值不参与断言
        let _ = svc.listen_replay.set(Arc::new(FakeReplay(7)));
        assert_eq!(replay_source(&svc, 7), ReplaySource::Listen);
        assert_eq!(replay_source(&svc, 8), ReplaySource::None);
    }

    fn states(a: &Applied) -> Vec<&StateEvent> {
        a.events
            .iter()
            .filter_map(|o| match o {
                Outbound::State(e) => Some(e),
                _ => None,
            })
            .collect()
    }

    /// 评审 P2 #9：链路句柄里同步重入 `AppState`（就地执行，不排到自己后面）不得死锁；
    /// 并发调用时链路收到的动作顺序与状态机步进顺序一致（这里用会话起止：Started 一定先于 Ended）。
    #[test]
    fn pipeline_dispatch_is_serialized_and_tolerates_reentrancy() {
        use crate::composition::pipeline::PipelineHandle;
        use std::sync::OnceLock;

        struct Reenter {
            st: OnceLock<AppState>,
            log: std::sync::Mutex<Vec<String>>,
        }
        impl PipelineHandle for Reenter {
            fn run_actions(&self, _c: Chain, _a: &[Action]) {}
            fn panic_stop(&self) {}
            fn session_started(&self, id: u64) {
                // 重入：在分发线程里再调一次 AppState（旁听暂停会产生动作并回到本句柄）。
                if let Some(s) = self.st.get() {
                    // 允许丢弃：测试装配返回值不参与断言
                    let _ = s.tray_inputs();
                    // 允许丢弃：测试装配返回值不参与断言
                    let _ = s.listen_pause();
                }
                self.log.lock().unwrap().push(format!("start{id}"));
            }
            fn session_ended(&self, id: u64) {
                self.log.lock().unwrap().push(format!("end{id}"));
            }
        }
        let p = Arc::new(Reenter {
            st: OnceLock::new(),
            log: std::sync::Mutex::new(Vec::new()),
        });
        let s = AppState::with_services(Services::in_memory().with_pipeline(p.clone()));
        // 允许丢弃：测试装配注入，返回值不参与断言
        let _ = p.st.set(s.clone());
        let (tx, rx) = std::sync::mpsc::channel();
        let s2 = s.clone();
        std::thread::spawn(move || {
            let (id, _) = s2.session_start().unwrap();
            s2.session_end();
            // 允许丢弃：事件/消息发送，接收端已退出时不视为失败
            let _ = tx.send(id);
        });
        let id = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("重入不得死锁");
        let log = p.log.lock().unwrap().clone();
        assert_eq!(log, vec![format!("start{id}"), format!("end{id}")]);
    }

    /// 发言运行时未装配（热键配置非法）时，发言命令必须给白话 `unavailable:speak`，不得是 `not_ready`。
    #[test]
    fn speak_rt_without_runtime_is_plain_unavailable_not_not_ready() {
        let state = AppState::with_services(crate::composition::Services::in_memory());
        let err = match speak_rt(&state) {
            Err(e) => e,
            Ok(_) => panic!("发言运行时未装配时不应返回运行时"),
        };
        assert_eq!(err.code, "E_INTERNAL");
        assert_eq!(err.detail.as_deref(), Some("unavailable:speak"));
        assert!(err.user_message.contains("发言功能没能启动"));
        assert!(!err.user_message.contains("E_"));
        assert_eq!(err.buttons, vec!["导出诊断".to_string()]);
    }

    #[test]
    fn not_ready_error_is_recognizable_and_has_no_code_in_message() {
        let e = AppErrorDto::not_ready("confirm_send");
        assert_eq!(e.detail.as_deref(), Some("not_ready:confirm_send"));
        assert!(!e.user_message.contains("E_"));
        assert!(e.buttons.len() <= 2);
    }

    #[test]
    fn state_events_have_monotonic_seq_and_per_chain_gen() {
        let s = AppState::new();
        let a = s.apply_phase(Chain::Listen, Phase::Capturing, None);
        s.bump_gen(Chain::Speak);
        let b = s.apply_phase(Chain::Speak, Phase::Capturing, None);
        assert!(b.seq > a.seq);
        assert_eq!((a.gen, b.gen), (0, 1));
        assert_eq!(a.kind, "state");
        let snap = s.snapshot();
        assert_eq!(snap.api_version, API_VERSION);
        assert_eq!(snap.seq, b.seq);
        assert_eq!(snap.state.listen, PhaseDto::Capturing);
    }

    #[test]
    fn caps_dto_is_snake_case_strings() {
        let d: PlatformCapsDto = crate::platform::caps().into();
        assert_eq!(d.platform, "macos");
        assert_eq!(d.tray_kind, "menu_bar");
        assert!(d.permissions_required.contains(&"system_audio".to_string()));
        // bl-13：热键规则随能力表下发（保留键、符号、仅 Option 拒绝），前端不再写死 macOS 规则。
        assert!(d.hotkey_rules.rejects_option_only);
        assert_eq!(d.hotkey_rules.glyphs.ctrl, "⌃");
        assert_eq!(
            d.hotkey_rules.key_labels.get("Enter").map(String::as_str),
            Some("Return")
        );
        assert!(d
            .hotkey_rules
            .reserved
            .iter()
            .any(|r| r.spec == "Cmd+Space" && r.why == "Spotlight"));
    }

    #[test]
    fn phase_dto_covers_all_core_phases() {
        for p in Phase::ALL {
            let _: PhaseDto = p.into();
        }
    }

    #[test]
    fn session_start_publishes_state_bumps_gen_creates_store_row_and_notifies_pipeline() {
        let rec = Arc::new(RecordingPipeline::default());
        let s = state_with(rec.clone());
        // UX-8：旁听默认关；本用例验证会话开始时采集链路的事件。
        s.services()
            .config
            .set_patch(&serde_json::json!({ "listen": { "enabled": true } }))
            .unwrap();
        let before = s.snapshot();
        let (id, a) = s.session_start().unwrap();
        let ev = states(&a);
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0].data.state, PhaseDto::Capturing);
        assert_eq!(ev[0].chain, ChainTag::Listen);
        assert_eq!(ev[0].gen, 1, "会话开始 gen+1，事件携带新 gen");
        assert!(ev[0].seq > before.seq);
        assert_eq!(s.snapshot().session_id, Some(id));
        assert_eq!(s.snapshot().state.listen, PhaseDto::Capturing);
        assert!(a.tray.session_active);
        assert_eq!(
            s.services().session_marker.load(Ordering::Relaxed),
            id,
            "用量 sink 按它给行打会话标签"
        );
        let rows = s.services().store.lock().unwrap().list_sessions();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, i64::try_from(id).unwrap());
        let calls = rec.calls();
        assert_eq!(calls[0], Call::Started(id));
        assert!(calls.contains(&Call::Actions(Chain::Listen, vec![Action::StartCapture])));
    }

    #[test]
    fn second_session_start_errors_without_new_store_row() {
        let s = AppState::new();
        s.session_start().unwrap();
        let e = s.session_start().unwrap_err();
        assert_eq!(e.detail.as_deref(), Some("session_already_active"));
        assert_eq!(s.services().store.lock().unwrap().list_sessions().len(), 1);
    }

    /// N-1181：记录保存成功后「本次运行有字幕」事实复位，之后退出不再提示「字幕不会保存」。
    #[test]
    fn subtitle_seen_resets_after_record_saved() {
        let s = AppState::new();
        s.record_set(true).unwrap();
        s.mark_subtitle_seen();
        assert!(s.subtitle_seen(), "记录中有字幕 → 事实为真");
        s.record_set(false).unwrap();
        assert!(!s.subtitle_seen(), "记录保存成功后事实复位");
        let d = s.quit_request();
        assert_eq!(d.action, "quit", "保存后空闲退出不再打扰");
        assert!(!d.subtitle_notice, "已保存的字幕不该再提示会丢");
    }

    /// N-1181：开新场（开始新记录）即视为新的「本次运行」，事实复位。
    #[test]
    fn subtitle_seen_resets_on_new_record() {
        let s = AppState::new();
        s.mark_subtitle_seen();
        s.session_start().unwrap();
        assert!(!s.subtitle_seen(), "开新场后重新计「本次运行」");
    }

    /// N-1181 对照：看过字幕且从未保存记录，退出仍必须提示。
    #[test]
    fn subtitle_seen_without_record_still_notices_on_quit() {
        let s = AppState::new();
        s.mark_subtitle_seen();
        let d = s.quit_request();
        assert_eq!(d.action, "confirm");
        assert!(d.subtitle_notice);
    }

    #[test]
    fn pause_resume_end_publish_and_end_closes_store_session() {
        let s = AppState::new();
        s.services()
            .config
            .set_patch(&serde_json::json!({ "listen": { "enabled": true } }))
            .unwrap();
        let (id, _) = s.session_start().unwrap();
        let a = s.listen_pause().unwrap();
        assert_eq!(states(&a)[0].data.state, PhaseDto::Idle);
        assert_eq!(a.tray.listen, crate::tray::ListenMode::Paused);
        let a = s.listen_resume().unwrap();
        assert_eq!(states(&a)[0].data.state, PhaseDto::Capturing);
        let a = s.session_end();
        assert_eq!(states(&a)[0].data.state, PhaseDto::Idle);
        assert!(!a.tray.session_active);
        assert_eq!(s.snapshot().session_id, None);
        assert_eq!(s.services().session_marker.load(Ordering::Relaxed), 0);
        let row = s
            .services()
            .store
            .lock()
            .unwrap()
            .get_session(i64::try_from(id).unwrap())
            .unwrap();
        assert!(row.ended_at.is_some());
        // 幂等
        assert!(s.session_end().events.is_empty());
    }

    /// 票 05：`SessionEnd` 无会话时也必须清空 `drain_session`，否则旧会话 id 残留，
    /// 之后到达的排队句会被归到错误的旧会话；有会话结束时仍要留下刚结束的 id（N-1317）。
    #[test]
    fn session_end_clears_stale_drain_session_even_without_session() {
        let s = AppState::new();
        // 模拟上一次会话结束后残留的 drain id。
        s.services().drain_session.store(42, Ordering::Relaxed);
        // 无会话直接结束（幂等路径）：residue 必须清掉。
        assert!(s.session_end().events.is_empty(), "无会话结束不发布事件");
        assert_eq!(
            s.services().drain_session.load(Ordering::Relaxed),
            0,
            "无会话结束 → 不留下旧会话 id，排队句不会归错场"
        );
        // 有会话结束：drain 仍是刚结束的会话 id，交给尚未落库的排队句。
        let (id, _) = s.session_start().unwrap();
        assert!(!s.session_end().events.is_empty(), "结束会话应发布状态事件");
        assert_eq!(
            s.services().drain_session.load(Ordering::Relaxed),
            id,
            "有会话结束 → 排队句按刚结束的会话落库（N-1317）"
        );
    }

    #[test]
    fn pause_without_session_is_error_and_publishes_nothing() {
        let s = AppState::new();
        assert!(s.listen_pause().is_err());
        assert_eq!(s.snapshot().seq, 0);
    }

    #[test]
    fn panic_stop_notifies_pipeline_first_locks_output_and_unlocks_on_ptt() {
        let rec = Arc::new(RecordingPipeline::default());
        let s = state_with(rec.clone());
        s.session_start().unwrap();
        let a = s.panic_stop();
        assert_eq!(
            rec.calls()
                .iter()
                .filter(|c| **c == Call::PanicStop)
                .count(),
            1
        );
        let first_panic = rec
            .calls()
            .iter()
            .position(|c| *c == Call::PanicStop)
            .unwrap();
        let first_close_gate = rec
            .calls()
            .iter()
            .position(|c| matches!(c, Call::Actions(_, v) if v.contains(&Action::CloseGate)))
            .unwrap();
        assert!(
            first_panic < first_close_gate,
            "句柄的 panic_stop 先于状态机动作"
        );
        // 发言侧的“锁定/解锁”是发言 actor 的决定（FT-72），经观测回来；`AppState` 自己不替它宣告锁定。
        // （没有发言运行时：旁听侧会在全停批之后单独补一次 `OutputUnlock`，locked=false 允许。）
        assert!(
            !a.events
                .iter()
                .any(|o| matches!(o, Outbound::OutputLock(e) if e.data.locked)),
            "发言 actor 还没宣告锁定，AppState 不得抢先发 output_lock{{locked:true}}"
        );
        let a = s.speak_observe(SpeakObs::Ui(UiEvent::OutputLocked));
        assert!(a.tray.emergency_stop);
        assert!(a
            .events
            .iter()
            .any(|o| matches!(o, Outbound::OutputLock(e) if e.data.locked)));
        // PTT 再按：发言 actor 解锁并宣告，旁听补发 OutputUnlock，托盘离开紧急停止
        let a = s.speak_observe(SpeakObs::Ui(UiEvent::OutputUnlocked));
        assert!(a
            .events
            .iter()
            .any(|o| matches!(o, Outbound::OutputLock(e) if !e.data.locked)));
        assert!(!a.tray.emergency_stop);
        assert!(
            rec.calls().iter().any(
                |c| matches!(c, Call::Actions(Chain::Listen, v) if v.contains(&Action::CloseGate))
            ),
            "旁听侧已被锁定（动作经句柄下发）"
        );
    }

    #[test]
    fn dispatch_on_speak_chain_is_refused_speak_actor_is_authoritative() {
        let s = AppState::new();
        s.session_start().unwrap();
        let before = s.snapshot();
        let a = s.dispatch(Chain::Speak, CoreEvent::PressStart);
        assert!(a.events.is_empty() && !a.handled);
        assert_eq!(s.snapshot().state.speak, before.state.speak);
    }

    #[test]
    fn speak_cancel_without_activity_is_noop() {
        let s = AppState::new();
        let a = s.speak_cancel();
        assert!(a.events.is_empty());
    }

    #[test]
    fn listen_start_opens_session_when_absent_and_resumes_when_paused() {
        let s = AppState::new();
        s.listen_start().unwrap();
        assert!(s.meeting_active());
        s.listen_pause().unwrap();
        let a = s.listen_start().unwrap();
        assert_eq!(a.tray.listen, crate::tray::ListenMode::On);
        assert_eq!(s.snapshot().state.listen, PhaseDto::Capturing);
    }

    #[test]
    fn listen_start_with_listen_disabled_still_starts_capture_on_explicit_request() {
        let s = AppState::new();
        s.services()
            .config
            .set_patch(&serde_json::json!({ "listen": { "enabled": false } }))
            .unwrap();
        s.listen_start().unwrap();
        assert_eq!(s.snapshot().state.listen, PhaseDto::Capturing);
    }

    #[test]
    fn run_off_during_listen_reports_discard_and_tray_shows_run_off() {
        let s = AppState::new();
        s.listen_start().unwrap();
        s.services()
            .config
            .set_patch(&serde_json::json!({ "run": { "enabled": false } }))
            .unwrap();
        let a = s.config_changed(vec!["run.enabled".into()]);
        assert_eq!(
            s.snapshot().state.listen,
            PhaseDto::Idle,
            "关运行立即停旁听"
        );
        assert!(s.tray_inputs().run_off, "托盘与面板同源：未运行");
        assert!(
            a.events.iter().any(|o| matches!(
                o,
                Outbound::QuickToast(t) if t.text == "这一句没送出去"
            )),
            "在途句丢弃要有可见告知（WB-1）；events={:?}",
            a.events
        );
    }

    #[test]
    fn heartbeat_ticks_only_with_session_and_when_due() {
        let s = AppState::new();
        assert!(!s.tick_heartbeat(1_000));
        s.session_start().unwrap();
        assert!(s.tick_heartbeat(1_000), "首次到期");
        assert!(!s.tick_heartbeat(1_001), "未到间隔不重复写");
    }

    #[test]
    fn quit_confirmation_signal_follows_session() {
        let s = AppState::new();
        assert!(!s.meeting_active());
        s.session_start().unwrap();
        assert!(s.meeting_active());
        s.session_end();
        assert!(!s.meeting_active());
    }

    #[test]
    fn placeholder_messages_are_filled_from_config_and_never_leak_braces() {
        let s = AppState::new();
        // 默认 8 秒；改配置后横幅文案随之变化
        let tr = |s: &AppState| -> String {
            let a = s.speak_observe(SpeakObs::Banner(ErrorCode::TrTimeout));
            a.events
                .iter()
                .find_map(|o| match o {
                    Outbound::Error(e) => Some(e.data.user_message.clone()),
                    _ => None,
                })
                .expect("error event")
        };
        // 发言链路：填发言翻译的总预算（12 s，不随 `timeout_s` 配置，N-744）
        assert_eq!(tr(&s), "翻译接口 12 秒没有响应");
        s.services()
            .config
            .set_patch(&serde_json::json!({"llm": {"tasks": {"translate": {"timeout_s": 15}}}}))
            .unwrap();
        assert_eq!(
            tr(&s),
            "翻译接口 12 秒没有响应",
            "发言预算是固定的 12 s，不跟 timeout_s 走"
        );
        // 其它链路（全局/旁听）仍按配置的单次超时
        let g = AppErrorDto::for_code(ErrorCode::TrTimeout, None, &s.services().config.get());
        assert_eq!(g.user_message, "翻译接口 15 秒没有响应");
        let d = AppErrorDto::disk_full(1.234);
        assert_eq!(d.user_message, "磁盘空间不够，还差约 1.3 GB");
        assert!(!d.user_message.contains('{'));
        // 全局错误事件同样走填充入口
        let Outbound::Error(e) = s.error_out(ErrorCode::TrTimeout, Some("x")) else {
            panic!("error out");
        };
        assert_eq!(e.chain, ChainTag::Global);
        assert_eq!(e.data.user_message, "翻译接口 15 秒没有响应");
    }

    #[test]
    fn tr_rate_terminal_copy_is_chain_specific_and_speak_never_promises_auto_retry() {
        let s = AppState::new();
        let data = |s: &AppState, code: ErrorCode| -> AppErrorDto {
            s.speak_observe(SpeakObs::Banner(code))
                .events
                .iter()
                .find_map(|o| match o {
                    Outbound::Error(e) => Some(e.data.clone()),
                    _ => None,
                })
                .expect("error event")
        };
        let speak = data(&s, ErrorCode::TrRate);
        assert_eq!(
            speak.user_message,
            "翻译接口请求过多，这句没翻成；点红点重试"
        );
        assert!(
            !speak.user_message.contains("自动重试"),
            "发言终态不得承诺自动重试（票 18）"
        );
        assert!(speak.buttons.is_empty(), "E_TR_RATE 文字表无按钮");
        let cfg = s.services().config.get();
        let listen = AppErrorDto::for_chain_code(Chain::Listen, ErrorCode::TrRate, &cfg);
        assert_eq!(listen.user_message, "翻译接口请求过多，稍后补齐译文");
        assert!(!listen.user_message.contains("自动重试"));
        // 默认句只描述退避重试窗口（其它链路/设置测试），终态横幅不复用。
        let base = AppErrorDto::for_code(ErrorCode::TrRate, None, &cfg);
        assert_eq!(base.user_message, "翻译接口请求过多，稍后自动重试");
    }

    #[test]
    fn broadcast_event_reaches_listen_state_machine_and_speak_cancel_without_runtime_is_noop() {
        let s = AppState::new();
        s.session_start().unwrap();
        let a = s.broadcast_event(CoreEvent::NetworkPath {
            online: false,
            kind: ptt_core::state::NetKind::Wifi,
        });
        assert!(a.events.iter().any(|o| matches!(
            o,
            Outbound::Ui(crate::ipc_events::UiOut::Power(e)) if e.data.value == "offline"
        )));
        assert!(s.speak_cancel().events.is_empty());
    }

    #[test]
    fn usage_update_event_is_global_chain_with_monotonic_seq() {
        let s = AppState::new();
        let Outbound::Usage(e) = s.usage_update_event() else {
            panic!("usage event");
        };
        assert_eq!(e.chain, ChainTag::Global);
        assert_eq!(e.gen, 0);
        assert_eq!(e.data.level, "ok");
        assert_eq!(s.snapshot().seq, e.seq);
    }

    // ───── 票 28：总结条目落库建记录 / 15 分钟无识别自动停（WB-2 / WB-14） ─────

    fn enable_minutes(s: &AppState) {
        s.services()
            .config
            .set_patch(&serde_json::json!({
                "llm": {"tasks": {"minutes": {"enabled": true}}}
            }))
            .unwrap();
    }

    fn add_listen_line(s: &AppState, session: u64) {
        s.services()
            .store
            .lock()
            .unwrap()
            .add_utterance(ptt_store::NewUtterance::new(
                i64::try_from(session).unwrap(),
                ptt_store::ChainKind::Listen,
                "k",
                1,
            ))
            .unwrap();
    }

    /// WB-2：记录开关关着、及时总结开着 → 产生内容的那一场自动有一条 `source=summary` 记录，
    /// 链路收到 `Started(id)`（旁听落库 + 纪要线程起跑），但 `record_state.on` 仍为 false。
    #[test]
    fn summary_record_is_created_without_recording_when_minutes_on() {
        let p = Arc::new(RecordingPipeline::default());
        let s = state_with(Arc::clone(&p));
        enable_minutes(&s);
        // 允许丢弃：测试只验证启动后的自动建记录，返回值不参与断言
        let _ = s.listen_boot();
        let id = s.lock().summary_id.expect("无记录也应自动建总结记录");
        assert!(!s.record_state().on, "记录开关必须保持关着");
        assert_eq!(s.snapshot().session_id, None, "总结记录不占用显式记录 id");
        assert!(
            p.calls().contains(&Call::Started(id)),
            "链路必须收到总结会话"
        );

        let store = s.services().store.lock().unwrap();
        let row = store.get_session(i64::try_from(id).unwrap()).unwrap();
        assert_eq!(row.source, ptt_store::SessionSource::Summary);
        drop(store);

        // 产生第一条内容后，历史里按普通场次出现（来源 summary 供前端标记）。
        add_listen_line(&s, id);
        let store = s.services().store.lock().unwrap();
        let list = crate::composition::history_svc::session_summaries(&**store, None, None);
        let hit = list.iter().find(|x| x.id == i64::try_from(id).unwrap());
        assert_eq!(hit.map(|x| x.source.as_str()), Some("summary"));
    }

    /// 空总结记录（还没产生任何内容）不进历史，避免无记录时出现空行。
    #[test]
    fn empty_summary_record_is_hidden_from_history() {
        let s = AppState::new();
        enable_minutes(&s);
        // 允许丢弃：测试只验证历史过滤，启动返回值不参与断言
        let _ = s.listen_boot();
        let id = i64::try_from(s.lock().summary_id.expect("总结记录")).unwrap();
        let store = s.services().store.lock().unwrap();
        assert!(
            crate::composition::history_svc::session_summaries(&**store, None, None)
                .iter()
                .all(|x| x.id != id)
        );
        drop(store);
        add_listen_line(&s, u64::try_from(id).unwrap());
        let store = s.services().store.lock().unwrap();
        assert!(
            crate::composition::history_svc::session_summaries(&**store, None, None)
                .iter()
                .any(|x| x.id == id)
        );
    }

    /// WB-14：连续 15 分钟没有识别结果 → 自动停记录、保留已记内容、给一行「长时间没有声音，记录已停止」。
    #[test]
    fn no_speech_timeout_stops_record_keeps_content_and_toasts() {
        let s = AppState::new();
        s.session_start().unwrap();
        let id = s.snapshot().session_id.expect("记录中");
        add_listen_line(&s, id);
        let now = now_ms();
        s.lock().last_asr_ms = Some(now - 15 * 60_000 - 1);
        let applied = s.tick_no_speech_stop(now).expect("到点必须自动停");
        assert!(!s.record_state().on, "记录应已停止");
        assert_eq!(s.record_state().count, 0, "记录状态回执不带已停会话");
        assert_eq!(
            s.services()
                .store
                .lock()
                .unwrap()
                .list_utterances(i64::try_from(id).unwrap())
                .len(),
            1,
            "停止后内容必须保留"
        );
        assert!(applied.events.iter().any(|o| matches!(
            o,
            Outbound::QuickToast(t) if t.text == "长时间没有声音，记录已停止"
        )));
        // 停止回执随 record_changed 下发：本场 1 句、时长可见。
        assert!(applied.events.iter().any(|o| matches!(
            o,
            Outbound::Ui(crate::ipc_events::UiOut::RecordChanged(e))
                if !e.data.on && e.data.count == Some(1) && e.data.duration_s.is_some()
        )));
        // 未到 15 分钟不停
        s.session_start().unwrap();
        let t = now_ms();
        s.lock().last_asr_ms = Some(t - 15 * 60_000 + 1_000);
        assert!(s.tick_no_speech_stop(t).is_none());
    }

    /// WB-14：暂停 / 恢复重置 15 分钟计时。
    #[test]
    fn no_speech_timer_resets_on_listen_pause_and_resume() {
        let s = AppState::new();
        s.session_start().unwrap();
        let now = now_ms();
        s.lock().last_asr_ms = Some(now - 16 * 60_000);
        s.listen_pause().unwrap();
        assert!(
            s.lock().last_asr_ms.is_some_and(|t| t >= now),
            "暂停后应重新计时"
        );
        assert!(s.tick_no_speech_stop(now).is_none());

        let now2 = now_ms();
        s.lock().last_asr_ms = Some(now2 - 16 * 60_000);
        s.listen_resume().unwrap();
        assert!(
            s.lock().last_asr_ms.is_some_and(|t| t >= now2),
            "恢复后应重新计时"
        );
        assert!(s.tick_no_speech_stop(now2).is_none());
    }

    /// N-1104：恢复行读出的 `session_id` 必须仍存在（`DiscardEmpty`/用户丢弃后该场可能已删）。
    #[test]
    fn recovery_abnormal_get_drops_session_id_that_no_longer_exists() {
        let d = tempfile::tempdir().unwrap();
        let svc = Services::new(
            crate::composition::config_svc::ConfigService::memory(),
            Box::new(ptt_store::MemoryStore::new()),
            Some(d.path().to_path_buf()),
            None,
        );
        let s = AppState::with_services(svc);
        s.services()
            .ui_state
            .write_recovery_abnormal(3, 1_000, Some(99), false);
        assert_eq!(
            s.recovery_abnormal_get().unwrap().session_id,
            None,
            "已删场次不得成为「查看这一场」目标"
        );

        let (id, _) = s.session_start().unwrap();
        s.services().ui_state.write_recovery_abnormal(
            3,
            1_000,
            Some(i64::try_from(id).unwrap()),
            false,
        );
        assert_eq!(
            s.recovery_abnormal_get().unwrap().session_id,
            Some(i64::try_from(id).unwrap()),
            "仍存在的场次照常给出跳转目标"
        );
    }

    /// 测试装配：内存库 + 故障注入句柄（装箱前取走，之后随时改）。
    fn state_with_fault_store() -> (
        AppState,
        std::sync::Arc<std::sync::Mutex<Option<ptt_store::StoreError>>>,
    ) {
        let store = ptt_store::MemoryStore::new();
        let fault = store.write_fault_handle();
        let svc = Services::new(
            crate::composition::config_svc::ConfigService::memory(),
            Box::new(store),
            None,
            None,
        );
        (AppState::with_services(svc), fault)
    }

    /// D8：关记录时 `session_end` 写库失败必须透传错误（不再 `.unwrap_or_default()` 吞掉），
    /// 且记录不标成已结束；故障消除后正常关并返回回执。
    #[test]
    fn record_set_off_surfaces_end_session_store_failure() {
        let (s, fault) = state_with_fault_store();
        s.session_start().unwrap();
        *fault.lock().unwrap() = Some(ptt_store::StoreError::DiskFull);
        let err = s.record_set(false).expect_err("磁盘满必须报错");
        assert_eq!(err.code, ErrorCode::DiskFull);
        *fault.lock().unwrap() = None;
        let (r, a) = s.record_set(false).expect("故障消除后对同一场重试成功");
        assert_eq!(r.record_id, None);
        assert_eq!(r.count, Some(0));
        assert!(
            a.events.iter().any(|o| matches!(
                o,
                Outbound::Ui(UiOut::RecordChanged(e)) if !e.data.on
            )),
            "重试成功后才发记录结束"
        );
        assert!(s.lock().pending_end.is_none(), "重试成功即清掉待收尾会话");
        assert!(!s.record_state().on);
    }

    /// P-04：退出保存握手失败如实回 `failed`（不返回假回执）；同一 `op_id` 重试对同一场再收尾，
    /// 成功后才 `done` 并发 `record_changed(on=false)`；再次调用幂等。
    #[test]
    fn quit_save_retries_the_same_session_after_a_store_failure() {
        let (s, fault) = state_with_fault_store();
        s.session_start().unwrap();
        *fault.lock().unwrap() = Some(ptt_store::StoreError::DiskFull);
        let (r, applied) = s.quit_save(7);
        assert_eq!(r.state, "failed");
        assert_eq!(
            r.error.as_ref().map(|e| e.code.as_str()),
            Some("E_DISK_FULL")
        );
        assert!(applied.is_none());
        assert!(s.lock().pending_end.is_some(), "失败的场要留给重试");

        *fault.lock().unwrap() = None;
        let (r, applied) = s.quit_save(7);
        assert_eq!(r.state, "done", "{:?}", r.error);
        let applied = applied.expect("成功后要广播记录结束");
        assert!(
            applied.events.iter().any(|o| matches!(
                o,
                Outbound::Ui(UiOut::RecordChanged(e)) if !e.data.on
            )),
            "重试成功后要发 record_changed(on=false)：{:?}",
            applied.events
        );
        assert!(!s.record_state().on, "重试成功后才结束记录");

        let (r, applied) = s.quit_save(7);
        assert_eq!(r.state, "done");
        assert!(applied.is_none(), "同一 op_id 重试幂等，不重复收尾");
    }

    /// WB-14：空识别不算“有声音”；非空识别结果刷新计时。
    #[test]
    fn asr_result_refreshes_no_speech_timer_but_empty_does_not() {
        let s = AppState::new();
        s.session_start().unwrap();
        let old = now_ms() - 16 * 60_000;
        s.lock().last_asr_ms = Some(old);
        // 允许丢弃：只验证计时刷新，事件返回值不参与断言
        let _ = s.dispatch(
            Chain::Listen,
            CoreEvent::AsrOk {
                utt_id: ptt_core::UtteranceId(1),
                text: "   ".into(),
                lang: ptt_core::Lang::new("zh"),
            },
        );
        assert_eq!(s.lock().last_asr_ms, Some(old), "空识别不刷新计时");
        // 允许丢弃：只验证计时刷新，事件返回值不参与断言
        let _ = s.dispatch(
            Chain::Listen,
            CoreEvent::AsrOk {
                utt_id: ptt_core::UtteranceId(1),
                text: "你好".into(),
                lang: ptt_core::Lang::new("zh"),
            },
        );
        assert!(
            s.lock().last_asr_ms.is_some_and(|t| t > old),
            "识别结果刷新计时"
        );
    }

    // ───── 票 29（GE-2）：人不在场 / 锁屏自动停记录 ─────

    fn idle_cfg(s: &AppState, minutes: i64) {
        s.services()
            .config
            .set_patch(&serde_json::json!({ "record": { "idle_stop_min": minutes } }))
            .unwrap();
    }

    #[test]
    fn idle_stop_record_idle_threshold_stops_keeps_content_and_gives_one_receipt() {
        let s = AppState::new();
        s.session_start().unwrap();
        let id = s.snapshot().session_id.expect("记录中");
        add_listen_line(&s, id);
        // 默认阈值 15 分钟（墙钟秒）。
        let now = now_ms();
        let applied = s
            .tick_presence_stop(now, Some(15 * 60), false, ReceiptLane::Subtitle)
            .expect("键鼠空闲达阈值必须自动停");
        assert!(!s.record_state().on, "记录应已停止");
        assert_eq!(
            s.services()
                .store
                .lock()
                .unwrap()
                .list_utterances(i64::try_from(id).unwrap())
                .len(),
            1,
            "停止后内容必须保留"
        );
        assert!(applied.events.iter().any(|o| matches!(
            o,
            Outbound::QuickToast(t) if t.text == "长时间没有操作，记录已停止"
        )));
        // 只给一次回执：记录已停，下一次心跳不再重复。
        let again = s.tick_presence_stop(now + 1_000, Some(16 * 60), false, ReceiptLane::Subtitle);
        assert!(again.is_none(), "同一事实只给一次回执");
    }

    #[test]
    fn idle_stop_record_below_threshold_or_only_lock_false_does_nothing() {
        let s = AppState::new();
        s.session_start().unwrap();
        let now = now_ms();
        assert!(s
            .tick_presence_stop(now, Some(15 * 60 - 1), false, ReceiptLane::Subtitle)
            .is_none());
        assert!(s.record_state().on, "未达阈值不得停记录");
        idle_cfg(&s, 1);
        assert!(s
            .tick_presence_stop(now, Some(59), false, ReceiptLane::Subtitle)
            .is_none());
        assert!(s
            .tick_presence_stop(now, Some(60), false, ReceiptLane::Subtitle)
            .is_some());
        assert!(!s.record_state().on, "配置阈值（分钟）生效");
    }

    #[test]
    fn idle_stop_record_lock_and_sleep_share_the_same_path() {
        let s = AppState::new();
        s.session_start().unwrap();
        let now = now_ms();
        let a = s
            .tick_presence_stop(now, None, true, ReceiptLane::Subtitle)
            .expect("锁屏必须停记录");
        assert!(!s.record_state().on);
        assert!(a.events.iter().any(|o| matches!(
            o,
            Outbound::QuickToast(t) if t.text == "屏幕已锁定，记录已停止"
        )));

        s.session_start().unwrap();
        let b = s
            .presence_sleep(now + 1_000, ReceiptLane::Subtitle)
            .expect("休眠与锁屏共用同一处理");
        assert!(!s.record_state().on);
        assert!(b.events.iter().any(|o| matches!(
            o,
            Outbound::QuickToast(t) if t.text == "屏幕已锁定，记录已停止"
        )));
        // 票 72：休眠停的场次写结束原因；锁屏停的场次不冒充休眠。
        let sessions = s
            .svc
            .store
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .list_sessions();
        assert_eq!(
            sessions.first().and_then(|x| x.end_reason),
            None,
            "锁屏停止不写休眠原因"
        );
        assert_eq!(
            sessions.last().and_then(|x| x.end_reason),
            Some(ptt_store::EndReason::Sleep),
            "休眠停止写入可显示的结束原因"
        );
    }

    #[test]
    fn idle_stop_record_wake_rechecks_devices_and_gives_one_receipt() {
        let s = AppState::new();
        s.session_start().unwrap();
        let now = now_ms();
        assert!(s.presence_sleep(now, ReceiptLane::Subtitle).is_some());
        // 唤醒：重查设备由 PlatformPump 的 `SystemWake` 负责；这里给一次回执，记录保持关。
        let a = s
            .presence_wake(ReceiptLane::Subtitle)
            .expect("醒来后给一次回执");
        assert!(a.events.iter().any(|o| matches!(
            o,
            Outbound::QuickToast(t) if t.text == "设备已重新检查，记录仍停止"
        )));
        assert!(!s.record_state().on);
        assert!(
            s.presence_wake(ReceiptLane::Subtitle).is_none(),
            "醒来回执只给一次"
        );
    }

    #[test]
    fn idle_stop_record_does_not_auto_resume_when_user_returns() {
        let s = AppState::new();
        s.session_start().unwrap();
        let now = now_ms();
        assert!(s
            .tick_presence_stop(now, None, true, ReceiptLane::Subtitle)
            .is_some());
        // 解锁/活动恢复：只补回执，不得重新开录。
        assert!(s.presence_wake(ReceiptLane::Subtitle).is_some());
        assert!(!s.record_state().on, "人回来不自动续录");
        assert!(s
            .tick_presence_stop(now + 1_000, Some(0), false, ReceiptLane::Subtitle)
            .is_none());
        assert!(!s.record_state().on);
    }

    #[test]
    fn idle_stop_record_no_speech_timer_is_wall_clock_not_active_time() {
        let s = AppState::new();
        s.session_start().unwrap();
        let now = now_ms();
        // 墙钟过去了 16 分钟：没有任何“活跃”输入也必须停。
        s.lock().last_asr_ms = Some(now - 16 * 60_000);
        assert!(
            s.tick_no_speech_stop(now).is_some(),
            "15 分钟规则按墙钟计时"
        );
        assert!(!s.record_state().on);
    }

    #[test]
    fn receipt_lane_prefers_subtitle_then_notification_then_tray() {
        assert_eq!(receipt_lane(true, true), ReceiptLane::Subtitle);
        assert_eq!(receipt_lane(true, false), ReceiptLane::Subtitle);
        assert_eq!(receipt_lane(false, true), ReceiptLane::SystemNotification);
        assert_eq!(receipt_lane(false, false), ReceiptLane::Tray);
    }

    #[test]
    fn idle_stop_record_system_notification_lane_emits_one_notice() {
        let s = AppState::new();
        s.session_start().unwrap();
        let applied = s
            .tick_presence_stop(now_ms(), None, true, ReceiptLane::SystemNotification)
            .expect("锁屏停记录");
        let notices: Vec<_> = applied
            .events
            .iter()
            .filter(|o| matches!(o, Outbound::PresenceNotice { .. }))
            .collect();
        assert_eq!(notices.len(), 1, "只听时恰好一次系统通知");
        assert!(matches!(
            notices[0],
            Outbound::PresenceNotice { text, .. } if text == "屏幕已锁定，记录已停止"
        ));
        assert!(s.record_stopped().is_none(), "系统通知落点不留菜单栏痕迹");
    }

    #[test]
    fn idle_stop_record_tray_lane_leaves_one_visible_trace_until_next_record() {
        let s = AppState::new();
        s.session_start().unwrap();
        let applied = s
            .tick_presence_stop(now_ms(), Some(15 * 60), false, ReceiptLane::Tray)
            .expect("空闲停记录");
        assert!(
            !applied
                .events
                .iter()
                .any(|o| matches!(o, Outbound::QuickToast(_) | Outbound::PresenceNotice { .. })),
            "都没有时不得再叠字幕/系统通知"
        );
        let trace = s.record_stopped().expect("菜单栏事实痕迹");
        assert_eq!(trace.reason, "idle");
        assert_eq!(trace.text, "长时间没有操作，记录已停止");
        assert_eq!(
            s.tray_state()
                .record_stopped
                .as_ref()
                .map(|r| r.text.as_str()),
            Some("长时间没有操作，记录已停止")
        );
        // 用户重新开始记录：痕迹消失。
        s.record_set(true).unwrap();
        assert!(s.record_stopped().is_none());
    }

    #[test]
    fn idle_stop_record_summary_record_stops_with_one_receipt() {
        let s = AppState::new();
        enable_minutes(&s);
        // 允许丢弃：测试只验证自动建记录后的自动停，启动返回值不参与断言
        let _ = s.listen_boot();
        assert!(s.lock().summary_id.is_some(), "总结记录");
        assert!(!s.record_state().on, "记录开关从未打开");
        let applied = s
            .tick_presence_stop(now_ms(), None, true, ReceiptLane::Subtitle)
            .expect("总结记录也必须停");
        assert!(s.lock().summary_id.is_none(), "总结记录已收尾");
        assert!(applied.events.iter().any(|o| matches!(
            o,
            Outbound::QuickToast(t) if t.text == "屏幕已锁定，记录已停止"
        )));
        assert!(
            !applied.events.iter().any(|o| matches!(
                o,
                Outbound::Ui(crate::ipc_events::UiOut::RecordChanged(e)) if e.data.on
            )),
            "总结记录静默收尾，不假装用户开了记录"
        );
    }
}
