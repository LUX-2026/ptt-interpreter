//! 自测编排：5 阶段取证（`mic/out/listen/asr_tr/bench`）→ `issues` 与 verdict（07 §D2/§D3/§D5）。
//!
//! 只依赖 [`SelfTestEnv`]（事实来源）：真实实现在 `real_env.rs`，测试注入假实现做故障注入。
//! 引擎**自身从不写设备、不开流**；阶段③核对权限 + 采集回调存活 + 识别验证（8a-2）。
//! 自动修复（V2-8c，只四项，见 `fix.rs`）经 [`SelfTestEnv::fixer`] 注入；自动触发在"活动中"让路（`RunCtx::yield_if_busy`）。
//!
//! 判定规则：
//! - 阶段终态：`ok`；`warn`（还差一步/未设置/准备中，如实标出，不当通过）；`bad`（没通过）；`skipped`（非阻塞、没测）；
//!   `unverified`（无法确认，**不是失败**，也**不是通过**）。
//! - `issues` 顺序 = 07 §D5 表自上而下；verdict：任一 `Fail` 级 issue → `fail`；否则任一 `Step` 级 issue 或任一阶段 `warn` → `step`；否则 `ok`
//!   （`unverified` 不改变 verdict，但必须出现在 `unverified` 列表里供卡内给文字指引）。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use ptt_platform::BoxFuture;

use super::fix::{RepairOutcome, SelfTestFixer};
use super::items::{self, Collected};
use super::loopback::{self, Health};
use super::probes::{CaptureProbe, MicProbe, VmicProbe};
pub use super::recognition::RecogFact;
use super::{
    issue_meta, SelfTestResult, SelftestAction, SelftestDetail, SelftestDoneData, SelftestFix,
    SelftestFixData, SelftestIssue, SelftestProgressData, Severity, STAGES,
};
use crate::speak::vmic::VmicStats;

/// 权限事实。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermFact {
    Granted,
    Denied,
    Unknown,
}

/// 麦克风事实（复用运行时已开的采集流，**不为自测另开流**）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MicFact {
    /// 有帧在来，底噪读数（dBFS）。
    Level(f32),
    /// 帧在来但数字全零（-120）：多半选错了麦克风。
    Silent,
    /// 麦克风流没开（直通关/静音/全停）：无法确认。
    NotOpen,
}

/// 虚拟麦驱动事实。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriverFact {
    Present,
    Missing,
    /// 已装好但需重启 Mac。
    NeedsRestart,
    Unknown,
}

/// 系统默认输出设备事实。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputFact {
    pub name: String,
    pub is_blackhole: bool,
}

/// 字幕收听事实。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListenFact {
    pub running: bool,
    /// 暂停来源：`Some(true)` = 用户自己暂停（D55，不自动恢复），`Some(false)` = 系统/故障，`None` = 没暂停。
    pub paused_by_user: Option<bool>,
    /// 采集回调是否在持续到达；`None` = 无法得知。
    pub capture_alive: Option<bool>,
}

/// 语音模型事实。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelsFact {
    Ready,
    /// 仍在下载（D61⑤：如实标"准备中"，结论"还差一步"）。
    Preparing,
    Broken,
    Unknown,
}

/// 翻译服务事实。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TranslateFact {
    /// 没设置翻译服务；`needed` = 当前发言方式是否需要翻译（"不翻译"下非阻塞 → `skipped`）。
    Unset {
        needed: bool,
    },
    Ok {
        ms: u32,
    },
    /// 401/403。
    KeyInvalid,
    /// 账号欠费/额度用完（**不当 Key 失效**）。
    Quota,
    /// 其余联不通。
    Down,
    /// 双方向都走云端实时：本地翻译往返测不到云端腿，本次不探测（N-1298）。
    CloudNotProbed,
}

/// 翻译方案覆盖（N-1298）：由 `link.listen.scheme` / `link.speak.scheme` 决定本地翻译服务是否必需。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CloudSchemes {
    pub listen: bool,
    pub speak: bool,
}

impl CloudSchemes {
    /// 至少一个方向走云端实时。
    pub fn any(self) -> bool {
        self.listen || self.speak
    }

