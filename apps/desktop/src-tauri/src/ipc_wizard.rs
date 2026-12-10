//! 首次向导的真后端命令（波 4b-D）：`translate_test`、`bench_run`、`driver_status/install/repair/loopback_test`、
//! `models_disk_check`。薄转发：纯逻辑在 `ptt_capability::wizard_steps`，本文件只做装配与 DTO。契约见 spec/ipc.md「向导增强命令」。
//!
//! 取舍（均已登记为后续评估）：
//! - `bench_run`（V2-8b 起）：真实基准——识别/说话人/TTS/克隆/并发压力探测（`composition/bench_svc.rs`），结果写 `state.json`；一项都测不到时回退为按 `expected_tier` 的预计档位（旧基础版行为，保向导兼容）。
//! - `driver_install` 现在做真安装：从清单 `driver.urls.official` 下载并用清单大小/sha256 校验，
//!   再经平台 `DriverAdmin`（macOS `osascript … with administrator privileges`）在**同一次授权**里
//!   安装 pkg 并重启 coreaudiod；已装好不重复下载，用户取消不算失败。`driver_repair` 只在「驱动在盘但没枚举到」时重启 coreaudiod。
//! - 模型下载在 `ipc_models.rs`（`models_download` 等，经 `composition::models_svc`）；本文件只做下载前的磁盘检查。

use std::cell::Cell;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use ptt_capability::env::VmicStatus;
use ptt_capability::wizard_steps::{
    hardware_check, plan_download, AdminResult, CheckOutcome, DiskProbe, DownloadVerdict,
    InstallFailure, InstallOutcome, LoopbackResult, ModelNeed, VmicFlow, VmicPhase, VmicSetup,
};
use ptt_capability::{
    run_bench, BenchOutcome, BenchProbes, BenchStep, Chip, HardwareInfo, OsVersion, TierRules,
};
use ptt_core::{AppError, Chain, Config, ErrorCode, Lang, UtteranceId};
use ptt_models::manifest::Manifest;
use ptt_platform::vmic_guide::VirtualMicState;
use ptt_platform::{
    AdminOutcome, DriverAdmin, MicCapture, MicOpts, PlatformError, VirtualMicOpener,
    VirtualMicProvider,
};
use ptt_translate::{TrKind, TranslateError, TranslateRequest, Translator};
use serde::{Deserialize, Serialize};
use specta::Type;
use tauri::State;

use crate::composition::bench_svc::AppProbes;
use crate::driver_pkg::{DriverPkgError, DriverPkgSource};
use crate::ipc::{AppErrorDto, AppState, Res};

// ───────────── translate_test ─────────────

/// 试听页逐句翻译的内置英文样例（不含用户内容）。
const DEFAULT_SAMPLE: &str = "Let's go over the agenda for today's meeting.";
/// 试听文本长度上限（字符）：这是向导里的样例，不是通用翻译入口。
const MAX_SAMPLE_CHARS: usize = 400;

/// `translate_test` 结果：成功给译文与耗时；失败给标准错误（白话、不含码/URL/Key）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct TranslateTestResult {
    pub ok: bool,
    pub ms: u32,
    pub sample: Option<String>,
    pub error: Option<AppErrorDto>,
}

/// 首段译文增量打点（N-1119）：只记第一次 `delta` 距请求发出的毫秒数。
struct FirstDelta {
    start: Instant,
    first_ms: Mutex<Option<u32>>,
}

