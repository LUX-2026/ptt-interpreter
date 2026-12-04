//! 自测（V2-8a-1，G22 骨架 / G23 被动回环 / G46 输出设备；契约 spec/ipc/15、07 §D2–D5）。
//!
//! **软件测自己**：全自动、不需要人说话/播放声音/点确认。**N-990（spec/ipc/18-v2-checkup-items.md）起**：空闲且无他人占用时，
//! 主动做系统声音回环（放极轻极短测试音，仅手动/向导触发）、麦克风底噪、虚拟麦回环（见 [`probes`]）；有会话/他人占用虚拟麦时**绝不写**，
//! 改读写端健康指标（`vmic_stats`，D59）。软件测不了的（会议软件里的设置）只给文字提示（`proof=hint`），**绝不显示为"通过"**。
//!
//! 分层：
//! - [`loopback`]：写端健康判据（纯函数 + 被动观察），阈值为**占位值，需真机标定（R20）**；
//! - [`engine`]：5 阶段取证编排（`mic/out/listen/asr_tr/bench`）与 `issues`/verdict 判定，只依赖 [`engine::SelfTestEnv`]（事实来源，便于故障注入）；
//! - [`service`]：单例（运行中不并发）、`run_id`、事件出口、`selftest.last` 存取；
//! - [`recognition`]：阶段③识别验证（G44 TTS 现场合成 + 缓存、G45 识别入口注入，8a-2）；
//! - [`real_env`]：`SelfTestEnv` 的真实实现（读既有服务，不碰采集链路）；
//! - [`fix`]：自动修复四项（V2-8c，D43：`listen_resume`/`models_repair`/`net_retry`/`device_fallback_notice`），**只此四项**；
//! - [`trigger`]：自动触发调度（G27：节流表 + 全停/运行中/活动中让路），**绝不跑基准**。
//!
//! 事件/命令载荷只含设备名/采样率/电平/耗时/权限状态与枚举 id，**不含任何文本与密钥**。

pub mod engine;
pub mod explain;
pub mod fix;
pub mod items;
pub mod loopback;
pub mod probes;
pub mod real_env;
pub mod recognition;
pub mod service;
pub mod tone;
pub mod trigger;

use serde::{Deserialize, Serialize};
use specta::Type;

/// 阶段（`selftest_progress.stage`）。
pub const STAGES: [&str; 5] = ["mic", "out", "listen", "asr_tr", "bench"];

/// `issues[].id` 的严重度：`Fail` = 没通过（verdict `fail`）；`Step` = 还差一步（verdict `step`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Fail,
    Step,
}

/// 一条 `issues` 枚举的静态元数据（07 §D5；顺序 = 优先级）。文案出处在前端（05 §5b），这里的 `title/where/label` 只是兜底/诊断用。
#[derive(Debug, Clone, Copy)]
pub struct IssueMeta {
    pub id: &'static str,
    pub stage: &'static str,
    pub severity: Severity,
    pub title: &'static str,
    pub where_: Option<&'static str>,
    pub label: &'static str,
    pub action: &'static str,
}

const fn im(
    id: &'static str,
    stage: &'static str,
    severity: Severity,
    title: &'static str,
    where_: Option<&'static str>,
    label: &'static str,
    action: &'static str,
) -> IssueMeta {
    IssueMeta {
        id,
        stage,
        severity,
        title,
        where_,
        label,
        action,
    }
}

use Severity::{Fail, Step};

