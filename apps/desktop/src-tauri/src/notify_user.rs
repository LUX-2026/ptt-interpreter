//! 会中“无窗口反馈面”（流程审计 P1-3，spec/ipc/16-windowless-feedback.md）。
//!
//! 字幕窗默认关：会议中用户眼前没有任何本应用的窗口，toast/横幅（只在字幕窗/主窗口）看不到。
//! 需要用户知道的一次性反馈（热键被忽略、麦克风被拔/自动回落、自动修复、翻译接口超时/失效…）统一经本模块分发：
//! **系统通知**（只在“看不到应用窗口”且会议进行中时）：`tauri-plugin-notification`（官方插件，只用 Rust 侧）。
//! 字幕窗可见或主窗口正被使用时不发（应用内已有 toast/横幅）；同一类反馈 [`COOLDOWN_MS`] 内只发一次。
//! 权限克制：只在第一次真要发时才走一次权限检查/请求（macOS 桌面端由系统在首次通知时询问），平时不请求。
//!
//! 纯决策在 [`feedback_of`]、[`decide`]（可单测，不依赖窗口/系统）；系统通知的最后一跳在 [`deliver`]。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use tauri::{AppHandle, Manager, Runtime};

use crate::ipc::Outbound;
use crate::ipc_events::UiOut;

/// 同一类反馈两次系统通知的最小间隔（毫秒）。
pub const COOLDOWN_MS: u64 = 45_000;

/// 值得在“没窗口”时提醒用户的错误码（会让会议里的翻译/朗读停摆或降级的那些）。
pub const NOTIFY_ERROR_CODES: &[&str] = &[
    "E_TR_TIMEOUT",
    "E_TR_AUTH",
    "E_TR_NET",
    "E_TR_QUOTA",
    "E_TR_BREAKER",
    "E_TR_LOCAL_DOWN",
    "E_TR_SERVER",
    // 翻译没配（向导选了“稍后”却开了会）：字幕只有原文、用户没有任何窗口能看到提示，必须告知。
    "E_TR_UNCONFIGURED",
    "E_DEVICE_LOST",
    "E_DRIVER_NOT_LOADED",
    "E_TTS_FAIL",
];

const UNCONFIGURED_CODE: &str = "E_TR_UNCONFIGURED";

/// 一条需要让用户知道的反馈。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Feedback {
    /// 节流键（同键冷却期内不重复发系统通知）。
    pub key: String,
    /// 白话正文（不含识别/译文文本、不含配置值）。
    pub body: String,
    /// 带 [改回] 入口（麦克风自动回落且原设备已回来）。
    pub revert: bool,
    /// 没开会也要发系统通知（用户必须知道：麦克风被换掉、向导没做完）。
    pub always: bool,
}

/// 用户眼前有没有能显示应用内反馈的窗口。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Surfaces {
    /// 字幕窗可见（toast/横幅在它的状态栏）。
    pub overlay_visible: bool,
    /// 主窗口可见**且在前台**（只“可见”但压在会议软件后面不算）。
    pub main_in_front: bool,
}

/// 分发决定。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Delivery {
    pub system_notification: bool,
}

/// 按键节流（上次发系统通知的时刻）。
#[derive(Debug, Default)]
pub struct Throttle {
    last: HashMap<String, u64>,
}

/// 纯决策：这条反馈要不要发系统通知。`meeting_active=false`（没开会）不发通知；
/// `always` 类（麦克风被换掉、向导没做完）不受“会议中”限制——用户该知道。
pub fn decide(
    th: &mut Throttle,
    fb: &Feedback,
    surfaces: Surfaces,
    meeting_active: bool,
    now_ms: u64,
) -> Delivery {
    let in_app_visible = surfaces.overlay_visible || surfaces.main_in_front;
    let wanted = !in_app_visible && (meeting_active || fb.always);
    let cooled = th
        .last
        .get(&fb.key)
        .is_none_or(|t| now_ms.saturating_sub(*t) >= COOLDOWN_MS);
    let system_notification = wanted && cooled;
    if system_notification {
        th.last.insert(fb.key.clone(), now_ms);
    }
    Delivery {
        system_notification,
    }
}

fn t(key: &str) -> String {
    crate::tray::text(key)
}

/// 纯映射：哪些事件需要“无窗口反馈”，文案取 `notify.*` / 既有 `quick.toast.*`。
pub fn feedback_of(ev: &Outbound) -> Option<Feedback> {
    match ev {
        Outbound::Error(e) if NOTIFY_ERROR_CODES.contains(&e.data.code.as_str()) => {
            // 翻译没配：通用文案没说去哪配，换成指向「设置 → 翻译与语言」的白话。
            let body = if e.data.code == UNCONFIGURED_CODE {
                t("notify.tr_unconfigured")
            } else {
                e.data.user_message.clone()
            };
            Some(Feedback {
                key: format!("error.{}", e.data.code),
                body,
                revert: false,
                always: false,
            })
        }
        Outbound::Ui(u) => feedback_of_ui(u),
        _ => None,
    }
}