    /// 双方向都走云端实时：本地翻译服务不是必设项，本地探测也代表不了云端。
    pub fn both(self) -> bool {
        self.listen && self.speak
    }
}

/// 必设项事实（spec/ipc/18 C 类）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SetupFact {
    /// 翻译服务与 Key 已设置。
    pub translate_set: bool,
    /// 当前发言方式是否需要翻译（“不翻译”下不需要）。
    pub translate_needed: bool,
    /// 对方语言 ≠ 我的语言。
    pub lang_pair_ok: bool,
    /// 热键冲突条数。
    pub hotkey_conflicts: usize,
    /// 发言方式已选择（向导“发言方式”步骤完成或已有明确设置）。
    pub speak_mode_chosen: bool,
}

/// 事实来源（真实实现读既有服务；测试注入）。事实方法**只读**；`probe_*` 是**零用户动作的主动探测**（spec/ipc/18），
/// 由真实实现自带闸门（有会话/占用/不空闲 → `Skipped`），默认 `None` = 不探测（旧口径/测试默认）。
pub trait SelfTestEnv: Send + Sync {
    fn perm_mic(&self) -> PermFact;
    fn perm_system_audio(&self) -> PermFact;
    /// 输入监控（全局热键，BB-3）。默认按「读不到」处理，旧替身不用逐个实现也能保持三态语义。
    fn perm_input_monitoring(&self) -> PermFact {
        PermFact::Unknown
    }
    fn mic(&self) -> MicFact;
    fn driver(&self) -> DriverFact;
    fn output_device(&self) -> Option<OutputFact>;
    /// 写端健康指标（G53）；`None` = 不可得。
    fn vmic_stats(&self) -> Option<VmicStats>;
    fn listen(&self) -> ListenFact;
    fn models(&self) -> ModelsFact;
    /// 清单 `delivery=required` 里缺了哪些用途（设备状态「模型」行归因）；默认无。
    /// 与 [`Self::models`] 分开：后者只判旁听硬前提（vad/asr），不因缺合成/标点/说话人而阻塞识别验证。
    fn missing_model_roles(&self) -> Vec<crate::ipc_models::ModelRoleDto> {
        Vec::new()
    }
    /// 是否有模型备齐任务在跑（下载/复制/校验）；与 `missing_model_roles` 一起区分「缺项」与「下载中」。
    fn models_job_active(&self) -> bool {
        false
    }
    fn translate(&self) -> BoxFuture<TranslateFact>;
    /// 当前两方向的方案（`link.*.scheme=cloud`）；默认全本地（旧替身行为不变）。
    fn cloud_schemes(&self) -> CloudSchemes {
        CloudSchemes::default()
    }
    /// 发言被静音。
    fn muted(&self) -> bool;
    /// 全停中（正常路径下 `selftest_start` 已在闸门拒绝；这里是防御）。
    fn stopped(&self) -> bool;
    /// 有缓存的真实基准（G24）。
    fn bench_cached(&self) -> bool;
    /// 阶段③识别验证（G44 合成 + G45 注入）：只在采集回调存活且模型就绪时才会被调用；默认 `NotRun`（保持旧口径）。
    fn recognition(&self) -> BoxFuture<RecogFact> {
        Box::pin(async { RecogFact::NotRun })
    }
    /// 自动修复执行方（V2-8c）；`None` = 不做任何自动修复（旧口径/测试默认）。
    fn fixer(&self) -> Option<Arc<dyn SelfTestFixer>> {
        None
    }
    /// "活动中"：VAD 近几秒有声、或有在途发言/翻译/朗读（自动触发据此让路，02 §4.3b）。
    fn busy(&self) -> bool {
        false
    }
    /// 系统声音录制权限的**真实探测**结果（`PermissionManager::verify`，最长约 2.5 秒）；默认 = 只读状态。
    fn perm_system_audio_verified(&self) -> BoxFuture<PermFact> {
        let v = self.perm_system_audio();
        Box::pin(async move { v })
    }
    /// 麦克风通路主动探测（短暂打开所选麦克风、数帧算底噪，不要求说话）。仅在麦克风流没开时被调用。
    fn probe_mic(&self) -> BoxFuture<Option<MicProbe>> {
        Box::pin(async { None })
    }
    /// 系统声音回环自测（放短自测音并从采集通路收回）。仅在旁听没在跑、已授权时被调用。
    fn probe_capture(&self) -> BoxFuture<Option<CaptureProbe>> {
        Box::pin(async { None })
    }
    /// 虚拟麦回环自测（写自测音并从同一虚拟设备收回）。仅在写端指标不可得（写通道没在跑）时被调用。
    fn probe_vmic(&self) -> BoxFuture<Option<VmicProbe>> {
        Box::pin(async { None })
    }
    /// 必设项事实；`None` = 不检查 C 类。
    fn setup(&self) -> Option<SetupFact> {
        None
    }
    /// 系统声音采集的真实信号（本次采集收到过帧/出现过正常音量的声音）。`None` = 不可得（旧口径/测试默认，行为不变）。
    /// 识别验证用 TTS 合成注入、绕开采集，所以“采集真的在送声音”只能靠它证明（放视频没字幕的常见根因：全零静音帧）。
    fn capture_signal(&self) -> Option<crate::listen::signal::CaptureSignal> {
        None
    }
}

