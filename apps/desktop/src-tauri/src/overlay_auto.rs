//! 字幕窗显隐 = 用户习惯，持久记录（F1，D57 修订；默认值 2026-11-07 起为开，见 EXEC-PLAN 2-2）。
//!
//! 唯一事实来源是配置 `subtitle.enabled`（新装默认 true：开会自动出字幕、零配置；设置→字幕「显示字幕」、悬浮球右键「显示字幕/关闭字幕」、
//! ⌃⌥S、托盘、字幕窗 ✕ 都读写它，重启后沿用）。字幕窗对象启动即建但**默认隐藏**，本模块负责两件事：
//! 1. 自动显示：旁听出现字幕（`subtitle_draft/final`）时，若 `subtitle.enabled` 开着、向导已完成、窗口当前不可见 → 显示（只 `show()`，不抢焦点，F4）；
//! 2. 记住选择：字幕窗每次显示/隐藏之后（`overlay_visibility_changed`），把可见状态写回 `subtitle.enabled`
//!    （✕ = 关闭并记住；⌃⌥S/托盘/球显示 = 开启并记住）。设置页关掉开关时，后端隐藏窗口（见 `ipc_settings::after_change`）。
//!
//! 3. 可见标志缓存（P3-1）：`on_subtitle` 每条草稿都会调用，不能每次都向主线程同步查窗口；可见性只在显隐入口
//!    （`overlay_visibility_changed`）里刷新到 [`cached_visible`]；
//! 4. 临时显示（P1-2）：预告语询问（`disclosure_ask`）要用户看得到——字幕窗隐藏时后端先无焦点显示它，
//!    **不改持久键** `subtitle.enabled`（[`TEMP_SHOWN`] 期间 `note_visibility` 不写回）；用户回答或超时后，
//!    若 `subtitle.enabled` 仍为 false 就收起。
//!
//! 纯决策在 [`should_auto_show`]、[`enabled_patch`]、[`ask_needs_temp_show`]、[`release_should_hide`]（可单测）。

use std::sync::atomic::{AtomicBool, Ordering};

use ptt_core::Config;

/// 字幕窗当前是否可见（缓存；由显隐入口维护，见模块说明 3）。窗口启动即建且默认隐藏。
static VISIBLE: AtomicBool = AtomicBool::new(false);
/// 字幕窗正处于“为询问临时显示”状态（见模块说明 4）。
static TEMP_SHOWN: AtomicBool = AtomicBool::new(false);

/// 询问超时未答复就收起临时显示的字幕窗（毫秒）。
pub const ASK_TEMP_SHOW_TIMEOUT_MS: u64 = 90_000;

/// 首次因系统声音自动出窗的一次性轻提示（WB-12）：raw 事件，窗口收到后显示一次固定串。
pub const AUTO_CAPTION_HINT_EVENT: &str = "overlay_auto_caption_hint";

pub fn cached_visible() -> bool {
    VISIBLE.load(Ordering::Relaxed)
}

pub fn set_cached_visible(v: bool) {
    VISIBLE.store(v, Ordering::Relaxed);
}

/// 启动时登记应用句柄：`disclosure_answer` 命令（集成测试用 mock 应用直接调用，签名里不带 `AppHandle`）经它收起临时显示的字幕窗。
static APP: std::sync::OnceLock<tauri::AppHandle> = std::sync::OnceLock::new();

pub fn install(app: &tauri::AppHandle) {
    let _ = APP.set(app.clone());
}

/// 同 [`release_temp_show`]，用 [`install`] 登记的句柄；未登记（测试）时什么都不做。
pub fn release_temp_show_installed() {
    if let Some(app) = APP.get() {
        release_temp_show(app);
    }
}

pub fn temp_shown() -> bool {
    TEMP_SHOWN.load(Ordering::Relaxed)
}

pub fn clear_temp_shown() {
    TEMP_SHOWN.store(false, Ordering::Relaxed);
}

/// 发出预告语询问时：窗口不可见就必须先显示（用户看不到的询问等于没问）。
pub fn ask_needs_temp_show(visible: bool) -> bool {
    !visible
}

/// 询问卡显示失败时的降级反馈：`always`（不限会议中——询问只在会议里发，但用户必须知道）、独立节流键。
pub fn ask_unseen_feedback() -> crate::notify_user::Feedback {
    crate::notify_user::Feedback {
        key: "disclosure_ask.unseen".into(),
        body: crate::tray::text("notify.disclosure_ask_unseen"),
        revert: false,
        always: true,
    }
}

