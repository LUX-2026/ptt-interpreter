//! 快捷操作体系的线上数据形状（T-0048c/b，契约 `spec/ipc.md`「快捷操作体系」）。
//!
//! 这些类型是前端（字幕内联）、原生菜单构建（T-0049）与后端三方并行开发的**唯一共享物**：
//! 样例在 `tests/fixtures/quick/*.json`，本模块的测试对每个样例做“解析 → 再序列化”往返比对，
//! 字段一多一少都会失败。core 类型不依赖 specta，所以这里镜像并转换（同 `dto.rs` 的做法）。
//!
//! 可选字段缺省时**不出现**在 JSON 里（`skip_serializing_if`），与样例一致；不含任何识别/译文文本与密钥。

use std::collections::BTreeMap;

use ptt_core::scene as core;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use specta::Type;

use crate::ipc::PhaseDto;

// ───────────── 场景 ─────────────

/// 一个场景（`Scene`）。`values` = 配置子集（schema `scenes[].values` 形状）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct SceneDto {
    pub id: String,
    pub name: String,
    pub builtin: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hotkey: Option<String>,
    pub values: Value,
}

impl From<&core::Scene> for SceneDto {
    fn from(s: &core::Scene) -> Self {
        SceneDto {
            id: s.id.clone(),
            name: s.name.clone(),
            builtin: s.builtin,
            pinned: (!s.builtin).then_some(s.pinned),
            hotkey: s.hotkey.clone(),
            values: s.values.clone(),
        }
    }
}

/// `SceneState`：`current_id` = `last_scene`（仍存在时）；`dirty` = 套用它还会改变当前配置。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct SceneStateDto {
    pub current_id: Option<String>,
    pub dirty: bool,
}

impl From<core::SceneState> for SceneStateDto {
    fn from(s: core::SceneState) -> Self {
        SceneStateDto {
            current_id: s.current_id,
            dirty: s.dirty,
        }
    }
}

/// `scene_list` 的返回。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct SceneList {
    pub builtin: Vec<SceneDto>,
    pub user: Vec<SceneDto>,
    pub state: SceneStateDto,
}

/// `scene_save` 的参数。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, Type)]
pub struct SceneSaveArgs {
    /// 缺省 = 自动命名“场景 N”。
    #[serde(default)]
    pub name: Option<String>,
    /// 缺省 = 全部分组。
    #[serde(default)]
    pub groups: Option<Vec<SceneGroup>>,
    /// 更新已有用户场景。
    #[serde(default)]
    pub overwrite_id: Option<String>,
}

/// 分组（`lang|io|voice|ai|subtitle`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum SceneGroup {
    Lang,
    Io,
    Voice,
    Ai,
    Subtitle,
}

impl From<SceneGroup> for core::Group {
    fn from(g: SceneGroup) -> Self {
        match g {
            SceneGroup::Lang => core::Group::Lang,
            SceneGroup::Io => core::Group::Io,
            SceneGroup::Voice => core::Group::Voice,
            SceneGroup::Ai => core::Group::Ai,
            SceneGroup::Subtitle => core::Group::Subtitle,
        }
    }
}

/// `scene_update` 的参数（`hotkey` 空串 = 清除绑定）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, Type)]
pub struct SceneUpdateArgs {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub pinned: Option<bool>,
    /// 绑定热键；**清除热键请传空串 `""`**（不传/`null` = 保持不变）。
    #[serde(default)]
    pub hotkey: Option<String>,
}

// ───────────── 回执 / 改动 / 跳过 ─────────────

/// 回执种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ReceiptKind {
    SceneApply,
    SceneDelete,
    SceneSave,
    LangSwap,
    Toggle,
}

impl From<core::OpKind> for ReceiptKind {
    fn from(k: core::OpKind) -> Self {
        match k {
            core::OpKind::SceneApply => ReceiptKind::SceneApply,
            core::OpKind::SceneDelete => ReceiptKind::SceneDelete,
            core::OpKind::SceneSave => ReceiptKind::SceneSave,
            core::OpKind::LangSwap => ReceiptKind::LangSwap,
            core::OpKind::Toggle => ReceiptKind::Toggle,
        }
    }
}

/// 撤销回执（10 秒内可 `quick_undo`；`label` 为白话摘要）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct QuickReceipt {
    pub op_id: u64,
    pub kind: ReceiptKind,
    pub label: String,
    pub expires_ms: u32,
}

impl From<core::Receipt> for QuickReceipt {
    fn from(r: core::Receipt) -> Self {
        QuickReceipt {
            op_id: r.op_id,
            kind: r.kind.into(),
            label: r.label,
            expires_ms: r.expires_ms,
        }
    }
}

/// 一项实际变化（同 `apply_preset` 的 `Change`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct Change {
    pub key: String,
    pub before: Value,
    pub after: Value,
}