/// 全部 15 项，按 07 §D5 表自上而下（= 优先级顺序）。
pub const ISSUES: [IssueMeta; 15] = [
    im(
        "perm_mic",
        "mic",
        Fail,
        "麦克风权限被关掉了",
        Some("系统设置→隐私与安全性→麦克风"),
        "打开系统设置",
        "open_settings:microphone",
    ),
    im(
        "perm_sys",
        "listen",
        Fail,
        "没有听系统声音的权限，所以没有字幕",
        Some("系统设置→隐私与安全性→屏幕与系统录音"),
        "打开系统设置",
        "open_settings:screen_audio",
    ),
    im(
        "need_restart_app",
        "listen",
        Step,
        "授权后需要退出并重新打开同传箱",
        Some("菜单栏图标→退出，再从应用程序里打开"),
        "",
        "none",
    ),
    im(
        "bh_missing",
        "out",
        Fail,
        "没检测到 BlackHole 2ch，声音送不出去",
        None,
        "安装",
        "driver_install",
    ),
    im(
        "bh_restart",
        "out",
        Step,
        "BlackHole 2ch 已装好，需要重启 Mac 后才能用",
        Some("重启 Mac 后再打开同传箱，它会自动继续检测"),
        "重新检测",
        "driver_recheck",
    ),
    im(
        "loop_broken",
        "out",
        Fail,
        "送出通道不通（设备写入出错、写回调中断，或持续欠载）",
        Some("设置→高级→这台 Mac 的能力"),
        "一键修复",
        "driver_repair",
    ),
    im(
        "mic_silent",
        "mic",
        Fail,
        "麦克风没有信号：多半选错了麦克风",
        Some("设置→高级→麦克风与耳机"),
        "去选择",
        "open_route:settings/adv/devices",
    ),
    im(
        "out_is_bh",
        "out",
        Fail,
        "系统的声音输出被设成了 BlackHole，你会听不到会议",
        Some("系统设置→声音→输出"),
        "打开系统设置",
        "open_settings:sound_output",
    ),
    im(
        "models_broken",
        "asr_tr",
        Fail,
        "语音模型不可用",
        Some("设置→高级→下载与镜像"),
        "重新下载",
        "models_repair",
    ),
    im(
        "net_down",
        "asr_tr",
        Fail,
        "翻译服务连不上",
        None,
        "重试",
        "selftest_retry",
    ),
    im(
        "key_invalid",
        "asr_tr",
        Fail,
        "翻译服务的 Key 失效了",
        Some("设置→翻译与语言"),
        "去设置",
        "open_route:settings/translate",
    ),
    im(
        "muted",
        "out",
        Step,
        "你把同传箱静音了，同传箱没有送出你的声音",
        None,
        "取消静音",
        "unmute",
    ),
    im(
        "stopped",
        "out",
        Step,
        "现在是全停状态",
        None,
        "恢复并测试",
        "resume_and_test",
    ),
    im(
        "listen_paused",
        "listen",
        Step,
        "字幕收听被你暂停了",
        Some("字幕窗或菜单栏里的「继续」"),
        "继续",
        "listen_resume",
    ),
    im(
        "quota_out",
        "asr_tr",
        Fail,
        "翻译服务的账号欠费或额度用完了",
        Some("翻译服务商的账户页"),
        "去设置",
        "open_route:settings/translate",
    ),
];

pub fn issue_meta(id: &str) -> Option<&'static IssueMeta> {
    ISSUES.iter().find(|m| m.id == id)
}

// ───────────── DTO（事件/命令载荷；仅数值与枚举，不含文本/密钥） ─────────────

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct VmicDetail {
    pub cb_age_ms: Option<u32>,
    pub underruns: u32,
    pub dropped: u32,
    pub is_alive: bool,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, Type)]
pub struct SelftestDetail {
    pub device: Option<String>,
    pub rate_hz: Option<u32>,
    pub vmic: Option<VmicDetail>,
    pub perm: Option<String>,
    pub ms: Option<u32>,
}

