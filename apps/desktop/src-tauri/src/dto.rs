//! IPC 的数据形状（W1）：core 类型不依赖 specta，故在 app 层镜像并转换；名称与前端既有手写类型一致，
//! 生成 `bindings.ts` 后前端的 `privacy/settings/wizard` 类型文件直接改为从 bindings 重导出。

use std::collections::BTreeMap;

use ptt_core::config_io::{ImportIssue as CoreImportIssue, ImportOutcome as CoreImportOutcome};
use ptt_core::preset::{PresetApplied as CorePresetApplied, PresetId as CorePresetId};
use ptt_core::privacy as p;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use specta::Type;

use crate::composition::config_svc::{mask_secrets, OnboardingUpdate};
use crate::composition::llm::BackendTest;
use crate::composition::privacy_svc::CheckResult;
use crate::composition::usage::{
    CloudUsageLine as CoreCloudLine, UsageLine as CoreUsageLine, UsageSnapshot,
};
use crate::ipc::AppErrorDto;

// ───────────── 预设 / 导入导出 ─────────────

/// 可选预设（不含 custom）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum PresetId {
    SubtitleOnly,
    ListenVoice,
    Careful,
    Fast,
}

impl From<PresetId> for CorePresetId {
    fn from(v: PresetId) -> Self {
        match v {
            PresetId::SubtitleOnly => CorePresetId::SubtitleOnly,
            PresetId::ListenVoice => CorePresetId::ListenVoice,
            PresetId::Careful => CorePresetId::Careful,
            PresetId::Fast => CorePresetId::Fast,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct PresetChange {
    pub key: String,
    pub before: Value,
    pub after: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct PresetApplied {
    /// 配置（密钥已脱敏）。
    pub config: Value,
    pub changes: Vec<PresetChange>,
}

impl From<CorePresetApplied> for PresetApplied {
    fn from(a: CorePresetApplied) -> Self {
        PresetApplied {
            config: mask_secrets(a.config.as_value()),
            changes: a
                .changes
                .into_iter()
                .map(|c| PresetChange {
                    key: c.key,
                    before: c.before,
                    after: c.after,
                })
                .collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ImportIssue {
    pub path: String,
    pub message: String,
}

impl From<CoreImportIssue> for ImportIssue {
    fn from(i: CoreImportIssue) -> Self {
        ImportIssue {
            path: i.path,
            message: i.message,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ImportOutcome {
    Applied {
        config: Value,
        migrated_from: Option<u32>,
        secrets_ignored: bool,
        needs_key: Vec<String>,
    },
    Rejected {
        issues: Vec<ImportIssue>,
        truncated: bool,
    },
}

impl From<CoreImportOutcome> for ImportOutcome {
    fn from(o: CoreImportOutcome) -> Self {
        match o {
            CoreImportOutcome::Applied(a) => ImportOutcome::Applied {
                config: mask_secrets(a.config.as_value()),
                migrated_from: a.migrated_from,
                secrets_ignored: a.secrets_ignored,
                needs_key: a.needs_key,
            },
            CoreImportOutcome::Rejected(r) => ImportOutcome::Rejected {
                issues: r.issues.into_iter().map(Into::into).collect(),
                truncated: r.truncated,
            },
        }
    }
}

/// `config_export` 的结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ConfigExport {
    pub text: String,
}

/// `config_import` 的入参（二选一；前端文件选择器读出文本时用 `text`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ConfigImportArgs {
    pub text: Option<String>,
    pub path: Option<String>,
}

// ───────────── 数据去向 / 清除 / 自检 / 诊断 ─────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum LlmTask {
    Translate,
    Minutes,
    Background,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ContentKind {
    TranslateText,
    MinutesText,
    BackgroundText,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum Locality {
    Cloud,
    Local,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct Destination {
    pub backend: String,
    pub kind: String,
    pub host: Option<String>,
    pub locality: Locality,
    pub remote_local_warning: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct TaskFlow {
    pub task: LlmTask,
    pub content: ContentKind,
    pub destinations: Vec<Destination>,
    pub text_leaves_device: bool,
    pub unresolved: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct RealtimeLeg {
    pub scheme: String,
    pub active: bool,
    pub provider: Option<String>,
    pub host: Option<String>,
    pub consent: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct RealtimeFlow {
    pub listen: RealtimeLeg,
    pub speak: RealtimeLeg,
    pub audio_leaves_device: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum FlowSummary {
    AllOnDevice,
    TextToCloud,
    AudioAndTextToCloud,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct DataFlowReport {
    pub audio_leaves_device: bool,
    pub realtime: RealtimeFlow,
    pub summary: FlowSummary,
    pub tasks: Vec<TaskFlow>,
    pub cloud_hosts: Vec<String>,
    pub has_remote_local_warning: bool,
}

fn realtime_leg_from(l: p::RealtimeLeg) -> RealtimeLeg {
    RealtimeLeg {
        scheme: l.scheme,
        active: l.active,
        provider: l.provider,
        host: l.host,
        consent: l.consent,
    }
}

impl From<p::DataFlowReport> for DataFlowReport {
    fn from(r: p::DataFlowReport) -> Self {
        DataFlowReport {
            audio_leaves_device: r.audio_leaves_device,
            realtime: RealtimeFlow {
                listen: realtime_leg_from(r.realtime.listen),
                speak: realtime_leg_from(r.realtime.speak),
                audio_leaves_device: r.realtime.audio_leaves_device,
            },
            summary: match r.summary {
                p::FlowSummary::AllOnDevice => FlowSummary::AllOnDevice,
                p::FlowSummary::TextToCloud => FlowSummary::TextToCloud,
                p::FlowSummary::AudioAndTextToCloud => FlowSummary::AudioAndTextToCloud,
                p::FlowSummary::Unknown => FlowSummary::Unknown,
            },
            tasks: r
                .tasks
                .into_iter()
                .map(|t| TaskFlow {
                    task: match t.task {
                        p::LlmTask::Translate => LlmTask::Translate,
                        p::LlmTask::Minutes => LlmTask::Minutes,
                        p::LlmTask::Background => LlmTask::Background,
                    },
                    content: match t.content {
                        p::ContentKind::TranslateText => ContentKind::TranslateText,
                        p::ContentKind::MinutesText => ContentKind::MinutesText,
                        p::ContentKind::BackgroundText => ContentKind::BackgroundText,
                    },
                    destinations: t
                        .destinations
                        .into_iter()
                        .map(|d| Destination {
                            backend: d.backend,
                            kind: d.kind,
                            host: d.host,
                            locality: match d.locality {
                                p::Locality::Cloud => Locality::Cloud,
                                p::Locality::Local => Locality::Local,
                            },
                            remote_local_warning: d.remote_local_warning,
                        })
                        .collect(),
                    text_leaves_device: t.text_leaves_device,
                    unresolved: t.unresolved,
                })
                .collect(),
            cloud_hosts: r.cloud_hosts,
            has_remote_local_warning: r.has_remote_local_warning,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum EraseItem {
    AudioCache,
    UsageStats,
    HistoryAndMinutes,
    Settings,
}

impl From<EraseItem> for p::EraseItem {
    fn from(i: EraseItem) -> Self {
        match i {
            EraseItem::AudioCache => p::EraseItem::AudioCache,
            EraseItem::UsageStats => p::EraseItem::UsageStats,
            EraseItem::HistoryAndMinutes => p::EraseItem::HistoryAndMinutes,
            EraseItem::Settings => p::EraseItem::Settings,
        }
    }
}

impl From<p::EraseItem> for EraseItem {
    fn from(i: p::EraseItem) -> Self {
        match i {
            p::EraseItem::AudioCache => EraseItem::AudioCache,
            p::EraseItem::UsageStats => EraseItem::UsageStats,
            p::EraseItem::HistoryAndMinutes => EraseItem::HistoryAndMinutes,
            p::EraseItem::Settings => EraseItem::Settings,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct EraseFailure {
    pub item: EraseItem,
    pub residual: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct EraseReport {
    pub cleared: Vec<EraseItem>,
    pub failed: Vec<EraseFailure>,
}

impl From<p::EraseReport> for EraseReport {
    fn from(r: p::EraseReport) -> Self {
        EraseReport {
            cleared: r.cleared.into_iter().map(Into::into).collect(),
            failed: r
                .failed
                .into_iter()
                .map(|f| EraseFailure {
                    item: f.item.into(),
                    residual: f.residual,
                })
                .collect(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum SelfCheckId {
    VirtualMic,
    Listen,
    Mic,
    Hotkeys,
    Ai,
    Models,
}

impl SelfCheckId {
    pub fn as_str(self) -> &'static str {
        match self {
            SelfCheckId::VirtualMic => "virtual_mic",
            SelfCheckId::Listen => "listen",
            SelfCheckId::Mic => "mic",
            SelfCheckId::Hotkeys => "hotkeys",
            SelfCheckId::Ai => "ai",
            SelfCheckId::Models => "models",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "virtual_mic" => SelfCheckId::VirtualMic,
            "listen" => SelfCheckId::Listen,
            "mic" => SelfCheckId::Mic,
            "hotkeys" => SelfCheckId::Hotkeys,
            "ai" => SelfCheckId::Ai,
            "models" => SelfCheckId::Models,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct SelfCheckItem {
    pub id: SelfCheckId,
    pub ok: bool,
    pub message: String,
}

impl From<CheckResult> for SelfCheckItem {
    fn from(r: CheckResult) -> Self {
        SelfCheckItem {
            id: SelfCheckId::parse(r.id).unwrap_or(SelfCheckId::Models),
            ok: r.ok,
            message: r.message,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct DiagnosticsExport {
    /// 诊断包完整路径。
    pub path: String,
    /// 保存位置的白话（“下载”文件夹 / “同传箱数据目录”）。
    pub location: String,
    /// 总评：`ok` | `warn` | `bad`（同 `health_check`）。
    pub overall: String,
    /// 已在访达/资源管理器里定位到该文件；`false` = 平台不支持或失败（界面改为显示路径）。
    pub revealed: bool,
    /// `诊断摘要.md` 全文（界面“复制摘要”用；已脱敏，与包内文件一致）。
    pub summary_md: String,
    /// 包型 / 计划 / 每槽来源（验收 41）；导出入口直接展示，缺失时显示“未知”。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_plan: Option<PackPlanDto>,
}

/// 一键体检的一条结论（白话）。`level`：`ok` | `warn` | `bad` | `unknown`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct HealthFinding {
    pub id: String,
    pub level: String,
    pub title: String,
    pub detail: String,
    /// 建议的下一步；正常项为空。
    pub next: Option<String>,
}

/// `health_check`：实时体检结果 + 可复制的摘要全文。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct HealthReport {
    /// `ok` | `warn` | `bad`
    pub overall: String,
    /// 已按严重程度排序（问题在前）。
    pub findings: Vec<HealthFinding>,
    pub summary_md: String,
    /// 包型 / 计划 / 每槽来源（验收 41）。旧数据或读不到清单时为 `None`，界面显示“未知”。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_plan: Option<PackPlanDto>,
}

/// 安装包类型（验收 41）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum PackTypeDto {
    Minimal,
    Recommended,
    #[serde(rename = "packbroken")]
    PackBroken,
    Unknown,
}

impl PackTypeDto {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Minimal => "minimal",
            Self::Recommended => "recommended",
            Self::PackBroken => "packbroken",
            Self::Unknown => "unknown",
        }
    }
}

/// 当前计划名（验收 41；`custom` 由计划服务落地后使用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum PlanNameDto {
    Recommended,
    Minimal,
    Custom,
    Unknown,
}

impl PlanNameDto {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Recommended => "recommended",
            Self::Minimal => "minimal",
            Self::Custom => "custom",
            Self::Unknown => "unknown",
        }
    }
}

/// 槽的模型来源（spec §3.2）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum PlanSlotOriginDto {
    Bundled,
    User,
}

impl PlanSlotOriginDto {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bundled => "bundled",
            Self::User => "user",
        }
    }
}

/// 槽的就绪状态；`unsupported` = 本机档位/架构不能运行。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum PlanSlotStatusDto {
    Ready,
    Missing,
    Corrupt,
    Unsupported,
    Unknown,
}

impl PlanSlotStatusDto {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Missing => "missing",
            Self::Corrupt => "corrupt",
            Self::Unsupported => "unsupported",
            Self::Unknown => "unknown",
        }
    }
}

/// 计划里一个槽的来源与状态（验收 41）。只含清单 id 与固定枚举，不含路径/文件内容/密钥。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct PackPlanSlotDto {
    /// 槽：`vad` | `asr` | `asr_stream` | `punct` | `speaker` | `tts_zh` | `tts_en`。
    pub slot: String,
    /// 清单里的模型 id（不是落盘文件名）。
    pub model_id: String,
    pub origin: PlanSlotOriginDto,
    pub status: PlanSlotStatusDto,
}

/// 当前包型与计划解析结果（验收 41）；字段缺失时前端显示“未知”，不得猜。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct PackPlanDto {
    pub pack: PackTypeDto,
    pub plan: PlanNameDto,
    pub slots: Vec<PackPlanSlotDto>,
}

/// 诊断包预览的一行（G25）：包里将包含什么（逐项白话，不含任何实际内容）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct DiagnosticsPreviewItem {
    pub label: String,
    pub included: bool,
}

/// `diagnostics_preview`（G25）：导出前预览。`items` = 诊断包白名单（与 `DiagnosticBundle` 的字段一一对应）；
/// `excluded` = 明确**不含**的东西。纯静态清单，不读任何用户数据、不落盘。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct DiagnosticsPreview {
    pub items: Vec<DiagnosticsPreviewItem>,
    pub excluded: Vec<String>,
}

// ───────────── 用量 ─────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum UsageRangeArg {
    Session,
    Day,
    Month,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct UsageLine {
    pub task: String,
    pub backend: String,
    pub in_tokens: i64,
    pub out_tokens: i64,
    /// 估算金额（元）。
    pub cost_est: f64,
}

impl From<CoreUsageLine> for UsageLine {
    fn from(l: CoreUsageLine) -> Self {
        UsageLine {
            task: l.task,
            backend: l.backend,
            in_tokens: l.in_tokens,
            out_tokens: l.out_tokens,
            cost_est: l.cost_est,
        }
    }
}

/// 云端方案用量的一行（票 17）：真实计数精确求和；只显示、不拦截。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct CloudUsageLine {
    /// `gemini` / `doubao`。
    pub provider: String,
    /// 供应商内模式；未知/未提供为 `null`。
    #[serde(default)]
    pub mode: Option<String>,
    pub calls: i64,
    /// 豆包口径的计费音频时长（毫秒）；Gemini 为 0。
    pub audio_ms: i64,
    pub in_tokens: i64,
    pub out_tokens: i64,
}

/// 单个云端实时服务商的可用性（票 05）：只读、不联网、不读凭据内容。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct CloudProviderStatusDto {
    /// 当前配置下能否选云端实时。
    pub available: bool,
    /// 不可用原因代号（按旁听→发言取第一个失败原因）：
    /// Gemini `adc_missing` / `api_key_missing` / `project_missing` /
    /// `location_unsupported` / `model_missing`；
    /// 豆包 `key_missing` / `credential_incomplete` / `lang_invalid` /
    /// `s2s_needs_chinese` / `voice_unsupported` / `voice_unknown` /
    /// `config_invalid` / `not_wired`。
    /// 可用时为 `None`。
    pub reason: Option<String>,
}

/// 云端实时方案可用性（票 05）：按服务商返回，供首页 / 面板灰显与原因说明。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct CloudStatusDto {
    pub gemini: CloudProviderStatusDto,
    pub doubao: CloudProviderStatusDto,
}

impl From<CoreCloudLine> for CloudUsageLine {
    fn from(l: CoreCloudLine) -> Self {
        CloudUsageLine {
            provider: l.provider,
            mode: l.mode,
            calls: l.calls,
            audio_ms: l.audio_ms,
            in_tokens: l.in_tokens,
            out_tokens: l.out_tokens,
        }
    }
}

/// `usage_update` 事件数据（spec/ipc.md）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct UsageUpdateData {
    pub session_cost_est: f64,
    pub day_cost_est: f64,
    pub month_cost_est: f64,
    pub ratio: f64,
    /// `ok|warn|cap`
    pub level: String,
}

impl From<UsageSnapshot> for UsageUpdateData {
    fn from(s: UsageSnapshot) -> Self {
        UsageUpdateData {
            session_cost_est: s.session_cost_est,
            day_cost_est: s.day_cost_est,
            month_cost_est: s.month_cost_est,
            ratio: s.ratio,
            level: s.level.to_string(),
        }
    }
}

// ───────────── 界面记忆（G05，`state.json.ui`） ─────────────

/// 一条“已看过的一次性提示”（票 #134 6.2）：`(hint id, version)`；旧文件的纯字符串 id 迁移为 `version: None`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct HintSeenDto {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

/// `ui_state_get` / `ui_state_set` 的返回值（`ptt_core::ui_state::UiState` 的 IPC 镜像）。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, Type)]
pub struct UiState {
    pub close_hint_seen: bool,
    pub wizard_close_hint_seen: bool,
    pub last_seen_version: Option<String>,
    pub hints_seen: Vec<HintSeenDto>,
    /// `translate|speak|voice|subtitle|keys|adv`。
    pub settings_tab: Option<String>,
    pub mic_hint_collapsed: bool,
}

impl From<ptt_core::ui_state::UiState> for UiState {
    fn from(u: ptt_core::ui_state::UiState) -> Self {
        Self {
            close_hint_seen: u.close_hint_seen,
            wizard_close_hint_seen: u.wizard_close_hint_seen,
            last_seen_version: u.last_seen_version,
            hints_seen: u
                .hints_seen
                .into_iter()
                .map(|h| HintSeenDto {
                    id: h.id,
                    version: h.version,
                })
                .collect(),
            settings_tab: u.settings_tab,
            mic_hint_collapsed: u.mic_hint_collapsed,
        }
    }
}

// ───────────── 向导 / 热键 / 热词 ─────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum AiChoice {
    Cloud,
    Local,
    SystemMt,
    Realtime,
    Later,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum OptionalStep {
    Models,
    Vmic,
    Voice,
    Guide,
    Rehearsal,
    // V2-11（G06，只增不改）：新向导的步骤值。旧值 `models|vmic|voice|guide|rehearsal` 保留（旧横幅判定仍读它们）。
    Perms,
    Ai,
    Mode,
    Selftest,
}

fn snake<T: Serialize>(v: &T) -> String {
    serde_json::to_value(v)
        .ok()
        .and_then(|j| j.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// `onboarding_set` 载荷（对应 `wizard_steps::Persisted`，写入 `onboarding.*`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct Persisted {
    pub step: u8,
    pub done: bool,
    pub ai_choice: Option<AiChoice>,
    pub done_steps: Vec<OptionalStep>,
    pub later_steps: Vec<OptionalStep>,
    /// 本次运行已走到完成页（`done` 或 `done-degraded`）；只放行本次运行的采集闸，不落盘（票 35，WA-13）。
    #[serde(default)]
    pub flow_finished: bool,
    /// 流程层：到达完成页并选择出口。缺省 = 本次不改磁盘值（spec §6.10）。
    #[serde(default)]
    pub guided: Option<bool>,
    /// 地基层未满足项；提交时后端派生 `done = pending.is_empty()`，前端不直接决定 done。
    #[serde(default)]
    pub pending: Option<Vec<String>>,
}

impl From<&Persisted> for OnboardingUpdate {
    fn from(p: &Persisted) -> Self {
        OnboardingUpdate {
            step: p.step,
            done: p.done,
            ai_choice: p.ai_choice.as_ref().map(snake),
            done_steps: p.done_steps.iter().map(snake).collect(),
            later_steps: p.later_steps.iter().map(snake).collect(),
            guided: p.guided,
            pending: p.pending.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum HotkeyIssueKind {
    Invalid,
    App,
    Reserved,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct HotkeyIssue {
    pub key: String,
    pub kind: HotkeyIssueKind,
    pub detail: String,
}

/// `hotkeys_check` 入参：`{<键名>: <规格>}`。
pub type HotkeyMap = BTreeMap<String, String>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct PinyinPreview {
    pub syllables: Vec<String>,
    pub complete: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct Hotword {
    pub term: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum HotwordSide {
    Peer,
    Mine,
}

impl HotwordSide {
    pub fn key(self) -> &'static str {
        match self {
            HotwordSide::Peer => "peer",
            HotwordSide::Mine => "mine",
        }
    }
}

// ───────────── 历史（最小子集） ─────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct SessionSummary {
    pub id: i64,
    pub started_at: i64,
    pub ended_at: Option<i64>,
    pub title: Option<String>,
    pub utt_count: u32,
    /// 本地方案句数（票 17；旧数据缺省按本地解释）。
    #[serde(default)]
    pub local_count: u32,
    /// 云端方案句数（票 17）。
    #[serde(default)]
    pub cloud_count: u32,
    /// 记录来源：`record`=用户显式开始记录；`summary`=只为保存及时总结条目自动建的「总结」记录（WB-2）。
    pub source: String,
    /// 该场是否已有一篇会后总结（历史列表标「已总结/未总结」）。
    #[serde(default)]
    pub has_summary: bool,
    /// 库内会话状态 `running` / `ended` / `interrupted`（票 72；界面不得再从 `ended_at=null` 反推）。
    pub status: String,
    /// 非用户主动的结束原因（票 72）：`sleep` = 电脑休眠时自动停记录；`null` = 用户停止或未知。
    #[serde(default)]
    pub ended_reason: Option<String>,
    /// 最后一次心跳（票 72）：`interrupted` 场次据此显示「最后记录 HH:MM」；没有则 `null`。
    #[serde(default)]
    pub last_alive_at: Option<i64>,
    /// 异常中断区间（N-701）：`from` = 最后心跳（缺则开始时间），`to` = 判定中断的当下。
    /// 新会话与非中断会话为 `null`；旧库升级来的中断会话 `to` 可能为 `null`（没有恢复时刻，不编造）。
    #[serde(default)]
    pub abnormal: Option<AbnormalIntervalDto>,
}

/// 一段异常中断的区间（N-701）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct AbnormalIntervalDto {
    pub from: i64,
    pub to: Option<i64>,
}

// ───────────── 历史详情 / 检索 / 纪要 / 说话人回填（C 任务，T-0058） ─────────────

/// 一场会话里的一句（含文本，仅经 IPC 给界面，不得写日志）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct HistoryLineDto {
    pub id: i64,
    pub ts: i64,
    /// `listen` / `speak`。
    pub chain: String,
    pub speaker_id: Option<i64>,
    pub raw: String,
    pub translated: Option<String>,
    pub edited: bool,
    pub cancelled: bool,
    /// 撤回窗口内撤回（同时 `cancelled=true`）：历史页显示「已撤回」，其余 `cancelled` 显示「已取消」（G19）。
    #[serde(default)]
    pub undone: bool,
    /// 这一句由哪条腿产出（票 17）：`local` / `cloud`；旧行/缺省按本地解释。
    #[serde(default = "default_scheme_local")]
    pub scheme: String,
    /// 面向界面的「经由」（N-701）：与 `scheme` 同值（`local` / `cloud`）；单列出来避免界面依赖内部列名。
    #[serde(default = "default_scheme_local")]
    pub via: String,
    /// `scheme=cloud` 时是供应商（`gemini`/`doubao`）；本地为 `null`。
    #[serde(default)]
    pub provider: Option<String>,
    /// `scheme=cloud` 时是供应商内模式（`translate`/`live`/`s2s`/`s2t`）；本地为 `null`。
    #[serde(default)]
    pub mode: Option<String>,
    /// 发言链路发送失败（N-701）：写入虚拟麦克风失败；旧行/缺省为 `false`。
    #[serde(default)]
    pub send_failed: bool,
    /// 首次译文编辑前的机器译文（ADR-0021）；从未编辑、或首次编辑前没有译文时为 `null`。
    #[serde(default)]
    pub original_translated: Option<String>,
    /// 最近一次译文编辑的 unix ms；从未编辑为 `null`。
    #[serde(default)]
    pub edited_at: Option<i64>,
}

fn default_scheme_local() -> String {
    "local".to_string()
}

/// `list_interruptions` 的一条（N-701）：休眠中断 / 发送失败 / 异常区间三类之一。
/// 只携带足以定位与呈现的事实；`text` 仅在 `send_failed` 时非空，含文本，调用方不得写日志。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct InterruptionDto {
    /// `sleep` = 电脑休眠自动停记录；`send_failed` = 发言写入虚拟麦克风失败；`abnormal` = 异常中断区间。
    pub kind: String,
    pub session_id: i64,
    /// 会话标题（可能为空，界面回退到开始时间）。
    pub session_title: Option<String>,
    /// 排序用的时刻：中断发生/判定时刻（unix ms）。
    pub at: i64,
    /// `send_failed` 时是那一句的 id；其余为 `null`。
    pub utterance_id: Option<i64>,
    /// `send_failed` 时是那一句的原文；其余为 `null`。
    pub text: Option<String>,
    /// `abnormal` 时区间起点；其余为 `null`。
    pub from: Option<i64>,
    /// `abnormal` 时区间终点（旧库升级来的可能为 `null`）；其余为 `null`。
    pub to: Option<i64>,
}

/// 一句历史译文编辑的回执（ADR-0021，票 11）。字段口径与 `HistoryLineDto` 的 `original_translated` / `edited_at` 一致。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct TranslationEditReceipt {
    /// 本次编辑的撤销号（`history_undo{op_id}`，票 12）；同值幂等未写库时为 `0`（没有可撤销的操作）。
    pub op_id: u32,
    pub utterance_id: i64,
    /// 保存后的当前译文。
    pub translated: String,
    /// 首次译文编辑前的机器译文；首次编辑前没有译文（例如原本没翻成）时为 `null`。
    #[serde(default)]
    pub original_translated: Option<String>,
    /// 最近一次译文编辑的 unix ms；本次未写库（同值幂等）时是既有编辑时间。
    #[serde(default)]
    pub edited_at: Option<i64>,
}

/// 本场同词替换的回执（ADR-0021，票 13）：一次替换 = 一个撤销号，整批同源留痕。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ReplaceReceipt {
    /// 本次替换的撤销号（`history_undo{op_id}`）。
    pub op_id: u32,
    /// 实际改动的句子数（不是出现次数）。
    pub hits: u32,
    pub session_id: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct SpeakerDto {
    pub id: i64,
    /// `spkN` / `me` / `unknown`。
    pub label: String,
    pub display_name: Option<String>,
    /// 显示名来源（票 26）：`user` / `profile` / `null`（未命名）。
    pub name_source: Option<String>,
    pub merged_into: Option<i64>,
}

/// 本次运行内存说话人账本里已确认的显示名（票 26，`speakers_known`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct KnownSpeakerDto {
    /// 稳定标签（`spkN`）。
    pub label: String,
    pub name: String,
    /// 目前恒为 `user`（用户改名）；预留 `profile`。
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct SessionDetail {
    pub session: SessionSummary,
    pub lines: Vec<HistoryLineDto>,
    pub speakers: Vec<SpeakerDto>,
    /// 会后总结（v7 起带段落与出处）；没有总结时为 `null`。
    #[serde(default)]
    pub summary: Option<SessionSummaryDto>,
}

/// 会后总结里的一段与它的出处句 id（可为空）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct SummaryEntryDto {
    pub text: String,
    pub src_utt_ids: Vec<i64>,
}

/// 一场的会后总结（整篇 + 分段出处 + 生成来源）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct SessionSummaryDto {
    pub text: String,
    /// 生成用的服务商（配置里的后端名，不含密钥）。
    pub provider: String,
    /// 生成时用户填的侧重点（可空）。
    pub prompt: String,
    pub updated_at: i64,
    /// 段落与出处；旧总结或无出处时为空数组，界面按整篇正文降级显示。
    pub entries: Vec<SummaryEntryDto>,
}

/// 全文检索命中的一句或一篇总结（按时间新到旧；含文本，不得写日志）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct SearchHitDto {
    pub session_id: i64,
    /// `utterance`（原文/译文命中）或 `summary`（会后总结命中）。
    pub kind: String,
    /// 句命中时为库内句 id；总结命中时为 `null`。
    pub utterance_id: Option<i64>,
    /// 句命中为句的定稿时间；总结命中为总结更新时间（unix ms）。
    pub ts: i64,
    pub raw: String,
    pub translated: Option<String>,
    /// 总结命中的正文片段；句命中为 `null`。
    pub text: Option<String>,
    pub session_title: Option<String>,
    pub session_started_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct MinutesItemDto {
    pub id: i64,
    /// `decision` / `todo` / `point` / `question`。
    pub kind: String,
    pub text: String,
    /// `open` / `closed` / `frozen`。
    pub state: String,
    pub src_seg_ids: Vec<i64>,
    /// 该条最早来源句的 `ts`（毫秒，会话时间轴）；没有来源句时为空。供实时条目显示出处时间（F-P2-09）。
    pub at_ms: Option<i64>,
    /// 该条最早来源句的说话人库内 id（跨发言人时仍取最早一句）；没有来源句时为空（F-P2-09）。
    pub speaker_id: Option<i64>,
    pub pinned: bool,
    pub user_edited: bool,
}

/// 会中话题（SPEC-MT-01/02）。`status` 为 `current` 或 `closed`，当前话题恒在 `topics[0]`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct MinuteTopicDto {
    pub id: i64,
    /// 模型给出或用户改过的话题标题（≤14 字素）；界面单行省略号显示、完整标题进可访问名。
    pub title: String,
    /// `current` 或 `closed`（P0b 起出现已结束话题）。
    pub status: String,
    /// 话题摘要（模型可更新）。
    pub summary: String,
    /// 归属条目 id（本轮新建条目挂到当前话题；一篇条目至多属于一个话题）。
    pub item_ids: Vec<i64>,
    /// 话题首次出现的时刻（毫秒）。
    pub started_at: i64,
    /// 用户改过标题（P0b 起）；此后再有模型标题也不覆盖。
    pub user_edited: bool,
}

/// 纪要页的数据：某场会话的条目 + 生成状态。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct MinutesDto {
    pub session_id: i64,
    /// 已落库的条目数变化时递增（前端据此丢弃过期快照）：取 `updated_at`。
    pub round: i64,
    pub items: Vec<MinutesItemDto>,
    /// 会中话题（SPEC-MT-01）：P0a 至多一条当前话题；没有话题时为空数组。
    pub topics: Vec<MinuteTopicDto>,
    /// 配置里纪要总开关（`llm.tasks.minutes.enabled`）。
    pub enabled: bool,
    /// 该场正在生成（会议进行中且纪要线程在跑）。
    pub live: bool,
    /// 连续失败次数（>0 时界面提示“检查 AI 服务设置/稍后重试”）。
    pub fail_streak: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum MinutesFormat {
    Md,
    Txt,
}

/// 一次「复制及时总结」的回执（票 15 / C5）：**实际写入成功**的剪贴板表示。
/// RTFD 生成/写入失败但 HTML/纯文本成功时 `rtfd=false`，整体仍算成功。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct MinutesCopyReceipt {
    pub html: bool,
    pub rtfd: bool,
    pub text: bool,
}

/// 说话人页的数据：说话人 + 每句归属（含原文，供“这句是谁说的”核对）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct SpeakersView {
    pub speakers: Vec<SpeakerDto>,
    pub utterances: Vec<SpeakerUtt>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct SpeakerUtt {
    pub id: i64,
    pub speaker_id: Option<i64>,
    pub raw: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ReassignScope {
    One,
    AllSame,
}

/// 说话人回填回执（`speakers_*` 与 `backfill_recent` 的返回元素）；`op_id` 是**后端**操作号，撤销用它。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct BackfillReceipt {
    /// `rename` / `merge` / `reassign` / `split`。
    pub op: String,
    pub op_id: u32,
    pub updated_count: u32,
    pub session_id: i64,
    /// `split` 新建的说话人行 id（其它操作为空；V2-05）。
    #[serde(default)]
    pub new_speaker_id: Option<i64>,
    /// `split` 新建说话人的 `label`（`spkN`，前端据此取默认称呼“对方 X”与颜色）。
    #[serde(default)]
    pub new_label: Option<String>,
}

/// 一条被回填改过的句子及其操作前归属（`backfill_recent` / 撤销日志的反操作）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct BackfillMovedUtt {
    pub utt_id: i64,
    pub prev: Option<i64>,
}

/// 最近一条说话人回填操作（`backfill_recent`）：跨重启重建撤销栈用。
///
/// 字段是库内反操作的镜像（与 `backfill_ops.payload` 同源），前端据此重建日志项：
/// 撤销本身仍走 `backfill_undo{op_id}`，这里只读、不消耗日志。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BackfillRecentOp {
    Rename {
        op_id: u32,
        session_id: i64,
        speaker_id: i64,
        prev: Option<String>,
    },
    Merge {
        op_id: u32,
        session_id: i64,
        from: i64,
    },
    Reassign {
        op_id: u32,
        session_id: i64,
        moved: Vec<BackfillMovedUtt>,
    },
    Split {
        op_id: u32,
        session_id: i64,
        new_speaker_id: i64,
        /// 拆分新建说话人的标签（`spkN`）。句子后来被改走时该行成为空行、`speakers_view` 不再列出，
        /// 前端重建撤销栈仍需要标签来显示这一条；查不到（行已删）为 `null`。
        #[serde(default)]
        new_label: Option<String>,
        moved: Vec<BackfillMovedUtt>,
    },
}

// ───────────── 发言链路命令的返回（W7） ─────────────

/// `speak_phrase` 的去向。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct PhraseSent {
    /// true = 命中预翻译缓存已直发；false = 未命中，按打字流程现翻（按配置确认）。
    pub direct: bool,
}

/// `tts_replay` 的处理方。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ReplaySource {
    /// 发言链路缓存里有该句：已投递，走虚拟麦重发（对方会再听到，沿用 T-0043 结论）。
    Speak,
    /// 旁听链路补读缓存里有该句：已重新排队朗读到自己耳机（固定音色，不进虚拟麦；T-0056）。
    Listen,
    /// 两条链路的缓存里都没有该句（已被淘汰/会话已结束清空），本次未处理。
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct TtsReplayResult {
    pub source: ReplaySource,
}

// ───────────── 本地 LLM 探测（W7） ─────────────

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct LocalModelDto {
    pub name: String,
    /// 参数量（十亿），未知为 null。
    pub size_b: Option<f32>,
    /// 加载状态（P3-v2-11-8）：`loaded` 常驻 | `loading` 加载中 | `unloaded` 已下载未常驻（首句偏慢，可预热）。
    pub load: String,
}

/// `local_llm_probe` 结果：只检测与引导，不下载。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct LocalLlmProbe {
    /// 服务可连接（状态为 no_model/loading/ready）。
    pub reachable: bool,
    /// `not_installed` | `not_running` | `no_model` | `loading` | `ready`
    pub state: String,
    pub models: Vec<LocalModelDto>,
    /// 白话引导。
    pub hint: String,
}

// ───────────── 模型列表（票 01，`llm_list_models`） ─────────────

/// `llm_list_models` 的单个模型：只含模型名；本机后端额外带加载状态。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct LlmModelDto {
    pub id: String,
    /// 仅本机后端返回：`loaded` | `loading` | `unloaded`。
    pub load: Option<String>,
}

/// `llm_list_models` 结果：`state` 见 spec/ipc/02a-backlog-minutes-routing.md；
/// 不返回 URL / Key / 响应体，`hint` 是后端给的一句白话兜底。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct LlmModelsResult {
    /// `ok | empty | unsupported | no_key | unauthorized | unreachable | http_error | bad_response`
    pub state: String,
    pub models: Vec<LlmModelDto>,
    pub hint: String,
}