impl From<core::KeyEdit> for Change {
    fn from(e: core::KeyEdit) -> Self {
        Change {
            key: e.key,
            before: e.before,
            after: e.after,
        }
    }
}

/// 被跳过的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum SkipReason {
    BackendMissing,
    BlockedByPrivacy,
    NeedsAck,
    LangUnsupported,
}

impl From<core::SkipReason> for SkipReason {
    fn from(r: core::SkipReason) -> Self {
        match r {
            core::SkipReason::BackendMissing => SkipReason::BackendMissing,
            core::SkipReason::BlockedByPrivacy => SkipReason::BlockedByPrivacy,
            core::SkipReason::NeedsAck => SkipReason::NeedsAck,
            core::SkipReason::LangUnsupported => SkipReason::LangUnsupported,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct Skipped {
    pub key: String,
    pub reason: SkipReason,
}

impl From<core::Skipped> for Skipped {
    fn from(s: core::Skipped) -> Self {
        Skipped {
            key: s.key,
            reason: s.reason.into(),
        }
    }
}

/// `scene_apply` 的返回（`SceneApplied`）。`dry_run` 时只有 `changes/skipped`，无 `receipt`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct SceneApplied {
    /// 配置（密钥已脱敏）。
    pub config: Value,
    pub changes: Vec<Change>,
    pub skipped: Vec<Skipped>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt: Option<QuickReceipt>,
}

/// `quick_undo` 的返回。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct QuickUndoResult {
    pub ok: bool,
    pub restored: Vec<String>,
    pub conflicts: Vec<String>,
}

// ───────────── quick_run ─────────────

/// 反馈一行：文案 + 可选撤销。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct QuickToast {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undo: Option<QuickReceipt>,
    /// 可选的动作按钮（前端据此多出一个按钮）：`speak_unmute` = [恢复]（发言静音挡住按键时，波 4b-E）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
}

/// [`QuickToast::action`] 的取值：点按钮 = 调 `speak_mute{muted:false}`。
pub const ACTION_SPEAK_UNMUTE: &str = "speak_unmute";
/// [`QuickToast::action`] 的取值：点按钮 = 重新打开关闭态三选一面板（`ui_speak_off_reopen` 窗口事件）。
pub const ACTION_SPEAK_OFF_REOPEN: &str = "speak_off_reopen";

/// 要求调用方打开主窗口某页（不可用项的“出路”）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct QuickOpen {
    /// 恒为 `main`。
    pub window: String,
    /// 路由，取值 `home` / `history` / `settings` / `settings/scenes`（AI 横幅的出路是 `cmd.window.settings`，没有 `settings/ai`）。
    pub route: String,
}

/// Rust 侧入口（原生菜单/热键）打开主窗口后，把 `QuickOpen.route` 作为导航事件发给主窗口前端的事件名
/// （载荷为路由字符串；前端消费留给 T-0049/T-0050，见 git 历史）。
pub const QUICK_OPEN_EVENT: &str = "quick://open";

/// Rust 侧入口（原生菜单点击）把 `QuickResult.toast`（文案 + 可选撤销）广播给所有窗口的事件名
/// （载荷 = [`QuickToast`]）；字幕窗据此在状态栏显示 3 秒一行反馈（前端消费留给 T-0050B，见 git 历史）。
pub const QUICK_TOAST_EVENT: &str = "quick://toast";

/// 由 `quick.toast.<key>` 取白话文案生成一行反馈；`arg` 替换文案里的 `{key}`（热键显示串）。键缺失时回落为键名。
pub fn toast_for(key: &str, arg: Option<&str>) -> QuickToast {
    let mut text = crate::tray::text(&format!("quick.toast.{key}"));
    if let Some(a) = arg {
        text = text.replace("{key}", a);
    }
    QuickToast {
        text,
        undo: None,
        // 关闭态「保持关闭」后的按键反馈：带一个 [重新选择] 按钮，点了重新打开三选一面板（票 11）。
        action: (key == "speak_off_hold").then(|| ACTION_SPEAK_OFF_REOPEN.to_string()),
    }
}