/// 一次运行的上下文（V2-8c）。
pub struct RunCtx<'a> {
    /// `selftest_fix` 事件出口。
    pub on_fix: &'a (dyn Fn(SelftestFixData) + Send + Sync),
    /// 自动触发：`env.busy()` 时让路（跳过识别验证与翻译往返，结果标 `partial`）。
    pub yield_if_busy: bool,
}

/// 引擎内部的修复上下文。
struct FixCtx<'a> {
    fixer: Option<Arc<dyn SelfTestFixer>>,
    run_id: &'a str,
    on_fix: &'a (dyn Fn(SelftestFixData) + Send + Sync),
    done: Mutex<Vec<SelftestFix>>,
    /// 本次在让路：识别验证与翻译往返不跑。
    yielding: bool,
    /// 因让路跳过过检查。
    skipped: AtomicBool,
    /// 手动/向导触发：才允许“有声”的主动探测（系统声音回环会放一声测试音）；自动触发（启动/设备变化/唤醒…）一律静默。
    manual: bool,
    deadline: Instant,
}

impl FixCtx<'_> {
    fn record(&self, id: &str, done: bool, fb: Option<&super::fix::DeviceFallbackFact>) {
        let message = super::fix::message_of(id, done, fb);
        let can_revert = fb.filter(|f| f.original_back).map(|_| true);
        (self.on_fix)(SelftestFixData {
            run_id: self.run_id.to_string(),
            id: id.to_string(),
            done,
            message: message.clone(),
            can_revert,
        });
        if done {
            let mut g = self.done.lock().unwrap_or_else(PoisonError::into_inner);
            if !g.iter().any(|f| f.id == id) {
                g.push(SelftestFix {
                    id: id.to_string(),
                    message,
                    can_revert,
                });
            }
        }
    }
}

/// 阈值与时限（占位值，需真机标定 R20）。
#[derive(Debug, Clone, Copy)]
pub struct Thresholds {
    /// 写端观察窗（毫秒）。
    pub window_ms: u64,
    /// 观察期间"进行中"回报间隔（毫秒）。
    pub step_ms: u64,
    /// 整体超时（毫秒）；超过则剩余阶段记 `unverified`。
    pub total_ms: u64,
}

impl Default for Thresholds {
    fn default() -> Self {
        Self {
            window_ms: loopback::WINDOW_MS,
            step_ms: 500,
            total_ms: 30_000,
        }
    }
}

/// 一阶段的终态与关联信息（引擎内部）。
struct StageOut {
    state: &'static str,
    level_dbfs: Option<f64>,
    detail: Option<SelftestDetail>,
}

impl StageOut {
    fn new(state: &'static str) -> Self {
        Self {
            state,
            level_dbfs: None,
            detail: None,
        }
    }
}

use super::vmic_detail_of as vmic_detail;

fn ms32(i: Instant) -> u32 {
    u32::try_from(i.elapsed().as_millis()).unwrap_or(u32::MAX)
}

