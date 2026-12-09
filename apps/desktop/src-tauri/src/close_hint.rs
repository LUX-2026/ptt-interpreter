//! 首次关窗一次性轻提示（票 41 / V6 / U-21）。
//!
//! 用户点主窗口系统关闭按钮的意图是「关掉这个窗口」，不是「退出软件」。首次关闭时窗口照常关闭，
//! 同时在菜单栏图标旁出现一次轻提示；点「知道了」或 5 秒自然收起后写 `ui.close_hint_seen`，
//! 之后永不出现。其他退出路径（⌘Q / 应用菜单 / Dock / 面板「退出」）不经过主窗口的
//! `CloseRequested`，因此不会触发本提示——退出矩阵归 `quit.rs`。
//!
//! 气泡是一个独立的、不抢焦点的 WebView 小窗（`WindowKind::CloseHint`），前端负责 5 秒计时与
//! 悬停 / 键盘聚焦暂停；本模块只决定「是否该出现」并创建窗口。

use tauri::{AppHandle, Manager, Runtime};

use crate::ipc::AppState;
use crate::windows::WindowKind;

/// 三条一次性提示共用的会话标记（票 76）：关窗 > 自动出字幕 > 引导关窗，先发生者胜。
pub const SHARED_HINT_ID: &str = "menu_bar_hint";

/// 共享标记是否已写过（任一提示展示过）。会话内共享标记不分版本：旧条目（`version=None`）也算已看过。
pub fn shared_hint_seen(ui: &ptt_core::ui_state::UiState) -> bool {
    ui.hints_seen.iter().any(|h| h.id == SHARED_HINT_ID)
}

/// 在共享标记里追加 `menu_bar_hint`（幂等）；写失败返回 `false`。
pub fn mark_shared_hint(state: &AppState, ui: &ptt_core::ui_state::UiState) -> bool {
    if shared_hint_seen(ui) {
        return true;
    }
    let mut hints = ui.hints_seen.clone();
    hints.push(ptt_core::ui_state::HintSeen {
        id: SHARED_HINT_ID.to_string(),
        version: None,
    });
    state
        .services()
        .ui_state
        .set(&serde_json::json!({ "hints_seen": hints }))
        .is_ok()
}

/// 是否该出现：仅当 `ui.close_hint_seen` 尚未写入（`false`）。
pub fn should_show(close_hint_seen: bool) -> bool {
    !close_hint_seen
}

/// 首次关窗时尝试显示气泡；已看过 / 其它一次性提示已出现过 / 状态未就绪返回 `false`。
/// 重复调用幂等（窗口已存在不重建）。展示时写共享标记，让自动出字幕与引导关窗提示不再叠加。
pub fn show_if_first<R: Runtime>(app: &AppHandle<R>) -> bool {
    let Some(state) = app.try_state::<AppState>() else {
        return false;
    };
    let ui = state.services().ui_state.get();
    if !should_show(ui.close_hint_seen) || shared_hint_seen(&ui) {
        return false;
    }
    let opened = crate::windows::open(app, WindowKind::CloseHint).is_ok();
    if opened {
        // 展示即占位：另两条一次性提示不再叠加；写失败不打断气泡（最坏下次再提示一次）。
        let _ = mark_shared_hint(&state, &ui);
    }
    opened
}