/// 某些 UI 事件需要顺带给用户一行白话（目前：被静音挡住的按键 → 告诉用户“你现在是静音状态”，并给 [恢复]）。
pub fn toast_for_ui(ev: &crate::ipc_events::UiOut) -> Option<QuickToast> {
    match ev {
        crate::ipc_events::UiOut::HotkeyBusy(e) if e.data.reason == "muted" => {
            let mut t = toast_for("speak_muted_notice", None);
            t.action = Some(ACTION_SPEAK_UNMUTE.to_string());
            Some(t)
        }
        // P3-v2-08-1：其余“按了发言键却被忽略”的原因也给一行白话（此前后端广播、前端无人订阅）。
        crate::ipc_events::UiOut::HotkeyBusy(e) if e.data.reason == "processing" => {
            Some(toast_for("speak_busy_processing", None))
        }
        crate::ipc_events::UiOut::HotkeyBusy(e) if e.data.reason == "await_confirm" => {
            Some(toast_for("speak_busy_confirm", None))
        }
        // 同室收音互斥（ADR-0023）：发言键被拒时必须说明原因和出路，不能像坏了。
        crate::ipc_events::UiOut::HotkeyBusy(e) if e.data.reason == "room_mic" => {
            Some(toast_for("speak_room_mic", None))
        }
        crate::ipc_events::UiOut::HotkeyBusy(e) if e.data.reason == "room_mic_unset" => {
            Some(toast_for("speak_room_mic_unset", None))
        }
        // 云端发言挂起态（05 册）：未确认告知或 `fallback_local=false` 降级，必须说明原因和出路。
        crate::ipc_events::UiOut::HotkeyBusy(e) if e.data.reason == "cloud_consent" => {
            Some(toast_for("speak_cloud_consent", None))
        }
        crate::ipc_events::UiOut::HotkeyBusy(e) if e.data.reason == "cloud_degraded" => {
            Some(toast_for("speak_cloud_degraded", None))
        }
        _ => None,
    }
}

/// `quick_run` 的返回（`QuickResult`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct QuickResult {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub toast: Option<QuickToast>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open: Option<QuickOpen>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs_confirm: Option<bool>,
    /// 套场景时被跳过的键（B416）：前端据 `reason` 给出路按钮；无则省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped: Option<Vec<Skipped>>,
}

impl QuickResult {
    pub fn ok() -> Self {
        QuickResult {
            ok: true,
            toast: None,
            open: None,
            needs_confirm: None,
            skipped: None,
        }
    }

    /// 带上被跳过的键（空列表等同没有）。
    #[must_use]
    pub fn with_skipped(mut self, skipped: Vec<Skipped>) -> Self {
        self.skipped = (!skipped.is_empty()).then_some(skipped);
        self
    }

    pub fn ok_toast(text: impl Into<String>, undo: Option<QuickReceipt>) -> Self {
        QuickResult {
            toast: Some(QuickToast {
                text: text.into(),
                undo,
                action: None,
            }),
            ..Self::ok()
        }
    }

    /// 不可用项：白话说明 + 出路（不死胡同）。
    pub fn blocked(text: impl Into<String>, route: Option<&str>) -> Self {
        QuickResult {
            ok: false,
            toast: Some(QuickToast {
                text: text.into(),
                undo: None,
                action: None,
            }),
            open: route.map(|r| QuickOpen {
                window: "main".into(),
                route: r.into(),
            }),
            needs_confirm: None,
            skipped: None,
        }
    }

    pub fn confirm_needed(text: impl Into<String>) -> Self {
        QuickResult {
            ok: true,
            toast: Some(QuickToast {
                text: text.into(),
                undo: None,
                action: None,
            }),
            open: None,
            needs_confirm: Some(true),
            skipped: None,
        }
    }
}

// ───────────── tray_state ─────────────

/// 状态灯：形状 + 文字 + 通道色（与托盘图标、字幕状态灯一致）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct StatusDto {
    pub id: String,
    pub glyph: String,
    pub label: String,
    /// `neutral|listen|speak|warn|bad`
    pub tone: String,
}

/// 旁听开关状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ListenState {
    Off,
    On,
    Paused,
}

/// 管线阶段（票 #134 6.1）：HUD 与托盘 tooltip 共用的唯一四态。
///
/// 只看**链路阶段**（`state` 事件里的 listen/speak 相位），发言链优先（用户自己说话的进度最需要知道）；
/// 四条文案沿用现有界面叫法：`idle`=未开始、`listening`=旁听中、`translating`=翻译中、`speaking`=说话中。
/// 不新造第五种状态；等确认/撤回窗口/合成都归入 `translating`（仍在处理中），只有真正输出才是 `speaking`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum HudPhase {
    #[default]
    Idle,
    Listening,
    Translating,
    Speaking,
}

impl HudPhase {
    /// 该阶段在界面上的既有叫法（`status.*` 词条；HUD 与 tooltip 读同一组键）。
    pub fn label(self) -> String {
        crate::tray::text(match self {
            Self::Idle => "status.idle",
            Self::Listening => "status.listening",
            Self::Translating => "status.translating",
            Self::Speaking => "status.speaking",
        })
    }

    /// 由两条链路的当前相位派生（纯函数，只在这里算一次；HUD 与 tooltip 都读 `TrayState.phase`）。
    /// 发言链非 idle 时以它为准；否则看旁听链。旁听开着但当前没有句子（相位 idle）仍算 `Listening`
    /// （“在听、还没有可翻译的内容”），旁听关/暂停才是 `Idle`。
    pub fn of(listen: ListenState, listen_phase: PhaseDto, speak_phase: PhaseDto) -> Self {
        Self::of_with_pending(listen, listen_phase, speak_phase, false)
    }