/// 跑一次自测（无修复事件出口、不让路；手动/向导口径）。
pub async fn run(
    env: Arc<dyn SelfTestEnv>,
    th: Thresholds,
    run_id: &str,
    trigger: &str,
    now_unix_ms: i64,
    emit: &(dyn Fn(SelftestProgressData) + Send + Sync),
    cancel: &AtomicBool,
) -> Option<SelfTestResult> {
    run_ex(
        env,
        th,
        run_id,
        trigger,
        now_unix_ms,
        emit,
        cancel,
        &RunCtx {
            on_fix: &|_| {},
            yield_if_busy: false,
        },
    )
    .await
}

/// 跑一次自测。`emit` 回调 `selftest_progress`；`cancel` 置位则尽快返回 `None`（不产出结果）。
/// 不负责 `selftest_done` 的发送与存盘（见 `service.rs`）。
#[allow(clippy::too_many_arguments)]
pub async fn run_ex(
    env: Arc<dyn SelfTestEnv>,
    th: Thresholds,
    run_id: &str,
    trigger: &str,
    now_unix_ms: i64,
    emit: &(dyn Fn(SelftestProgressData) + Send + Sync),
    cancel: &AtomicBool,
    ctx: &RunCtx<'_>,
) -> Option<SelfTestResult> {
    let t0 = Instant::now();
    let report_muted = !super::service::is_auto_trigger(trigger);
    let fx = FixCtx {
        fixer: env.fixer(),
        run_id,
        on_fix: ctx.on_fix,
        done: Mutex::new(Vec::new()),
        yielding: ctx.yield_if_busy && env.busy(),
        skipped: AtomicBool::new(false),
        manual: report_muted,
        deadline: t0 + std::time::Duration::from_millis(th.total_ms),
    };
    let mut issues: Vec<&'static str> = Vec::new();
    let mut unverified: Vec<String> = Vec::new();
    let mut warn_any = false;
    let mut states: Vec<(&'static str, &'static str)> = Vec::new();
    let mut col = Collected::default();

    let progress = |stage: &str,
                    state: &str,
                    level: Option<f64>,
                    elapsed: Option<u32>,
                    detail: Option<SelftestDetail>| {
        emit(SelftestProgressData {
            run_id: run_id.to_string(),
            stage: stage.to_string(),
            state: state.to_string(),
            level_dbfs: level,
            elapsed_ms: elapsed,
            detail,
        });
    };
    for s in STAGES {
        progress(s, "pending", None, None, None);
    }

    for stage in STAGES {
        if cancel.load(Ordering::Acquire) {
            return None;
        }
        // 整体超时：剩余阶段如实记"无法确认"，不拖住用户。
        if t0.elapsed().as_millis() > u128::from(th.total_ms) {
            progress(stage, "unverified", None, Some(ms32(t0)), None);
            states.push((stage, "unverified"));
            unverified.push(stage.to_string());
            continue;
        }
        let st = Instant::now();
        progress(stage, "running", None, Some(0), None);
        let out = match stage {
            "mic" => {
                let o = stage_mic(&env, &mut issues, &mut col, &fx).await;
                // 回落通知：所选麦克风被拔掉、应用已改用别的设备——只通知，不由自测切换设备。
                if let Some(f) = fx.fixer.as_ref().and_then(|f| f.device_fallback()) {
                    fx.record("device_fallback_notice", true, Some(&f));
                }
                o
            }
            "out" => {
                stage_out(
                    &env,
                    th,
                    report_muted,
                    &mut issues,
                    &mut col,
                    &fx,
                    &|d, at| {
                        progress("out", "running", None, Some(at), d);
                    },
                )
                .await
            }
            "listen" => stage_listen(&env, &mut issues, &mut col, &fx).await,
            "asr_tr" => stage_asr_tr(&env, &mut issues, &mut col, &fx).await,
            _ => stage_bench(&*env, &mut issues),
        };
        if out.state == "warn" {
            warn_any = true;
        }
        if out.state == "unverified" {
            unverified.push(stage.to_string());
        }
        states.push((stage, out.state));
        let mut detail = out.detail;
        if detail.is_none() {
            detail = Some(SelftestDetail::default());
        }
        if let Some(d) = detail.as_mut() {
            d.ms = Some(ms32(st));
        }
        progress(stage, out.state, out.level_dbfs, Some(ms32(st)), detail);
    }
    if cancel.load(Ordering::Acquire) {
        return None;
    }

    // issues：去重 + 按 D5 表序（= 优先级）。
    let mut metas: Vec<_> = issues.iter().filter_map(|id| issue_meta(id)).collect();
    metas.sort_by_key(|m| super::ISSUES.iter().position(|x| x.id == m.id));
    metas.dedup_by_key(|m| m.id);
    let verdict = if metas.iter().any(|m| m.severity == Severity::Fail)
        || states.iter().any(|(_, s)| *s == "bad")
    {
        "fail"
    } else if metas.iter().any(|m| m.severity == Severity::Step) || warn_any {
        "step"
    } else {
        "ok"
    };
    col.setup = env.setup();
    let check_items = items::build(&col);
    let verdict = items::overlay_verdict(verdict, &check_items);
    let issues_dto = metas
        .iter()
        .map(|m| SelftestIssue {
            id: m.id.to_string(),
            stage: m.stage.to_string(),
            title: m.title.to_string(),
            where_: m.where_.map(str::to_string),
            primary: SelftestAction {
                label: m.label.to_string(),
                action: m.action.to_string(),
            },
        })
        .collect();
    let fixes = fx
        .done
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    Some(SelfTestResult {
        done: SelftestDoneData {
            run_id: run_id.to_string(),
            verdict: verdict.to_string(),
            fixes,
            issues: issues_dto,
            unverified,
            at: now_unix_ms,
            partial: fx.skipped.load(Ordering::Acquire).then_some(true),
            items: check_items,
        },
        total_ms: ms32(t0),
        trigger: trigger.to_string(),
    })
}

