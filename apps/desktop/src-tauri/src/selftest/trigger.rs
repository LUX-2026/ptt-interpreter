//! 自测自动触发调度（V2-8c，G27；07 §G27、02 §4.5/§4.3b）。
//!
//! 触发源 → `selftest_start{trigger}`（见 [`Source`]）：
//!
//! | 源 | 节流（[`Policy::admit`]） |
//! |---|---|
//! | 应用启动 `Startup` | 本进程一次；等 8 秒让服务就绪；仅当引导已完成且（从没测过 ∨ 上次没通过）才测 |
//! | 设备变化 `Device` | 去抖 3 秒（连续变化只在最后一次之后 3 秒测一次） |
//! | 会议软件启动 `Meeting(app)` | 同一软件 10 分钟 ≤ 1 次 |
//! | 从全停恢复 `Resume` | 立即（恢复一次测一次） |
//! | 系统唤醒 `Wake` | 等 3 秒让设备稳定，去抖 |
//! | "没声音没字幕"类错误 `Error(cause)` | 同因 10 分钟 ≤ 1 次 |
//!
//! 通用闸门（先于节流表，**不消耗节流额度**）：**全停时不触发**（"一键全停=真停"）；**运行中不并发**（不 join，直接放弃）。
//! 自测本身不跑基准（引擎只读缓存），所以"绝不跑基准"在这里天然成立；活动中让路由引擎的 `yield_if_busy` 负责，
//! 让路后的"空闲补测"由 [`AutoTrigger::on_done`] 调度（最多补一次）。
//! 通过 = 只写 `selftest.last`、无弹窗（前端按 trigger 决定是否弹，自动触发一律不弹）；不通过 → `TrayState.selftest` 带 issues。
//!
//! 窗口全关时（菜单栏常驻）也要能跑，所以调度在后端：事件源在组合根里直接挂钩（见 `composition/root.rs`、`meeting_detect.rs`）。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use super::SelftestDoneData;

/// 触发源。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    Startup,
    Device,
    /// 规范名（`zoom|teams|feishu|tencent_meeting|webex`）。
    Meeting(String),
    Resume,
    Wake,
    /// "没声音没字幕"类错误的**原因键**（同因节流）。
    Error(String),
}

impl Source {
    /// 对应的 `selftest_start.trigger` 取值。
    pub fn trigger(&self) -> &'static str {
        match self {
            Source::Startup => "startup",
            Source::Device => "device",
            Source::Meeting(_) => "meeting",
            Source::Resume => "resume",
            Source::Wake => "wake",
            Source::Error(_) => "error",
        }
    }
}

/// 跳过的原因（测试断言与日志用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Skip {
    /// 全停中。
    Stopped,
    /// 已有自测在运行（不并发）。
    Running,
    /// 节流（同软件/同因窗口内已触发过，或启动只测一次）。
    Throttled,
    /// 启动时不需要测（引导没完成，或上次已通过）。
    NotNeeded,
    /// `selftest_start` 没接受（闸门拒绝/未装配）。
    Rejected,
    /// 自动触发被整体关掉（[`AutoTrigger::set_enabled`]；仅测试夹具/诊断用）。
    Disabled,
}

/// 一次 `notify` 的结局。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// 已立即开始。
    Fired(&'static str),
    /// 已排期（去抖/等待稳定），到点再判一次闸门。
    Scheduled,
    Skipped(Skip),
}

/// 时间参数（生产用默认；测试缩短）。
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    pub startup_delay_ms: u64,
    pub device_debounce_ms: u64,
    pub wake_settle_ms: u64,
    pub meeting_gap_ms: u64,
    pub error_gap_ms: u64,
    /// 空闲补测：轮询间隔与最长等待。
    pub idle_poll_ms: u64,
    pub idle_max_ms: u64,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            startup_delay_ms: 8_000,
            device_debounce_ms: 3_000,
            wake_settle_ms: 3_000,
            meeting_gap_ms: 10 * 60 * 1000,
            error_gap_ms: 10 * 60 * 1000,
            idle_poll_ms: 15_000,
            idle_max_ms: 10 * 60 * 1000,
        }
    }
}

