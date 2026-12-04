//! `PermissionManager` 的 macOS 实现：`state`/`verify` 只做 preflight 查询，**不自绘、不主动弹授权窗**；
//! [`PermissionManager::request`] 允许**触发一次**系统授权请求（WA-4，2026-11-11 裁定），其余行为不变。
//!
//! - 麦克风：`AVAudioApplication.recordPermission`（macOS 14+）；
//! - 辅助功能：`AXIsProcessTrusted`（无选项版，不弹窗）；系统只给 是/否，否 → `NeedsSystemSettings`；
//! - 输入监控：`IOHIDCheckAccess(ListenEvent)`（0=已授权，非 0=未授权，不弹窗）。对 ListenEvent，返回值 1
//!   同时覆盖“用户关掉”与“从未询问”，无法区分；输入监控也没有拒绝弹窗（用户只在列表里开关），所以未授权
//!   一律表达为 `NotDetermined`（→ `request` 的 `IOHIDRequestAccess` 才会把 app 注册进列表）；
//! - 系统音频录制：`probe_system_audio(.., Passive)`（私有 `TCCAccessPreflight`，不可用时 `NotDetermined`，不建 tap）。
//!
//! `request` 语义（`spec/platform-abstraction/04-addenda-b.md` WA-4）：`Granted`/`Denied`/`NeedsSystemSettings`
//! 直接返回当前状态（被拒后系统也不会再弹）；`NotDetermined` 才调用一次系统 API（麦克风授权框、输入监控
//! `IOHIDRequestAccess`、系统音频建一次 tap）把 app 加进系统授权列表；**仍不得自绘授权窗口**。
//! 输入监控未授权时读到的就是 `NotDetermined`，所以每次「去授权」都会调一次 `IOHIDRequestAccess`——它只负责
//! 把 app 注册进列表（幂等），系统不会弹窗；注册后仍需用户去列表里打开开关（见 `follow_up_after_request`）。
//! 状态变化事件：首次 `events()` 起启动轮询线程（默认 2s），差异经 [`diff_perm_states`] 产出 `PermEvent::Changed`。
//! **真机未验证**，见 README.md「已知限制」。

use ptt_platform::{
    probe_system_audio, PResult, PermEvent, PermKind, PermState, PermissionManager, PlatformError,
    ProbeMode, SystemAudioPermProbe, EVENT_CHANNEL_CAP,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::broadcast;

pub const ALL_PERMS: [PermKind; 4] = [
    PermKind::Microphone,
    PermKind::SystemAudio,
    PermKind::InputMonitoring,
    PermKind::Accessibility,
];

/// 系统设置“声音 → 输出”面板的 URL（N-290）。`?output` 显式选中输出标签页（实测 macOS 26.7.3）。
pub const SOUND_SETTINGS_URL: &str =
    "x-apple.systempreferences:com.apple.Sound-Settings.extension?output";

/// 系统设置“声音 → 输入”面板的 URL（系统默认输入被设成虚拟设备时的出路）。`?input` 显式选中输入标签页。
pub const SOUND_INPUT_SETTINGS_URL: &str =
    "x-apple.systempreferences:com.apple.Sound-Settings.extension?input";

/// 系统设置“通知”面板的 URL（N-1173：系统通知被拒后的出路）。
pub const NOTIFICATION_SETTINGS_URL: &str =
    "x-apple.systempreferences:com.apple.Notifications-Settings.extension";

/// 系统设置“隐私与安全性”对应面板的 URL。
pub fn settings_url(k: PermKind) -> &'static str {
    match k {
        PermKind::Microphone => {
            "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone"
        }
        PermKind::SystemAudio => {
            "x-apple.systempreferences:com.apple.preference.security?Privacy_AudioCapture"
        }
        PermKind::InputMonitoring => {
            "x-apple.systempreferences:com.apple.preference.security?Privacy_ListenEvent"
        }
        PermKind::Accessibility => {
            "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
        }
    }
}

/// 麦克风 `recordPermission` 原始码（FourCC：'undt'/'deny'/'grnt'）→ 状态。
pub fn mic_from_raw(raw: i64) -> PermState {
    match raw {
        0x6772_6e74 => PermState::Granted,
        0x6465_6e79 => PermState::Denied,
        _ => PermState::NotDetermined, // 'undt' 与未知值
    }
}