/// 临时显示后：回答/超时是否要收起——只有“确是临时显示的、持久开关仍关着、窗口还开着”才收；
/// 用户期间在球/设置里把字幕开了（`enabled=true`）就保留。
pub fn release_should_hide(temp: bool, enabled: bool, visible: bool) -> bool {
    temp && !enabled && visible
}

/// 字幕被用户显式关掉时，首次听到对方说话的一次性提示（N-806①）：向导已完成、`subtitle.enabled` 被显式关闭、
/// `ui.subtitle_hint_shown` 还没记、窗口不可见。（2026-11-07 起默认显示字幕，新装用户不会再命中本提示。）
/// `read_only` = 配置只读（更新版本 / 迁移失败）：视为已 onboarded（path-review-1201/01）。
pub fn should_hint(cfg: &Config, visible: bool, read_only: bool) -> bool {
    should_hint_when(
        cfg,
        visible,
        crate::onboarding_runtime::released(cfg, read_only),
    )
}

/// 同 [`should_hint`]，引导期放行由调用方传入（可单测）。
pub fn should_hint_when(cfg: &Config, visible: bool, onboarding_released: bool) -> bool {
    !visible
        && onboarding_released
        && cfg.get_bool("subtitle.enabled") == Some(false)
        && cfg.get_bool("ui.subtitle_hint_shown") != Some(true)
}

/// 一次性提示的反馈（球上注意点 + 无窗口时的系统通知；不含识别/译文文本）。
pub fn subtitle_hint_feedback() -> crate::notify_user::Feedback {
    crate::notify_user::Feedback {
        key: "subtitle_hint".into(),
        body: crate::tray::text("notify.subtitle_hint"),
        revert: false,
        always: false,
    }
}

/// WB-12：首次因系统声音自动出窗的一次性提示是否还没出现过（`ui.auto_caption_hint_seen` 未写过）。
pub fn should_auto_caption_hint(cfg: &Config) -> bool {
    cfg.get_bool("ui.auto_caption_hint_seen") != Some(true)
}

/// 票 76：三条一次性提示每会话最多一条（关窗 > 自动出字幕 > 引导关窗）；
/// `shared_seen` 表示同会话已有任一提示展示过 → 本条不再出现。
pub fn should_auto_caption_hint_with_shared(cfg: &Config, shared_seen: bool) -> bool {
    should_auto_caption_hint(cfg) && !shared_seen
}

/// 纯决策：此刻收到字幕，是否要自动显示字幕窗。
/// `read_only` = 配置只读（更新版本 / 迁移失败）：视为已 onboarded（path-review-1201/01）。
pub fn should_auto_show(cfg: &Config, visible: bool, read_only: bool) -> bool {
    should_auto_show_when(
        cfg,
        visible,
        crate::onboarding_runtime::released(cfg, read_only),
    )
}

/// 同 [`should_auto_show`]，引导期放行由调用方传入（可单测）。
pub fn should_auto_show_when(cfg: &Config, visible: bool, onboarding_released: bool) -> bool {
    cfg.get_bool("subtitle.enabled").unwrap_or(true) && onboarding_released && !visible
}

/// 窗口可见状态与配置不一致时要写的补丁；一致返回 `None`（避免空写/回环）。
pub fn enabled_patch(cfg: &Config, visible: bool) -> Option<serde_json::Value> {
    (cfg.get_bool("subtitle.enabled").unwrap_or(true) != visible)
        .then(|| serde_json::json!({ "subtitle": { "enabled": visible } }))
}

/// 字幕窗显示/隐藏之后登记：把可见状态记进 `subtitle.enabled`（持久），并通知各窗口重读配置。
pub fn note_visibility(app: &tauri::AppHandle, visible: bool) {
    use tauri::Manager;
    // 为询问临时显示的窗口不是用户的选择：不写 `subtitle.enabled`（P1-2）。
    if visible && temp_shown() {
        return;
    }
    let Some(state) = app.try_state::<crate::ipc::AppState>() else {
        return;
    };
    let cfg = state.services().config.get();
    let Some(patch) = enabled_patch(&cfg, visible) else {
        return;
    };
    match state.services().config.set_patch(&patch) {
        Ok(_) => {
            let _ = tauri::Emitter::emit(
                app,
                crate::ipc_settings::CONFIG_CHANGED_EVENT,
                serde_json::json!({ "paths": ["subtitle.enabled"] }),
            );
        }
        Err(e) => {
            tracing::warn!(target: "ptt::app", err = %e, "persist subtitle.enabled failed");
        }
    }
}