/// [`feedback_of`] 对 `UiOut` 的部分（`UiOut::emit` 直接调用，覆盖不经 `Outbound` 的路径）。
pub fn feedback_of_ui(u: &UiOut) -> Option<Feedback> {
    match u {
        // 被静音/忙挡住的按键：复用应用内 toast 的同一句白话。
        UiOut::HotkeyBusy(e) => crate::quick::toast_for_ui(u).map(|toast| Feedback {
            key: format!("hotkey_busy.{}", e.data.reason),
            body: toast.text,
            revert: false,
            always: false,
        }),
        // 拔掉设备：只在有设备被移除时提醒（插上新设备不吵）。
        UiOut::DeviceChanged(e) if !e.data.removed.is_empty() => Some(Feedback {
            key: "device_changed.removed".into(),
            body: t("notify.device_removed"),
            revert: false,
            always: false,
        }),
        // 自动修复：只报已完成且有话说的；原设备回来了的回落给 [改回] 提示。
        UiOut::SelftestFix(e) if e.data.done && !e.data.message.trim().is_empty() => {
            let revert = e.data.can_revert == Some(true);
            let body = if revert {
                format!("{} {}", e.data.message, t("notify.revert_hint"))
            } else {
                e.data.message.clone()
            };
            Some(Feedback {
                key: format!("selftest_fix.{}", e.data.id),
                body,
                revert,
                always: revert,
            })
        }
        // WC-7 / WD-2（票 15）：一直说送出失败 → **一次**系统通知「一直说已停，后面的话没有送出去」。
        // 每个失败事件一次（同一句不会重复：进本态即停一直说）；用 `always`，不论是否已开会话都要告知。
        UiOut::SpeakMicState(e) if e.data.state == "failed" => Some(Feedback {
            key: "speak_mic_failed".into(),
            body: t("notify.live_stopped"),
            revert: false,
            always: true,
        }),
        _ => None,
    }
}

fn throttle() -> &'static Mutex<Throttle> {
    static T: OnceLock<Mutex<Throttle>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(Throttle::default()))
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// 对一条事件做无窗口反馈（`emit_outbound` / `UiOut::emit` 调用）。映射不到就什么都不做。
pub fn on_outbound<R: Runtime>(app: &AppHandle<R>, ev: &Outbound) {
    if let Some(fb) = feedback_of(ev) {
        deliver(app, &fb);
    }
}

/// 分发：条件满足时发系统通知。窗口/系统通知的最后一跳，真机项见 README.md「已知限制」。
pub fn deliver<R: Runtime>(app: &AppHandle<R>, fb: &Feedback) {
    let surfaces = Surfaces {
        overlay_visible: crate::overlay_auto::cached_visible(),
        main_in_front: app
            .get_webview_window(crate::windows::WindowKind::Main.spec().label)
            .is_some_and(|w| w.is_visible().unwrap_or(false) && w.is_focused().unwrap_or(false)),
    };
    let meeting = app
        .try_state::<crate::ipc::AppState>()
        .is_some_and(|s| s.meeting_active());
    let d = {
        let mut g = throttle().lock().unwrap_or_else(|e| e.into_inner());
        decide(&mut g, fb, surfaces, meeting, now_ms())
    };
    if d.system_notification {
        // 独立线程发送：mac-notification-sys 在 macOS 26 上有已知卡死（其 issue #81），不能阻塞 emit 线程（引擎事件出口）。
        let (app, body) = (app.clone(), fb.body.clone());
        let spawned = std::thread::Builder::new()
            .name("ptt-notify".into())
            .spawn(move || send_system(&app, &body));
        if let Err(e) = spawned {
            tracing::warn!(target: "ptt::app", err = %e, "spawn notify thread failed");
        }
    }
}

/// 回执落点已由调用方按 GD-2 选成「系统通知」：强制按系统通知发一次（只受同类 45s 节流约束），
/// 不再按当前窗口表面二次抑制。用于人不在场/锁屏自动停记录（GE-2）。
pub fn deliver_presence<R: Runtime>(app: &AppHandle<R>, key: &str, body: &str) {
    let fb = Feedback {
        key: key.into(),
        body: body.into(),
        revert: false,
        always: true,
    };
    let d = {
        let mut g = throttle().lock().unwrap_or_else(|e| e.into_inner());
        // 表面与会议态都不参与：落点已经选定。`always=true` 使 decide 只在节流期内抑制。
        decide(
            &mut g,
            &fb,
            Surfaces {
                overlay_visible: false,
                main_in_front: false,
            },
            false,
            now_ms(),
        )
    };
    if d.system_notification {
        let (app, body) = (app.clone(), body.to_string());
        let spawned = std::thread::Builder::new()
            .name("ptt-notify".into())
            .spawn(move || send_system(&app, &body));
        if let Err(e) = spawned {
            tracing::warn!(target: "ptt::app", err = %e, "spawn notify thread failed");
        }
    }
}