/// `IOHIDCheckAccess` 返回值 → 状态。只有 0 是已授权；1 对 ListenEvent 同时表示“用户关掉”和“从未询问”
/// （无法区分，且没有拒绝弹窗），其他值也不是确定结论 → 一律 `NotDetermined`。
pub fn hid_from_raw(raw: u32) -> PermState {
    match raw {
        0 => PermState::Granted,
        _ => PermState::NotDetermined,
    }
}

pub fn ax_from_trusted(trusted: bool) -> PermState {
    if trusted {
        PermState::Granted
    } else {
        PermState::NeedsSystemSettings
    }
}

/// 两次快照的差异 → 变化事件。
pub fn diff_perm_states(
    old: &[(PermKind, PermState)],
    new: &[(PermKind, PermState)],
) -> Vec<PermEvent> {
    new.iter()
        .filter(|(k, s)| {
            old.iter()
                .find(|(ok, _)| ok == k)
                .is_none_or(|(_, os)| os != s)
        })
        .map(|(k, s)| PermEvent::Changed(*k, *s))
        .collect()
}

/// 系统调用面（真实 = `NativePermSys`，测试 = 假实现）。
pub trait PermSys: Send + Sync + 'static {
    fn microphone(&self) -> PermState;
    fn accessibility(&self) -> PermState;
    fn input_monitoring(&self) -> PermState;
    fn open_url(&self, url: &str) -> PResult<()>;
    /// 触发一次系统授权请求（WA-4）；默认不触发，按权限种类返回当前状态。
    /// 真实实现（`perms_sys.rs`）在 `NotDetermined` 时调系统 API；已拒绝/已授权由 `MacPermissionManager`
    /// 提前短路，不会重复弹窗。
    fn request(&self, k: PermKind) -> PermState {
        match k {
            PermKind::Microphone => self.microphone(),
            PermKind::Accessibility => self.accessibility(),
            PermKind::InputMonitoring => self.input_monitoring(),
            // 系统音频由 `MacPermissionManager` 经 `SystemAudioPermProbe` 触发（建 tap），不到这里。
            PermKind::SystemAudio => PermState::NotDetermined,
        }
    }
}

struct Poller {
    stop: Arc<AtomicBool>,
}

pub struct MacPermissionManager<S: PermSys, P: SystemAudioPermProbe + 'static> {
    sys: Arc<S>,
    probe: Arc<P>,
    events: broadcast::Sender<PermEvent>,
    poller: Mutex<Option<Poller>>,
    interval: Duration,
    /// 上次真实探测的时刻（探测没见到数据时 8 秒内不重复）。
    verify_cache: Mutex<Option<std::time::Instant>>,
}

const VERIFY_NEGATIVE_TTL: Duration = Duration::from_secs(8);

impl<S: PermSys, P: SystemAudioPermProbe + 'static> MacPermissionManager<S, P> {
    pub fn new(sys: S, probe: P) -> Self {
        Self::with_interval(sys, probe, Duration::from_secs(2))
    }
    pub fn with_interval(sys: S, probe: P, interval: Duration) -> Self {
        Self {
            sys: Arc::new(sys),
            probe: Arc::new(probe),
            events: broadcast::channel(EVENT_CHANNEL_CAP).0,
            poller: Mutex::new(None),
            interval,
            verify_cache: Mutex::new(None),
        }
    }

    fn snapshot_of(sys: &S, probe: &P) -> Vec<(PermKind, PermState)> {
        ALL_PERMS
            .iter()
            .map(|k| (*k, Self::state_of(sys, probe, *k)))
            .collect()
    }

    fn state_of(sys: &S, probe: &P, k: PermKind) -> PermState {
        match k {
            PermKind::Microphone => sys.microphone(),
            PermKind::Accessibility => sys.accessibility(),
            PermKind::InputMonitoring => sys.input_monitoring(),
            // 采集已在收真实数据 = 已授权（私有预检陈旧/条目对不上时也成立）。
            PermKind::SystemAudio => match probe_system_audio(probe, ProbeMode::Passive) {
                PermState::Granted => PermState::Granted,
                _ if probe.live_signal_seen() => PermState::Granted,
                other => other,
            },
        }
    }

    fn ensure_poller(&self) {
        let Ok(mut g) = self.poller.lock() else {
            return;
        };
        if g.is_some() {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let (sys, probe, tx, every, stop2) = (
            self.sys.clone(),
            self.probe.clone(),
            self.events.clone(),
            self.interval,
            stop.clone(),
        );
        let spawned = std::thread::Builder::new()
            .name("ptt-perm-poll".into())
            .spawn(move || {
                let mut last = Self::snapshot_of(&sys, &probe);
                while !stop2.load(Ordering::Relaxed) {
                    std::thread::sleep(every);
                    if stop2.load(Ordering::Relaxed) {
                        break;
                    }
                    let now = Self::snapshot_of(&sys, &probe);
                    for ev in diff_perm_states(&last, &now) {
                        let _ = tx.send(ev);
                    }
                    last = now;
                }
            });
        if spawned.is_ok() {
            *g = Some(Poller { stop });
        }
    }
}