/// 无焦点显示字幕窗（只 `show()`，不抢焦点，F4）；窗口不存在/已显示返回 false。显隐登记由调用方负责。
pub fn show_without_focus(app: &tauri::AppHandle) -> bool {
    use tauri::Manager;
    let Some(w) = app.get_webview_window(crate::windows::WindowKind::Overlay.spec().label) else {
        return false;
    };
    w.show().is_ok()
}

/// 收到一条字幕事件（`UiOut::emit` 调用）：满足条件则显示字幕窗。可在任意线程调用；
/// 廉价路径只读缓存标志（P3-1），不向主线程查窗口。
pub fn on_subtitle(app: &tauri::AppHandle) {
    use tauri::Manager;
    if cached_visible() {
        return;
    }
    let Some(state) = app.try_state::<crate::ipc::AppState>() else {
        return;
    };
    let cfg = state.services().config.get();
    let read_only = state.services().config.notes().read_only.is_some();
    if should_hint(&cfg, false, read_only) {
        // 只提示一次：先记已读（写失败就不发，避免每句都弹），再发球注意点/系统通知。
        let patch = serde_json::json!({ "ui": { "subtitle_hint_shown": true } });
        if state.services().config.set_patch(&patch).is_ok() {
            let _ = tauri::Emitter::emit(
                app,
                crate::ipc_settings::CONFIG_CHANGED_EVENT,
                serde_json::json!({ "paths": ["ui.subtitle_hint_shown"] }),
            );
            crate::notify_user::deliver(app, &subtitle_hint_feedback());
        }
        return;
    }
    if !should_auto_show(&cfg, false, read_only) {
        return;
    }
    if show_without_focus(app) {
        crate::overlay_visibility_changed(app);
        // WB-12：只第一次自动出窗时提示；先记已见（写失败就不发，避免每次都提示）。
        // 票 76：同会话其它一次性提示已出现过（共享标记）就不再叠加。
        let shared_seen = crate::close_hint::shared_hint_seen(&state.services().ui_state.get());
        if should_auto_caption_hint_with_shared(&cfg, shared_seen) {
            let patch = serde_json::json!({ "ui": { "auto_caption_hint_seen": true } });
            if state.services().config.set_patch(&patch).is_ok() {
                let _ =
                    crate::close_hint::mark_shared_hint(&state, &state.services().ui_state.get());
                let _ = tauri::Emitter::emit(
                    app,
                    crate::ipc_settings::CONFIG_CHANGED_EVENT,
                    serde_json::json!({ "paths": ["ui.auto_caption_hint_seen"] }),
                );
                let _ = tauri::Emitter::emit(app, AUTO_CAPTION_HINT_EVENT, ());
            }
        }
    }
}

/// 按住说话的保底（字幕窗 §3）：本窗没开也要把「我说的」固定区露出来——松手后自己说的话必须看得到。
/// 与 [`on_subtitle`] 的区别：不受 `subtitle.enabled`（收起后的持久值）限制，但仍要求向导已完成。
/// 显示后走既有 `overlay_visibility_changed` 登记（与自动出字幕一致）。
pub fn on_speak(app: &tauri::AppHandle) {
    use tauri::Manager;
    if cached_visible() {
        return;
    }
    let Some(state) = app.try_state::<crate::ipc::AppState>() else {
        return;
    };
    let cfg = state.services().config.get();
    if !crate::onboarding_runtime::released(
        &cfg,
        state.services().config.notes().read_only.is_some(),
    ) {
        return;
    }
    if show_without_focus(app) {
        crate::overlay_visibility_changed(app);
    }
}

/// 预告语询问发出前（`UiOut::DisclosureAsk`）：保证用户看得到——窗口隐藏就临时显示（不改持久键），并排一个超时回收。
pub fn on_disclosure_ask(app: &tauri::AppHandle) {
    use tauri::Manager;
    if !ask_needs_temp_show(cached_visible()) {
        return;
    }
    let enabled = app
        .try_state::<crate::ipc::AppState>()
        .is_some_and(|s| s.services().config.get().get_bool("subtitle.enabled") == Some(true));
    // 持久开关本来就开着：显示即“开着的样子”，不算临时。
    TEMP_SHOWN.store(!enabled, Ordering::Relaxed);
    if !show_without_focus(app) {
        TEMP_SHOWN.store(false, Ordering::Relaxed);
        // 窗口显示失败：用户看不到询问卡。降级为系统通知（不得静默），未答复本就不算已问，之后还会再问。
        tracing::warn!(target: "ptt::app", "disclosure ask: overlay show failed, falling back to notification");
        crate::notify_user::deliver(app, &ask_unseen_feedback());
        return;
    }
    crate::overlay_visibility_changed(app);
    if !enabled {
        let h = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(ASK_TEMP_SHOW_TIMEOUT_MS)).await;
            release_temp_show(&h);
        });
    }
}