/// `selftest_progress`：真实"进行中"反馈（每个阶段 `running`→终态；`out` 阶段观察期间带实时 `detail.vmic`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct SelftestProgressData {
    pub run_id: String,
    /// `mic|out|listen|asr_tr|bench`
    pub stage: String,
    /// `pending|running|ok|warn|bad|skipped|unverified`（`unverified` = 无法确认，**不是失败**）
    pub state: String,
    /// 仅 `stage=mic`。
    pub level_dbfs: Option<f64>,
    pub elapsed_ms: Option<u32>,
    pub detail: Option<SelftestDetail>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct SelftestAction {
    pub label: String,
    pub action: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct SelftestIssue {
    pub id: String,
    pub stage: String,
    pub title: String,
    #[serde(rename = "where")]
    pub where_: Option<String>,
    pub primary: SelftestAction,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct SelftestFix {
    pub id: String,
    pub message: String,
    /// 仅 `device_fallback_notice`：原设备已经回来了，卡上可给 [改回]（`selftest_device_revert`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub can_revert: Option<bool>,
}

/// `selftest_fix` 事件（V2-8c，07 §D3）：自动修复的进展/结果。`done=false` = 已开始但尚未完成（如语音模型在后台重新下载）。
/// `id`∈`listen_resume|models_repair|net_retry|device_fallback_notice`；`message` 是白话文案（05 `selftest.fix.*`，不含任何识别/译文文本）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct SelftestFixData {
    pub run_id: String,
    pub id: String,
    pub done: bool,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub can_revert: Option<bool>,
}

/// `selftest_done`（也是 `SelfTestResult` 的主体）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct SelftestDoneData {
    pub run_id: String,
    /// `ok|step|fail`
    pub verdict: String,
    pub fixes: Vec<SelftestFix>,
    pub issues: Vec<SelftestIssue>,
    /// 已测但**无法确认**的阶段（如 `["out"]`）：卡内只给文字指引，**不显示为通过**。
    pub unverified: Vec<String>,
    /// Unix 毫秒。
    pub at: i64,
    /// 自动触发在"活动中让路"（VAD 有声/在途发言翻译朗读）时跳过了识别验证与翻译往返 = `true`（卡标「部分检查已跳过」，空闲后补测）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partial: Option<bool>,
    /// 结构化检查项（A 环境 / B 授权 / C 必设项，spec/ipc/18）；旧存档没有该字段 = 空。
    #[serde(default)]
    pub items: Vec<items::CheckItem>,
}

/// `selftest_last_get` 返回 / `state.json selftest.last`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct SelfTestResult {
    #[serde(flatten)]
    pub done: SelftestDoneData,
    pub total_ms: u32,
    pub trigger: String,
}

/// `selftest_start` 返回：`run_id`（+`joined`）或 `rejected`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct SelftestStartResult {
    pub run_id: Option<String>,
    /// 已有运行中则返回其 `run_id` 并置 `true`。
    pub joined: Option<bool>,
    /// 全停期间 = `stopped`。
    pub rejected: Option<String>,
}

/// `output_device_get`（G46，只读）：系统默认输出设备。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct OutputDeviceDto {
    pub name: String,
    pub id: String,
    pub is_blackhole: bool,
    /// 记不住则为空（本批不记）。
    pub prev_name: Option<String>,
}

/// 上次自测 → `TrayState.selftest` 摘要（V2-8c 接线；07 §D3/G10）。
/// `verdict`：`step|fail` → `problem`（菜单图标三角角标）；`ok` 但有"无法确认"的阶段 → `unverified`（基本正常，不上角标）；其余 `ok`。
/// 只含时间/枚举 id，不含任何识别/译文文本。
pub fn tray_snap(r: &SelfTestResult) -> crate::quick::SelftestSnap {
    let verdict = match r.done.verdict.as_str() {
        "ok" if r.done.unverified.is_empty() => "ok",
        "ok" => "unverified",
        _ => "problem",
    };
    crate::quick::SelftestSnap {
        last_at: u64::try_from(r.done.at).ok(),
        verdict: Some(verdict.to_string()),
        issues: r.done.issues.iter().map(|i| i.id.clone()).collect(),
    }
}

/// 写端指标 → 载荷里的数值子集。
pub fn vmic_detail_of(s: &crate::speak::vmic::VmicStats) -> VmicDetail {
    let c = |v: u64| u32::try_from(v).unwrap_or(u32::MAX);
    VmicDetail {
        cb_age_ms: s.cb_age_ms.map(c),
        underruns: c(s.underruns),
        dropped: c(s.dropped),
        is_alive: s.is_alive,
    }
}

/// 名字里带 BlackHole（大小写不敏感）按 BlackHole 处理。
pub fn is_blackhole_name(name: &str) -> bool {
    name.to_lowercase().contains("blackhole")
}

#[cfg(test)]
mod tests;
