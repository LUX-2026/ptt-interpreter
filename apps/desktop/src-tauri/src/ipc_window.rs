//! 窗口键盘焦点与字幕窗交互区命令（前端整体设计批 0，spec/ipc/13-window-key-regions.md）：薄转发到
//! `window_key.rs` 与 `overlay_rt.rs`。

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use specta::Type;
use tauri::{AppHandle, Manager, Runtime};

use crate::ipc::Res;
use crate::window_key::{
    KeyFail, KeyOutcome, WindowKeyDto, WindowKeyService, WINDOW_KEY_CHANGED_EVENT,
};

/// 前端上报的交互矩形（相对字幕窗左上角，逻辑像素）。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Type)]
pub struct RegionRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

fn emit_if_changed(app: &AppHandle, o: &KeyOutcome) {
    if o.changed {
        let _ = tauri::Emitter::emit(app, WINDOW_KEY_CHANGED_EVENT, &o.dto);
    }
}

fn unavailable(label: &str) -> WindowKeyDto {
    WindowKeyDto {
        label: label.to_string(),
        key: false,
        reason: Some(KeyFail::NoActivationPolicy.as_str().to_string()),
    }
}

/// 取得键盘（F2）。失败不抛错：`key:false` + `reason`（`no_activation_policy|window_missing|timeout`），前端据此出兜底。
#[tauri::command]
#[specta::specta]
pub fn window_request_key(app: AppHandle, label: String) -> Res<WindowKeyDto> {
    let Some(svc) = app.try_state::<Arc<WindowKeyService>>() else {
        return Ok(unavailable(&label));
    };
    let o = svc.request(&label);
    emit_if_changed(&app, &o);
    Ok(o.dto)
}

/// 归还键盘（F3）。幂等：未持有时 `key:false`、不发事件。
#[tauri::command]
#[specta::specta]
pub fn window_release_key(app: AppHandle, label: String) -> Res<WindowKeyDto> {
    let Some(svc) = app.try_state::<Arc<WindowKeyService>>() else {
        return Ok(WindowKeyDto {
            label,
            key: false,
            reason: None,
        });
    };
    let o = svc.release(&label);
    emit_if_changed(&app, &o);
    Ok(o.dto)
}

/// 字幕窗上报可交互元素的外接矩形。
///
/// 2026-11-25 起字幕窗无点击穿透（整窗恒可点），上报不再影响窗口命中，命令保留为空操作，
/// 以免尚未清理的前端调用报错；前端调用点随字幕窗下一次改动一并移除。
#[tauri::command]
#[specta::specta]
pub fn overlay_set_interactive_regions(_app: AppHandle, _rects: Vec<RegionRect>) -> Res<()> {
    Ok(())
}

/// 字幕窗手柄条显隐回报。点击穿透移除后“锁定态手柄条”不再存在，命令保留为空操作（同上）。
#[tauri::command]
#[specta::specta]
pub fn overlay_handle_state(_app: AppHandle, _on: bool) -> Res<()> {
    Ok(())
}

/// 字幕窗把当前尺寸写回 `subtitle.size` 与按屏记忆 `subtitle.screen_sizes.<monitor_id>`
/// （N-187 / 票 07 验收 P1-5，spec/ipc/01/13）：读 `inner_size` 折算逻辑像素、取整并夹到
/// 最小 360×80 / 最大 4000；值与该屏记忆都未变不写。**只应由用户拖动 ◢ 缩放把手的路径调用**——
/// 胶囊/顶部条/临时撑高/「回到默认大小」等程序化尺寸若也写回，重启后会在胶囊或撑高态里展开成错误尺寸。
#[tauri::command]
#[specta::specta]
pub fn overlay_persist_size(app: AppHandle) -> Res<()> {
    overlay_persist_size_in(&app)
}

fn overlay_persist_size_in<R: Runtime>(app: &AppHandle<R>) -> Res<()> {
    let Some(w) = app.get_webview_window(crate::windows::WindowKind::Overlay.spec().label) else {
        return Ok(());
    };
    let (Ok(sf), Ok(s)) = (w.scale_factor(), w.inner_size()) else {
        return Ok(());
    };
    let min = crate::windows::WindowKind::Overlay
        .spec()
        .min_size
        .unwrap_or((360.0, 80.0));
    let size = crate::overlay::size_for_config((s.width, s.height), sf, min, 4000.0);
    if let Some(state) = app.try_state::<crate::ipc::AppState>() {
        // 窗口中心落在哪块屏就记到哪块屏（与 `subtitle.pos` 同一套 id）；取不到几何则只写全局。
        let monitor_id = crate::overlay_rt::window_rect(&w)
            .and_then(|rect| crate::overlay::save_position(rect, &crate::windows::monitors_of(app)))
            .map(|p| p.monitor_id);
        crate::overlay_rt::persist_size(&state, size, monitor_id.as_deref());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// N-187：窗口不存在时几何命令是安全空操作（前端可能在窗口销毁后仍发一次）。
    #[test]
    fn geometry_commands_are_no_ops_without_their_windows() {
        let app = tauri::test::mock_app();
        let h = app.handle().clone();
        assert!(overlay_persist_size_in(&h).is_ok());
    }
}