impl<S: PermSys, P: SystemAudioPermProbe + 'static> Drop for MacPermissionManager<S, P> {
    fn drop(&mut self) {
        if let Ok(g) = self.poller.get_mut() {
            if let Some(p) = g.take() {
                p.stop.store(true, Ordering::Relaxed);
            }
        }
    }
}

impl<S: PermSys, P: SystemAudioPermProbe + 'static> PermissionManager
    for MacPermissionManager<S, P>
{
    fn state(&self, k: PermKind) -> PermState {
        Self::state_of(&self.sys, &self.probe, k)
    }
    /// 触发一次系统授权请求（WA-4）：只有 `NotDetermined` 才弹；`Granted`/`Denied`/`NeedsSystemSettings`
    /// 直接返回当前状态（被拒后系统不会重复弹窗，UI 退化为 `open_settings`）。
    fn request(&self, k: PermKind) -> PResult<PermState> {
        let st = Self::state_of(&self.sys, &self.probe, k);
        if matches!(
            st,
            PermState::Granted
                | PermState::Denied
                | PermState::NeedsSystemSettings
                | PermState::NotApplicable
        ) {
            return Ok(st);
        }
        if k == PermKind::SystemAudio {
            // 建一次 tap 会把 app 加进系统授权列表（无权限时系统弹窗）；结果以真实探测为准。
            return Ok(match self.probe.try_create_tap() {
                Ok(_) => Self::state_of(&self.sys, &self.probe, k),
                Err(PlatformError::PermissionDenied(_)) => PermState::Denied,
                Err(_) => st,
            });
        }
        Ok(self.sys.request(k))
    }
    /// 系统声音：被动判定不是已授权时做一次**真实探测**（建 tap 拉流，见非零样本 = 已授权）；
    /// 连续的失败结果缓存 8 秒，避免界面反复点“重新检查”时一直建 tap。
    fn verify(&self, k: PermKind) -> PermState {
        let st = self.state(k);
        if k != PermKind::SystemAudio || st == PermState::Granted {
            return st;
        }
        if let Ok(mut g) = self.verify_cache.lock() {
            if let Some(t) = *g {
                if t.elapsed() < VERIFY_NEGATIVE_TTL {
                    return st;
                }
            }
            *g = Some(std::time::Instant::now());
        }
        ptt_platform::verify_system_audio(&*self.probe, st)
    }
    fn open_settings(&self, k: PermKind) -> PResult<()> {
        self.sys.open_url(settings_url(k))
    }
    fn open_sound_output_settings(&self) -> PResult<()> {
        self.sys.open_url(SOUND_SETTINGS_URL)
    }
    fn open_sound_input_settings(&self) -> PResult<()> {
        self.sys.open_url(SOUND_INPUT_SETTINGS_URL)
    }
    fn open_notification_settings(&self) -> PResult<()> {
        self.sys.open_url(NOTIFICATION_SETTINGS_URL)
    }
    fn events(&self) -> broadcast::Receiver<PermEvent> {
        let rx = self.events.subscribe();
        self.ensure_poller();
        rx
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ptt_platform::{PlatformError, TapProbe, TccPreflight};
    use std::sync::atomic::AtomicUsize;

    struct FakeSys {
        mic: Mutex<PermState>,
        opened: Mutex<Vec<String>>,
    }
    impl PermSys for Arc<FakeSys> {
        fn microphone(&self) -> PermState {
            *self.mic.lock().unwrap()
        }
        fn accessibility(&self) -> PermState {
            PermState::NeedsSystemSettings
        }
        fn input_monitoring(&self) -> PermState {
            PermState::Granted
        }
        fn open_url(&self, url: &str) -> PResult<()> {
            self.opened.lock().unwrap().push(url.into());
            Ok(())
        }
    }
    struct FakeProbe {
        pre: TccPreflight,
        tap_calls: Arc<AtomicUsize>,
    }
    impl SystemAudioPermProbe for FakeProbe {
        fn preflight(&self) -> TccPreflight {
            self.pre
        }
        fn try_create_tap(&self) -> PResult<TapProbe> {
            self.tap_calls.fetch_add(1, Ordering::SeqCst);
            Err(PlatformError::DeviceLost)
        }
    }
    fn mgr(
        pre: TccPreflight,
        interval: Duration,
    ) -> (
        MacPermissionManager<Arc<FakeSys>, FakeProbe>,
        Arc<FakeSys>,
        Arc<AtomicUsize>,
    ) {
        let sys = Arc::new(FakeSys {
            mic: Mutex::new(PermState::NotDetermined),
            opened: Mutex::new(Vec::new()),
        });
        let taps = Arc::new(AtomicUsize::new(0));
        let m = MacPermissionManager::with_interval(
            sys.clone(),
            FakeProbe {
                pre,
                tap_calls: taps.clone(),
            },
            interval,
        );
        (m, sys, taps)
    }

    #[test]
    fn raw_mappings() {
        assert_eq!(mic_from_raw(0x6772_6e74), PermState::Granted);
        assert_eq!(mic_from_raw(0x6465_6e79), PermState::Denied);
        assert_eq!(mic_from_raw(0x756e_6474), PermState::NotDetermined);
        assert_eq!(mic_from_raw(7), PermState::NotDetermined);
        assert_eq!(hid_from_raw(0), PermState::Granted);
        // 1 同时是“用户关掉”和“从未询问”，不能断言被拒。
        assert_eq!(hid_from_raw(1), PermState::NotDetermined);
        assert_eq!(hid_from_raw(2), PermState::NotDetermined);
        assert_eq!(hid_from_raw(u32::MAX), PermState::NotDetermined);
        assert_eq!(ax_from_trusted(true), PermState::Granted);
        assert_eq!(ax_from_trusted(false), PermState::NeedsSystemSettings);
    }

    #[test]
    fn urls_are_distinct_system_settings_panes() {
        let urls: std::collections::HashSet<_> =
            ALL_PERMS.iter().map(|k| settings_url(*k)).collect();
        assert_eq!(urls.len(), 4);
        assert!(urls
            .iter()
            .all(|u| u.starts_with("x-apple.systempreferences:")));
    }

    #[test]
    fn state_never_creates_a_tap_and_request_of_mic_does_not_touch_system_audio() {
        let (m, _, taps) = mgr(TccPreflight::Unavailable, Duration::from_secs(3600));
        assert_eq!(m.state(PermKind::SystemAudio), PermState::NotDetermined);
        assert_eq!(
            m.state(PermKind::Accessibility),
            PermState::NeedsSystemSettings
        );
        assert_eq!(m.state(PermKind::InputMonitoring), PermState::Granted);
        assert_eq!(
            m.request(PermKind::Microphone),
            Ok(PermState::NotDetermined)
        );
        assert_eq!(
            taps.load(Ordering::SeqCst),
            0,
            "被动预检不得建 tap（会弹窗）"
        );
        let (g, _, _) = mgr(TccPreflight::Granted, Duration::from_secs(3600));
        assert_eq!(g.state(PermKind::SystemAudio), PermState::Granted);
    }

    #[test]
    fn request_triggers_system_prompt_once_when_not_determined_and_degrades_when_denied() {
        struct Sys {
            mic: Mutex<PermState>,
            calls: Arc<AtomicUsize>,
        }
        impl PermSys for Arc<Sys> {
            fn microphone(&self) -> PermState {
                *self.mic.lock().unwrap()
            }
            fn accessibility(&self) -> PermState {
                PermState::NeedsSystemSettings
            }
            fn input_monitoring(&self) -> PermState {
                PermState::Granted
            }
            fn open_url(&self, _: &str) -> PResult<()> {
                Ok(())
            }
            fn request(&self, k: PermKind) -> PermState {
                self.calls.fetch_add(1, Ordering::SeqCst);
                let next = if k == PermKind::Microphone {
                    PermState::Granted
                } else {
                    self.microphone()
                };
                *self.mic.lock().unwrap() = next;
                next
            }
        }
        let calls = Arc::new(AtomicUsize::new(0));
        let sys = Arc::new(Sys {
            mic: Mutex::new(PermState::NotDetermined),
            calls: calls.clone(),
        });
        let probe = FakeProbe {
            pre: TccPreflight::Granted,
            tap_calls: Arc::new(AtomicUsize::new(0)),
        };
        let m = MacPermissionManager::new(sys.clone(), probe);
        // 未决定 → 触发一次系统授权请求，返回请求结果。
        assert_eq!(m.request(PermKind::Microphone), Ok(PermState::Granted));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        // 已授权 → 不再触发（UI 不会重复弹窗）。
        assert_eq!(m.request(PermKind::Microphone), Ok(PermState::Granted));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        // 已拒绝 → 不再触发，UI 据此退化为打开系统设置。
        *sys.mic.lock().unwrap() = PermState::Denied;
        assert_eq!(m.request(PermKind::Microphone), Ok(PermState::Denied));
        assert_eq!(calls.load(Ordering::SeqCst), 1, "被拒后不得重复请求");
    }

    #[test]
    fn input_monitoring_not_granted_request_registers_app_then_short_circuits() {
        struct Sys {
            im: Mutex<PermState>,
            calls: Arc<AtomicUsize>,
        }
        impl PermSys for Arc<Sys> {
            fn microphone(&self) -> PermState {
                PermState::Granted
            }
            fn accessibility(&self) -> PermState {
                PermState::NeedsSystemSettings
            }
            fn input_monitoring(&self) -> PermState {
                *self.im.lock().unwrap()
            }
            fn open_url(&self, _: &str) -> PResult<()> {
                Ok(())
            }
            fn request(&self, _: PermKind) -> PermState {
                self.calls.fetch_add(1, Ordering::SeqCst);
                self.input_monitoring()
            }
        }
        let calls = Arc::new(AtomicUsize::new(0));
        let sys = Arc::new(Sys {
            im: Mutex::new(PermState::NotDetermined),
            calls: calls.clone(),
        });
        let m = MacPermissionManager::new(
            sys.clone(),
            FakeProbe {
                pre: TccPreflight::Granted,
                tap_calls: Arc::new(AtomicUsize::new(0)),
            },
        );
        // 未授权 → 走到 PermSys::request（真实实现调 IOHIDRequestAccess 把 app 注册进列表）。
        assert_eq!(
            m.request(PermKind::InputMonitoring),
            Ok(PermState::NotDetermined)
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        // 已授权 → 直接返回，不再请求。
        *sys.im.lock().unwrap() = PermState::Granted;
        assert_eq!(m.request(PermKind::InputMonitoring), Ok(PermState::Granted));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn request_system_audio_creates_one_tap_only_when_not_determined() {
        let (m, _, taps) = mgr(TccPreflight::NotDetermined, Duration::from_secs(3600));
        // 未决定：建一次 tap 触发系统授权请求（结果仍可能是未决定，直到有真实数据）。
        assert_eq!(
            m.request(PermKind::SystemAudio),
            Ok(PermState::NotDetermined)
        );
        assert_eq!(taps.load(Ordering::SeqCst), 1);
        // 已拒绝：不重复建 tap。
        let (d, _, taps2) = mgr(TccPreflight::Denied, Duration::from_secs(3600));
        assert_eq!(d.request(PermKind::SystemAudio), Ok(PermState::Denied));
        assert_eq!(taps2.load(Ordering::SeqCst), 0);
        // 已授权：直接返回，不建 tap。
        let (g, _, taps3) = mgr(TccPreflight::Granted, Duration::from_secs(3600));
        assert_eq!(g.request(PermKind::SystemAudio), Ok(PermState::Granted));
        assert_eq!(taps3.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn open_settings_uses_matching_url() {
        let (m, sys, _) = mgr(TccPreflight::Denied, Duration::from_secs(3600));
        m.open_settings(PermKind::Accessibility).unwrap();
        assert_eq!(
            sys.opened.lock().unwrap().as_slice(),
            [settings_url(PermKind::Accessibility)]
        );
    }

    #[test]
    fn open_sound_output_settings_opens_the_sound_pane() {
        let (m, sys, _) = mgr(TccPreflight::Denied, Duration::from_secs(3600));
        m.open_sound_output_settings().unwrap();
        assert_eq!(sys.opened.lock().unwrap().as_slice(), [SOUND_SETTINGS_URL]);
    }

    #[test]
    fn open_sound_input_settings_opens_the_sound_pane_input_tab() {
        let (m, sys, _) = mgr(TccPreflight::Denied, Duration::from_secs(3600));
        m.open_sound_input_settings().unwrap();
        assert_eq!(
            sys.opened.lock().unwrap().as_slice(),
            [SOUND_INPUT_SETTINGS_URL]
        );
    }

    #[test]
    fn open_notification_settings_opens_the_notifications_pane() {
        let (m, sys, _) = mgr(TccPreflight::Denied, Duration::from_secs(3600));
        m.open_notification_settings().unwrap();
        assert_eq!(
            sys.opened.lock().unwrap().as_slice(),
            [NOTIFICATION_SETTINGS_URL]
        );
    }

    #[test]
    fn diff_reports_only_changes() {
        let a = [
            (PermKind::Microphone, PermState::NotDetermined),
            (PermKind::Accessibility, PermState::Granted),
        ];
        let b = [
            (PermKind::Microphone, PermState::Granted),
            (PermKind::Accessibility, PermState::Granted),
        ];
        assert_eq!(
            diff_perm_states(&a, &b),
            vec![PermEvent::Changed(PermKind::Microphone, PermState::Granted)]
        );
        assert!(diff_perm_states(&b, &b).is_empty());
        assert_eq!(diff_perm_states(&[], &b).len(), 2);
    }

    #[test]
    fn poller_emits_change_events() {
        let (m, sys, _) = mgr(TccPreflight::Granted, Duration::from_millis(20));
        let mut rx = m.events();
        std::thread::sleep(Duration::from_millis(60));
        assert!(rx.try_recv().is_err());
        *sys.mic.lock().unwrap() = PermState::Granted;
        // Wait for the poller to observe the change instead of assuming it runs within a fixed
        // 120 ms: on a loaded CI runner the poll thread can be scheduled late. The event must
        // still arrive, so a poller that never emits keeps failing after the deadline.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let got = loop {
            match rx.try_recv() {
                Ok(ev) => break ev,
                Err(_) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(e) => panic!("no permission change event within 5 s: {e:?}"),
            }
        };
        assert_eq!(
            got,
            PermEvent::Changed(PermKind::Microphone, PermState::Granted)
        );
    }

    /// 真机：四项权限 preflight 读取，不得弹窗。
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "真机未验证：读取真实 TCC 状态"]
    fn native_preflight_reads_without_prompt() {
        let m = crate::native_permission_manager();
        for k in ALL_PERMS {
            let s = m.state(k);
            assert_ne!(s, PermState::NotApplicable, "{k:?}");
        }
    }

    /// 回归（用户真机：系统设置里同传箱的开关已开，向导仍显示“允许”）：私有预检说“没授权/未询问”时，
    /// “重新检查”（verify）以真实探测为准——数据真的在来就是已授权；没见到数据保持原结论，且 8 秒内不重复建 tap。
    #[test]
    fn verify_trusts_real_signal_over_stale_preflight_and_caches_misses() {
        struct P {
            signal: bool,
            verifies: Arc<AtomicUsize>,
        }
        impl SystemAudioPermProbe for P {
            fn preflight(&self) -> TccPreflight {
                TccPreflight::NotDetermined
            }
            fn try_create_tap(&self) -> PResult<TapProbe> {
                Ok(TapProbe::Unverified)
            }
            fn verify_signal(&self) -> bool {
                self.verifies.fetch_add(1, Ordering::SeqCst);
                self.signal
            }
        }
        let sys = || {
            Arc::new(FakeSys {
                mic: Mutex::new(PermState::NotDetermined),
                opened: Mutex::new(Vec::new()),
            })
        };
        let n = Arc::new(AtomicUsize::new(0));
        let yes = MacPermissionManager::new(
            sys(),
            P {
                signal: true,
                verifies: n.clone(),
            },
        );
        assert_eq!(yes.state(PermKind::SystemAudio), PermState::NotDetermined);
        assert_eq!(yes.verify(PermKind::SystemAudio), PermState::Granted);
        // 麦克风等其他权限不做真实探测。
        assert_eq!(yes.verify(PermKind::Microphone), PermState::NotDetermined);
        assert_eq!(n.load(Ordering::SeqCst), 1);

        let n2 = Arc::new(AtomicUsize::new(0));
        let no = MacPermissionManager::new(
            sys(),
            P {
                signal: false,
                verifies: n2.clone(),
            },
        );
        assert_eq!(no.verify(PermKind::SystemAudio), PermState::NotDetermined);
        assert_eq!(no.verify(PermKind::SystemAudio), PermState::NotDetermined);
        assert_eq!(
            n2.load(Ordering::SeqCst),
            1,
            "没见到数据的结果缓存，不反复建 tap"
        );
    }
}
