//! 菜单栏状态派生（2026-11-27 票 76）：原生托盘菜单从未展示，整层删除。
//!
//! 保留的只有图标与 tooltip 真正消费的纯函数：
//! - **菜单头与胶囊同源**：`pill_of` 来自 `tray::pill::derive`（07 §A0 12 行表的 Rust 镜像，
//!   共享夹具与前端钉死一致）和 05 `status.*` 文案键，不自写第二套（D5/F-06）；
//! - **旁听健康降级**：`active_health` / `listening_unhealthy` 决定图标是否显示 ▲（警示态）。
//!
//! 左/右键都打开快捷面板（票 08），系统原生菜单不再构建、不再随状态刷新，也不再处理菜单点击。

use super::pill::{self, Pill};
use crate::quick::{ListenHealth, ListenState, PillInputsDto, PillSpeakMode, TrayState};

/// 图标输入：`st.pill` + 已有的权威字段（旧快照缺项时取保守默认，07 §A0）。
pub fn pill_inputs(st: &TrayState) -> PillInputsDto {
    let mut i = st.pill.clone();
    i.stopped |= st.stopped;
    i.muted |= st.muted;
    i.undo_open |= st.undo_open;
    i.speak_mode = match st.speak_mode.as_str() {
        "hold" => PillSpeakMode::Hold,
        "auto" => PillSpeakMode::Auto,
        _ => PillSpeakMode::Off,
    };
    if i.preparing.is_none() {
        i.preparing = st.prepare_progress;
    }
    i
}

/// 图标判定（形状 + 角标 + tooltip 共用）。
pub fn pill_of(st: &TrayState) -> Pill {
    pill::derive(&pill_inputs(st))
}

/// 旁听中且有“听不到/识别不了”类问题时的文案键尾
/// （`perm_lost`/`silent_frames`/`too_quiet`/`asr_down`/`capture_failed`/`sharing_hidden`）。
/// V2 旁听常开：只看“旁听开着”，不再要求“正在开会”；暂停、没开旁听时不报（那时“没声音”是正常的）。
/// `idle`（当前没有系统输出，等待对方说话）不是故障：不降级状态、不出问题行。
fn active_health(st: &TrayState) -> Option<&'static str> {
    if st.listen != ListenState::On {
        return None;
    }
    match st.health {
        ListenHealth::Ok | ListenHealth::Idle | ListenHealth::PlaybackPaused => None,
        ListenHealth::PermLost => Some("perm_lost"),
        ListenHealth::SilentFrames => Some("silent_frames"),
        ListenHealth::TooQuiet => Some("too_quiet"),
        ListenHealth::AsrDown => Some("asr_down"),
        ListenHealth::CaptureFailed => Some("capture_failed"),
        ListenHealth::SharingHidden => Some("sharing_hidden"),
    }
}

/// 状态降级为“有问题”：主状态是“旁听中”但有健康问题时，图标改用 ▲（沿用降级态）。
pub fn listening_unhealthy(st: &TrayState) -> bool {
    st.status.id == "listening" && active_health(st).is_some()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn tray_state() -> TrayState {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../tests/fixtures/quick/tray_state.idle.json");
        serde_json::from_str(&std::fs::read_to_string(path).expect("读 tray_state.idle.json"))
            .expect("夹具是合法 JSON")
    }

    /// 菜单层删掉后，图标仍随旁听健康降级：旁听开 + 健康问题 = ▲；暂停/未开/正常都不降级。
    #[test]
    fn health_only_degrades_when_listening_and_unhealthy() {
        let mut st = tray_state();
        st.status.id = "listening".into();
        st.listen = ListenState::On;
        st.health = ListenHealth::AsrDown;
        assert!(listening_unhealthy(&st), "旁听中识别坏了要显示 ▲");
        st.listen = ListenState::Paused;
        assert!(!listening_unhealthy(&st), "暂停时没声音是正常的");
        st.listen = ListenState::On;
        st.health = ListenHealth::Idle;
        assert!(!listening_unhealthy(&st), "等待对方说话不是故障");
    }
}
