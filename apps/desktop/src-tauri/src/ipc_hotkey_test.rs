//! 快捷键 [测试] 与录入热键期间的全局热键暂停（波 4b-E）。
//!
//! 命令：`hotkey_test{key}`（结果走事件 `hotkey_test_result{key,received}`）、`hotkeys_suspend{suspended}`（运行态，不改配置）。
//! 暂停与探测的实现在 [`crate::quick_hotkeys::GatedHotkeys`]；这里只做入参解析、取规格与事件发送。

use std::sync::Arc;

use ptt_core::scene::user_scenes;
use ptt_core::{AppError, Config};
use ptt_platform::hotkey_logic::parse_hotkey;
use serde::{Deserialize, Serialize};
use specta::Type;
use tauri::{AppHandle, State};
use tauri_specta::Event;

use crate::ipc::{AppErrorDto, AppState, Res};
use crate::quick_hotkeys::{GatedHotkeys, TEST_WINDOW};

/// `hotkey_test_result` 事件载荷（spec/ipc.md：`{key, received}`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type, Event)]
#[tauri_specta(event_name = "hotkey_test_result")]
pub struct HotkeyTestResult {
    pub key: String,
    pub received: bool,
}

/// 配置键名 → 当前已保存的规格串：`hotkeys.<名>`，或场景热键 `scene_<场景 id>`（写在 `scenes[].hotkey`）。
/// 未知键或未设置返回 None。
pub(crate) fn spec_for_key(cfg: &Config, key: &str) -> Option<String> {
    if let Some(id) = key.strip_prefix("scene_").filter(|_| key != "scene_next") {
        return user_scenes(cfg)
            .into_iter()
            .find(|s| s.id == id)
            .and_then(|s| s.hotkey)
            .filter(|h| !h.is_empty());
    }
    cfg.get_str(&format!("hotkeys.{key}"))
        .map(str::to_string)
        .filter(|s| !s.is_empty())
}

fn gate_of(state: &AppState, cmd: &str) -> Res<Arc<GatedHotkeys>> {
    // 不可达（用户可达性核对）：`composition/root.rs` 装配时无条件 `services.hotkey_gate.set`，命令只在装配完成后可调用。
    state
        .services()
        .hotkey_gate
        .get()
        .cloned()
        .ok_or_else(|| AppErrorDto::not_ready(cmd))
}

/// 快捷键 [测试]：临时监听该键约 5 秒，按到即 `received=true`，超时 `false`。立即返回；结果走 `hotkey_test_result`。
/// 探测期间应用自己的全局键暂停（不会误触发录音等动作），结束即恢复。
#[tauri::command]
#[specta::specta]
pub fn hotkey_test(app: AppHandle, state: State<'_, AppState>, key: String) -> Res<()> {
    let cfg = state.services().config.get();
    let spec = spec_for_key(&cfg, &key).ok_or_else(|| AppError::internal("hotkey_key_unknown"))?;
    let combo = parse_hotkey(&spec).map_err(|_| AppError::internal("hotkey_spec_invalid"))?;
    let gate = gate_of(&state, "hotkey_test")?;
    tauri::async_runtime::spawn(async move {
        let received = gate.probe(combo, TEST_WINDOW).await;
        if let Err(e) = (HotkeyTestResult { key, received }).emit(&app) {
            tracing::warn!(target: "ptt::app", "hotkey_test_result emit failed: {e}");
        }
    });
    Ok(())
}

/// 录入热键时暂停（`true`）/恢复（`false`）全局热键派发。界面在录入开始时发 `true`，录入结束/组件销毁/超时发 `false`；
/// 后端另有看门狗（[`crate::quick_hotkeys::SUSPEND_WATCHDOG`]）兜底，界面异常消失也不会让热键永久失效。
#[tauri::command]
#[specta::specta]
pub fn hotkeys_suspend(state: State<'_, AppState>, suspended: bool) -> Res<()> {
    gate_of(&state, "hotkeys_suspend")?.set_ui_suspended(suspended);
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use serde_json::json;

    fn cfg_with_scene(hotkey: Option<&str>) -> Config {
        let mut v = Config::default().as_value().clone();
        let mut s = json!({"id": "a", "name": "a", "values": {}});
        if let Some(h) = hotkey {
            s["hotkey"] = json!(h);
        }
        v["scenes"] = json!([s]);
        Config::from_value(v).unwrap()
    }

    #[test]
    fn hotkey_test_resolves_default_config_keys() {
        let cfg = Config::default();
        assert_eq!(
            spec_for_key(&cfg, "hold").as_deref(),
            Some("Ctrl+Alt+Return")
        );
        assert_eq!(
            spec_for_key(&cfg, "scene_next").as_deref(),
            Some("Ctrl+Alt+G")
        );
        assert_eq!(spec_for_key(&cfg, "no_such_key"), None, "未知键不得猜");
    }

    #[test]
    fn hotkey_test_scene_key_uses_the_scene_hotkey() {
        assert_eq!(
            spec_for_key(&cfg_with_scene(Some("Ctrl+Alt+K")), "scene_a").as_deref(),
            Some("Ctrl+Alt+K")
        );
        assert_eq!(spec_for_key(&cfg_with_scene(None), "scene_a"), None);
        assert_eq!(
            spec_for_key(&cfg_with_scene(Some("Ctrl+Alt+K")), "scene_ghost"),
            None
        );
    }

    #[test]
    fn hotkey_test_result_payload_matches_spec_shape() {
        let v = serde_json::to_value(HotkeyTestResult {
            key: "hold".into(),
            received: true,
        })
        .unwrap();
        assert_eq!(v, json!({"key": "hold", "received": true}));
    }
}