/// 节流判定的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admit {
    Now,
    /// 延迟 `ms` 后再判一次；`gen` 用来让"更晚的同类事件"取代本次（去抖）。
    After {
        ms: u64,
        gen: u64,
    },
    Skip(Skip),
}

/// 节流状态（纯逻辑，`now` 毫秒由调用方注入，表驱动可测）。
#[derive(Debug, Default)]
pub struct Policy {
    startup_done: bool,
    meeting_last: HashMap<String, u64>,
    error_last: HashMap<String, u64>,
    device_gen: u64,
    wake_gen: u64,
    /// 空闲补测：已补过一次（直到一次非 partial 的结果清零）。
    retest_used: bool,
}

impl Policy {
    /// `startup_wanted`：启动时是否需要测（引导已完成 ∧ 从没测过/上次没通过）。
    pub fn admit(&mut self, src: &Source, now: u64, startup_wanted: bool, t: &Timing) -> Admit {
        match src {
            Source::Startup => {
                if self.startup_done {
                    return Admit::Skip(Skip::Throttled);
                }
                self.startup_done = true;
                if !startup_wanted {
                    return Admit::Skip(Skip::NotNeeded);
                }
                Admit::After {
                    ms: t.startup_delay_ms,
                    gen: 0,
                }
            }
            Source::Device => {
                self.device_gen += 1;
                Admit::After {
                    ms: t.device_debounce_ms,
                    gen: self.device_gen,
                }
            }
            Source::Wake => {
                self.wake_gen += 1;
                Admit::After {
                    ms: t.wake_settle_ms,
                    gen: self.wake_gen,
                }
            }
            Source::Resume => Admit::Now,
            Source::Meeting(app) => Self::gap(&mut self.meeting_last, app, now, t.meeting_gap_ms),
            Source::Error(cause) => Self::gap(&mut self.error_last, cause, now, t.error_gap_ms),
        }
    }

    fn gap(m: &mut HashMap<String, u64>, key: &str, now: u64, gap: u64) -> Admit {
        if m.get(key).is_some_and(|t| now.saturating_sub(*t) < gap) {
            return Admit::Skip(Skip::Throttled);
        }
        m.insert(key.to_string(), now);
        Admit::Now
    }

    /// 去抖到点：是否仍是该类最后一次事件（更晚的事件会让它作废）。
    pub fn due(&self, src: &Source, gen: u64) -> bool {
        match src {
            Source::Device => gen == self.device_gen,
            Source::Wake => gen == self.wake_gen,
            _ => true,
        }
    }
}

/// 调度所需的宿主能力（真实 = `AppState`；测试注入）。
pub trait TriggerHost: Send + Sync {
    /// 全停中。
    fn stopped(&self) -> bool;
    /// 已有自测在运行。
    fn running(&self) -> bool;
    /// 活动中（空闲补测等它结束）。
    fn busy(&self) -> bool;
    /// 启动时是否需要测。
    fn startup_wanted(&self) -> bool;
    /// 开始一次自测；被接受 = `true`。
    fn start(&self, trigger: &str) -> bool;
    fn now_ms(&self) -> u64;
}

/// 自动触发调度器。
pub struct AutoTrigger {
    host: Arc<dyn TriggerHost>,
    policy: Mutex<Policy>,
    timing: Timing,
    rt: tokio::runtime::Handle,
    /// 最近一次自动触发的 trigger（空闲补测沿用）。
    last_trigger: Mutex<Option<&'static str>>,
    /// 实际开始过的自动触发（只留最近 [`FIRED_LOG_MAX`] 条；诊断/测试用，不含任何用户数据）。
    fired: Mutex<Vec<&'static str>>,
    /// 整体开关（生产恒开；`e2e_wiring_*` 夹具默认关掉，免得自动自测的翻译往返打到各用例的假翻译接口上干扰它们的请求断言）。
    enabled: std::sync::atomic::AtomicBool,
}

/// [`AutoTrigger::fired_log`] 保留的条数。
pub const FIRED_LOG_MAX: usize = 32;