fn send_system<R: Runtime>(app: &AppHandle<R>, body: &str) {
    use tauri_plugin_notification::{NotificationExt, PermissionState};
    let n = app.notification();
    // 权限克制：只在真要发的这一次才问（桌面端该调用恒为已授予、由系统在首次通知时询问；移动端才会真弹）。
    let granted = match n.permission_state() {
        Ok(PermissionState::Granted) => true,
        _ => matches!(n.request_permission(), Ok(PermissionState::Granted)),
    };
    if !granted {
        // 通知被系统拒了：记下来，界面（设备状态页）据此给一次「通知没开 · 去系统设置打开」。
        // 只在真被拒时置位，不发任何额外通知、不重复打扰。
        DENIED.store(true, Ordering::Relaxed);
        tracing::info!(target: "ptt::app", "system notification permission denied");
        return;
    }
    DENIED.store(false, Ordering::Relaxed);
    if let Err(e) = n.builder().title(t("notify.title")).body(body).show() {
        tracing::warn!(target: "ptt::app", err = %e, "system notification failed");
    }
}

/// 系统通知权限是否真的被拒过（`send_system` 唯一置位点）。界面打开设备状态页时读它。
static DENIED: AtomicBool = AtomicBool::new(false);

/// 通知权限是否被拒；只在一次真实发送发现未授权后为真。
pub fn permission_denied() -> bool {
    DENIED.load(Ordering::Relaxed)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn fb(key: &str, always: bool) -> Feedback {
        Feedback {
            key: key.into(),
            body: "x".into(),
            revert: false,
            always,
        }
    }
    const HIDDEN: Surfaces = Surfaces {
        overlay_visible: false,
        main_in_front: false,
    };

    #[test]
    fn no_window_in_a_meeting_gets_a_system_notification_once_per_cooldown() {
        let mut th = Throttle::default();
        let a = decide(&mut th, &fb("k", false), HIDDEN, true, 1_000);
        assert!(a.system_notification);
        let b = decide(
            &mut th,
            &fb("k", false),
            HIDDEN,
            true,
            1_000 + COOLDOWN_MS - 1,
        );
        assert!(!b.system_notification, "冷却内不重复发");
        let c = decide(&mut th, &fb("k", false), HIDDEN, true, 1_000 + COOLDOWN_MS);
        assert!(c.system_notification, "冷却过后再发");
        let d = decide(&mut th, &fb("other", false), HIDDEN, true, 1_001);
        assert!(d.system_notification, "不同类互不影响");
    }

    #[test]
    fn visible_in_app_surface_suppresses_the_system_notification() {
        let mut th = Throttle::default();
        for s in [
            Surfaces {
                overlay_visible: true,
                main_in_front: false,
            },
            Surfaces {
                overlay_visible: false,
                main_in_front: true,
            },
        ] {
            assert!(!decide(&mut th, &fb("k", false), s, true, 5).system_notification);
        }
    }

    #[test]
    fn outside_a_meeting_only_the_always_case_notifies() {
        let mut th = Throttle::default();
        assert!(!decide(&mut th, &fb("a", false), HIDDEN, false, 1).system_notification);
        assert!(decide(&mut th, &fb("b", true), HIDDEN, false, 1).system_notification);
    }

    fn mic_event(state: &str) -> crate::ipc_events::UiOut {
        crate::ipc_events::speak_mic_state_event(
            crate::ipc_events::Env {
                seq: 1,
                chain: crate::ipc::ChainTag::Speak,
                gen: 0,
                ts: 0,
            },
            state,
        )
    }

    #[test]
    fn live_send_failure_is_the_one_designated_notification() {
        // WC-7 / WD-2：只有 `failed` 触发「一直说已停，后面的话没有送出去」，且不依赖“会议中”判定。
        let fb = feedback_of_ui(&mic_event("failed")).expect("送不出去要通知");
        assert_eq!(fb.body, "一直说已停，后面的话没有送出去");
        assert!(fb.always, "用户可能没开『在会中』检测，但话确实没送出去");
        assert_eq!(fb.key, "speak_mic_failed");
        // 降级 / 半句丢弃 / 重开都不弹系统通知（条上事实与图标留痕承担）。
        for s in ["fallback", "half_discarded", "live"] {
            assert!(
                feedback_of_ui(&mic_event(s)).is_none(),
                "{s} 不该弹系统通知"
            );
        }
    }

    #[test]
    fn unconfigured_translation_is_a_meeting_breaking_code() {
        assert!(NOTIFY_ERROR_CODES.contains(&UNCONFIGURED_CODE));
    }

    #[test]
    fn error_filter_picks_meeting_breaking_codes_only() {
        for c in ["E_TR_TIMEOUT", "E_TR_AUTH", "E_DEVICE_LOST"] {
            assert!(NOTIFY_ERROR_CODES.contains(&c));
        }
        for c in ["E_ASR_EMPTY", "E_REC_TOO_LONG", "E_INTERNAL"] {
            assert!(
                !NOTIFY_ERROR_CODES.contains(&c),
                "{c} 是即时、字幕/面板内就能看到的，不打扰"
            );
        }
    }
}
