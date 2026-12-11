//! 睡眠唤醒、防空闲睡眠、热状态与电池策略的纯逻辑层（T-0034，spec/state-machine「新增外部事件」、
//! research ux-reliability R-06/R-09/R-19）。
//!
//! 时间由调用方注入（毫秒），无系统 API、无定时器。输出为本层自有的 [`PowerAction`] /
//! [`ThermalChange`]，由 app 层转成 core `SystemSleep/SystemWake/ThermalChanged` 与横幅。
//! 动作与事件只含枚举与错误码，**不含音频或文本**。

use crate::device_events::Ms;
use crate::notice::*;
use crate::{PResult, PowerAssertion, PowerEvent, PowerService, ThermalState};

// ───────── ① 睡眠/唤醒协调 ─────────

#[derive(Debug, Clone, Copy)]
pub struct WakeConfig {
    /// 唤醒后静默多久再重建（蓝牙/BlackHole 晚于唤醒出现，R-06：1.5s）。
    pub settle_ms: Ms,
    /// 静默期后探测设备的间隔。
    pub probe_interval_ms: Ms,
    /// 唤醒后最长恢复时间，超时才报错（R-06：30s）。
    pub recover_deadline_ms: Ms,
    /// 唤醒后多久内再次睡眠视为开合盖抖动（不重复写 checkpoint），并作为网络首败免计熔断的宽限期。
    pub rewake_window_ms: Ms,
}
impl Default for WakeConfig {
    fn default() -> Self {
        Self {
            settle_ms: 1_500,
            probe_interval_ms: 2_000,
            recover_deadline_ms: 30_000,
            rewake_window_ms: 30_000,
        }
    }
}

/// 电源层给上层的动作。注意：没有“补播/重放朗读”动作——唤醒后不重复朗读（state-machine）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerAction {
    // ── 睡眠前 ──
    PauseCapture,
    CancelInflightSpeak,
    CloseOutputGate,
    /// 写会话 checkpoint（R-20），记录“休眠中断”起点。
    WriteCheckpoint,
    /// 暂停重试定时器/健康探测/回切探测等后台任务，避免睡眠中失败被计入熔断。
    PauseBackgroundTasks,
    // ── 唤醒后 ──
    /// 横幅“正在恢复音频…”（非错误态）。
    ShowRecovering,
    ProbeDevices,
    /// 重建采集/输出管线并恢复 session。
    RebuildPipeline,
    ReprobeNetwork,
    ResumeBackgroundTasks,
    ClearBanner,
    Notice(Notice),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WakeState {
    Awake,
    Asleep {
        since: Ms,
    },
    Recovering {
        wake_at: Ms,
    },
    /// 唤醒恢复超时已上报；等待用户动作或下一次睡眠/唤醒。
    Failed,
}