async fn stage_mic(
    env: &Arc<dyn SelfTestEnv>,
    issues: &mut Vec<&'static str>,
    col: &mut Collected,
    fx: &FixCtx<'_>,
) -> StageOut {
    let perm = env.perm_mic();
    col.perm_mic = Some(perm);
    col.perm_im = Some(env.perm_input_monitoring());
    match perm {
        PermFact::Denied => {
            issues.push("perm_mic");
            let mut o = StageOut::new("bad");
            o.detail = Some(SelftestDetail {
                perm: Some("denied".into()),
                ..SelftestDetail::default()
            });
            return o;
        }
        PermFact::Unknown => return StageOut::new("unverified"),
        PermFact::Granted => {}
    }
    let live = env.mic();
    col.mic_live = Some(live);
    match live {
        MicFact::Level(db) => {
            let mut o = StageOut::new("ok");
            o.level_dbfs = Some(f64::from(db));
            o.detail = Some(SelftestDetail {
                perm: Some("granted".into()),
                ..SelftestDetail::default()
            });
            o
        }
        MicFact::Silent => {
            issues.push("mic_silent");
            StageOut::new("bad")
        }
        // 麦克风流没开：零用户动作的主动探测（短暂打开、数帧、算底噪，不要求说话）；活动中让路则如实“无法确认”。
        MicFact::NotOpen => {
            if fx.yielding {
                return StageOut::new("unverified");
            }
            let probe = env.probe_mic().await;
            col.mic_probe = probe;
            match probe {
                Some(MicProbe::Ok { floor_dbfs } | MicProbe::Noisy { floor_dbfs }) => {
                    let mut o = StageOut::new("ok");
                    o.level_dbfs = Some(f64::from(floor_dbfs));
                    o.detail = Some(SelftestDetail {
                        perm: Some("granted".into()),
                        ..SelftestDetail::default()
                    });
                    o
                }
                Some(
                    MicProbe::Silent
                    | MicProbe::NoFrames
                    | MicProbe::OpenFailed { permission: false },
                ) => {
                    issues.push("mic_silent");
                    StageOut::new("bad")
                }
                _ => StageOut::new("unverified"),
            }
        }
    }
}