impl AutoTrigger {
    pub fn new(
        host: Arc<dyn TriggerHost>,
        timing: Timing,
        rt: tokio::runtime::Handle,
    ) -> Arc<Self> {
        Arc::new(Self {
            host,
            policy: Mutex::new(Policy::default()),
            timing,
            rt,
            last_trigger: Mutex::new(None),
            fired: Mutex::new(Vec::new()),
            enabled: std::sync::atomic::AtomicBool::new(true),
        })
    }

    /// 实际开始过的自动触发（按时间序，最近 [`FIRED_LOG_MAX`] 条）。
    pub fn fired_log(&self) -> Vec<&'static str> {
        self.fired
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// 整体开关（生产不调用；测试夹具/诊断用）。关闭后所有触发源都被放弃（`Skip::Disabled`）。
    pub fn set_enabled(&self, on: bool) {
        self.enabled.store(on, std::sync::atomic::Ordering::SeqCst);
    }

    fn gate(&self) -> Option<Skip> {
        if !self.enabled.load(std::sync::atomic::Ordering::SeqCst) {
            Some(Skip::Disabled)
        } else if self.host.stopped() {
            Some(Skip::Stopped)
        } else if self.host.running() {
            Some(Skip::Running)
        } else {
            None
        }
    }

    fn fire(&self, trigger: &'static str) -> Outcome {
        if let Some(s) = self.gate() {
            return Outcome::Skipped(s);
        }
        if self.host.start(trigger) {
            *self
                .last_trigger
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some(trigger);
            let mut f = self.fired.lock().unwrap_or_else(PoisonError::into_inner);
            if f.len() >= FIRED_LOG_MAX {
                f.remove(0);
            }
            f.push(trigger);
            Outcome::Fired(trigger)
        } else {
            Outcome::Skipped(Skip::Rejected)
        }
    }

    /// 异步上报（不阻塞调用方、不在调用方持有的锁内求 `AppState` 锁）：事件源挂钩一律用它。
    pub fn post(self: &Arc<Self>, src: Source) {
        let me = Arc::clone(self);
        self.rt.spawn(async move {
            let _ = me.notify(src);
        });
    }

    /// 事件源上报。先过通用闸门（全停/运行中；不消耗节流额度），再按节流表判定。
    pub fn notify(self: &Arc<Self>, src: Source) -> Outcome {
        if let Some(s) = self.gate() {
            return Outcome::Skipped(s);
        }
        let admit = self
            .policy
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .admit(
                &src,
                self.host.now_ms(),
                self.host.startup_wanted(),
                &self.timing,
            );
        match admit {
            Admit::Skip(s) => Outcome::Skipped(s),
            Admit::Now => self.fire(src.trigger()),
            Admit::After { ms, gen } => {
                let me = Arc::clone(self);
                self.rt.spawn(async move {
                    tokio::time::sleep(Duration::from_millis(ms)).await;
                    let still = me
                        .policy
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .due(&src, gen);
                    if still {
                        // 到点再判一次闸门（期间可能全停了/别的自测开始了）。
                        let _ = me.fire(src.trigger());
                    }
                });
                Outcome::Scheduled
            }
        }
    }

    /// 一次自测结束：被"活动中让路"跳过了检查（`partial`）→ 空闲后补测一次（最多一次，最长等 [`Timing::idle_max_ms`]）；
    /// 非 partial 的结果清掉补测额度。补测期间全停/别的自测在跑 → 放弃。
    pub fn on_done(self: &Arc<Self>, done: &SelftestDoneData) {
        let mut p = self.policy.lock().unwrap_or_else(PoisonError::into_inner);
        if done.partial != Some(true) {
            p.retest_used = false;
            return;
        }
        if p.retest_used {
            return;
        }
        p.retest_used = true;
        drop(p);
        let trigger = self
            .last_trigger
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .unwrap_or("error");
        let me = Arc::clone(self);
        self.rt.spawn(async move {
            let mut waited = 0u64;
            while waited < me.timing.idle_max_ms {
                tokio::time::sleep(Duration::from_millis(me.timing.idle_poll_ms)).await;
                waited += me.timing.idle_poll_ms;
                if me.host.stopped() {
                    return;
                }
                if me.host.running() || me.host.busy() {
                    continue;
                }
                let _ = me.fire(trigger);
                return;
            }
        });
    }
}