    /// 同 [`Self::of`]，额外带上旁听链的在途处理进度（已送识别、尚未出字幕的句数 > 0）。
    ///
    /// 旁听状态机的相位整场只在 `Idle/Capturing` 间切换：等待识别/翻译时 `listen_phase` 仍是
    /// `Capturing`，只看它会永远显示「旁听中」。有在途句即处理中（`Translating`）；没有在途句时
    /// 保持采集生命周期原义（`Capturing` → `Listening`）。发言链优先不变。
    pub fn of_with_pending(
        listen: ListenState,
        listen_phase: PhaseDto,
        speak_phase: PhaseDto,
        listen_pending: bool,
    ) -> Self {
        if let Some(p) = Self::bucket(speak_phase) {
            return p;
        }
        if listen_pending && listen_phase == PhaseDto::Capturing {
            return Self::Translating;
        }
        if let Some(p) = Self::bucket(listen_phase) {
            return p;
        }
        match listen {
            ListenState::On => Self::Listening,
            ListenState::Off | ListenState::Paused => Self::Idle,
        }
    }

    fn bucket(phase: PhaseDto) -> Option<Self> {
        match phase {
            PhaseDto::Idle => None,
            PhaseDto::Capturing | PhaseDto::Locked | PhaseDto::Recognizing => Some(Self::Listening),
            PhaseDto::Translating
            | PhaseDto::AwaitConfirm
            | PhaseDto::Synthesizing
            | PhaseDto::Holding => Some(Self::Translating),
            PhaseDto::Outputting => Some(Self::Speaking),
        }
    }

