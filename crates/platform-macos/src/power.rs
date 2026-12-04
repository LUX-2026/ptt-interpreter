//! 电源/睡眠/热状态/网络服务（T-0034/T-0036 平台侧）。
//!
//! 结构：`MacPowerService<S: PowerSys>` 持有纯逻辑（事件通道、观察者生命周期、网络轮询去抖、热状态映射），
//! 系统调用在 `power_sys.rs` 的 `NativePowerSys`（仅 macOS）：
//! - 睡眠/唤醒：`NSWorkspace.notificationCenter` 的 `willSleep/didWake`；
//! - 热状态：`NSProcessInfo.thermalState` + `thermalStateDidChange` 通知；
//! - 防空闲睡眠：`NSProcessInfo.beginActivity(.idleSystemSleepDisabled | .userInitiated)`，RAII 释放；
//! - 网络：`SCNetworkReachability`（0.0.0.0）取在线状态与是否蜂窝；Wi-Fi/有线无法由 flags 区分，统一 `Other`。
//!
//! 观察者在首次调用 `events()` 时才启动（`services()` 构造本身不碰系统）。**真机未验证**，见 README.md「已知限制」。
//! 核心决策逻辑在 `ptt_platform::power_logic`（纯逻辑，已有单测）。

use ptt_platform::{
    NetworkKind, NetworkPath, PResult, PowerAssertion, PowerEvent, PowerService, ThermalState,
    EVENT_CHANNEL_CAP,
};
use std::any::Any;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::broadcast;

/// `NSProcessInfo.ThermalState` 原始值 → 平台枚举（未知值按最严重处理，宁可早降级）。
pub fn thermal_from_raw(raw: i64) -> ThermalState {
    match raw {
        0 => ThermalState::Nominal,
        1 => ThermalState::Fair,
        2 => ThermalState::Serious,
        _ => ThermalState::Critical,
    }
}

/// `SCNetworkReachabilityFlags` 的三个关键位 → 网络路径。
/// 在线 = 可达且不需要先建立连接；Wi-Fi/有线无法由 flags 区分，非蜂窝统一为 `Other`。
pub fn network_from_flags(reachable: bool, connection_required: bool, wwan: bool) -> NetworkPath {
    NetworkPath {
        online: reachable && !connection_required,
        kind: if wwan {
            NetworkKind::Cellular
        } else {
            NetworkKind::Other
        },
    }
}

/// 系统调用面（真实 = `NativePowerSys`，测试 = 假实现）。
pub trait PowerSys: Send + Sync + 'static {
    fn thermal(&self) -> PResult<ThermalState>;
    fn network(&self) -> PResult<NetworkPath>;
    fn begin_assertion(&self) -> PResult<Box<dyn PowerAssertion>>;
    /// 安装睡眠/唤醒/热状态观察者；返回的守卫 drop 时移除观察者。
    fn install_observers(
        &self,
        emit: Arc<dyn Fn(PowerEvent) + Send + Sync>,
    ) -> PResult<Box<dyn Any + Send>>;
}

struct Started {
    _observers: Box<dyn Any + Send>,
    stop: Arc<AtomicBool>,
}

pub struct MacPowerService<S: PowerSys> {
    sys: Arc<S>,
    events: broadcast::Sender<PowerEvent>,
    started: Mutex<Option<Started>>,
    net_poll: Duration,
}

impl<S: PowerSys> MacPowerService<S> {
    pub fn with_sys(sys: S) -> Self {
        Self::with_sys_and_poll(sys, Duration::from_secs(5))
    }
    pub fn with_sys_and_poll(sys: S, net_poll: Duration) -> Self {
        Self {
            sys: Arc::new(sys),
            events: broadcast::channel(EVENT_CHANNEL_CAP).0,
            started: Mutex::new(None),
            net_poll,
        }
    }