async fn stage_out(
    env: &Arc<dyn SelfTestEnv>,
    th: Thresholds,
    report_muted: bool,
    issues: &mut Vec<&'static str>,
    col: &mut Collected,
    fx: &FixCtx<'_>,
    on_progress: &(dyn Fn(Option<SelftestDetail>, u32) + Send + Sync),
) -> StageOut {
    let mut out = StageOut::new("ok");
    let mut bad = false;
    let driver = env.driver();
    col.driver = Some(driver);
    match driver {
        DriverFact::Missing => {
            issues.push("bh_missing");
            return StageOut::new("bad");
        }
        DriverFact::NeedsRestart => {
            issues.push("bh_restart");
            return StageOut::new("warn");
        }
        DriverFact::Present | DriverFact::Unknown => {}
    }
    let device = env.output_device();
    col.output = Some(device.clone());
    if let Some(d) = &device {
        if d.is_blackhole {
            issues.push("out_is_bh");
            bad = true;
        }
        out.detail = Some(SelftestDetail {
            device: Some(d.name.clone()),
            ..SelftestDetail::default()
        });
    }
    if env.stopped() {
        issues.push("stopped");
        return StageOut::new(if bad { "bad" } else { "warn" });
    }
    // 被动写端健康：先快照判断底噪线程是否在跑；静音 = 同传箱没在送出你的声音（"还差一步"，不是通道坏）。
    // 静音时仅手动/向导才报「你已静音」（02 §4.5：自动触发不替用户操心他自己的静音）。
    let muted = env.muted() && report_muted;
    if muted {
        issues.push("muted");
    }
    let env2 = Arc::clone(env);
    let sample = move || env2.vmic_stats();
    let (a, b) = loopback::observe(&sample, th.window_ms, th.step_ms, &|s, at| {
        let detail = s.map(|s| SelftestDetail {
            vmic: Some(vmic_detail(&s)),
            rate_hz: (s.rate_hz > 0).then_some(s.rate_hz),
            ..SelftestDetail::default()
        });
        on_progress(detail, u32::try_from(at).unwrap_or(u32::MAX));
    })
    .await;
    let health = loopback::judge(a, b);
    col.vmic_health = Some(health);
    if let Some(s) = b {
        let d = out.detail.get_or_insert_with(SelftestDetail::default);
        d.vmic = Some(vmic_detail(&s));
        d.rate_hz = (s.rate_hz > 0).then_some(s.rate_hz);
    }
    if health.is_bad() {
        issues.push("loop_broken");
        col.loop_broken = true;
        bad = true;
    }
    // 写通道没在跑（指标不可得）：零用户动作的虚拟麦回环——自己写自测音、从同一虚拟设备收回。
    // 真实实现自带闸门：别的应用在用虚拟麦、有会话、麦克风流已开 → `Skipped`（绝不往会议里写测试音）。
    let mut loopback_ok = false;
    if health == Health::Unavailable && !bad && !fx.yielding && driver == DriverFact::Present {
        let p = env.probe_vmic().await;
        col.vmic_probe = p;
        match p {
            Some(VmicProbe::Level(db))
                if db >= ptt_capability::wizard_steps::LOOPBACK_MIN_PEAK_DBFS =>
            {
                loopback_ok = true;
            }
            Some(VmicProbe::Level(_) | VmicProbe::Silent) => {
                issues.push("loop_broken");
                col.loop_broken = true;
                bad = true;
            }
            _ => {}
        }
    }
    out.state = if bad {
        "bad"
    } else if health == Health::Unavailable && !loopback_ok {
        // 底噪线程未运行/指标不可得：无法确认（不是失败，也不是通过）。静音时另有 `muted` 提示一步。
        "unverified"
    } else if muted {
        "warn"
    } else {
        "ok"
    };
    out
}