    /// 默认值（Idle）不序列化：旧快照/夹具往返不变。
    pub fn is_idle(&self) -> bool {
        *self == Self::Idle
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct SpeakSnap {
    pub phase: PhaseDto,
    pub muted: bool,
    /// 当前 `ready`（确认面板对应）的句号；无当前句时省略（票 14）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirm_utt: Option<u64>,
    /// 当前句之外还在等待确认的句数（票 14）。
    #[serde(default, skip_serializing_if = "is_zero")]
    pub confirm_depth: u32,
    /// 一直说送出失败、等用户重开（票 15 WD-2）：图标「留痕」的事实源。
    #[serde(default, skip_serializing_if = "is_false")]
    pub mic_failed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct DegradedInfo {
    /// `translate_down`（翻译熔断）| `perf`（性能降级台阶）
    pub reason: String,
}

/// 启动期只读的两种原因（`spec/migrations.md` §2-4）：数据来自更新版本 / 迁移失败。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ReadOnlyKind {
    NewerVersion,
    MigrationFailed,
}

/// `TrayState.read_only`：启动期只读事实（主窗口据此显示只读横幅，写入入口据此解释）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ReadOnlySnap {
    pub reason: ReadOnlyKind,
    /// 数据里记录的版本号（高于当前 / 迁移失败时停下时读到的版本）。
    pub found: u32,
}

/// 合并 config 与会话库的只读原因：两者都报时迁移失败优先（更严重、指向备份）。
pub fn read_only_snapshot(
    config: Option<ptt_store::ReadOnlyReason>,
    db: Option<ptt_store::ReadOnlyReason>,
) -> Option<ReadOnlySnap> {
    use ptt_store::ReadOnlyReason;
    let pick = |r: ReadOnlyReason| ReadOnlySnap {
        reason: match r {
            ReadOnlyReason::NewerVersion { .. } => ReadOnlyKind::NewerVersion,
            ReadOnlyReason::MigrationFailed { .. } => ReadOnlyKind::MigrationFailed,
        },
        found: match r {
            ReadOnlyReason::NewerVersion { found } | ReadOnlyReason::MigrationFailed { found } => {
                found
            }
        },
    };
    match (config, db) {
        (Some(ReadOnlyReason::MigrationFailed { .. }), _) => config.map(pick),
        (_, Some(ReadOnlyReason::MigrationFailed { .. })) => db.map(pick),
        (Some(r), _) => Some(pick(r)),
        (None, Some(r)) => Some(pick(r)),
        (None, None) => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum BannerKind {
    Ai,
    Vmic,
    Perm,
    Model,
    /// 本次不保存历史（会话库打不开 / 写库失败 / 磁盘满，`E_DB` / `E_DISK_FULL`）；字幕与翻译不受影响。
    Storage,
    /// 系统默认输入还指向同传箱麦克风且没有采集在用（票 133）：一次性横幅 +「恢复原输入」。
    DefaultInput,
}

impl BannerKind {
    /// 与 serde 的 `snake_case` 同一拼写；用于会话级「知道了」的键（票 133）。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ai => "ai",
            Self::Vmic => "vmic",
            Self::Perm => "perm",
            Self::Model => "model",
            Self::Storage => "storage",
            Self::DefaultInput => "default_input",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct BannerAction {
    pub label: String,
    /// `quick_run` 的 id（如 `cmd.window.settings`）。
    pub cmd: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct Banner {
    pub kind: BannerKind,
    pub text: String,
    pub action: BannerAction,
}

/// 系统默认输入被同传箱麦克风占用的三态（票 133）：`normal` 为缺省值，不序列化。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum DefaultInputState {
    /// 默认输入不是我们的虚拟麦：什么都不显示。
    #[default]
    Normal,
    /// 默认输入是我们的虚拟麦，且正在被采集使用：只给一行安静的 HUD 行。
    TakenOver,
    /// 默认输入是我们的虚拟麦，但没有采集在用：一次性横幅 + HUD 行。
    Stuck,
}

/// 记住的原麦现在能不能一键还原（票 133）：决定提醒文案说哪种事实。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum DefaultInputOriginal {
    /// 记录还在、设备也在清单里：可以一键还原。
    #[default]
    Ready,
    /// 记录的原麦已不在设备清单里：只能去系统声音设置重选。
    Gone,
    /// 从未记下原麦（用户自己把默认输入设成了虚拟麦）：去系统声音设置重选。
    Unknown,
}

/// `TrayState.default_input`：只由 Rust 轮询得出（`devices.auto_default_input` 开时才读）；
/// 前端只渲染，不做平台判断。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, Type)]
pub struct DefaultInputSnap {
    pub state: DefaultInputState,
    /// 一键恢复是否可用（不可用时动作改为打开系统声音设置，文案说清原因）。
    pub original: DefaultInputOriginal,
}

impl DefaultInputSnap {
    fn is_normal(&self) -> bool {
        self.state == DefaultInputState::Normal
    }
}

/// `cmd.auto_default.restore` 的结果（票 133）：恢复只有一条实现，与启动恢复共用。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefaultInputRestore {
    /// 已按记住的原麦还原。
    Restored,
    /// 原麦不在清单里（或没有记录）：不猜别的设备，出路是系统声音设置。
    OriginalGone,
    /// 写回失败：记录保留，下次启动继续尝试。
    Failed,
    /// 没有自动切换依赖（未装配/测试环境）。
    Unavailable,
}

/// 人不在场自动停记录留下的菜单栏事实痕迹（GE-2 / GD-2「都没有」落点）。
/// 面板/首页点开看到原因；用户重新开始记录或显式停记录后消失。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct RecordStopped {
    /// `idle` | `locked` | `sleep`
    pub reason: String,
    /// 用户可见原因（逐字回执）。
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct Toggles {
    pub overlay_visible: bool,
    pub listen_voice: bool,
    pub speak_confirm: bool,
    pub rehearsal: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct LangPair {
    pub peer: String,
    pub mine: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct PresetSnap {
    /// `subtitle_only|listen_voice|careful|fast|custom`
    pub id: String,
    /// 当前整体处于降级（见 `TrayState.degraded`）。
    pub degraded: bool,
}

/// `SceneState & {name?}`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct SceneSnap {
    pub current_id: Option<String>,
    pub dirty: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct SceneRef {
    pub id: String,
    pub name: String,
    pub builtin: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct PhraseSnap {
    pub id: String,
    pub label: String,
    /// `missing|pending|ready|failed`（预翻译缓存状态）
    pub state: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct OnboardingSnap {
    pub done: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining: Option<u32>,
}

/// 旁听健康分类（`tray_state.health` 与 `listen_health` 事件共用，T-0050A 起由旁听 actor 驱动）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ListenHealth {
    #[default]
    Ok,
    /// 采集在跑但当前没有系统输出（无帧）：正常空闲，等待对方说话，不降级托盘。
    Idle,
    /// 疑似“系统音频录制”未授权/授权未生效（`CaptureEvent::PermissionLost`）。
    PermLost,
    /// 有帧但连续全零（输出被静音或授权未生效）。
    SilentFrames,
    /// GA-3 外放退化：听译文播报期间暂停旁听采集（正常保护，不是故障、不降级托盘、无按钮）。
    PlaybackPaused,
    TooQuiet,
    AsrDown,
    /// 采集重建/打开失败且退避用尽（`CaptureEvent::Snapshot`）：**不是终态**，平台转慢轮询自动重试，
    /// 采集仍在跑；UI 显示“采集暂时失败，正在自动重试”，`Recovered` 后自动清除。
    CaptureFailed,
    SharingHidden,
}

/// `both` 听源下房间影子腿的运行状态（`tray_state.room_leg`，N-1293）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum RoomLegState {
    /// 房间腿在跑。
    Active,
    /// 房间腿失效，系统腿继续；听源行写「只听电脑声音」。
    Failed,
}

/// 房间腿快照：`reason` 只作原因分类（诊断/测试），不直接进文案。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct RoomLegSnap {
    pub state: RoomLegState,
    /// `unset` / `perm` / `lost` / `model`；`active` 时省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl RoomLegSnap {
    pub fn active() -> Self {
        Self {
            state: RoomLegState::Active,
            reason: None,
        }
    }

    pub fn failed(reason: &str) -> Self {
        Self {
            state: RoomLegState::Failed,
            reason: Some(reason.into()),
        }
    }
}

/// `permission.system_audio`（#153）：由 preflight / tap / “是否见过非零信号”判定，不由零帧数推断。
///
/// 与 `ptt_platform::PermState` 分开：后者没有 `unknown` / `not_applicable`，且
/// `MacPermissionManager::state_of` 会让历史信号把 `Denied` 升级为 `Granted`（#155 刻意不统一）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum SystemAudioPermission {
    Granted,
    Denied,
    /// 只有 preflight `NotDetermined` 会产出：这是唯一还能弹系统框的状态。
    NotDetermined,
    /// 读不到且没有证据（preflight 不可用、tap 未验证/失败、从未见过非零信号）。
    #[default]
    Unknown,
    /// 听源 `room`：用户主动选麦克风，不需要系统音频权限。
    NotApplicable,
}

/// 实际在收的来源腿（#153）。系统腿是否“在收”只看 `permission.system_audio == granted`，
/// 不看有没有帧：被拒的 tap 仍会送全零帧。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ListenSourceActual {
    SystemAudio,
    Microphone,
    #[default]
    None,
}

/// `permission` 快照（#153）：外层按 issue 的 `permission.system_audio` 命名。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct PermissionSnap {
    pub system_audio: SystemAudioPermission,
}