/// 回答询问（或超时）后：临时显示的窗口按 [`release_should_hide`] 收起。幂等。
pub fn release_temp_show(app: &tauri::AppHandle) {
    use tauri::Manager;
    let temp = TEMP_SHOWN.swap(false, Ordering::Relaxed);
    let enabled = app
        .try_state::<crate::ipc::AppState>()
        .is_some_and(|s| s.services().config.get().get_bool("subtitle.enabled") == Some(true));
    if !release_should_hide(temp, enabled, cached_visible()) {
        return;
    }
    if let Some(w) = app.get_webview_window(crate::windows::WindowKind::Overlay.spec().label) {
        if w.hide().is_ok() {
            crate::overlay_visibility_changed(app);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn cfg(enabled: Option<bool>, onboarded: bool) -> Config {
        let mut v = Config::default().as_value().clone();
        v["onboarding"]["done"] = serde_json::json!(onboarded);
        if let Some(e) = enabled {
            v["subtitle"]["enabled"] = serde_json::json!(e);
        }
        Config::from_value(v).unwrap()
    }

    #[test]
    fn first_subtitle_shows_when_enabled_and_onboarded() {
        assert!(should_auto_show(&cfg(Some(true), true), false, false));
    }

    #[test]
    fn switch_off_never_auto_shows() {
        // 开关关闭：首句事件不显示窗口（翻译/朗读/记录照常，不在本模块）。
        assert!(!should_auto_show(&cfg(Some(false), true), false, false));
    }

    #[test]
    fn wizard_in_progress_never_auto_shows() {
        assert!(!should_auto_show(&cfg(Some(true), false), false, false));
        // 票 35 / WA-13：第 2 步刚授权（权限已 granted）但引导未放行 → 仍不自动出字幕窗。
        assert!(!should_auto_show_when(
            &cfg(Some(true), false),
            false,
            false
        ));
        // done-degraded 本次流程走完：放行。
        assert!(should_auto_show_when(&cfg(Some(true), false), false, true));
        // 只读配置（更新版本 / 迁移失败）视为已 onboarded：done=false 也自动出字幕窗（path-review-1201/01）。
        assert!(should_auto_show(&cfg(Some(true), false), false, true));
    }

    #[test]
    fn already_visible_is_noop() {
        assert!(!should_auto_show(&cfg(Some(true), true), true, false));
    }

    #[test]
    fn default_install_shows_subtitles() {
        // 2026-11-25：字幕窗默认显示（`subtitle.enabled=true`），首句自动出窗；翻译字幕仍默认关。
        let d = Config::default();
        assert_eq!(d.get_bool("subtitle.enabled"), Some(true));
        assert!(should_auto_show(&cfg(None, true), false, false));
    }

    #[test]
    fn visibility_is_remembered_as_the_switch() {
        // ✕ / 隐藏 → 写 false；显示 → 若配置已是默认的 true 则不写（避免空写）；显式关着时显示才写 true。
        assert_eq!(
            enabled_patch(&cfg(Some(true), true), false),
            Some(serde_json::json!({ "subtitle": { "enabled": false } }))
        );
        assert_eq!(
            enabled_patch(&cfg(Some(false), true), true),
            Some(serde_json::json!({ "subtitle": { "enabled": true } }))
        );
        assert_eq!(enabled_patch(&cfg(Some(true), true), true), None);
        assert_eq!(
            enabled_patch(&cfg(None, true), true),
            None,
            "默认显示：可见与默认值一致，不空写"
        );
        assert_eq!(
            enabled_patch(&cfg(None, true), false),
            Some(serde_json::json!({ "subtitle": { "enabled": false } }))
        );
        assert_eq!(enabled_patch(&cfg(Some(false), true), false), None);
    }

    #[test]
    fn ask_always_needs_the_window_visible() {
        // 字幕默认关（窗口隐藏）时询问必须先显示；已可见则不动。
        assert!(ask_needs_temp_show(false));
        assert!(!ask_needs_temp_show(true));
    }

    #[test]
    fn temp_shown_window_is_released_only_when_switch_still_off() {
        assert!(release_should_hide(true, false, true), "回答后收起");
        assert!(
            !release_should_hide(true, true, true),
            "期间用户把字幕开了：保留"
        );
        assert!(
            !release_should_hide(false, false, true),
            "不是临时显示的（用户自己开着）：不动"
        );
        assert!(
            !release_should_hide(true, false, false),
            "窗口已被用户关掉：无事可做"
        );
    }

    #[test]
    fn unseen_ask_degrades_to_notification_never_silent() {
        // 显示失败的降级反馈：系统通知（无窗口、不在会议中也发），文案非空且不是 i18n 缺键的原样。
        let fb = ask_unseen_feedback();
        assert!(fb.always && !fb.body.trim().is_empty());
        assert_ne!(fb.body, "notify.disclosure_ask_unseen", "i18n 键必须存在");
        let mut th = crate::notify_user::Throttle::default();
        let none = crate::notify_user::Surfaces {
            overlay_visible: false,
            main_in_front: false,
        };
        let d = crate::notify_user::decide(&mut th, &fb, none, false, 1);
        assert!(d.system_notification);
        // 同一场里 45 秒内不连发。
        let d2 = crate::notify_user::decide(&mut th, &fb, none, false, 2);
        assert!(!d2.system_notification);
    }

    #[test]
    fn subtitle_hint_is_one_shot_and_only_when_off() {
        // 只有用户显式关掉字幕窗时才提示（默认显示，新装不命中）；已提示/开着/向导中/窗口可见 → 不提示。
        assert!(should_hint(&cfg(Some(false), true), false, false));
        assert!(
            !should_hint(&cfg(None, true), false, false),
            "默认显示：不提示"
        );
        assert!(
            !should_hint(&cfg(Some(true), true), false, false),
            "字幕开着不用提示"
        );
        assert!(
            !should_hint(&cfg(Some(false), false), false, false),
            "向导没做完不提示"
        );
        // 只读配置视为已 onboarded：done=false 也走一次性提示判定（path-review-1201/01）。
        assert!(should_hint(&cfg(Some(false), false), false, true));
        assert!(
            !should_hint(&cfg(Some(false), true), true, false),
            "窗口可见不提示"
        );
        let mut v = cfg(Some(false), true).as_value().clone();
        v["ui"]["subtitle_hint_shown"] = serde_json::json!(true);
        assert!(
            !should_hint(&Config::from_value(v).unwrap(), false, false),
            "已提示过不再提示"
        );
        // 反馈文案存在、不是缺键原样，且不挑会议中（只在会听到对方时才触发）
        let fb = subtitle_hint_feedback();
        assert_ne!(fb.body, "notify.subtitle_hint", "i18n 键必须存在");
        assert!(!fb.body.trim().is_empty() && !fb.always);
    }

    #[test]
    fn auto_caption_hint_is_one_shot() {
        // WB-12：首次自动出窗提示一次并写 `ui.auto_caption_hint_seen`；之后不再提示。
        let mut v = cfg(Some(true), true).as_value().clone();
        assert!(should_auto_caption_hint_with_shared(
            &Config::from_value(v.clone()).unwrap(),
            false
        ));
        v["ui"]["auto_caption_hint_seen"] = serde_json::json!(true);
        assert!(!should_auto_caption_hint(&Config::from_value(v).unwrap()));
    }

    /// 票 76：三条一次性提示每会话最多一条；同会话别处已提示过 → 自动出字幕提示不再叠加。
    /// 破坏点：拆回只看 `ui.auto_caption_hint_seen` 的独立键 → 本用例变红。
    #[test]
    fn shared_marker_suppresses_auto_caption_hint() {
        let c = cfg(Some(true), true);
        assert!(should_auto_caption_hint_with_shared(&c, false));
        assert!(
            !should_auto_caption_hint_with_shared(&c, true),
            "同会话已有一次性提示时不得再叠自动出字幕提示"
        );
    }

    #[test]
    fn cached_flag_round_trips() {
        let before = cached_visible();
        set_cached_visible(true);
        assert!(cached_visible());
        set_cached_visible(false);
        assert!(!cached_visible());
        set_cached_visible(before);
    }
}