/// 锁屏/合盖等不暂停管线、只记录的系统信号（R-06：锁屏时采集通常继续，真机核实）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionSignal {
    ScreenLocked,
    ScreenUnlocked,
    LidClosed,
    LidOpened,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerLogKind {
    Sleep,
    Wake,
    Signal(SessionSignal),
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PowerLogEntry {
    pub at: Ms,
    pub kind: PowerLogKind,
}

const LOG_CAP: usize = 64;

#[derive(Debug)]
pub struct PowerCoordinator {
    cfg: WakeConfig,
    state: WakeState,
    session_active: bool,
    last_wake: Option<Ms>,
    last_probe: Option<Ms>,
    /// 当前是否有在途朗读/发言（调用方维护）。
    speak_inflight: bool,
    log: Vec<PowerLogEntry>,
}

impl PowerCoordinator {
    pub fn new(cfg: WakeConfig) -> Self {
        Self {
            cfg,
            state: WakeState::Awake,
            session_active: false,
            last_wake: None,
            last_probe: None,
            speak_inflight: false,
            log: Vec::new(),
        }
    }

    pub fn state(&self) -> WakeState {
        self.state
    }
    pub fn log(&self) -> &[PowerLogEntry] {
        &self.log
    }
    /// 调用方在朗读/发言开始、结束时更新；快速重睡眠据此决定是否取消在途朗读并写 checkpoint。
    pub fn set_speak_inflight(&mut self, on: bool) {
        self.speak_inflight = on;
    }
    pub fn set_session_active(&mut self, on: bool) {
        self.session_active = on;
    }

    fn record(&mut self, at: Ms, kind: PowerLogKind) {
        if self.log.len() == LOG_CAP {
            self.log.remove(0);
        }
        self.log.push(PowerLogEntry { at, kind });
    }

    /// 锁屏/合盖：只记录，不暂停管线。
    pub fn note_signal(&mut self, now: Ms, s: SessionSignal) {
        self.record(now, PowerLogKind::Signal(s));
    }

    /// 唤醒后宽限期内（含睡眠与恢复中）的网络首败不计入熔断（R-06 方案 4）。
    pub fn ignore_net_failure(&self, now: Ms) -> bool {
        match self.state {
            WakeState::Asleep { .. } | WakeState::Recovering { .. } => true,
            _ => self
                .last_wake
                .is_some_and(|w| now.saturating_sub(w) < self.cfg.rewake_window_ms),
        }
    }

    pub fn on_event(&mut self, now: Ms, ev: PowerEvent) -> Vec<PowerAction> {
        match ev {
            PowerEvent::Sleep => self.on_sleep(now),
            PowerEvent::Wake => self.on_wake(now),
            // 热/网络由 ThermalGovernor 与 translate 路由处理。
            _ => vec![],
        }
    }

    fn on_sleep(&mut self, now: Ms) -> Vec<PowerAction> {
        if matches!(self.state, WakeState::Asleep { .. }) {
            return vec![]; // 重复 Sleep
        }
        let quick_resleep = self
            .last_wake
            .is_some_and(|w| now.saturating_sub(w) < self.cfg.rewake_window_ms);
        self.state = WakeState::Asleep { since: now };
        self.record(now, PowerLogKind::Sleep);
        if !self.session_active {
            return vec![];
        }
        let mut v = vec![PowerAction::PauseCapture, PowerAction::CloseOutputGate];
        // 开合盖抖动（快速重睡眠）：已有 checkpoint；但唤醒后若又开始了朗读，
        // 仍须取消在途朗读并补写 checkpoint——按“当前是否有在途朗读”判断，而非只看时间窗。
        if !quick_resleep || self.speak_inflight {
            v.push(PowerAction::CancelInflightSpeak);
            v.push(PowerAction::WriteCheckpoint);
            self.speak_inflight = false;
        }
        v.push(PowerAction::PauseBackgroundTasks);
        v
    }

    fn on_wake(&mut self, now: Ms) -> Vec<PowerAction> {
        if !matches!(self.state, WakeState::Asleep { .. }) {
            return vec![]; // 无对应 Sleep 的 Wake（重复/乱序）
        }
        self.last_wake = Some(now);
        self.last_probe = None;
        self.record(now, PowerLogKind::Wake);
        if !self.session_active {
            self.state = WakeState::Awake;
            return vec![];
        }
        self.state = WakeState::Recovering { wake_at: now };
        vec![PowerAction::ShowRecovering]
    }

    /// 定时推进。`devices_ready`：调用方最近一次设备探测的结果（输入/输出/虚拟麦都已就绪）。
    pub fn tick(&mut self, now: Ms, devices_ready: bool) -> Vec<PowerAction> {
        let WakeState::Recovering { wake_at } = self.state else {
            return vec![];
        };
        let elapsed = now.saturating_sub(wake_at);
        if elapsed < self.cfg.settle_ms {
            return vec![];
        }
        if devices_ready {
            self.state = WakeState::Awake;
            return vec![
                PowerAction::RebuildPipeline,
                PowerAction::ReprobeNetwork,
                PowerAction::ResumeBackgroundTasks,
                PowerAction::ClearBanner,
            ];
        }
        if elapsed >= self.cfg.recover_deadline_ms {
            self.state = WakeState::Failed;
            return vec![
                PowerAction::ClearBanner,
                PowerAction::Notice(Notice::new(
                    E_DEVICE_LOST,
                    NoticeReason::WakeRecoveryTimeout,
                )),
            ];
        }
        let due = self
            .last_probe
            .is_none_or(|p| now.saturating_sub(p) >= self.cfg.probe_interval_ms);
        if due {
            self.last_probe = Some(now);
            return vec![PowerAction::ProbeDevices];
        }
        vec![]
    }
}

// ───────── ② 防空闲睡眠断言 ─────────

/// 会话期间持有 [`PowerAssertion`]（RAII），结束或配置关闭即释放（`power.prevent_idle_sleep`）。
#[derive(Default)]
pub struct IdleSleepGuard {
    held: Option<Box<dyn PowerAssertion>>,
}
impl IdleSleepGuard {
    pub fn is_held(&self) -> bool {
        self.held.is_some()
    }
    /// 按“会话进行中 && 配置开启”同步断言；获取失败（如平台未实现）返回 Err，状态保持未持有。
    pub fn sync(
        &mut self,
        svc: &dyn PowerService,
        session_active: bool,
        prevent_idle_sleep: bool,
    ) -> PResult<bool> {
        let want = session_active && prevent_idle_sleep;
        if want && self.held.is_none() {
            self.held = Some(svc.prevent_idle_sleep()?);
        } else if !want {
            self.held = None;
        }
        Ok(self.held.is_some())
    }
}

// ───────── ③ 热状态分级降级 ─────────

/// 降级阶梯（spec/state-machine：关草稿→降 ASR 档；`perf.adaptive`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DegradeStep {
    DraftOff,
    AsrDowngrade,
}
const LADDER: [DegradeStep; 2] = [DegradeStep::DraftOff, DegradeStep::AsrDowngrade];

