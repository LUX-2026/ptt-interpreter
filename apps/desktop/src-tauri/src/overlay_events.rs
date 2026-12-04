//! 字幕窗原始事件（raw `emit`，不经 specta 信封，同 `quick://toast`；V2-1A，07 §B5 raw 标注）的名字与载荷。
//!
//! | 事件 | 载荷 | 来源 |
//! |---|---|---|
//! | `overlay_relocated` | [`RelocatedPayload`] `{reason:"screen_missing"}` | G15：记忆的显示器不在，字幕窗已回落主屏 |
//! | `overlay_focus_handle` | 空 | `cmd.overlay.focus`（既有，F6） |
//! | `ui_overlay_reset_pos` | 空 | N-282：`cmd.overlay.reset_pos`（托盘「重置字幕窗位置」）；首页按钮由前端自发同名事件 |
//!
//! 前端订阅入口在 `windows/overlay/quick.ts`（V2-2a/2b 接）。字面量事件名登记 `scripts/contract-exemptions.txt`。
//! 载荷不含任何识别/译文文本。

use serde::Serialize;

/// 前端把焦点移到字幕窗手柄条（`cmd.overlay.focus`，载荷空）。
pub const OVERLAY_FOCUS_HANDLE_EVENT: &str = "overlay_focus_handle";
/// 让字幕窗回默认位置（`cmd.overlay.reset_pos`，载荷空；与首页 [重置字幕位置] 前端自发的是**同名**窗口间事件，
/// 字幕窗只订阅一处，不重复实现；N-282）。
pub const OVERLAY_RESET_POS_EVENT: &str = "ui_overlay_reset_pos";
/// 字幕窗因记忆的屏不在而回落主屏（G15）。
pub const OVERLAY_RELOCATED_EVENT: &str = "overlay_relocated";

/// `overlay_relocated`（G15）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct RelocatedPayload {
    /// 目前只有 `screen_missing`。
    pub reason: &'static str,
}

impl RelocatedPayload {
    pub const SCREEN_MISSING: Self = Self {
        reason: "screen_missing",
    };
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn payload_shapes_are_the_documented_contract() {
        assert_eq!(
            serde_json::to_value(RelocatedPayload::SCREEN_MISSING).unwrap(),
            json!({"reason": "screen_missing"})
        );
    }

    #[test]
    fn event_names_match_spec_13() {
        let spec = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../spec/ipc/13-window-key-regions.md"),
        )
        .unwrap();
        for n in [
            OVERLAY_FOCUS_HANDLE_EVENT,
            OVERLAY_RELOCATED_EVENT,
            "overlay_mode_changed",
        ] {
            assert!(spec.contains(n), "spec/ipc/13 缺 {n}");
        }
    }
}