/// 来源腿最近一秒的帧事实（#153）。`stream` 只描述解析出来的来源腿，不是双腿合并；
/// `silent_ms` 是“距最近一次非零样本”，从未有过非零时从第一帧起算；还没有任何帧时才是 `None`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct StreamSnap {
    pub last_frame_at: Option<u64>,
    pub frames_1s: u32,
    /// 最近一秒内非零帧的 RMS（没有非零帧 = 0）。
    pub nonzero_rms_1s: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub silent_ms: Option<u64>,
    /// 现有静音阈值（`SILENT_FRAMES_AFTER_MS`）：前端直接比较 `silent_ms`，不再维护第二份常量。
    pub silent_frames_after_ms: u64,
}

/// 一条听状态快照（#153）：intent 仍由 `tray_state.listen` 承载，这里只补权限 / 来源 / 流。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct ListenStatusSnap {
    pub permission: PermissionSnap,
    pub source: ListenSourceActual,
    pub stream: StreamSnap,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct UndoSnap {
    pub op_id: u64,
    pub label: String,
    /// 剩余毫秒。
    pub expires_ms: u32,
}

/// 上一场已保存会话（FT-106）：只给 id 与结束时间，不含标题/正文；重启后菜单仍能“回到上一场”。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct LastSession {
    pub id: i64,
    pub ended_at: i64,
}