fn target_level(s: ThermalState) -> usize {
    match s {
        ThermalState::Nominal | ThermalState::Fair => 0,
        ThermalState::Serious => 1,
        ThermalState::Critical => 2,
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ThermalConfig {
    /// `perf.adaptive`。关闭时只记录状态，不降级。
    pub adaptive: bool,
    /// 回落到较低档后需稳定多久才恢复功能（R-19：2 分钟）。
    pub recover_hold_ms: Ms,
}
impl Default for ThermalConfig {
    fn default() -> Self {
        Self {
            adaptive: true,
            recover_hold_ms: 120_000,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThermalChange {
    pub level: usize,
    pub degraded: Vec<DegradeStep>,
    pub restored: Vec<DegradeStep>,
    /// 升档时发 E_DEVICE_DEGRADED（热）；恢复不发。
    pub notice: Option<Notice>,
}

#[derive(Debug)]
pub struct ThermalGovernor {
    cfg: ThermalConfig,
    state: ThermalState,
    level: usize,
    lower_since: Option<Ms>,
}

impl ThermalGovernor {
    pub fn new(cfg: ThermalConfig) -> Self {
        Self {
            cfg,
            state: ThermalState::Nominal,
            level: 0,
            lower_since: None,
        }
    }
    /// 当前热状态（能力报告页显示）。
    pub fn state(&self) -> ThermalState {
        self.state
    }
    pub fn active_steps(&self) -> &'static [DegradeStep] {
        &LADDER[..self.level]
    }

    pub fn on_state(&mut self, now: Ms, s: ThermalState) -> Option<ThermalChange> {
        self.state = s;
        self.evaluate(now)
    }
    pub fn tick(&mut self, now: Ms) -> Option<ThermalChange> {
        self.evaluate(now)
    }
    /// `perf.adaptive` 热更新：关闭时不再降级也不再恢复（已降的功能保持，由配置开关回到开启后继续按状态评估）。
    pub fn set_adaptive(&mut self, adaptive: bool) {
        self.cfg.adaptive = adaptive;
    }

    fn evaluate(&mut self, now: Ms) -> Option<ThermalChange> {
        if !self.cfg.adaptive {
            return None;
        }
        let target = target_level(self.state);
        if target > self.level {
            // 升档立即生效，并取消待恢复计时。
            let degraded = LADDER[self.level..target].to_vec();
            self.level = target;
            self.lower_since = None;
            return Some(ThermalChange {
                level: target,
                degraded,
                restored: vec![],
                notice: Some(Notice::new(E_DEVICE_DEGRADED, NoticeReason::Thermal)),
            });
        }
        if target < self.level {
            let start = *self.lower_since.get_or_insert(now);
            if now.saturating_sub(start) < self.cfg.recover_hold_ms {
                return None;
            }
            let restored = LADDER[target..self.level].to_vec();
            self.level = target;
            self.lower_since = None;
            return Some(ThermalChange {
                level: target,
                degraded: vec![],
                restored,
                notice: None,
            });
        }
        self.lower_since = None;
        None
    }
}

// ───────── ④ 电池供电策略 ─────────
// 接线状态（P3-v2-12-2，U4）：①协调器、②防空闲睡眠、③热降级均已在 `composition/platform_events.rs` 装配；
// ④电池策略的输入（电源来源/电量，IOPS 与 `isLowPowerModeEnabled`）平台层尚未提供读取，所以 `BatteryPolicy` 还没有接线
// （登记为后续评估：等 platform-macos 补电源来源读取后接 `PumpSink`，保持“只提示一次、不自动降功能”）。

/// 电源来源快照（真实读取在 platform-macos：IOPS/`isLowPowerModeEnabled`，遗留真机）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PowerSource {
    pub on_battery: bool,
    pub percent: Option<u8>,
    pub low_power_mode: bool,
}

/// 低电量/省电模式：只提示一次“建议插电”，**不自动降功能**（R-19）。
#[derive(Debug)]
pub struct BatteryPolicy {
    low_pct: u8,
    hinted: bool,
}
impl BatteryPolicy {
    pub fn new(low_pct: u8) -> Self {
        Self {
            low_pct,
            hinted: false,
        }
    }
    pub fn on_source(&mut self, s: PowerSource) -> Option<Notice> {
        let low = s.on_battery && s.percent.is_some_and(|p| p < self.low_pct);
        if low || s.low_power_mode {
            if !self.hinted {
                self.hinted = true;
                return Some(Notice::info(NoticeReason::SuggestPlugIn));
            }
        } else if !s.on_battery {
            self.hinted = false; // 插电后重新武装
        }
        None
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::{NetworkPath, PlatformError};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    fn coord(active: bool) -> PowerCoordinator {
        let mut c = PowerCoordinator::new(WakeConfig::default());
        c.set_session_active(active);
        c
    }

    #[test]
    fn power_events_sleep_pauses_everything_and_checkpoints() {
        let mut c = coord(true);
        let a = c.on_event(1_000, PowerEvent::Sleep);
        assert_eq!(
            a,
            vec![
                PowerAction::PauseCapture,
                PowerAction::CloseOutputGate,
                PowerAction::CancelInflightSpeak,
                PowerAction::WriteCheckpoint,
                PowerAction::PauseBackgroundTasks,
            ]
        );
        assert_eq!(c.state(), WakeState::Asleep { since: 1_000 });
        assert!(
            c.on_event(1_100, PowerEvent::Sleep).is_empty(),
            "重复 Sleep 忽略"
        );
    }

    #[test]
    fn power_events_idle_session_only_tracks_state() {
        let mut c = coord(false);
        assert!(c.on_event(0, PowerEvent::Sleep).is_empty());
        assert!(c.on_event(500, PowerEvent::Wake).is_empty());
        assert_eq!(c.state(), WakeState::Awake);
        assert!(c.tick(60_000, false).is_empty());
    }

    #[test]
    fn power_events_wake_waits_settle_then_rebuilds_without_replaying_speech() {
        let mut c = coord(true);
        c.on_event(0, PowerEvent::Sleep);
        assert_eq!(
            c.on_event(10_000, PowerEvent::Wake),
            vec![PowerAction::ShowRecovering]
        );
        assert!(c.tick(11_499, true).is_empty(), "静默期内即使就绪也不动");
        let a = c.tick(11_500, true);
        assert_eq!(
            a,
            vec![
                PowerAction::RebuildPipeline,
                PowerAction::ReprobeNetwork,
                PowerAction::ResumeBackgroundTasks,
                PowerAction::ClearBanner
            ]
        );
        // 恢复动作中不含任何补播/重放朗读
        assert!(!a.contains(&PowerAction::CancelInflightSpeak));
        assert_eq!(c.state(), WakeState::Awake);
    }

    #[test]
    fn power_events_probes_every_2s_until_ready() {
        let mut c = coord(true);
        c.on_event(0, PowerEvent::Sleep);
        c.on_event(1_000, PowerEvent::Wake);
        assert_eq!(c.tick(2_500, false), vec![PowerAction::ProbeDevices]);
        assert!(c.tick(3_000, false).is_empty());
        assert!(c.tick(4_499, false).is_empty());
        assert_eq!(c.tick(4_500, false), vec![PowerAction::ProbeDevices]);
        assert_eq!(c.tick(5_000, true)[0], PowerAction::RebuildPipeline);
    }

    #[test]
    fn power_events_wake_timeout_after_30s_reports_once() {
        let mut c = coord(true);
        c.on_event(0, PowerEvent::Sleep);
        c.on_event(0, PowerEvent::Wake);
        let _ = c.tick(29_999, false);
        let a = c.tick(30_000, false);
        assert_eq!(
            a,
            vec![
                PowerAction::ClearBanner,
                PowerAction::Notice(Notice::new(
                    E_DEVICE_LOST,
                    NoticeReason::WakeRecoveryTimeout
                ))
            ]
        );
        assert_eq!(c.state(), WakeState::Failed);
        assert!(c.tick(40_000, false).is_empty(), "不重复报错");
    }

    #[test]
    fn power_events_quick_resleep_within_30s_skips_second_checkpoint() {
        let mut c = coord(true);
        c.on_event(0, PowerEvent::Sleep);
        c.on_event(5_000, PowerEvent::Wake);
        // 唤醒恢复中又合盖
        let a = c.on_event(8_000, PowerEvent::Sleep);
        assert!(a.contains(&PowerAction::PauseCapture));
        assert!(
            !a.contains(&PowerAction::WriteCheckpoint),
            "去抖：不重复 checkpoint"
        );
        assert_eq!(c.state(), WakeState::Asleep { since: 8_000 });
        // 恢复计时随之作废，不会在睡眠中产生动作
        assert!(c.tick(20_000, true).is_empty());
        // 隔很久后的睡眠恢复正常 checkpoint
        c.on_event(100_000, PowerEvent::Wake);
        let a = c.on_event(200_000, PowerEvent::Sleep);
        assert!(a.contains(&PowerAction::WriteCheckpoint));
    }

    #[test]
    fn power_events_quick_resleep_with_inflight_speak_cancels_and_checkpoints() {
        let mut c = coord(true);
        c.on_event(0, PowerEvent::Sleep);
        c.on_event(5_000, PowerEvent::Wake);
        c.set_speak_inflight(true); // 唤醒后又开始朗读
        let a = c.on_event(8_000, PowerEvent::Sleep);
        assert!(a.contains(&PowerAction::CancelInflightSpeak));
        assert!(a.contains(&PowerAction::WriteCheckpoint));
        // 已取消：再快速重睡眠不重复
        c.on_event(9_000, PowerEvent::Wake);
        let a = c.on_event(10_000, PowerEvent::Sleep);
        assert!(!a.contains(&PowerAction::CancelInflightSpeak));
        assert!(!a.contains(&PowerAction::WriteCheckpoint));
    }

    #[test]
    fn power_events_orphan_wake_ignored() {
        let mut c = coord(true);
        assert!(c.on_event(0, PowerEvent::Wake).is_empty());
        assert_eq!(c.state(), WakeState::Awake);
    }

    #[test]
    fn power_events_net_failures_forgiven_while_asleep_recovering_and_for_30s_after() {
        let mut c = coord(true);
        assert!(!c.ignore_net_failure(0));
        c.on_event(0, PowerEvent::Sleep);
        assert!(c.ignore_net_failure(10));
        c.on_event(1_000, PowerEvent::Wake);
        assert!(c.ignore_net_failure(1_500), "恢复中");
        c.tick(3_000, true);
        assert!(c.ignore_net_failure(30_999));
        assert!(!c.ignore_net_failure(31_000));
    }

    #[test]
    fn power_events_lock_and_lid_only_logged_never_pause() {
        let mut c = coord(true);
        c.note_signal(1, SessionSignal::ScreenLocked);
        c.note_signal(2, SessionSignal::LidClosed);
        assert_eq!(c.state(), WakeState::Awake);
        c.on_event(3, PowerEvent::Sleep);
        c.on_event(4, PowerEvent::Wake);
        let kinds: Vec<_> = c.log().iter().map(|e| e.kind).collect();
        assert_eq!(
            kinds,
            vec![
                PowerLogKind::Signal(SessionSignal::ScreenLocked),
                PowerLogKind::Signal(SessionSignal::LidClosed),
                PowerLogKind::Sleep,
                PowerLogKind::Wake
            ]
        );
    }

    #[test]
    fn power_events_log_is_capped() {
        let mut c = coord(false);
        for i in 0..200 {
            c.note_signal(i, SessionSignal::ScreenLocked);
        }
        assert_eq!(c.log().len(), LOG_CAP);
        assert_eq!(c.log()[0].at, 200 - LOG_CAP as u64);
    }

    // ── 断言 ──

    struct FakePower {
        live: Arc<AtomicUsize>,
        fail: bool,
    }
    struct Held(Arc<AtomicUsize>);
    impl PowerAssertion for Held {}
    impl Drop for Held {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }
    impl PowerService for FakePower {
        fn events(&self) -> tokio::sync::broadcast::Receiver<PowerEvent> {
            tokio::sync::broadcast::channel(1).1
        }
        fn prevent_idle_sleep(&self) -> PResult<Box<dyn PowerAssertion>> {
            if self.fail {
                return Err(PlatformError::Unsupported);
            }
            self.live.fetch_add(1, Ordering::SeqCst);
            Ok(Box::new(Held(self.live.clone())))
        }
        fn thermal_state(&self) -> PResult<ThermalState> {
            Ok(ThermalState::Nominal)
        }
        fn network_path(&self) -> PResult<NetworkPath> {
            Err(PlatformError::Unsupported)
        }
    }

    #[test]
    fn power_events_idle_sleep_guard_follows_session_and_config() {
        let live = Arc::new(AtomicUsize::new(0));
        let svc = FakePower {
            live: live.clone(),
            fail: false,
        };
        let mut g = IdleSleepGuard::default();
        assert!(!g.sync(&svc, false, true).unwrap());
        assert_eq!(live.load(Ordering::SeqCst), 0);
        assert!(g.sync(&svc, true, true).unwrap());
        assert!(g.sync(&svc, true, true).unwrap());
        assert_eq!(live.load(Ordering::SeqCst), 1, "不重复获取");
        assert!(!g.sync(&svc, true, false).unwrap(), "配置关闭即释放");
        assert_eq!(live.load(Ordering::SeqCst), 0);
        g.sync(&svc, true, true).unwrap();
        g.sync(&svc, false, true).unwrap();
        assert_eq!(live.load(Ordering::SeqCst), 0, "会话结束释放");
    }

    #[test]
    fn power_events_idle_sleep_guard_acquire_failure_stays_unheld() {
        let svc = FakePower {
            live: Arc::new(AtomicUsize::new(0)),
            fail: true,
        };
        let mut g = IdleSleepGuard::default();
        assert_eq!(g.sync(&svc, true, true), Err(PlatformError::Unsupported));
        assert!(!g.is_held());
    }

    // ── 热状态 ──

    #[test]
    fn power_events_thermal_ladder_escalates_immediately_in_order() {
        let mut t = ThermalGovernor::new(ThermalConfig::default());
        assert_eq!(t.on_state(0, ThermalState::Fair), None, "Fair 不降级");
        let c = t.on_state(1_000, ThermalState::Serious).unwrap();
        assert_eq!(c.degraded, vec![DegradeStep::DraftOff]);
        assert_eq!(
            c.notice,
            Some(Notice::new(E_DEVICE_DEGRADED, NoticeReason::Thermal))
        );
        let c = t.on_state(2_000, ThermalState::Critical).unwrap();
        assert_eq!(c.degraded, vec![DegradeStep::AsrDowngrade]);
        assert_eq!(t.active_steps().len(), 2);
        assert_eq!(
            t.on_state(3_000, ThermalState::Critical),
            None,
            "同档不重复"
        );
    }

    #[test]
    fn power_events_thermal_recovery_needs_2min_stable_and_resets_on_relapse() {
        let mut t = ThermalGovernor::new(ThermalConfig::default());
        t.on_state(0, ThermalState::Serious);
        assert_eq!(t.on_state(10_000, ThermalState::Fair), None);
        assert_eq!(t.tick(129_999), None);
        // 复发：计时作废
        assert_eq!(
            t.on_state(130_000, ThermalState::Serious),
            None,
            "仍在 Serious 档，无变化"
        );
        assert_eq!(t.on_state(140_000, ThermalState::Fair), None);
        assert_eq!(t.tick(259_999), None, "从 140000 重新算 2 分钟");
        let c = t.tick(260_000).unwrap();
        assert_eq!(c.restored, vec![DegradeStep::DraftOff]);
        assert_eq!(c.notice, None);
        assert!(t.active_steps().is_empty());
    }

    #[test]
    fn power_events_thermal_critical_to_serious_restores_only_asr_after_hold() {
        let mut t = ThermalGovernor::new(ThermalConfig::default());
        t.on_state(0, ThermalState::Critical);
        t.on_state(1_000, ThermalState::Serious);
        let c = t.tick(121_000).unwrap();
        assert_eq!(c.restored, vec![DegradeStep::AsrDowngrade]);
        assert_eq!(t.active_steps().len(), 1);
    }

    #[test]
    fn power_events_thermal_adaptive_off_never_degrades_but_reports_state() {
        let mut t = ThermalGovernor::new(ThermalConfig {
            adaptive: false,
            ..Default::default()
        });
        assert_eq!(t.on_state(0, ThermalState::Critical), None);
        assert_eq!(t.state(), ThermalState::Critical);
        assert!(t.active_steps().is_empty());
    }

    // ── 电池 ──

    #[test]
    fn power_events_battery_hint_once_then_rearms_after_plugged_in() {
        let mut b = BatteryPolicy::new(20);
        let ok = PowerSource {
            on_battery: true,
            percent: Some(50),
            low_power_mode: false,
        };
        assert_eq!(b.on_source(ok), None);
        let low = PowerSource {
            percent: Some(19),
            ..ok
        };
        assert_eq!(
            b.on_source(low),
            Some(Notice::info(NoticeReason::SuggestPlugIn))
        );
        assert_eq!(b.on_source(low), None, "只提示一次");
        assert_eq!(
            b.on_source(PowerSource {
                percent: Some(18),
                ..ok
            }),
            None
        );
        let plugged = PowerSource {
            on_battery: false,
            percent: Some(18),
            low_power_mode: false,
        };
        assert_eq!(b.on_source(plugged), None);
        assert!(b.on_source(low).is_some(), "拔电后再低电量重新提示");
        // 20% 不算低；省电模式算
        let mut b2 = BatteryPolicy::new(20);
        assert_eq!(
            b2.on_source(PowerSource {
                percent: Some(20),
                ..ok
            }),
            None
        );
        assert!(b2
            .on_source(PowerSource {
                low_power_mode: true,
                ..ok
            })
            .is_some());
    }

    #[test]
    fn power_events_actions_are_plain_enums_without_payload() {
        let a = PowerAction::Notice(Notice::new(E_DEVICE_DEGRADED, NoticeReason::Thermal));
        assert!(format!("{a:?}").contains("Thermal"));
    }
}