impl FirstDelta {
    fn new() -> Self {
        Self {
            start: Instant::now(),
            first_ms: Mutex::new(None),
        }
    }
    fn take(&self) -> Option<u32> {
        *self.first_ms.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl ptt_translate::StreamSink for FirstDelta {
    fn delta(&self, _text: &str) {
        let mut g = self.first_ms.lock().unwrap_or_else(PoisonError::into_inner);
        if g.is_none() {
            *g = Some(u32::try_from(self.start.elapsed().as_millis()).unwrap_or(u32::MAX));
        }
    }
    fn reset(&self) {
        *self.first_ms.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

/// 经**当前默认翻译后端**（路由器句柄）真翻一句 en→zh；超时取 `llm.tasks.translate.timeout_s`。
/// 日志只写 ok/耗时/错误码/调用方 `source`（`wizard`=向导试听，`selftest`=自检联通探测），不写原文与译文。
///
/// 返回值第二项 = 首段增量的实测毫秒数（N-1119）；失败/超时/无增量为 `None`。
pub async fn run_translate_test_measured(
    translator: &dyn Translator,
    cfg: &Config,
    text: &str,
    source: &'static str,
) -> (TranslateTestResult, Option<u32>) {
    let req = TranslateRequest {
        id: UtteranceId(0),
        chain: Chain::Listen,
        src_lang: Lang::new("en"),
        dst_lang: Lang::new("zh"),
        text: text.to_string(),
        speaker: None,
        context: Vec::new(),
        system: "Translate the user text. Output only the translation.".to_string(),
        max_tokens: 160,
        fixes: false,
    };
    let start = Instant::now();
    let timeout = ptt_translate::tuning::translate_timeout(cfg);
    let timeout_ms = u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX);
    let first = FirstDelta::new();
    let opts = ptt_translate::StreamOpts {
        header_ms: timeout_ms,
        read_ms: timeout_ms,
    };
    let outcome = match tokio::time::timeout(
        timeout,
        translator.translate_stream(&req, &first, opts),
    )
    .await
    {
        Ok(Ok(r)) if !r.text.trim().is_empty() => Ok(r.text),
        Ok(Ok(_)) => Err(TranslateError::new(TrKind::Bad).code()),
        Ok(Err(e)) => Err(e.code()),
        Err(_) => Err(ErrorCode::TrTimeout),
    };
    let ms = u32::try_from(start.elapsed().as_millis()).unwrap_or(u32::MAX);
    let result = match outcome {
        Ok(text) => {
            tracing::info!(target: "ptt::app", event = "ok", ms, source, "translate_test");
            TranslateTestResult {
                ok: true,
                ms,
                sample: Some(text),
                error: None,
            }
        }
        Err(code) => {
            tracing::info!(target: "ptt::app", event = "fail", ms, code = code.as_str(), source, "translate_test");
            TranslateTestResult {
                ok: false,
                ms,
                sample: None,
                error: Some(AppErrorDto::for_code(code, None, cfg)),
            }
        }
    };
    let first_token_ms = result.ok.then(|| first.take()).flatten();
    (result, first_token_ms)
}

/// `run_translate_test_measured` 的兼容包装：不关心首 token 的调用方（自检联通探测）用它。
pub async fn run_translate_test(
    translator: &dyn Translator,
    cfg: &Config,
    text: &str,
    source: &'static str,
) -> TranslateTestResult {
    run_translate_test_measured(translator, cfg, text, source)
        .await
        .0
}

/// 向导试听/AI 测试：`text` 省略 = 固定样例句。失败不是命令级错误，返回 `ok=false` + 标准错误。
#[tauri::command]
#[specta::specta]
pub async fn translate_test(
    state: State<'_, AppState>,
    text: Option<String>,
) -> Res<TranslateTestResult> {
    let text = text.unwrap_or_default();
    let text = text.trim();
    if text.chars().count() > MAX_SAMPLE_CHARS {
        return Err(AppErrorDto::rejected("sample_too_long", "试听句子太长了。"));
    }
    let text = if text.is_empty() {
        DEFAULT_SAMPLE
    } else {
        text
    };
    let svc = state.services();
    // 只测所选后端：不经系统翻译自动兜底，避免「没配 Key 也显示可用」。
    let probe = svc.translator.probe();
    let (result, first_token_ms) =
        run_translate_test_measured(&*probe, &svc.config.get(), text, "wizard").await;
    record_translate_probe(&svc.translate_probe, &result, first_token_ms);
    Ok(result)
}

/// 测试连接结果 → 能力报告数据（N-1119）：成功记首 token，失败清空（不沿用旧值）。
pub(crate) fn record_translate_probe(
    probe: &crate::composition::translate_probe_svc::TranslateProbe,
    result: &TranslateTestResult,
    first_token_ms: Option<u32>,
) {
    match (result.ok, first_token_ms) {
        (true, Some(ms)) => probe.record(u64::from(ms)),
        _ => probe.clear(),
    }
}

// ───────────── bench_run（真实基准，V2-8b / G24） ─────────────

/// “检查这台电脑”结果。`measured=false` = 没有真实测量（预计档位或被取消的保守值）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct BenchReport {
    /// `passed` | `os_unsupported` | `cancelled` | `failed`
    pub outcome: String,
    /// `A` | `B` | `C`；系统低于 15.0 时不跑任何探测，为空
    pub tier: Option<String>,
    /// 系统版本（如 `15.1.1`），读不到为空
    pub os_version: Option<String>,
    pub measured: bool,
}

/// 解析 `15.1.1` / `15.0` / `26` 之类的系统版本串。
pub(crate) fn parse_os_version(s: &str) -> Option<OsVersion> {
    let mut it = s.trim().split('.').map(|p| p.trim().parse::<u32>());
    let major = it.next()?.ok()?;
    let minor = it.next().and_then(Result::ok).unwrap_or(0);
    let patch = it.next().and_then(Result::ok).unwrap_or(0);
    Some(OsVersion::new(major, minor, patch))
}

/// 读本机硬件（阻塞，放 `spawn_blocking`）。系统版本读不到时按“最低支持版本”处理（不因读不到而拦住用户）。
/// 硬件/系统读取下沉到平台 trait（票 bl-13）：本层不再直接调用 sysinfo/系统 API。
pub fn read_hardware() -> (HardwareInfo, Option<String>) {
    let facts = crate::platform::services().sys.facts();
    let os_raw = facts.os_version;
    let os = os_raw
        .as_deref()
        .and_then(parse_os_version)
        .unwrap_or(OsVersion::MIN_SUPPORTED);
    let hw = HardwareInfo {
        chip: if facts.cpu_arch == "aarch64" {
            Chip::AppleSilicon
        } else {
            Chip::Intel
        },
        cores: facts.physical_cores.max(1),
        ram_bytes: facts.total_memory_bytes,
        os,
    };
    (hw, os_raw)
}

/// 硬件预计档位报告（没有真实测量时的回答：旧基础版行为；`measured=false`）。
/// 系统低于 15.0 时 `outcome=os_unsupported` 只作诊断（启动已记一条 `E_OS_TOO_OLD` warn），
/// 不跑探测也不给档位；调用方不得据此阻断会话。
pub(crate) fn bench_report(
    hw: &HardwareInfo,
    os_raw: Option<String>,
    rules: &TierRules,
) -> BenchReport {
    let (outcome, tier) = hardware_check(hw, rules);
    BenchReport {
        outcome: match outcome {
            CheckOutcome::Passed => BenchOutcome::Passed,
            CheckOutcome::OsUnsupported => BenchOutcome::OsUnsupported,
            CheckOutcome::Failed => BenchOutcome::Failed,
        }
        .as_str()
        .to_string(),
        tier: tier.map(|t| t.as_str().to_string()),
        os_version: os_raw,
        measured: false,
    }
}

/// 跑一次基准并按结果落盘（纯编排，探测由调用方注入：命令用 `AppProbes`，测试用替身）。
/// 系统不支持/硬件读取失败不跑任何探测；取消 = 保守 C、不写缓存；一项没测到 = 回硬件预计档位、不写缓存。
#[allow(clippy::too_many_arguments)]
pub fn execute_bench(
    svc: &crate::composition::Services,
    hw: &HardwareInfo,
    os_raw: Option<String>,
    rules: &TierRules,
    probes: &mut dyn BenchProbes,
    now_ms: u64,
    progress: &mut dyn FnMut(BenchStep, u32, u32),
) -> BenchReport {
    let base = bench_report(hw, os_raw, rules);
    if base.outcome != BenchOutcome::Passed.as_str() {
        return base;
    }
    let prev = svc.bench.cached();
    let run = run_bench(hw, rules, probes, prev.as_ref(), now_ms, progress);
    match run.outcome {
        BenchOutcome::Cancelled => BenchReport {
            outcome: BenchOutcome::Cancelled.as_str().to_string(),
            tier: Some(run.tier.as_str().to_string()),
            measured: false,
            ..base
        },
        _ if !run.measured => base,
        _ => {
            if let Some(rec) = &run.record {
                svc.bench.store(rec, run.tier.as_str());
            }
            BenchReport {
                tier: Some(run.tier.as_str().to_string()),
                measured: true,
                ..base
            }
        }
    }
}

/// `bench_step` 事件节流：相邻两条至少隔 500ms（≤2Hz）。第一条总发。
pub struct StepThrottle {
    last: Option<Instant>,
    min: Duration,
}

impl StepThrottle {
    pub fn new(min: Duration) -> Self {
        Self { last: None, min }
    }
    pub fn allow(&mut self, now: Instant) -> bool {
        if self.last.is_none_or(|l| now.duration_since(l) >= self.min) {
            self.last = Some(now);
            true
        } else {
            false
        }
    }
}

/// 进度出口：`(step, index, total)`，已节流。
pub type StepSink = std::sync::Arc<dyn Fn(&str, u32, u32) + Send + Sync>;

/// `bench_run` 的实现体（命令是它的薄壳；测试直接调它，走真实装配与真实 `AppProbes`）。
pub async fn run_bench_command(app: AppState, sink: StepSink) -> Res<BenchReport> {
    let r = tauri::async_runtime::spawn_blocking(move || {
        let svc = app.services();
        let _guard = svc
            .bench
            .try_begin()
            .map_err(|_| AppErrorDto::rejected("bench_busy", "正在检测这台电脑，请稍等。"))?;
        let rules = TierRules::from_config(&svc.config.get());
        let (hw, os_raw) = read_hardware();
        let mut probes = AppProbes::new(
            svc.model_roots.clone(),
            svc.tts.get().cloned(),
            svc.bench.cancel_flag(),
        );
        let now = u64::try_from(crate::ipc::now_ms()).unwrap_or(0);
        let mut throttle = StepThrottle::new(Duration::from_millis(500));
        let mut progress = |s: BenchStep, i: u32, t: u32| {
            if throttle.allow(Instant::now()) {
                sink(s.as_str(), i, t);
            }
        };
        Ok::<_, AppErrorDto>(execute_bench(
            svc,
            &hw,
            os_raw,
            &rules,
            &mut probes,
            now,
            &mut progress,
        ))
    })
    .await
    .map_err(|_| AppError::internal("bench_join"))??;
    tracing::info!(target: "ptt::app", event = %r.outcome, stage = ?r.tier, "bench_run");
    Ok(r)
}

/// 真实基准（全量，约 15 秒）。软件自动、不出声、无人参与；逐步进度走 `bench_step` 事件。
/// **全仓唯一会真跑基准的入口**（自动触发路径不得调用，`bench_svc` 有源码扫描守卫）。
#[tauri::command]
#[specta::specta]
pub async fn bench_run(app: tauri::AppHandle, state: State<'_, AppState>) -> Res<BenchReport> {
    use tauri::Manager;
    let handle = app.clone();
    let sink: StepSink = std::sync::Arc::new(move |step, index, total| {
        let st = handle.state::<AppState>();
        let ev = st.global_out(|env| {
            crate::ipc_events::bench_step_event(
                env,
                crate::ipc_events::BenchStepData {
                    step: step.to_string(),
                    index,
                    total,
                },
            )
        });
        crate::ipc::emit_outbound(&handle, &ev);
    });
    run_bench_command(state.inner().clone(), sink).await
}

/// 取消正在跑的基准（没在跑 = 空操作）。运行中的基准在下一个探测点收尾，返回 `cancelled`。
#[tauri::command]
#[specta::specta]
pub async fn bench_cancel(state: State<'_, AppState>) -> Res<()> {
    state.services().bench.request_cancel();
    Ok(())
}

// ───────────── 虚拟麦驱动步骤 ─────────────

/// 手动安装 BlackHole 时等设备出现的上限（秒级交互：下载/安装/授权要几分钟）。
const GUIDED_WAIT_MS: u64 = 300_000;
/// 回环测试音长度与等待回声的总时长。
const TONE_MS: usize = 600;
const LOOPBACK_WINDOW: Duration = Duration::from_millis(1_400);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct DriverStatus {
    /// 与前端 `VmicPhase` 一致：`explain|waiting_device|device_missing|reboot_required|ready_to_test|ready|install_failed|loopback_failed`
    pub phase: String,
    /// 平台给出的安装引导步骤（白话）；已装好时通常为空
    pub steps: Vec<String>,
    pub needs_admin: bool,
    /// 虚拟麦显示名（如 `BlackHole 2ch`）
    pub display_name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct DriverLoopback {
    /// `level` | `silent` | `no_device` | `skipped`（阶段不允许测试，未执行）
    pub result: String,
    pub peak_dbfs: Option<f32>,
    pub phase: String,
}

fn phase_str(p: VmicPhase) -> &'static str {
    match p {
        VmicPhase::Explain => "explain",
        VmicPhase::WaitingDevice => "waiting_device",
        VmicPhase::DeviceMissing => "device_missing",
        VmicPhase::RebootRequired => "reboot_required",
        VmicPhase::ReadyToTest => "ready_to_test",
        VmicPhase::Ready => "ready",
        VmicPhase::InstallFailed => "install_failed",
        VmicPhase::LoopbackFailed => "loopback_failed",
    }
}

/// 真实平台上的 `VmicSetup`：状态来自 `VirtualMicProvider::guide_state`；安装 = 清单下载校验 + 管理员安装；
/// 修复 = 管理员重启音频服务；回环测试 = 经虚拟麦写一段测试音，再从这个设备的输入端收（见 [`run_loopback`]）。
pub struct PlatformVmicSetup<'a> {
    pub vmic: &'a dyn VirtualMicProvider,
    pub mic: &'a dyn MicCapture,
    pub opener: &'a dyn VirtualMicOpener,
    /// 安装包来源（生产 = 清单 + 官方直链；测试 = 假实现）。
    pub pkg: &'a dyn DriverPkgSource,
    /// 管理员操作（生产 = osascript；测试 = 假实现）。
    pub admin: &'a dyn DriverAdmin,
    last_loopback: Cell<Option<LoopbackResult>>,
}

impl<'a> PlatformVmicSetup<'a> {
    pub fn new(
        vmic: &'a dyn VirtualMicProvider,
        mic: &'a dyn MicCapture,
        opener: &'a dyn VirtualMicOpener,
        pkg: &'a dyn DriverPkgSource,
        admin: &'a dyn DriverAdmin,
    ) -> Self {
        Self {
            vmic,
            mic,
            opener,
            pkg,
            admin,
            last_loopback: Cell::new(None),
        }
    }
}

impl VmicSetup for PlatformVmicSetup<'_> {
    fn detect(&self) -> VmicStatus {
        VmicStatus::from_state(&self.vmic.guide_state())
    }
    /// 已就绪不重复下载；未安装才下载 + 校验 + 管理员安装。
    /// 用户取消密码框 = 取消（无错误、无残留）；安装包/安装器失败记录原因。
    fn install(&self) -> InstallOutcome {
        match self.vmic.guide_state() {
            VirtualMicState::Ready { .. } => InstallOutcome::Installed,
            VirtualMicState::NotInstalled => {
                let pkg = match self.pkg.fetch() {
                    Ok(p) => p,
                    Err(DriverPkgError::Verify) => {
                        return InstallOutcome::Failed(InstallFailure::Verify)
                    }
                    Err(DriverPkgError::Unsupported) => {
                        return InstallOutcome::Failed(InstallFailure::Unsupported)
                    }
                    Err(DriverPkgError::Download) => {
                        return InstallOutcome::Failed(InstallFailure::Download)
                    }
                };
                // pkg 在本次调用结束时 drop → 临时目录删除（成功/取消/失败都不留）。
                // sha256 交给管理员实现：提权后要在 root 侧副本上再校验一遍，不能只用这里用户态的校验结果。
                match self.admin.install_pkg(pkg.path(), pkg.sha256()) {
                    AdminOutcome::Ok => InstallOutcome::Installed,
                    AdminOutcome::Cancelled => InstallOutcome::Cancelled,
                    AdminOutcome::Failed => InstallOutcome::Failed(InstallFailure::Installer),
                }
            }
            // 驱动已在盘上但没枚举到：这是「修复」的场景，不重复安装，等设备出现。
            VirtualMicState::DriverOnDiskNotVisible => InstallOutcome::Installed,
            // 读不到设备就无从判断该装什么；不猜。
            VirtualMicState::ReadFailed => InstallOutcome::Failed(InstallFailure::Unsupported),
        }
    }
    /// 重启 coreaudiod（管理员权限）；取消/失败由流程区分：取消保持原状态，失败建议重启电脑。
    /// 先重新探活：界面停在「没检测到设备」之后用户可能已经自己装好了/设备已经出现，
    /// 这时再重启系统音频服务只会白白掉音 1-2 秒。
    fn restart_audio_service(&self) -> AdminResult {
        if self.detect() == VmicStatus::Present {
            return AdminResult::Ok;
        }
        match self.admin.restart_audio_service() {
            AdminOutcome::Ok => AdminResult::Ok,
            AdminOutcome::Cancelled => AdminResult::Cancelled,
            AdminOutcome::Failed => AdminResult::Failed,
        }
    }
    fn loopback_test(&self) -> LoopbackResult {
        let r = run_loopback(self.vmic, self.mic, self.opener);
        self.last_loopback.set(Some(r));
        r
    }
}