/// "没声音没字幕"类错误 → 原因键（同因节流用）；不属于这类的错误码 = `None`（翻译慢/限流等不触发自测）。
pub fn error_cause(code: &str) -> Option<&'static str> {
    match code {
        "E_NO_INPUT_DEVICE" => Some("no_input_device"),
        "E_DEVICE_LOST" => Some("device_lost"),
        "E_PERM_MIC" | "E_PERM_REVOKED" => Some("perm_mic"),
        "E_PERM_SYSAUDIO" => Some("perm_sysaudio"),
        "E_DRIVER_ABSENT" | "E_DRIVER_NOT_LOADED" => Some("driver"),
        "E_ASR_FAIL" => Some("asr_fail"),
        "E_MODEL_MISSING" | "E_MODEL_HASH" => Some("model"),
        _ => None,
    }
}

/// 旁听健康分类 → 原因键（"没字幕"类）；`Ok/Idle/SharingHidden`（`idle` = 当前没有系统输出、正常等待对方说话；
/// 共享屏幕时字幕窗被藏不是故障）= `None`。
pub fn health_cause(h: crate::quick::ListenHealth) -> Option<&'static str> {
    use crate::quick::ListenHealth as H;
    match h {
        H::PermLost => Some("listen_perm_lost"),
        H::SilentFrames => Some("listen_silent_frames"),
        H::TooQuiet => Some("listen_too_quiet"),
        H::AsrDown => Some("listen_asr_down"),
        H::CaptureFailed => Some("listen_capture_failed"),
        H::Ok | H::Idle | H::SharingHidden | H::PlaybackPaused => None,
    }
}

/// 真实宿主：读 `AppState`。
pub struct AppHost {
    pub state: crate::ipc::AppState,
}

/// 启动时是否要跑自测（纯决策，`guided` / `done` / 上次结论）：引导已完成 ∧（从没测过 ∨ 上次没通过）。
///
/// 只看 `guided`，不看 `done`：`done` 是四项地基的当前值，权限被撤/模型缺失时会是 false，
/// 但那次启动自测正是要把环境退化测出来，不能被它挡住（票 22）。
/// 保留 `done` 入参让调用点把两个事实都显式传来；判定改成读 `done` 会让环境退化时永不启动自测。
pub fn startup_wanted(guided: bool, done: bool, last_verdict: Option<&str>) -> bool {
    let _ = done;
    if !guided {
        // 引导没完成：向导末步自己会测（trigger=wizard）。
        return false;
    }
    last_verdict.is_none_or(|v| v != "ok")
}

impl TriggerHost for AppHost {
    fn stopped(&self) -> bool {
        self.state.stopped()
    }
    fn running(&self) -> bool {
        self.state
            .services()
            .selftest
            .get()
            .is_some_and(|s| s.running_id().is_some())
    }
    fn busy(&self) -> bool {
        self.state.selftest_busy()
    }
    fn startup_wanted(&self) -> bool {
        let svc = self.state.services();
        let last = svc.selftest.get().and_then(|s| s.last());
        startup_wanted(
            svc.config.onboarding_guided(),
            svc.config.onboarding_done(),
            last.as_ref().map(|r| r.done.verdict.as_str()),
        )
    }
    fn start(&self, trigger: &str) -> bool {
        // e2e（`PTT_E2E_NO_SELFTEST=1`）：自动自测会探测麦克风、往虚拟麦写自测音、跑翻译往返，
        // 与用例的录回/时序抢资源（实测造成取块等待日志 0～5 次抖动；N-1046 起内部等待记 `tts_internal_wait`）。只挡自动触发，手动 `selftest_start` 不受影响。
        if crate::e2e_hooks::auto_selftest_suppressed() {
            return false;
        }
        crate::ipc_selftest::start_inner(&self.state, trigger)
            .is_ok_and(|r| r.run_id.is_some() && r.joined.is_none())
    }
    fn now_ms(&self) -> u64 {
        self.state.services().quick.now_ms()
    }
}

#[cfg(test)]
mod tests;