/// `tray_state`：原生菜单、字幕工具条/角标、托盘图标共用的聚合状态。不含任何识别/译文文本与密钥。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct TrayState {
    pub status: StatusDto,
    pub meeting_active: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elapsed_s: Option<u32>,
    pub listen: ListenState,
    /// 管线阶段（票 #134 6.1）：由链路相位在 `quick_run::tray_state` 只派生一次，HUD 与托盘 tooltip 都读它；
    /// `idle`（默认）不序列化，旧快照按未开始。
    #[serde(default, skip_serializing_if = "HudPhase::is_idle")]
    pub phase: HudPhase,
    /// 系统默认输入被同传箱麦克风占用（票 133）：只在 `devices.auto_default_input` 开时由平台泵轮询；
    /// `normal` 缺省不序列化。
    #[serde(default, skip_serializing_if = "DefaultInputSnap::is_normal")]
    pub default_input: DefaultInputSnap,
    pub speak: SpeakSnap,
    pub output_locked: bool,
    pub on_air: bool,
    pub offline: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub degraded: Option<DegradedInfo>,
    pub ai_unconfigured: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub banner: Option<Banner>,
    /// 启动期只读（数据来自更新版本 / 迁移失败）：主窗口据此显示只读横幅，写入入口据此解释（migration-truth/03）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_only: Option<ReadOnlySnap>,
    pub toggles: Toggles,
    pub lang: LangPair,
    pub preset: PresetSnap,
    pub scene: SceneSnap,
    pub scenes: Vec<SceneRef>,
    pub phrases: Vec<PhraseSnap>,
    pub can_replay: bool,
    pub onboarding: OnboardingSnap,
    pub health: ListenHealth,
    /// `permission.system_audio`（#153）：系统音频权限状态；旧快照缺省 = 前端维持旧行为。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission: Option<PermissionSnap>,
    /// 实际在收的来源腿（#153）：`system_audio` / `microphone` / `none`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<ListenSourceActual>,
    /// 来源腿的帧事实（#153）；采集未跑时缺省。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream: Option<StreamSnap>,
    /// `both` 听源下房间影子腿的运行时状态（N-1293）：`active` / `failed` + 原因；
    /// 非 both 或采集未跑时缺省（不序列化）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room_leg: Option<RoomLegSnap>,
    /// 旁听侧连续最终翻译失败句数（与 `listen_health.tr_fail_streak` 同源；0 不序列化）。
    #[serde(default, skip_serializing_if = "is_zero")]
    pub tr_fail_streak: u32,
    /// 旁听侧翻译已降级（`tr_fail_streak >= 2`；与 `listen_health.translate_broken` 同源）。
    #[serde(default, skip_serializing_if = "is_false")]
    pub translate_broken: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undo: Option<UndoSnap>,
    /// 有效键位的显示串（⌃⌥ 记法），键 = `hotkeys.*` 名。
    pub hotkeys: BTreeMap<String, String>,
    /// 发言工作模式（N-070，同 `speak_mode_state.mode`；V2 G01 起三值）：`off` = 不翻译 / `hold` = A「直说＋按键」/ `auto` = B「全自动」。
    /// 旧快照（无此字段）按 `hold`（旧版本没有 `off`，旧快照里的发言一定是按键翻译）。字幕窗状态条与原生菜单共用这一份，保证两处一致。
    #[serde(default = "default_speak_mode")]
    pub speak_mode: String,

    // ───── V2-1A（G10）：新字段**只声明、不接线**（字段归属与填值批次见 07 §G10/§A0）。
    // 全部 `#[serde(default)]`；取默认值时不序列化，旧快照/夹具往返不变。 ─────
    /// 记录开关（G07，V2-1C-a 填值）。
    #[serde(default, skip_serializing_if = "is_false")]
    pub record_on: bool,
    /// 人不在场自动停记录的事实痕迹（GE-2；GD-2「都没有」时才有）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record_stopped: Option<RecordStopped>,
    /// 一键全停中（G08，V2-1C-b 填值）。
    #[serde(default, skip_serializing_if = "is_false")]
    pub stopped: bool,
    /// 发言静音（V2-7 汇总；现在 `speak.muted` 内）。
    #[serde(default, skip_serializing_if = "is_false")]
    pub muted: bool,
    /// 模型准备进度（V2-7 填值）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prepare_progress: Option<PrepareProgress>,
    /// 刚送出一句发言（约 2 秒内为 true；N-281）：托盘图标短暂带对勾角标。
    #[serde(default, skip_serializing_if = "is_false")]
    pub just_sent: bool,
    /// 退出行内确认（V2-7 填值）。
    #[serde(default, skip_serializing_if = "is_false")]
    pub quit_ask: bool,
    /// 上次自测摘要（V2-8c 接线，先空）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selftest: Option<SelftestSnap>,
    /// 状态胶囊 12 行判定的全部输入（07 §A0 `PillInputsDto`；V2-7 汇总填值）。
    #[serde(default, skip_serializing_if = "PillInputsDto::is_default")]
    pub pill: PillInputsDto,
    /// 撤回窗口打开（D60 菜单「撤回上一句」；V2-7 填值）。
    #[serde(default, skip_serializing_if = "is_false")]
    pub undo_open: bool,
    /// 运行总闸（票 10）：`false` = 未运行。面板与菜单栏图标读同一份状态源。
    /// 旧快照无此字段按 `true`（U-12 默认开）；为 `true` 时不序列化，夹具往返不变。
    #[serde(default = "is_true_default", skip_serializing_if = "is_true")]
    pub run_enabled: bool,
    /// 当前方案（D60「常用方案 ▸」显示名；V2-7 填值）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scene_active: Option<SceneActive>,
    /// 上一场已保存会话（FT-106）：重启后菜单「本场已保存 · 查看」仍可用，历史页据此按 id 选中。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_session: Option<LastSession>,
}

fn default_speak_mode() -> String {
    "hold".into()
}

fn is_false(b: &bool) -> bool {
    !*b
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

fn is_true(b: &bool) -> bool {
    *b
}

fn is_true_default() -> bool {
    true
}

/// 模型准备进度 `{done,total}`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct PrepareProgress {
    pub done: u32,
    pub total: u32,
}

/// 上次自测摘要 `{last_at,verdict,issues}`（不含任何识别/译文文本）。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, Type)]
pub struct SelftestSnap {
    /// 上次完成时间（unix 毫秒）；从未测过=None。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_at: Option<u64>,
    /// `ok|problem|unverified`（枚举以 07 §D5 为准，V2-8c 填值）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict: Option<String>,
    /// 问题 id 列表（07 §D5 `issues[].id`，按优先级）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub issues: Vec<String>,
}