/// 24kHz 单声道 s16 的 440Hz 测试音（振幅 0.3 满幅）。
pub(crate) fn tone_24k(ms: usize) -> Vec<i16> {
    let n = 24 * ms;
    (0..n)
        .map(|i| {
            let t = i as f32 / 24_000.0;
            let v = (2.0 * std::f32::consts::PI * 440.0 * t).sin() * 0.3;
            (v * f32::from(i16::MAX)) as i16
        })
        .collect()
}

/// 经虚拟麦写测试音并从该设备的输入端收：收到信号返回峰值 dBFS，收不到 `Silent`，设备不在 `NoDevice`。
/// 阻塞约 1.4 秒；**真机未验证**（需 BlackHole 实机；麦克风首次使用会触发系统授权）。
pub(crate) fn run_loopback(
    vmic: &dyn VirtualMicProvider,
    mic: &dyn MicCapture,
    opener: &dyn VirtualMicOpener,
) -> LoopbackResult {
    use tokio::sync::broadcast::error::TryRecvError;
    // 回环会开虚拟麦输入端：麦克风“被占用”是我们造成的，会议检测须排除（U8 15c：自占用不自触发）。
    let _self_use = crate::meeting_detect::SelfMicGuard::acquire();
    let device = match vmic.guide_state() {
        ptt_platform::vmic_guide::VirtualMicState::Ready { .. } => vmic.device(),
        _ => None,
    };
    let Some(device) = device else {
        return LoopbackResult::NoDevice;
    };
    let writer = match opener.open() {
        Ok(w) => w,
        Err(PlatformError::DriverMissing) => return LoopbackResult::NoDevice,
        Err(_) => return LoopbackResult::Silent,
    };
    let mut rx = mic.frames();
    let Ok(handle) = mic.start(MicOpts {
        device: Some(device),
        aec: false,
    }) else {
        return LoopbackResult::Silent;
    };
    let _ = writer.push_pcm24k(&tone_24k(TONE_MS));
    let _ = writer.flush();
    let start = Instant::now();
    let mut peak = 0f32;
    while start.elapsed() < LOOPBACK_WINDOW {
        loop {
            match rx.try_recv() {
                Ok(f) => {
                    peak = f.samples.iter().fold(peak, |m, s| m.max(s.abs()));
                }
                Err(TryRecvError::Lagged(_)) => continue,
                Err(TryRecvError::Empty | TryRecvError::Closed) => break,
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = mic.stop(handle);
    if peak > 0.0 && peak.is_finite() {
        LoopbackResult::Level(20.0 * peak.log10())
    } else {
        LoopbackResult::Silent
    }
}

/// 向导里虚拟麦步骤的进程内会话（流程状态 + 上次轮询时刻，用来换算 `tick` 的 dt）。
pub(crate) struct VmicSession {
    flow: VmicFlow,
    last: Instant,
    /// 有一次慢操作（下载 / 提权 / 回环）正在锁外跑：同时只放一个，后到的不排队。
    busy: bool,
}

impl VmicSession {
    fn new() -> Self {
        Self {
            flow: VmicFlow::default().with_wait_limit(GUIDED_WAIT_MS),
            last: Instant::now(),
            busy: false,
        }
    }
    fn elapsed_ms(&mut self) -> u64 {
        let now = Instant::now();
        let dt = now.duration_since(self.last);
        self.last = now;
        u64::try_from(dt.as_millis()).unwrap_or(u64::MAX)
    }
    /// 认领一次慢操作：已有慢操作在跑、或当前阶段不接受就不认（调用方直接回答当前阶段）。
    fn claim(&mut self, op: SlowOp) -> bool {
        let accepted = match op {
            SlowOp::Install => self.flow.accepts_install(),
            SlowOp::Repair => self.flow.accepts_repair(),
            SlowOp::Loopback => self.flow.accepts_loopback(),
        };
        let claimed = accepted && !self.busy;
        if claimed {
            self.busy = true;
        }
        claimed
    }
}

/// 需要锁外 IO 的操作（[`drive`] 的慢路径）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SlowOp {
    Install,
    Repair,
    Loopback,
}

/// 慢操作在锁外做完的结果，回锁后只做状态迁移。
enum SlowStep {
    Install(InstallOutcome),
    Repair(AdminResult),
    Loopback,
}

static VMIC_SESSION: Mutex<Option<VmicSession>> = Mutex::new(None);

/// 驱动步骤的操作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DriverOp {
    /// 进入本步：重新探测（`fresh`）或只轮询
    Status {
        fresh: bool,
    },
    Install,
    Repair,
    Loopback,
}

/// 在进程内会话上执行一次操作，返回操作后的阶段、回环原始结果与（安装失败时的）原因。
pub(crate) fn drive(
    session: &Mutex<Option<VmicSession>>,
    io: &PlatformVmicSetup<'_>,
    op: DriverOp,
) -> (VmicPhase, Option<LoopbackResult>, Option<InstallFailure>) {
    match op {
        DriverOp::Status { fresh } => poll(session, io, fresh),
        DriverOp::Install => slow(session, io, SlowOp::Install),
        DriverOp::Repair => slow(session, io, SlowOp::Repair),
        DriverOp::Loopback => slow(session, io, SlowOp::Loopback),
    }
}

/// 轮询只做设备探测（毫秒级），整段持锁保住「读阶段 + 推进等待」的原子。
fn poll(
    session: &Mutex<Option<VmicSession>>,
    io: &PlatformVmicSetup<'_>,
    fresh: bool,
) -> (VmicPhase, Option<LoopbackResult>, Option<InstallFailure>) {
    let mut g = session.lock().unwrap_or_else(PoisonError::into_inner);
    let s = g.get_or_insert_with(VmicSession::new);
    if fresh {
        let busy = s.busy;
        *s = VmicSession::new();
        // 进行中的慢操作还要回锁落结果，别被重置把认领一起丢掉。
        s.busy = busy;
        s.flow.start(io);
    } else {
        let dt = s.elapsed_ms();
        s.flow.tick(io, dt);
    }
    (s.flow.phase(), io.last_loopback.take(), None)
}

/// 下载、系统密码框、回环测试要几秒到几分钟：这类 IO 一律在锁外做，
/// 锁里只认领与落结果，否则一次开着的密码框会把并发的 `driver_status` / 修复 / 安装一起堵死。
fn slow(
    session: &Mutex<Option<VmicSession>>,
    io: &PlatformVmicSetup<'_>,
    op: SlowOp,
) -> (VmicPhase, Option<LoopbackResult>, Option<InstallFailure>) {
    let claimed = {
        let mut g = session.lock().unwrap_or_else(PoisonError::into_inner);
        let s = g.get_or_insert_with(VmicSession::new);
        let claimed = s.claim(op);
        if claimed && op == SlowOp::Install {
            s.last = Instant::now();
        }
        claimed
    };
    if !claimed {
        // 已有同类操作在跑、或阶段已变：回答当前阶段，不阻塞也不排队。
        let mut g = session.lock().unwrap_or_else(PoisonError::into_inner);
        let phase = g.get_or_insert_with(VmicSession::new).flow.phase();
        return (phase, None, None);
    }
    // 锁外：真正的下载 / 提权 / 回环。
    let step = match op {
        SlowOp::Install => SlowStep::Install(io.install()),
        SlowOp::Repair => SlowStep::Repair(io.restart_audio_service()),
        SlowOp::Loopback => {
            io.loopback_test();
            SlowStep::Loopback
        }
    };
    // 回锁：只落状态。
    let mut g = session.lock().unwrap_or_else(PoisonError::into_inner);
    let s = g.get_or_insert_with(VmicSession::new);
    s.busy = false;
    match step {
        SlowStep::Install(outcome) => {
            s.flow.apply_install(io, outcome);
            let failure = s.flow.last_failure();
            (s.flow.phase(), None, failure)
        }
        SlowStep::Repair(result) => {
            s.flow.apply_repair(io, result);
            (s.flow.phase(), None, None)
        }
        SlowStep::Loopback => {
            let lb = io.last_loopback.take();
            if let Some(r) = lb {
                s.flow.apply_loopback(r);
            }
            (s.flow.phase(), lb, None)
        }
    }
}

fn status_dto(vmic: &dyn VirtualMicProvider, phase: VmicPhase) -> DriverStatus {
    let guide = vmic.install_guide();
    // 已就绪后引导步骤没有意义，别再让界面显示。
    let steps = if matches!(phase, VmicPhase::Ready | VmicPhase::ReadyToTest) {
        Vec::new()
    } else {
        guide.steps
    };
    DriverStatus {
        phase: phase_str(phase).to_string(),
        steps,
        needs_admin: guide.needs_admin,
        display_name: vmic.display_name(),
    }
}

/// 安装失败 → 白话错误（可重试）。`detail` 只给诊断包，说明是哪一步失败。
fn install_failure_dto(failure: InstallFailure) -> AppErrorDto {
    let (message, detail) = match failure {
        InstallFailure::Download => ("下载失败，请检查网络后重试。", "driver.download"),
        InstallFailure::Verify => ("安装包校验未通过，已中止安装", "driver.verify"),
        InstallFailure::Installer => ("没有安装成功，请重试。", "driver.installer"),
        InstallFailure::Unsupported => (
            "这台电脑暂时无法一键安装驱动，请按引导手动安装。",
            "driver.unsupported",
        ),
    };
    let mut dto = AppErrorDto::with_user_message(ErrorCode::DriverInstall, message);
    dto.detail = Some(detail.to_string());
    dto
}

async fn driver_op(
    op: DriverOp,
) -> Res<(DriverStatus, Option<LoopbackResult>, Option<InstallFailure>)> {
    tauri::async_runtime::spawn_blocking(move || {
        let p = crate::platform::services();
        let opener = crate::platform::vmic_opener();
        let admin = crate::platform::driver_admin();
        let pkg =
            crate::driver_pkg::ManifestDriverPkg::from_manifest(crate::ipc_models::MANIFEST_JSON);
        let io = PlatformVmicSetup::new(&*p.vmic, &*p.mic, &*opener, &pkg, &*admin);
        let (phase, lb, failure) = drive(&VMIC_SESSION, &io, op);
        (status_dto(&*p.vmic, phase), lb, failure)
    })
    .await
    .map_err(|_| AppError::internal("driver_join").into())
}

/// 虚拟麦步骤状态。`fresh=true`（进入本步）重新探测并重置流程；否则只按真实流逝时间轮询。
#[tauri::command]
#[specta::specta]
pub async fn driver_status(fresh: Option<bool>) -> Res<DriverStatus> {
    Ok(driver_op(DriverOp::Status {
        fresh: fresh.unwrap_or(false),
    })
    .await?
    .0)
}

/// [安装]：下载官方 pkg → 校验 → 一次授权里安装并重启系统音频服务（最长等设备 5 分钟）。
/// 已装好不重复下载；用户取消不算失败。
#[tauri::command]
#[specta::specta]
pub async fn driver_install() -> Res<DriverStatus> {
    let (st, _, failure) = driver_op(DriverOp::Install).await?;
    match failure {
        Some(f) => Err(install_failure_dto(f)),
        None => Ok(st),
    }
}

/// [一键修复]：只在「驱动在盘但没枚举到」时重启系统音频服务；取消保持原状态，失败提示重试。
#[tauri::command]
#[specta::specta]
pub async fn driver_repair() -> Res<DriverStatus> {
    let (st, _, _) = driver_op(DriverOp::Repair).await?;
    repair_outcome(st)
}

/// `RebootRequired` 是流程在管理员重启失败后的落点：给白话提示而不是假装成功。
fn repair_outcome(st: DriverStatus) -> Res<DriverStatus> {
    if st.phase == phase_str(VmicPhase::RebootRequired) {
        return Err(AppErrorDto::with_user_message(
            ErrorCode::DriverInstall,
            "重启系统音频服务没有成功，请重试；仍不行就重启电脑后继续。",
        ));
    }
    Ok(st)
}

/// [测试虚拟麦克风]：回环测试，通过才算完成。
#[tauri::command]
#[specta::specta]
pub async fn driver_loopback_test() -> Res<DriverLoopback> {
    let (st, lb, _) = driver_op(DriverOp::Loopback).await?;
    let (result, peak_dbfs) = match lb {
        Some(LoopbackResult::Level(p)) => ("level", Some(p)),
        Some(LoopbackResult::Silent) => ("silent", None),
        Some(LoopbackResult::NoDevice) => ("no_device", None),
        // 阶段不允许测试（例如还没装好）：没有执行回环，阶段保持不变。
        None => ("skipped", None),
    };
    Ok(DriverLoopback {
        result: result.to_string(),
        peak_dbfs,
        phase: st.phase,
    })
}

// ───────────── models_disk_check ─────────────

#[cfg(test)]
use crate::ipc_models::MANIFEST_JSON;

use crate::composition::models_svc::ModelSupply;

/// `models_disk_check` 结果。字节数用 f64（前端 number；磁盘大小远小于 2^53）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
pub struct DiskCheckResult {
    /// `nothing` | `ok` | `insufficient` | `unknown`
    pub verdict: String,
    pub need_bytes: Option<f64>,
    pub free_bytes: Option<f64>,
    pub short_by: Option<f64>,
}

/// 纯逻辑：按清单大小与安装状态做 `plan_download`。未知模型 id → `Err(id)`。
pub(crate) fn disk_check(
    ids: &[String],
    manifest: &Manifest,
    installed: &dyn Fn(&str) -> bool,
    disk: &dyn DiskProbe,
) -> Result<DiskCheckResult, String> {
    let mut needs = Vec::new();
    for id in ModelSupply::expand_ids(ids) {
        let e = manifest.get(&id).map_err(|_| id.clone())?;
        needs.push(ModelNeed {
            size_bytes: e.size_bytes.unwrap_or(0),
            installed: installed(&id),
            id,
        });
    }
    #[allow(clippy::cast_precision_loss)]
    let f = |v: u64| Some(v as f64);
    Ok(match plan_download(&needs, disk) {
        DownloadVerdict::NothingToDownload => DiskCheckResult {
            verdict: "nothing".into(),
            need_bytes: None,
            free_bytes: None,
            short_by: None,
        },
        DownloadVerdict::Ok {
            need_bytes,
            free_bytes,
        } => DiskCheckResult {
            verdict: "ok".into(),
            need_bytes: f(need_bytes),
            free_bytes: f(free_bytes),
            short_by: None,
        },
        DownloadVerdict::Insufficient {
            need_bytes,
            free_bytes,
            short_by,
        } => DiskCheckResult {
            verdict: "insufficient".into(),
            need_bytes: f(need_bytes),
            free_bytes: f(free_bytes),
            short_by: f(short_by),
        },
        DownloadVerdict::Unknown { need_bytes } => DiskCheckResult {
            verdict: "unknown".into(),
            need_bytes: f(need_bytes),
            free_bytes: None,
            short_by: None,
        },
    })
}

/// 大模型下载前的磁盘检查：只统计未安装的；空间不足时前端不开始下载。
#[tauri::command]
#[specta::specta]
pub async fn models_disk_check(
    state: State<'_, AppState>,
    ids: Vec<String>,
) -> Res<DiskCheckResult> {
    // 与 `models_download` 同一个供给服务：“已安装”按实际文件判断（随包/脚本放入的没有安装标记也算）。
    let supply = std::sync::Arc::clone(&state.services().models);
    let roots = state.services().model_roots.clone();
    let r = tauri::async_runtime::spawn_blocking(move || {
        use crate::ipc_models::{probe_model, ModelStatusDto};
        let installed = |id: &str| {
            supply.manifest().get(id).is_ok_and(|e| {
                probe_model(
                    roots.resolve_member(supply.manifest(), id),
                    supply.manifest(),
                    e,
                    false,
                ) == ModelStatusDto::Ready
            })
        };
        disk_check(
            &ids,
            supply.manifest(),
            &installed,
            &crate::composition::process::SysDiskProbe {
                dir: roots.resolve().to_path_buf(),
            },
        )
    })
    .await
    .map_err(|_| AppError::internal("disk_check_join"))?;
    r.map_err(|_| AppErrorDto::rejected("unknown_model", "没有这个模型。"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ptt_capability::wizard_steps::StaticDisk;
    use ptt_platform::mock;
    use ptt_platform::{DeviceId, PResult, VirtualMicWriter, VmicState};
    use ptt_translate::fake::{FakeTranslator, Step};
    use std::sync::Arc;

    fn block_on<F: std::future::Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
            .block_on(f)
    }

    // ── translate_test ──

    #[test]
    fn translate_test_ok_returns_translation_and_failure_returns_white_message() {
        let cfg = Config::default();
        let ok = FakeTranslator::new(vec![Step::ok("你好")]);
        let r = block_on(run_translate_test(&ok, &cfg, "hello", "wizard"));
        assert!(r.ok);
        assert_eq!(r.sample.as_deref(), Some("你好"));
        assert!(r.error.is_none());

        let bad = FakeTranslator::new(vec![Step::err(TranslateError::new(TrKind::Auth))]);
        let r = block_on(run_translate_test(&bad, &cfg, "hello", "wizard"));
        assert!(!r.ok && r.sample.is_none());
        let e = r.error.unwrap();
        assert_eq!(e.code, "E_TR_AUTH");
        assert!(!e.user_message.contains("E_"), "{}", e.user_message);

        // 空译文不算成功。
        let empty = FakeTranslator::new(vec![Step::ok("  ")]);
        let r = block_on(run_translate_test(&empty, &cfg, "hello", "wizard"));
        assert!(!r.ok);
    }

    /// N-1119：成功才把首 token 计入能力报告；失败/无增量清空旧值，不留假值。
    #[test]
    fn translate_probe_records_first_token_on_success_and_clears_on_failure() {
        use crate::composition::translate_probe_svc::TranslateProbe;
        let cfg = Config::default();
        let probe = TranslateProbe::default();

        let ok = FakeTranslator::new(vec![Step::ok("你好")]);
        let (r, first) = block_on(run_translate_test_measured(&ok, &cfg, "hello", "wizard"));
        assert!(r.ok);
        assert!(first.is_some(), "假后端的整句回调也算首增量");
        record_translate_probe(&probe, &r, first);
        assert_eq!(probe.last_ms(), first);

        let bad = FakeTranslator::new(vec![Step::err(TranslateError::new(TrKind::Auth))]);
        let (r, first) = block_on(run_translate_test_measured(&bad, &cfg, "hello", "wizard"));
        assert!(!r.ok && first.is_none());
        record_translate_probe(&probe, &r, first);
        assert_eq!(probe.last_ms(), None, "最近一次失败要清掉旧值");
    }

    /// 已完成向导的启动日志里的 `translate_test … E_TR_UNCONFIGURED` 来自启动自检的联通探测，不是向导：
    /// 日志必须带调用方 `source`，不再冒称“wizard”。红：此前日志文本固定为 “wizard translate_test”。
    #[test]
    fn translate_test_log_names_its_caller() {
        use std::io::Write;
        use std::sync::{Arc, Mutex};
        #[derive(Clone)]
        struct Buf(Arc<Mutex<Vec<u8>>>);
        impl Write for Buf {
            fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(b);
                Ok(b.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Buf {
            type Writer = Buf;
            fn make_writer(&'a self) -> Buf {
                self.clone()
            }
        }
        let buf = Buf(Arc::default());
        let sub = tracing_subscriber::fmt()
            .with_writer(buf.clone())
            .with_ansi(false)
            .finish();
        let cfg = Config::default();
        let t = FakeTranslator::new(vec![Step::err(TranslateError::new(TrKind::Unconfigured))]);
        tracing::subscriber::with_default(sub, || {
            block_on(run_translate_test(&t, &cfg, "Hello.", "selftest"));
        });
        let log = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
        assert!(log.contains("source=\"selftest\""), "{log}");
        assert!(!log.contains("wizard translate_test"), "{log}");
        assert!(log.contains("E_TR_UNCONFIGURED"), "{log}");
    }

    // ── bench_run ──

    #[test]
    fn os_version_parses_common_shapes() {
        assert_eq!(parse_os_version("15.1.1"), Some(OsVersion::new(15, 1, 1)));
        assert_eq!(parse_os_version("14.7"), Some(OsVersion::new(14, 7, 0)));
        assert_eq!(parse_os_version(" 26 "), Some(OsVersion::new(26, 0, 0)));
        assert_eq!(parse_os_version("abc"), None);
        assert_eq!(parse_os_version(""), None);
    }

    #[test]
    fn bench_report_reports_old_os_without_tier() {
        let rules = TierRules::default();
        let hw = |os| HardwareInfo {
            chip: Chip::AppleSilicon,
            cores: 8,
            ram_bytes: 16 << 30,
            os,
        };
        let old = bench_report(&hw(OsVersion::new(14, 5, 9)), Some("14.5.9".into()), &rules);
        assert_eq!(
            (old.outcome.as_str(), old.tier.as_deref()),
            ("os_unsupported", None),
            "不跑任何探测，也就不给档位"
        );
        let ok = bench_report(&hw(OsVersion::new(15, 0, 0)), None, &rules);
        assert_eq!(ok.outcome, "passed");
        assert_eq!(ok.tier.as_deref(), Some("A"));
        assert!(!ok.measured);
    }

    #[test]
    fn read_hardware_reports_plausible_values() {
        let (hw, _) = read_hardware();
        assert!(hw.ram_bytes > (1 << 28) && hw.cores >= 1);
    }

    // ── 虚拟麦 ──

    /// 回环写入端替身：写进来的样本直接送进 mock 麦克风（模拟 BlackHole 回环）；`silent` 时吞掉。
    struct LoopWriter {
        mic: Arc<mock::MockMic>,
        silent: bool,
    }
    impl VirtualMicWriter for LoopWriter {
        fn push_pcm24k(&self, pcm: &[i16]) -> usize {
            if !self.silent {
                self.mic
                    .push_samples(pcm.iter().map(|s| f32::from(*s) / 32768.0).collect());
            }
            0
        }
        fn flush(&self) -> usize {
            0
        }
        fn check_alive(&self) -> PResult<()> {
            Ok(())
        }
    }
    struct LoopOpener {
        mic: Arc<mock::MockMic>,
        silent: bool,
        missing: bool,
    }
    impl VirtualMicOpener for LoopOpener {
        fn open(&self) -> PResult<Arc<dyn VirtualMicWriter>> {
            if self.missing {
                return Err(PlatformError::DriverMissing);
            }
            Ok(Arc::new(LoopWriter {
                mic: Arc::clone(&self.mic),
                silent: self.silent,
            }))
        }
    }

    /// 假安装包源：记录 fetch 次数；成功时造一个真实临时目录，便于断言“不留安装包”。
    struct FakePkg {
        fetches: std::sync::atomic::AtomicUsize,
        fail: Option<DriverPkgError>,
        last_dir: Mutex<Option<std::path::PathBuf>>,
    }

    impl FakePkg {
        fn ok() -> Self {
            Self {
                fetches: std::sync::atomic::AtomicUsize::new(0),
                fail: None,
                last_dir: Mutex::new(None),
            }
        }
        fn failing(e: DriverPkgError) -> Self {
            Self {
                fetches: std::sync::atomic::AtomicUsize::new(0),
                fail: Some(e),
                last_dir: Mutex::new(None),
            }
        }
        fn fetches(&self) -> usize {
            self.fetches.load(std::sync::atomic::Ordering::SeqCst)
        }
        /// 上一次成功 fetch 交给安装器的目录（drop 后应不存在）。
        fn last_dir(&self) -> Option<std::path::PathBuf> {
            self.last_dir.lock().unwrap().clone()
        }
    }

    impl DriverPkgSource for FakePkg {
        fn fetch(&self) -> Result<crate::driver_pkg::DriverPkg, DriverPkgError> {
            self.fetches
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if let Some(e) = self.fail {
                return Err(e);
            }
            static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!(
                "ptt-test-driver-{}-{}",
                std::process::id(),
                SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            ));
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("driver.pkg");
            std::fs::write(&path, b"pkg").unwrap();
            *self.last_dir.lock().unwrap() = Some(dir.clone());
            Ok(crate::driver_pkg::DriverPkg::for_test(
                path,
                dir,
                "ab".repeat(32),
            ))
        }
    }

    /// 假管理员操作：记录调用次数；`on_restart` 用来模拟重启后设备出现。
    struct FakeAdmin {
        outcome: AdminOutcome,
        installs: std::sync::atomic::AtomicUsize,
        restarts: std::sync::atomic::AtomicUsize,
        on_restart: Option<Arc<mock::MockVmic>>,
    }

    impl FakeAdmin {
        fn new(outcome: AdminOutcome) -> Self {
            Self {
                outcome,
                installs: std::sync::atomic::AtomicUsize::new(0),
                restarts: std::sync::atomic::AtomicUsize::new(0),
                on_restart: None,
            }
        }
        fn restarts(&self) -> usize {
            self.restarts.load(std::sync::atomic::Ordering::SeqCst)
        }
        fn installs(&self) -> usize {
            self.installs.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    impl DriverAdmin for FakeAdmin {
        fn install_pkg(&self, pkg: &std::path::Path, sha256: &str) -> AdminOutcome {
            assert!(pkg.exists(), "安装器拿到的 pkg 必须已落盘");
            assert_eq!(sha256.len(), 64, "提权安装要带清单里的 sha256");
            self.installs
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.outcome
        }
        fn restart_audio_service(&self) -> AdminOutcome {
            self.restarts
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if let Some(v) = &self.on_restart {
                v.set_state(VmicState::Present {
                    device_id: DeviceId("bh".into()),
                });
            }
            self.outcome
        }
    }

    fn setup<'a>(
        p: &'a ptt_platform::PlatformServices,
        opener: &'a dyn VirtualMicOpener,
        pkg: &'a dyn DriverPkgSource,
        admin: &'a dyn DriverAdmin,
    ) -> PlatformVmicSetup<'a> {
        PlatformVmicSetup::new(&*p.vmic, &*p.mic, opener, pkg, admin)
    }

    fn present(h: &mock::MockHandles) {
        h.vmic.set_state(VmicState::Present {
            device_id: DeviceId("bh".into()),
        });
    }

    fn set_driver_on_disk(h: &mock::MockHandles) {
        h.vmic.set_state(VmicState::Installing);
    }

    #[test]
    fn driver_flow_guides_then_detects_then_requires_loopback_to_finish() {
        let (p, h) = mock::build();
        let opener = LoopOpener {
            mic: Arc::clone(&h.mic),
            silent: true,
            missing: false,
        };
        let pkg = FakePkg::ok();
        let admin = FakeAdmin::new(AdminOutcome::Ok);
        let io = setup(&p, &opener, &pkg, &admin);
        let session = Mutex::new(None);
        // 没装：进入本步是说明页；平台有引导步骤。
        let (ph, ..) = drive(&session, &io, DriverOp::Status { fresh: true });
        assert_eq!(ph, VmicPhase::Explain);
        assert!(!p.vmic.install_guide().steps.is_empty());
        // 还没装就点测试：不执行回环（lb=None → 命令返回 skipped），阶段不变，也没碰麦克风。
        let (ph, lb, _) = drive(&session, &io, DriverOp::Loopback);
        assert_eq!((ph, lb), (VmicPhase::Explain, None));
        assert_eq!(h.mic.start_count(), 0);
        // 点安装：真下载 + 管理员安装 → 等设备（不假装装好）。
        let (ph, _, failure) = drive(&session, &io, DriverOp::Install);
        assert_eq!((ph, failure), (VmicPhase::WaitingDevice, None));
        assert_eq!(pkg.fetches(), 1);
        assert_eq!(admin.installs(), 1);
        assert!(!pkg.last_dir().unwrap().exists(), "安装包用完即删");
        let (ph, ..) = drive(&session, &io, DriverOp::Status { fresh: false });
        assert_eq!(ph, VmicPhase::WaitingDevice);
        // 用户装好后，轮询看到设备 → 待回环测试，还不算完成。
        present(&h);
        let (ph, ..) = drive(&session, &io, DriverOp::Status { fresh: false });
        assert_eq!(ph, VmicPhase::ReadyToTest);
        // 回环没信号 → 失败；不会打勾。
        let (ph, lb, _) = drive(&session, &io, DriverOp::Loopback);
        assert_eq!(ph, VmicPhase::LoopbackFailed);
        assert_eq!(lb, Some(LoopbackResult::Silent));
    }

    /// 1c：取消密码框 = 回到说明页（idle），不报错、不留安装包。
    #[test]
    fn install_cancel_returns_to_idle_and_leaves_no_package() {
        let (p, h) = mock::build();
        let opener = LoopOpener {
            mic: Arc::clone(&h.mic),
            silent: true,
            missing: false,
        };
        let pkg = FakePkg::ok();
        let admin = FakeAdmin::new(AdminOutcome::Cancelled);
        let io = setup(&p, &opener, &pkg, &admin);
        let session = Mutex::new(None);
        let (ph, ..) = drive(&session, &io, DriverOp::Status { fresh: true });
        assert_eq!(ph, VmicPhase::Explain);
        let (ph, _, failure) = drive(&session, &io, DriverOp::Install);
        assert_eq!(ph, VmicPhase::Explain, "取消后回到 idle");
        assert_eq!(failure, None, "取消不是失败，不弹错误");
        let dir = pkg.last_dir().expect("确实下载过");
        assert!(!dir.exists(), "取消也要删掉安装包");
        // 取消后可以立刻重试。
        let (ph, ..) = drive(&session, &io, DriverOp::Status { fresh: true });
        assert_eq!(ph, VmicPhase::Explain);
    }

    /// 1d/1e：下载/校验/安装器失败都要记录原因，且不会调用到不该调的那一步。
    #[test]
    fn install_failures_are_recorded_and_do_not_fake_success() {
        let (p, h) = mock::build();
        let opener = LoopOpener {
            mic: Arc::clone(&h.mic),
            silent: true,
            missing: false,
        };
        for (pkg_err, want) in [
            (DriverPkgError::Download, InstallFailure::Download),
            (DriverPkgError::Verify, InstallFailure::Verify),
        ] {
            let pkg = FakePkg::failing(pkg_err);
            let admin = FakeAdmin::new(AdminOutcome::Ok);
            let io = setup(&p, &opener, &pkg, &admin);
            let session = Mutex::new(None);
            let (ph, _, failure) = drive(&session, &io, DriverOp::Install);
            assert_eq!(ph, VmicPhase::InstallFailed);
            assert_eq!(failure, Some(want));
            assert_eq!(admin.installs(), 0, "包不可用时不调用安装器");
        }
        // 安装器失败。
        let pkg = FakePkg::ok();
        let admin = FakeAdmin::new(AdminOutcome::Failed);
        let io = setup(&p, &opener, &pkg, &admin);
        let session = Mutex::new(None);
        let (ph, _, failure) = drive(&session, &io, DriverOp::Install);
        assert_eq!(
            (ph, failure),
            (VmicPhase::InstallFailed, Some(InstallFailure::Installer))
        );
        assert_eq!(admin.installs(), 1);
        assert!(!pkg.last_dir().unwrap().exists(), "失败也不留安装包");
    }

    /// 1e：每种失败都给白话文案与重试按钮（E_DRIVER_INSTALL）。
    #[test]
    fn install_failure_messages_are_plain_language() {
        let verify = install_failure_dto(InstallFailure::Verify);
        assert_eq!(verify.code, "E_DRIVER_INSTALL");
        assert_eq!(verify.user_message, "安装包校验未通过，已中止安装");
        assert!(verify.retryable);
        assert_eq!(verify.buttons, vec!["重试".to_string()]);
        assert!(install_failure_dto(InstallFailure::Download)
            .user_message
            .contains("网络"));
        assert!(install_failure_dto(InstallFailure::Installer)
            .user_message
            .contains("没有安装成功"));
        assert!(install_failure_dto(InstallFailure::Unsupported)
            .user_message
            .contains("手动安装"));
        // 不把技术细节写进用户文案（detail 只进诊断包）。
        for f in [
            InstallFailure::Download,
            InstallFailure::Verify,
            InstallFailure::Installer,
            InstallFailure::Unsupported,
        ] {
            let dto = install_failure_dto(f);
            assert!(!dto.user_message.contains("E_"));
            assert!(!dto.user_message.contains("sha"));
        }
    }

    /// 1f：已装好 → 点安装不重新下载、不重复安装。
    #[test]
    fn install_when_already_ready_does_not_download() {
        let (p, h) = mock::build();
        let opener = LoopOpener {
            mic: Arc::clone(&h.mic),
            silent: true,
            missing: false,
        };
        let pkg = FakePkg::ok();
        let admin = FakeAdmin::new(AdminOutcome::Ok);
        let io = setup(&p, &opener, &pkg, &admin);
        present(&h);
        let session = Mutex::new(None);
        let (ph, ..) = drive(&session, &io, DriverOp::Status { fresh: true });
        assert_eq!(ph, VmicPhase::ReadyToTest);
        let (_, _, failure) = drive(&session, &io, DriverOp::Install);
        assert_eq!(failure, None);
        // 流程层（phase 已不在 Explain）与装配层都不该去下载：直接调装配层验证后者。
        assert_eq!(io.install(), InstallOutcome::Installed);
        assert_eq!(pkg.fetches(), 0, "已装好不重新下载");
        assert_eq!(admin.installs(), 0, "已装好不重复安装");
    }

    /// 修复场景（驱动在盘但没枚举到）：装配层直接视为已安装，不重复下载/安装，等设备出现。
    #[test]
    fn install_with_driver_on_disk_does_not_fetch_or_install() {
        let (p, h) = mock::build();
        set_driver_on_disk(&h);
        let opener = LoopOpener {
            mic: Arc::clone(&h.mic),
            silent: true,
            missing: false,
        };
        let pkg = FakePkg::ok();
        let admin = FakeAdmin::new(AdminOutcome::Ok);
        let io = setup(&p, &opener, &pkg, &admin);
        assert_eq!(
            p.vmic.guide_state(),
            VirtualMicState::DriverOnDiskNotVisible
        );
        assert_eq!(io.install(), InstallOutcome::Installed);
        assert_eq!(pkg.fetches(), 0, "驱动在盘未枚举不走下载");
        assert_eq!(admin.installs(), 0, "驱动在盘未枚举不走安装器");
    }

    /// 2a：修复 = 管理员重启音频服务；成功后驱动状态回到 ready，再等回环测试。
    #[test]
    fn repair_success_returns_to_ready_state() {
        let (p, h) = mock::build();
        set_driver_on_disk(&h);
        let opener = LoopOpener {
            mic: Arc::clone(&h.mic),
            silent: true,
            missing: false,
        };
        let pkg = FakePkg::ok();
        let mut admin = FakeAdmin::new(AdminOutcome::Ok);
        admin.on_restart = Some(Arc::clone(&h.vmic));
        let io = setup(&p, &opener, &pkg, &admin);
        let session = Mutex::new(None);
        // 进本步：驱动在盘但没枚举到 → 缺失页，且提醒重启会中断 1-2 秒。
        let (ph, ..) = drive(&session, &io, DriverOp::Status { fresh: true });
        assert_eq!(ph, VmicPhase::DeviceMissing);
        let before = status_dto(&*p.vmic, ph);
        assert_eq!(
            p.vmic.guide_state(),
            VirtualMicState::DriverOnDiskNotVisible
        );
        assert!(before.needs_admin);
        assert!(!before.steps.is_empty());
        // 具体文案（唯一「修复」入口、1-2 秒预告）由 platform-macos 的四态文案测试守。
        // 点修复 → 重启音频服务 → 驱动就绪，直接进入回环测试页（不假装已完成）。
        let (ph, _, _) = drive(&session, &io, DriverOp::Repair);
        assert_eq!(ph, VmicPhase::ReadyToTest);
        assert_eq!(admin.restarts(), 1);
        let after = status_dto(&*p.vmic, ph);
        assert!(
            matches!(p.vmic.guide_state(), VirtualMicState::Ready { .. }),
            "修复后驱动状态回到 ready"
        );
        assert!(after.steps.is_empty());
    }

    /// 2b：修复时取消密码框 → 状态原样不动，不报错。
    #[test]
    fn repair_cancel_keeps_state() {
        let (p, h) = mock::build();
        set_driver_on_disk(&h);
        let opener = LoopOpener {
            mic: Arc::clone(&h.mic),
            silent: true,
            missing: false,
        };
        let pkg = FakePkg::ok();
        let admin = FakeAdmin::new(AdminOutcome::Cancelled);
        let io = setup(&p, &opener, &pkg, &admin);
        let session = Mutex::new(None);
        let (ph, ..) = drive(&session, &io, DriverOp::Status { fresh: true });
        assert_eq!(ph, VmicPhase::DeviceMissing);
        let (ph, _, _) = drive(&session, &io, DriverOp::Repair);
        assert_eq!(ph, VmicPhase::DeviceMissing, "取消后状态不变");
        assert_eq!(
            p.vmic.guide_state(),
            VirtualMicState::DriverOnDiskNotVisible
        );
        assert_eq!(admin.restarts(), 1);
    }

    /// 2a 失败路径：管理员重启失败 → 建议重启电脑，并给可重试的白话错误。
    #[test]
    fn repair_failure_suggests_reboot_and_reports_retryable_error() {
        let (p, h) = mock::build();
        set_driver_on_disk(&h);
        let opener = LoopOpener {
            mic: Arc::clone(&h.mic),
            silent: true,
            missing: false,
        };
        let pkg = FakePkg::ok();
        let admin = FakeAdmin::new(AdminOutcome::Failed);
        let io = setup(&p, &opener, &pkg, &admin);
        let session = Mutex::new(None);
        let (ph, ..) = drive(&session, &io, DriverOp::Status { fresh: true });
        assert_eq!(ph, VmicPhase::DeviceMissing);
        let (ph, _, _) = drive(&session, &io, DriverOp::Repair);
        assert_eq!(ph, VmicPhase::RebootRequired);
        let dto = repair_outcome(status_dto(&*p.vmic, ph)).unwrap_err();
        assert_eq!(dto.code, "E_DRIVER_INSTALL");
        assert!(dto.retryable);
        assert!(dto.user_message.contains("重启电脑"));
    }

    /// 修复前重新探活：界面还停在「没检测到设备」时设备其实已经出现，就不重启音频服务（别白白掉音 1-2 秒）。
    #[test]
    fn repair_skips_restart_when_the_device_is_already_present() {
        let (p, h) = mock::build();
        set_driver_on_disk(&h);
        let opener = LoopOpener {
            mic: Arc::clone(&h.mic),
            silent: true,
            missing: false,
        };
        let pkg = FakePkg::ok();
        let admin = FakeAdmin::new(AdminOutcome::Ok);
        let io = setup(&p, &opener, &pkg, &admin);
        let session = Mutex::new(None);
        let (ph, ..) = drive(&session, &io, DriverOp::Status { fresh: true });
        assert_eq!(ph, VmicPhase::DeviceMissing);
        // 这之后设备出现了（用户自己装好了 / 系统枚举到了），界面还没轮询到。
        present(&h);
        let (ph, _, _) = drive(&session, &io, DriverOp::Repair);
        assert_eq!(ph, VmicPhase::ReadyToTest);
        assert_eq!(admin.restarts(), 0, "设备已经在了，不该重启系统音频");
    }

    /// 慢操作不持会话锁：安装卡在系统密码框时，轮询必须立刻有回答，不能被一起堵死。
    #[test]
    fn a_pending_install_does_not_block_polling() {
        /// 模拟开着的系统密码框：`install_pkg` 进去后一直等 `open()`。
        struct Gate {
            entered: Mutex<bool>,
            entered_cv: std::sync::Condvar,
            opened: Mutex<bool>,
            opened_cv: std::sync::Condvar,
        }
        impl Gate {
            fn enter(&self) {
                *self.entered.lock().unwrap() = true;
                self.entered_cv.notify_all();
            }
            fn wait_entered(&self) {
                let mut g = self.entered.lock().unwrap();
                while !*g {
                    g = self.entered_cv.wait(g).unwrap();
                }
            }
            fn open(&self) {
                *self.opened.lock().unwrap() = true;
                self.opened_cv.notify_all();
            }
            fn wait_open(&self) {
                let mut g = self.opened.lock().unwrap();
                while !*g {
                    g = self.opened_cv.wait(g).unwrap();
                }
            }
        }
        struct BlockingAdmin(Arc<Gate>);
        impl DriverAdmin for BlockingAdmin {
            fn install_pkg(&self, pkg: &std::path::Path, _sha: &str) -> AdminOutcome {
                assert!(pkg.exists());
                self.0.enter();
                self.0.wait_open();
                AdminOutcome::Ok
            }
            fn restart_audio_service(&self) -> AdminOutcome {
                AdminOutcome::Cancelled
            }
        }

        let (p, h) = mock::build();
        let gate = Arc::new(Gate {
            entered: Mutex::new(false),
            entered_cv: std::sync::Condvar::new(),
            opened: Mutex::new(false),
            opened_cv: std::sync::Condvar::new(),
        });
        let opener = LoopOpener {
            mic: Arc::clone(&h.mic),
            silent: true,
            missing: false,
        };
        let pkg = FakePkg::ok();
        let admin = BlockingAdmin(Arc::clone(&gate));
        let session = Mutex::new(None);
        let (ph, ..) = drive(
            &session,
            &setup(&p, &opener, &pkg, &admin),
            DriverOp::Status { fresh: true },
        );
        assert_eq!(ph, VmicPhase::Explain, "没装：说明页，可以点安装");

        // 两个线程各拿一份 setup（`PlatformVmicSetup` 里有 `Cell`，不能跨线程共用），共享的只有会话与假实现。
        let session_ref = &session;
        let (p_ref, opener_ref, pkg_ref, admin_ref) = (&p, &opener, &pkg, &admin);
        std::thread::scope(|sc| {
            let installer = sc.spawn(move || {
                let io = setup(p_ref, opener_ref, pkg_ref, admin_ref);
                drive(session_ref, &io, DriverOp::Install)
            });
            // 等它真正进了提权那一步（密码框开着）。
            gate.wait_entered();
            let (tx, rx) = std::sync::mpsc::channel();
            sc.spawn(move || {
                let io = setup(p_ref, opener_ref, pkg_ref, admin_ref);
                let (ph, ..) = drive(session_ref, &io, DriverOp::Status { fresh: false });
                tx.send(ph).expect("回报轮询结果");
            });
            let polled = match rx.recv_timeout(Duration::from_secs(2)) {
                Ok(ph) => ph,
                Err(_) => {
                    // 先放行安装线程，让 scope 能收尾再报红。
                    gate.open();
                    panic!("安装没落定时轮询被挡住了：下载/提权不能在持锁期间做");
                }
            };
            assert_eq!(polled, VmicPhase::Explain, "安装还没落定，阶段仍是说明页");
            gate.open();
            let (ph, _, failure) = installer.join().unwrap();
            assert_eq!((ph, failure), (VmicPhase::WaitingDevice, None));
        });
    }

    /// 平台完全不支持（读不到设备/非 macOS）：安装失败，不假装进入等待。
    #[test]
    fn install_on_unsupported_platform_fails_without_download() {
        let (u, h) = mock::build();
        let opener = LoopOpener {
            mic: Arc::clone(&h.mic),
            silent: true,
            missing: false,
        };
        let pkg = FakePkg::ok();
        let admin = FakeAdmin::new(AdminOutcome::Ok);
        let un = ptt_platform::unsupported::Unsupported;
        let io = PlatformVmicSetup::new(&un, &*u.mic, &opener, &pkg, &admin);
        assert_eq!(
            io.install(),
            InstallOutcome::Failed(InstallFailure::Unsupported)
        );
        assert_eq!(pkg.fetches(), 0);
        assert_eq!(admin.installs(), 0);
    }

    #[test]
    fn status_dto_hides_guide_once_ready() {
        let (p, _h) = mock::build();
        let d = status_dto(&*p.vmic, VmicPhase::Explain);
        assert_eq!(d.phase, "explain");
        assert!(!d.steps.is_empty());
        let r = status_dto(&*p.vmic, VmicPhase::Ready);
        assert_eq!(r.phase, "ready");
        assert!(r.steps.is_empty());
    }

    #[test]
    fn loopback_reports_no_device_silent_and_level() {
        // `run_loopback` 会持 `SelfMicGuard`（进程级全局）：与 meeting_detect 的用例互斥。
        let _mic = crate::meeting_detect::mic_test_lock();
        let (p, h) = mock::build();
        let op = |silent, missing| LoopOpener {
            mic: Arc::clone(&h.mic),
            silent,
            missing,
        };
        // 设备不在 → NoDevice，且没有碰麦克风。
        assert_eq!(
            run_loopback(&*p.vmic, &*p.mic, &op(false, false)),
            LoopbackResult::NoDevice
        );
        assert_eq!(h.mic.start_count(), 0);
        present(&h);
        // 驱动在盘上但打不开写入端 → NoDevice。
        assert_eq!(
            run_loopback(&*p.vmic, &*p.mic, &op(false, true)),
            LoopbackResult::NoDevice
        );
        // 写入被吞 → Silent，且麦克风已停（不泄露采集）。
        assert_eq!(
            run_loopback(&*p.vmic, &*p.mic, &op(true, false)),
            LoopbackResult::Silent
        );
        assert!(!h.mic.is_active());
        // 回环通 → Level，峰值接近 0.3 满幅（约 -10.5 dBFS）。
        match run_loopback(&*p.vmic, &*p.mic, &op(false, false)) {
            LoopbackResult::Level(db) => assert!((-12.0..=-9.0).contains(&db), "{db}"),
            other => panic!("expected Level, got {other:?}"),
        }
        assert!(!h.mic.is_active());
        // 测试音确实选了虚拟麦设备作输入。
        assert!(h
            .mic
            .devices()
            .iter()
            .all(|d| d.as_ref().is_some_and(|d| d.0 == "bh")));
    }

    #[test]
    fn tone_has_expected_length_and_amplitude() {
        let t = tone_24k(100);
        assert_eq!(t.len(), 2_400);
        let peak = t.iter().map(|s| s.unsigned_abs()).max().unwrap();
        assert!((9_000..=10_100).contains(&peak), "{peak}");
    }

    // ── models_disk_check ──

    fn manifest() -> Manifest {
        Manifest::parse(MANIFEST_JSON).unwrap()
    }

    #[test]
    fn disk_check_counts_only_missing_models() {
        let m = manifest();
        let ids = vec!["asr".to_string()];
        let none = |_: &str| false;
        // 总大小 = 清单里 asr 的 size_bytes × 1.2 + 1GiB（从清单取，换权重不用改测试）。
        let asr = m
            .models
            .iter()
            .find(|e| e.id == "asr")
            .and_then(|e| e.size_bytes)
            .expect("清单 asr 有 size_bytes");
        let need = asr + asr / 100 * 20 + (1 << 30);
        let r = disk_check(&ids, &m, &none, &StaticDisk(Some(100 << 30))).unwrap();
        assert_eq!(r.verdict, "ok");
        assert_eq!(r.need_bytes, Some(need as f64));
        // 空间不足：给出还差多少。
        let r = disk_check(&ids, &m, &none, &StaticDisk(Some(1 << 30))).unwrap();
        assert_eq!(r.verdict, "insufficient");
        assert_eq!(r.short_by, Some((need - (1 << 30)) as f64));
        // 读不到剩余空间。
        let r = disk_check(&ids, &m, &none, &StaticDisk(None)).unwrap();
        assert_eq!((r.verdict.as_str(), r.free_bytes), ("unknown", None));
        // 都已安装 → 无需下载。
        let all = |_: &str| true;
        let r = disk_check(&ids, &m, &all, &StaticDisk(Some(0))).unwrap();
        assert_eq!(r.verdict, "nothing");
        // 未知模型 id 被拒绝。
        assert_eq!(
            disk_check(&["nope".to_string()], &m, &none, &StaticDisk(None)),
            Err("nope".to_string())
        );
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod bench_tests {
    use super::*;
    use ptt_capability::Probe;

    struct Counting(u32);
    impl BenchProbes for Counting {
        fn asr_rtf(&mut self) -> Probe<f64> {
            self.0 += 1;
            Probe::Value(0.2)
        }
        fn embed_rtf(&mut self) -> Probe<f64> {
            self.0 += 1;
            Probe::Unavailable
        }
        fn tts_fixed_s(&mut self) -> Probe<f64> {
            self.0 += 1;
            Probe::Unavailable
        }
        fn cpu_pressure(&mut self) -> Probe<f64> {
            self.0 += 1;
            Probe::Unavailable
        }
        fn headroom_gb(&mut self) -> Option<f64> {
            None
        }
    }

    fn hw(os: OsVersion) -> HardwareInfo {
        HardwareInfo {
            chip: Chip::AppleSilicon,
            cores: 8,
            ram_bytes: 16 << 30,
            os,
        }
    }

    #[test]
    fn os_unsupported_runs_no_probe_and_writes_nothing() {
        let svc = crate::composition::Services::in_memory();
        let mut p = Counting(0);
        let r = execute_bench(
            &svc,
            &hw(OsVersion::new(14, 5, 0)),
            None,
            &TierRules::default(),
            &mut p,
            1,
            &mut |_, _, _| {},
        );
        assert_eq!(
            (r.outcome.as_str(), r.tier.as_deref(), r.measured),
            ("os_unsupported", None, false),
            "版本过低只作诊断：不跑探测、不写缓存、不给档位"
        );
        assert_eq!(p.0, 0);
        assert!(svc.bench.cached().is_none());
    }
}