async fn stage_listen(
    env: &Arc<dyn SelfTestEnv>,
    issues: &mut Vec<&'static str>,
    col: &mut Collected,
    fx: &FixCtx<'_>,
) -> StageOut {
    // B 授权用真实探测（`verify`，会短暂建一次采集 tap，最长约 2.5 秒）而非只读状态；只在手动/向导触发且旁听没在跑时用，
    // 自动触发/旁听运行中沿用只读状态（不去碰正在用的采集）。默认实现 = 只读状态。
    let perm = if fx.manual && !env.listen().running {
        env.perm_system_audio_verified().await
    } else {
        env.perm_system_audio()
    };
    col.perm_sys = Some(perm);
    if perm == PermFact::Denied {
        issues.push("perm_sys");
        return StageOut::new("bad");
    }
    let mut l = env.listen();
    // 自动修复 `listen_resume`：**仅系统/故障导致的暂停**（`Some(false)`）；用户自己点的暂停（`Some(true)`，D55）绝不自动恢复。
    if l.paused_by_user == Some(false) {
        if let Some(f) = &fx.fixer {
            if f.listen_resume() {
                fx.record("listen_resume", true, None);
                l = env.listen();
            }
        }
    }
    if l.paused_by_user.is_some() {
        // 用户自己的暂停（或恢复没成功）：作为"还差一步"[继续]呈现。
        issues.push("listen_paused");
        return StageOut::new("warn");
    }
    use crate::listen::signal::CaptureSignal;
    let signal = env.capture_signal();
    // 权限被动探测拿不到明确结论时：若本次采集已出现过真实声音，权限显然有效，不再误报“无法确认”。
    let heard = l.running && l.capture_alive == Some(true) && signal == Some(CaptureSignal::Heard);
    if perm == PermFact::Unknown && !heard {
        return StageOut::new("unverified");
    }
    if l.running && l.capture_alive == Some(false) {
        // 已授权但采集回调不来：多半授权后需重开应用。
        issues.push("need_restart_app");
        col.need_restart_app = true;
        return StageOut::new("warn");
    }
    let listening_alive = l.running && l.capture_alive == Some(true);
    if !listening_alive {
        // 旁听没在跑：零用户动作的系统声音回环自测（应用自己放短自测音，由采集通路收回比对）。
        // 只在已授权、非活动中让路时做；旁听状态未知（running 但回调未知）仍如实“无法确认”。
        if l.running || fx.yielding || perm != PermFact::Granted {
            return StageOut::new("unverified");
        }
        if !fx.manual {
            // 自动触发不放测试音（不打扰）：如实“无法确认”，点“一键体检”时才回环。
            col.capture_skipped_auto = true;
            return StageOut::new("unverified");
        }
        let p = env.probe_capture().await;
        col.capture_probe = p;
        match p {
            Some(CaptureProbe::Heard { .. }) => {}
            Some(CaptureProbe::ToneNotHeard | CaptureProbe::NoFrames) => {
                // 帧在来/流打开了但收不到自测音：授权没生效（或授权对象是旧签名）——需重开应用，仍不行则移除再添加。
                issues.push("need_restart_app");
                return StageOut::new("warn");
            }
            Some(CaptureProbe::StartFailed { permission: true }) => {
                issues.push("perm_sys");
                return StageOut::new("bad");
            }
            _ => return StageOut::new("unverified"),
        }
    } else if signal == Some(CaptureSignal::SilentFrames) {
        // 旁听在跑、帧在到但从没出现过正常音量：旁听采集排除了本应用自己的声音，没法用自测音回环，
        // 也**不要求用户去播放声音**——如实“无法确认”，停止旁听后体检会自动回环验证。
        col.listen_quiet = true;
        return StageOut::new("unverified");
    } else if signal == Some(CaptureSignal::Heard) {
        col.listen_heard = true;
    }
    // 识别验证（8a-2）：模型没就绪时不跑（④ 会如实报"准备中/不可用"）。
    if env.models() != ModelsFact::Ready {
        return StageOut::new("unverified");
    }
    // 活动中让路：只做权限 + 采集回调检查，不跑短语识别（不抢实时识别），结果标 `partial`。
    if fx.yielding {
        fx.skipped.store(true, Ordering::Release);
        return StageOut::new("ok");
    }
    let recog = env.recognition().await;
    col.recog = Some(recog);
    match recog {
        RecogFact::NotRun | RecogFact::Ok { .. } => StageOut::new("ok"),
        // 识别结果与期望不符：如实"还差一步"，不当通过（TTS 质量也可能是原因，故不判失败）。
        RecogFact::Mismatch { .. } => StageOut::new("warn"),
        // TTS 不可用：采集在转，但识别链路无法确认。
        RecogFact::TtsUnavailable => StageOut::new("unverified"),
        RecogFact::AsrUnavailable => {
            issues.push("models_broken");
            StageOut::new("bad")
        }
    }
}