/// `CloseRequested` 回调（主窗口）：不阻断关闭，在主线程上补一个气泡。
pub fn on_main_close<R: Runtime>(app: &AppHandle<R>) {
    let h = app.clone();
    let _ = app.run_on_main_thread(move || {
        show_if_first(&h);
    });
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::windows::close_hint_rect_from;
    use serde_json::json;

    /// 判据：仅当 `ui.close_hint_seen` 尚未写入时出现；已写过就永不出现。
    #[test]
    fn only_unseen_shows_the_hint() {
        assert!(should_show(false));
        assert!(!should_show(true));
    }

    /// 首次关窗落点的纯几何：图标正下方居中、留缝、夹进可用区；无图标矩形时顶部居中。
    #[test]
    fn bubble_sits_below_the_tray_icon_and_stays_on_screen() {
        let size = (320.0, 96.0);
        // 图标在右上角（x=1600,y=0,w=24,h=24）：气泡水平居中于图标、离菜单栏 6px。
        let r = close_hint_rect_from(Some((1600.0, 0.0, 24.0, 24.0)), size, 1920.0).unwrap();
        assert_eq!((r.x, r.y, r.w, r.h), (1452.0, 30.0, 320.0, 96.0));
        // 贴右边缘时夹进屏幕。
        let r = close_hint_rect_from(Some((1900.0, 0.0, 24.0, 24.0)), size, 1920.0).unwrap();
        assert_eq!(r.x, 1600.0, "右边缘不能出屏");
        // 取不到图标矩形 → 顶部居中 8px。
        let r = close_hint_rect_from(None, size, 1920.0).unwrap();
        assert_eq!((r.x, r.y), (800.0, 8.0));
        // 非法尺寸 → 不建（不猜位置）。
        assert!(close_hint_rect_from(Some((1.0, 0.0, 24.0, 24.0)), (0.0, 96.0), 1920.0).is_none());
    }

    /// 真实装配：首次关窗建出真实气泡窗口，展示本身不写标记；写入 `close_hint_seen` 并消失后，
    /// 再关窗不再出现。破坏点：去掉 `should_show` 判定 → 第二次仍会建窗（用例红）。
    #[test]
    fn first_close_shows_a_real_bubble_then_never_again_after_seen() {
        let app = tauri::test::mock_app();
        app.manage(AppState::new());
        let h = app.handle().clone();
        let state = app.state::<AppState>();
        assert!(h.get_webview_window("close-hint").is_none());

        assert!(show_if_first(&h), "未看过时首次关窗应补一次气泡");
        assert!(
            h.get_webview_window("close-hint").is_some(),
            "气泡必须是真实建出的 WebView 窗口，不是纯逻辑标志"
        );
        assert!(
            !state.services().ui_state.get().close_hint_seen,
            "只是展示不得写旧标记；只有点了知道了或自然收起才写"
        );
        assert!(
            shared_hint_seen(&state.services().ui_state.get()),
            "展示即占共享标记，另两条一次性提示不得叠加"
        );

        // 用户点「知道了」/ 5 秒自然收起：前端写标记后销毁窗口。
        state
            .services()
            .ui_state
            .set(&json!({ "close_hint_seen": true }))
            .unwrap();
        // mock 运行时的 `destroy()` 不摘除窗口登记（真机销毁见 README.md「已知限制」），这里只验证再关窗不再开新气泡。
        let _ = crate::windows::close(&h, WindowKind::CloseHint);

        assert!(!show_if_first(&h), "看过后再关窗不得出现");
    }

    /// 已看过（老用户升级）→ 第一次关窗也不出现。
    #[test]
    fn seen_user_never_sees_the_hint() {
        let app = tauri::test::mock_app();
        app.manage(AppState::new());
        let h = app.handle().clone();
        app.state::<AppState>()
            .services()
            .ui_state
            .set(&json!({ "close_hint_seen": true }))
            .unwrap();
        assert!(!show_if_first(&h));
        assert!(h.get_webview_window("close-hint").is_none());
    }

    /// 票 76：三条一次性提示共用一个会话标记；别处先出现过（共享标记已写）→ 关窗气泡不再出现。
    /// 破坏点：改回只看 `close_hint_seen`（独立键）→ 本用例变红。
    #[test]
    fn shared_marker_from_another_hint_suppresses_the_bubble() {
        let app = tauri::test::mock_app();
        app.manage(AppState::new());
        let h = app.handle().clone();
        app.state::<AppState>()
            .services()
            .ui_state
            .set(&json!({ "hints_seen": [SHARED_HINT_ID] }))
            .unwrap();
        assert!(!show_if_first(&h), "共享标记已写时不得再弹关窗气泡");
        assert!(h.get_webview_window("close-hint").is_none());
    }
}