/// 当前方案 `{id,name}`（名称按 D51 展示）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct SceneActive {
    pub id: String,
    pub name: String,
}

/// `PillInputsDto.mic_perm` / TS `PillInputs.micPerm`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum PillPerm {
    Granted,
    Denied,
    #[default]
    Unknown,
}

/// `PillInputsDto.driver`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum PillDriver {
    Ok,
    Missing,
    #[default]
    Unknown,
}

/// `PillInputsDto.llm`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum PillLlm {
    Ok,
    Down,
    #[default]
    Unknown,
}

/// `PillInputsDto.speak_mode`（缺项=`off`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum PillSpeakMode {
    #[default]
    Off,
    Hold,
    Auto,
}

/// `PillInputsDto.phase`：**仅取 speak 链**；未知=`unknown`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum PillPhase {
    Idle,
    Capturing,
    Locked,
    Recognizing,
    Translating,
    AwaitConfirm,
    Synthesizing,
    Holding,
    Outputting,
    #[default]
    Unknown,
}

/// `PillInputsDto.passthrough`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum PillPassthrough {
    On,
    Off,
    #[default]
    Unknown,
}

/// 状态胶囊 `derivePill` 的全部输入（07 §A0 `PillInputs` 的 Rust 镜像：**字段名逐字段同名**=camelCase，
/// 缺项一律取最保守默认；本批只声明字段，`tray/pill.rs` 的 12 行表与填值在 V2-7）。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase", default)]
pub struct PillInputsDto {
    pub stopped: bool,
    pub muted: bool,
    pub mic_ready: bool,
    pub mic_perm: PillPerm,
    pub driver: PillDriver,
    pub llm: PillLlm,
    pub speak_mode: PillSpeakMode,
    pub phase: PillPhase,
    pub passthrough: PillPassthrough,
    pub voiced_recent: bool,
    pub lang_pending: bool,
    pub confirm_pending: bool,
    pub undo_open: bool,
    pub preparing: Option<PrepareProgress>,
    pub waking: bool,
}

impl PillInputsDto {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// `scene_changed` 事件数据。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct SceneChangedData {
    pub current_id: Option<String>,
    pub dirty: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt: Option<QuickReceipt>,
}

// ───────────── tray_state 合并发出（≤10Hz、变化后 ≤300ms） ─────────────

/// 合并发出的最小间隔（毫秒）：10Hz。
pub const TRAY_MIN_GAP_MS: u64 = 100;

/// `tray_state` 的合并判定（纯逻辑，时间由调用方给）：
/// 首次/距上次发出 ≥100ms → 立即发；否则只安排**一次**尾随发出（在上次发出后 100ms 处），
/// 期间的更多变化合并进它。因此变化后最迟约 100ms 内必有一次发出（远小于 300ms 要求），频率 ≤10Hz。
#[derive(Debug)]
pub struct Coalescer {
    last_emit_ms: Option<u64>,
    pending: bool,
    gap_ms: u64,
}

impl Default for Coalescer {
    fn default() -> Self {
        Self::with_gap(TRAY_MIN_GAP_MS)
    }
}

/// 原生菜单重建的最小间隔（毫秒）：5Hz（T-0049；菜单重建比事件昂贵，且打开中的菜单不会被打断刷新）。
pub const MENU_MIN_GAP_MS: u64 = 200;

/// 一次变化通知的处理决定。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// 现在就发。
    EmitNow,
    /// 已有尾随发出在排队或本次需要排一个：`wait_ms` 后调用 [`Coalescer::fire`]；`schedule=false` 表示已排好无需再排。
    Defer { wait_ms: u64, schedule: bool },
}

impl Coalescer {
    pub fn new() -> Self {
        Self::default()
    }

    /// 自定义最小间隔（原生菜单重建用 [`MENU_MIN_GAP_MS`]）。
    pub fn with_gap(gap_ms: u64) -> Self {
        Self {
            last_emit_ms: None,
            pending: false,
            gap_ms,
        }
    }

    /// 有变化时调用。
    pub fn request(&mut self, now_ms: u64) -> Decision {
        match self.last_emit_ms {
            Some(t) if now_ms.saturating_sub(t) < self.gap_ms => {
                let wait = self.gap_ms - now_ms.saturating_sub(t);
                let schedule = !self.pending;
                self.pending = true;
                Decision::Defer {
                    wait_ms: wait,
                    schedule,
                }
            }
            _ => {
                self.last_emit_ms = Some(now_ms);
                self.pending = false;
                Decision::EmitNow
            }
        }
    }

    /// 尾随定时器到点：返回是否真的要发（可能已被后续的立即发出吞掉）。
    pub fn fire(&mut self, now_ms: u64) -> bool {
        if !self.pending {
            return false;
        }
        self.pending = false;
        self.last_emit_ms = Some(now_ms);
        true
    }
}

#[cfg(test)]
mod tests;