    /// 启动观察者与网络轮询（幂等）。失败时返回错误，下次 `events()` 会重试。
    pub fn start(&self) -> PResult<()> {
        let mut g = self
            .started
            .lock()
            .map_err(|_| ptt_platform::PlatformError::Os("power state poisoned".into()))?;
        if g.is_some() {
            return Ok(());
        }
        let tx = self.events.clone();
        let emit: Arc<dyn Fn(PowerEvent) + Send + Sync> = Arc::new(move |e| {
            let _ = tx.send(e);
        });
        let observers = self.sys.install_observers(emit)?;
        let stop = Arc::new(AtomicBool::new(false));
        self.spawn_net_poller(stop.clone());
        *g = Some(Started {
            _observers: observers,
            stop,
        });
        Ok(())
    }

    fn spawn_net_poller(&self, stop: Arc<AtomicBool>) {
        let sys = self.sys.clone();
        let tx = self.events.clone();
        let every = self.net_poll;
        // 线程只持有 Arc<S> 与 Sender；Drop 时置 stop，最迟一个周期后退出。
        let _ = std::thread::Builder::new()
            .name("ptt-net-poll".into())
            .spawn(move || {
                let mut last = sys.network().ok();
                while !stop.load(Ordering::Relaxed) {
                    std::thread::sleep(every);
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    let Ok(now) = sys.network() else { continue };
                    if last != Some(now) {
                        last = Some(now);
                        let _ = tx.send(PowerEvent::NetworkChanged(now));
                    }
                }
            });
    }
}

impl<S: PowerSys> Drop for MacPowerService<S> {
    fn drop(&mut self) {
        if let Ok(g) = self.started.get_mut() {
            if let Some(s) = g.take() {
                s.stop.store(true, Ordering::Relaxed);
            }
        }
    }
}

impl<S: PowerSys> PowerService for MacPowerService<S> {
    fn events(&self) -> broadcast::Receiver<PowerEvent> {
        // 先订阅再启动，避免错过启动瞬间的事件；启动失败不影响订阅（下次再试）。
        let rx = self.events.subscribe();
        if self.start().is_err() {
            // P3-v2-12-3：睡眠/唤醒/热状态观察者没装上 = 这些事件不会来，必须留痕（只记固定标签）；下次 `events()` 会重试。
            tracing::warn!(target: "ptt::platform", "power observers install failed; will retry on next subscribe");
        }
        rx
    }
    fn prevent_idle_sleep(&self) -> PResult<Box<dyn PowerAssertion>> {
        self.sys.begin_assertion()
    }
    fn thermal_state(&self) -> PResult<ThermalState> {
        self.sys.thermal()
    }
    fn network_path(&self) -> PResult<NetworkPath> {
        self.sys.network()
    }
}

#[cfg(target_os = "macos")]
pub type NativePowerService = MacPowerService<crate::power_sys::NativePowerSys>;

#[cfg(target_os = "macos")]
impl NativePowerService {
    pub fn new() -> Self {
        Self::with_sys(crate::power_sys::NativePowerSys)
    }
}
#[cfg(target_os = "macos")]
impl Default for NativePowerService {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ptt_platform::PlatformError;
    use std::sync::atomic::AtomicUsize;

    type Emit = Arc<dyn Fn(PowerEvent) + Send + Sync>;

    struct Held(Arc<AtomicUsize>);
    impl PowerAssertion for Held {}
    impl Drop for Held {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }

    struct Fake {
        net: Mutex<NetworkPath>,
        held: Arc<AtomicUsize>,
        emit: Mutex<Option<Emit>>,
        installs: AtomicUsize,
        fail_install: AtomicBool,
    }
    impl Fake {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                net: Mutex::new(NetworkPath {
                    online: true,
                    kind: NetworkKind::Other,
                }),
                held: Arc::new(AtomicUsize::new(0)),
                emit: Mutex::new(None),
                installs: AtomicUsize::new(0),
                fail_install: AtomicBool::new(false),
            })
        }
    }
    impl PowerSys for Arc<Fake> {
        fn thermal(&self) -> PResult<ThermalState> {
            Ok(ThermalState::Fair)
        }
        fn network(&self) -> PResult<NetworkPath> {
            Ok(*self.net.lock().unwrap())
        }
        fn begin_assertion(&self) -> PResult<Box<dyn PowerAssertion>> {
            self.held.fetch_add(1, Ordering::SeqCst);
            Ok(Box::new(Held(self.held.clone())))
        }
        fn install_observers(
            &self,
            emit: Arc<dyn Fn(PowerEvent) + Send + Sync>,
        ) -> PResult<Box<dyn Any + Send>> {
            if self.fail_install.load(Ordering::SeqCst) {
                return Err(PlatformError::Os("boom".into()));
            }
            self.installs.fetch_add(1, Ordering::SeqCst);
            *self.emit.lock().unwrap() = Some(emit);
            Ok(Box::new(()))
        }
    }

    #[test]
    fn raw_mappings() {
        assert_eq!(thermal_from_raw(0), ThermalState::Nominal);
        assert_eq!(thermal_from_raw(1), ThermalState::Fair);
        assert_eq!(thermal_from_raw(2), ThermalState::Serious);
        assert_eq!(thermal_from_raw(3), ThermalState::Critical);
        assert_eq!(thermal_from_raw(99), ThermalState::Critical);
        assert_eq!(thermal_from_raw(-1), ThermalState::Critical);
        assert!(network_from_flags(true, false, false).online);
        assert!(!network_from_flags(true, true, false).online);
        assert!(!network_from_flags(false, false, false).online);
        assert_eq!(
            network_from_flags(true, false, true).kind,
            NetworkKind::Cellular
        );
    }

    #[test]
    fn assertion_is_raii_and_queries_delegate() {
        let f = Fake::new();
        let p = MacPowerService::with_sys(f.clone());
        assert_eq!(p.thermal_state(), Ok(ThermalState::Fair));
        assert!(p.network_path().unwrap().online);
        let a = p.prevent_idle_sleep().unwrap();
        assert_eq!(f.held.load(Ordering::SeqCst), 1);
        drop(a);
        assert_eq!(f.held.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn observers_start_lazily_once_and_forward_events() {
        let f = Fake::new();
        let p = MacPowerService::with_sys_and_poll(f.clone(), Duration::from_secs(3600));
        assert_eq!(f.installs.load(Ordering::SeqCst), 0, "构造不得触碰系统");
        let mut rx = p.events();
        let _rx2 = p.events();
        assert_eq!(f.installs.load(Ordering::SeqCst), 1);
        let emit = f.emit.lock().unwrap().clone().unwrap();
        emit(PowerEvent::Sleep);
        emit(PowerEvent::Wake);
        assert_eq!(rx.try_recv().unwrap(), PowerEvent::Sleep);
        assert_eq!(rx.try_recv().unwrap(), PowerEvent::Wake);
    }

    #[test]
    fn failed_install_is_retried_on_next_events_call() {
        let f = Fake::new();
        f.fail_install.store(true, Ordering::SeqCst);
        let p = MacPowerService::with_sys_and_poll(f.clone(), Duration::from_secs(3600));
        // 允许丢弃：测试装配返回值不参与断言
        let _ = p.events();
        assert_eq!(f.installs.load(Ordering::SeqCst), 0);
        f.fail_install.store(false, Ordering::SeqCst);
        // 允许丢弃：测试装配返回值不参与断言
        let _ = p.events();
        assert_eq!(f.installs.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn network_poller_emits_only_on_change() {
        let f = Fake::new();
        let p = MacPowerService::with_sys_and_poll(f.clone(), Duration::from_millis(20));
        let mut rx = p.events();
        std::thread::sleep(Duration::from_millis(80));
        assert!(rx.try_recv().is_err(), "无变化不应发事件");
        let off = NetworkPath {
            online: false,
            kind: NetworkKind::Other,
        };
        *f.net.lock().unwrap() = off;
        std::thread::sleep(Duration::from_millis(120));
        assert_eq!(rx.try_recv().unwrap(), PowerEvent::NetworkChanged(off));
        assert!(rx.try_recv().is_err());
    }

    /// 真机：读热状态/网络并拿放防睡眠断言（不弹窗、无副作用）。
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "真机未验证：读取真实系统状态"]
    fn native_reads_real_state() {
        let p = NativePowerService::new();
        assert!(p.thermal_state().is_ok());
        assert!(p.network_path().is_ok());
        let a = p.prevent_idle_sleep().unwrap();
        drop(a);
    }
}