/// `llm_test` 结果（设置页“测试连接”）：成功给耗时，失败给标准错误（不含 URL/响应体/Key，`detail` 恒空）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct LlmTestResult {
    pub ok: bool,
    /// 从发请求到得到结果的毫秒数。
    pub ms: u32,
    pub error: Option<AppErrorDto>,
}

impl LlmTestResult {
    pub fn from_outcome(o: &BackendTest, cfg: &ptt_core::Config) -> Self {
        Self {
            ok: o.ok,
            ms: u32::try_from(o.ms).unwrap_or(u32::MAX),
            error: o
                .code
                .filter(|_| !o.ok)
                .map(|c| AppErrorDto::for_code(c, None, cfg)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn llm_test_result_ok_has_no_error_and_failure_carries_standard_error_without_detail() {
        let cfg = ptt_core::Config::default();
        let ok = LlmTestResult::from_outcome(
            &BackendTest {
                ok: true,
                ms: 812,
                code: None,
                first_token_ms: Some(300),
            },
            &cfg,
        );
        assert_eq!((ok.ok, ok.ms, ok.error), (true, 812, None));
        let bad = LlmTestResult::from_outcome(
            &BackendTest {
                ok: false,
                ms: 3,
                code: Some(ptt_core::ErrorCode::TrTimeout),
                first_token_ms: None,
            },
            &cfg,
        );
        let e = bad.error.unwrap();
        assert_eq!(e.code, "E_TR_TIMEOUT");
        assert!(e.user_message.contains('8') && !e.user_message.contains("{X}"));
        assert_eq!(e.detail, None);
        // 毫秒数溢出 u32 时饱和，不回绕。
        let big = LlmTestResult::from_outcome(
            &BackendTest {
                ok: true,
                ms: u64::MAX,
                code: None,
                first_token_ms: None,
            },
            &cfg,
        );
        assert_eq!(big.ms, u32::MAX);
    }

    #[test]
    fn persisted_maps_to_snake_case_strings() {
        let p = Persisted {
            step: 3,
            done: false,
            ai_choice: Some(AiChoice::Later),
            done_steps: vec![OptionalStep::Vmic],
            later_steps: vec![OptionalStep::Rehearsal, OptionalStep::Models],
            flow_finished: false,
            guided: Some(true),
            pending: Some(vec!["models".into()]),
        };
        let u = OnboardingUpdate::from(&p);
        assert_eq!(u.ai_choice.as_deref(), Some("later"));
        assert_eq!(u.done_steps, vec!["vmic"]);
        assert_eq!(u.later_steps, vec!["rehearsal", "models"]);
        assert_eq!(u.guided, Some(true));
        assert_eq!(u.pending, Some(vec!["models".into()]));
    }

    #[test]
    fn self_check_ids_roundtrip() {
        for id in [
            SelfCheckId::VirtualMic,
            SelfCheckId::Listen,
            SelfCheckId::Mic,
            SelfCheckId::Hotkeys,
            SelfCheckId::Ai,
            SelfCheckId::Models,
        ] {
            assert_eq!(SelfCheckId::parse(id.as_str()), Some(id));
            assert_eq!(snake(&id), id.as_str());
        }
    }

    #[test]
    fn erase_item_order_matches_core_and_serializes_snake_case() {
        let core = p::EraseItem::ALL;
        for (i, c) in core.iter().enumerate() {
            let d: EraseItem = (*c).into();
            let back: p::EraseItem = d.into();
            assert_eq!(*c, back, "item {i}");
        }
        assert_eq!(snake(&EraseItem::HistoryAndMinutes), "history_and_minutes");
    }

    #[test]
    fn config_outbound_dtos_mask_secrets() {
        let mut v = ptt_core::Config::default().as_value().clone();
        v["llm"]["backends"]["deepseek"]["api_key"] = serde_json::json!("sk-DTO-SECRET");
        let cfg = ptt_core::Config::from_value(v).unwrap();
        let applied = ptt_core::preset::apply_preset(&cfg, CorePresetId::Fast).unwrap();
        let dto: PresetApplied = applied.into();
        assert!(!dto.config.to_string().contains("sk-DTO-SECRET"));
    }

    #[test]
    fn data_flow_dto_maps_local_default_and_cloud_realtime() {
        let r: DataFlowReport = p::data_flow(&ptt_core::Config::default()).into();
        assert!(!r.audio_leaves_device);
        assert!(!r.realtime.audio_leaves_device);

        let mut v = ptt_core::Config::default().as_value().clone();
        v["link"]["listen"]["scheme"] = serde_json::json!("cloud");
        v["link"]["cloud"]["provider"] = serde_json::json!("gemini");
        v["link"]["cloud"]["consent"]["gemini"] = serde_json::json!(true);
        let cfg = ptt_core::Config::from_value(v).unwrap();
        let cloud: DataFlowReport = p::data_flow(&cfg).into();
        assert!(cloud.audio_leaves_device);
        assert!(cloud.realtime.audio_leaves_device);
        assert!(matches!(cloud.summary, FlowSummary::AudioAndTextToCloud));
        assert!(cloud.realtime.listen.active);
        assert!(!cloud.realtime.speak.active);
    }
}