async fn stage_asr_tr(
    env: &Arc<dyn SelfTestEnv>,
    issues: &mut Vec<&'static str>,
    col: &mut Collected,
    fx: &FixCtx<'_>,
) -> StageOut {
    // N-1298：先记下两方向方案；双方向云端实时时本地翻译往返代表不了云端，不探测。
    let cloud = env.cloud_schemes();
    col.cloud_schemes = Some(cloud);
    // 设备状态「模型」行的缺项归因：全量必需模型（含合成/标点/说话人），不改变下面的旁听硬前提判定。
    col.model_roles = env.missing_model_roles();
    col.model_job_active = env.models_job_active();
    let mut models = env.models();
    // 自动修复 `models_repair`：重新备齐必需模型（后台下载，不等完成）。
    if models == ModelsFact::Broken {
        if let Some(f) = &fx.fixer {
            match f.models_repair().await {
                RepairOutcome::Started => {
                    fx.record("models_repair", false, None);
                    // 下载已在后台开始：如实"准备中"（还差一步），不是"不可用"。
                    models = match env.models() {
                        ModelsFact::Broken => ModelsFact::Preparing,
                        m => m,
                    };
                }
                RepairOutcome::AlreadyReady => models = env.models(),
                RepairOutcome::Failed => {}
            }
        }
    }
    col.models = Some(models);
    match models {
        ModelsFact::Broken => {
            issues.push("models_broken");
            return StageOut::new("bad");
        }
        // D61⑤：仍在下载 → 如实"准备中"，结论"还差一步"。
        ModelsFact::Preparing => return StageOut::new("warn"),
        ModelsFact::Ready | ModelsFact::Unknown => {}
    }
    // 活动中让路：只读模型状态，跳过翻译往返（不抢带宽、不碰在途翻译），结果标 `partial`。
    if fx.yielding {
        fx.skipped.store(true, Ordering::Release);
        col.translate_skipped = true;
        return StageOut::new(if models == ModelsFact::Unknown {
            "unverified"
        } else {
            "skipped"
        });
    }
    if cloud.both() {
        // 双方向都走云端实时：不向本地翻译服务发样例，也不把「没填 Key」当成未配置。
        col.translate = Some(TranslateFact::CloudNotProbed);
        return StageOut::new("skipped");
    }
    let mut tr = env.translate().await;
    // 自动修复 `net_retry`：最多 3 次（切回主后端 → 翻译往返）；成功告知"网络已自动重连"。
    if tr == TranslateFact::Down {
        if let Some(f) = &fx.fixer {
            for _ in 0..3 {
                if Instant::now() >= fx.deadline {
                    break;
                }
                f.translate_route_reset();
                tokio::time::sleep(std::time::Duration::from_millis(f.net_backoff_ms())).await;
                tr = env.translate().await;
                if tr != TranslateFact::Down {
                    if matches!(tr, TranslateFact::Ok { .. }) {
                        fx.record("net_retry", true, None);
                    }
                    break;
                }
            }
        }
    }
    col.translate = Some(tr);
    let mut out = match tr {
        TranslateFact::Ok { ms } => {
            let mut o = StageOut::new("ok");
            o.detail = Some(SelftestDetail {
                ms: Some(ms),
                ..SelftestDetail::default()
            });
            o
        }
        TranslateFact::Unset { needed: true } => StageOut::new("warn"),
        TranslateFact::Unset { needed: false } => StageOut::new("skipped"),
        TranslateFact::KeyInvalid => {
            issues.push("key_invalid");
            StageOut::new("bad")
        }
        TranslateFact::Quota => {
            issues.push("quota_out");
            StageOut::new("bad")
        }
        TranslateFact::Down => {
            issues.push("net_down");
            StageOut::new("bad")
        }
        TranslateFact::CloudNotProbed => StageOut::new("skipped"),
    };
    if models == ModelsFact::Unknown && out.state == "ok" {
        out.state = "unverified";
    }
    out
}

fn stage_bench(env: &dyn SelfTestEnv, issues: &mut Vec<&'static str>) -> StageOut {
    let _ = issues;
    // 自测只读缓存的基准；没有缓存 = 非阻塞（按保守值估算），绝不在自测里跑基准。
    StageOut::new(if env.bench_cached() { "ok" } else { "skipped" })
}
