//! 同网络看字幕（局域网字幕页，ADR-0022；票 07）：开关命令、三态读取与配置变化的应用逻辑。
//!
//! 契约见 `spec/ipc/20-lan-captions.md`：命令返回与 `lan_captions_state` 事件 `data` 同形；
//! 只有状态发生实质变化才发事件（同值不重发）。服务骨架在 `composition/lan_captions_svc.rs`。

use ptt_core::{AppError, ErrorCode};
use tauri::{AppHandle, State};

use crate::composition::lan_captions_svc::LanCaptionsState;
use crate::ipc::{emit_applied, AppState, Applied, Outbound, Res};
use crate::ipc_events::{LanCaptionsErrorData, LanCaptionsStateData, LanCaptionsStateEvent, UiOut};

/// 同网络看字幕（票 08）：把电脑字幕正在使用的同一份 `subtitle_final` / `subtitle_patch`
/// 数据推给页面事件流。**只在 `compose()` 包装后的 `emit.out` 唯一出口调用**——
/// 旁听/发言/云端腿的字幕事件都经过它，页面是第二渲染端，不是第二条链路（红线 12）。
/// 服务未开启时 `publish` 自行静默丢弃；这里不做任何文本处理或落盘。
pub fn note_event(state: &AppState, ev: &Outbound) {
    let Outbound::Ui(ui) = ev else {
        return;
    };
    match ui {
        UiOut::SubtitleFinal(e) => state
            .services()
            .lan_captions
            .publish("subtitle_final", &e.data),
        UiOut::SubtitlePatch(e) => state
            .services()
            .lan_captions
            .publish("subtitle_patch", &e.data),
        _ => {}
    }
}

/// 服务三态 → 命令/事件 DTO（同形）。
pub fn state_dto(state: &LanCaptionsState) -> LanCaptionsStateData {
    match state {
        LanCaptionsState::Off => LanCaptionsStateData {
            state: "off".into(),
            address: None,
            error: None,
        },
        LanCaptionsState::On { address } => LanCaptionsStateData {
            state: "on".into(),
            address: Some(address.clone()),
            error: None,
        },
        LanCaptionsState::Failed { reason } => LanCaptionsStateData {
            state: "failed".into(),
            address: None,
            error: Some(LanCaptionsErrorData {
                code: ErrorCode::LanCaptionsFail.as_str().into(),
                reason: reason.as_str().into(),
            }),
        },
    }
}

impl AppState {
    /// 按当前配置应用服务（起/停/改端口重绑）。状态实质变化时产出全局 `lan_captions_state`。
    /// 通用 `set_config` 与专用开关命令都走这一条路径。
    pub fn lan_captions_apply(&self) -> Applied {
        let cfg = self.services().config.get();
        let enabled = cfg.get_bool("lan_captions.enabled").unwrap_or(false);
        let port = u16::try_from(cfg.get_i64("lan_captions.port").unwrap_or(0)).unwrap_or(0);
        let svc = &self.services().lan_captions;
        let old = svc.status();
        let new = svc.apply(enabled, port);
        if new == old {
            return Applied::default();
        }
        Applied {
            events: vec![self.global_out(|env| {
                UiOut::LanCaptionsState(LanCaptionsStateEvent::new(env, state_dto(&new)))
            })],
            ..Applied::default()
        }
    }

    /// 只读当前状态（无副作用，不重试）。
    pub fn lan_captions_status_dto(&self) -> LanCaptionsStateData {
        state_dto(&self.services().lan_captions.status())
    }
}

/// 开关核心（不含 `AppHandle` 副作用，集成测试直接走它）：写 `lan_captions.enabled` 后立即应用。
/// 返回 `(当前状态, 待发事件, 变化的配置键)`；命令层负责广播 `config://changed` 与 `emit_applied`。
///
/// `enabled=true` 且配置本来就是 true 时也调用一次应用逻辑：失败后再点一次 = 重试。
pub fn lan_captions_switch(
    state: &AppState,
    enabled: bool,
) -> Result<(LanCaptionsStateData, Applied, Vec<String>), AppError> {
    let old = state.services().config.get();
    let new = crate::ipc_settings::set_patch_with_hotkey_preflight(
        state.services(),
        &serde_json::json!({"lan_captions": {"enabled": enabled}}),
    )?;
    let keys = crate::composition::config_svc::changed_keys(old.as_value(), new.as_value());
    let mut applied = if keys.is_empty() {
        Applied::default()
    } else {
        state.config_changed(keys.clone())
    };
    let lan = state.lan_captions_apply();
    applied.events.extend(lan.events);
    Ok((state.lan_captions_status_dto(), applied, keys))
}

/// 用户显式开关：持久 `lan_captions.enabled` 后立即起/停服务。
#[tauri::command]
#[specta::specta]
pub fn lan_captions_set(
    app: AppHandle,
    state: State<'_, AppState>,
    enabled: bool,
) -> Res<LanCaptionsStateData> {
    let (dto, applied, keys) = lan_captions_switch(&state, enabled)?;
    crate::ipc_settings::emit_config_changed(&app, &keys);
    emit_applied(&app, &applied);
    Ok(dto)
}

/// 只读三态：页面/面板打开时取初值（不启停、不重试）。
#[tauri::command]
#[specta::specta]
pub fn lan_captions_status(state: State<'_, AppState>) -> Res<LanCaptionsStateData> {
    Ok(state.lan_captions_status_dto())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn dto_carries_fixed_code_and_reason() {
        let dto = state_dto(&LanCaptionsState::Failed {
            reason: crate::composition::lan_captions_svc::LanCaptionsFailure::PortInUse,
        });
        assert_eq!(dto.state, "failed");
        assert!(dto.address.is_none());
        let err = dto.error.unwrap();
        assert_eq!(err.code, "E_LAN_CAPTIONS_FAIL");
        assert_eq!(err.reason, "port_in_use");
    }

    #[test]
    fn dto_on_and_off_shapes() {
        let on = state_dto(&LanCaptionsState::On {
            address: "http://192.168.1.7:8080/".into(),
        });
        assert_eq!(on.state, "on");
        assert_eq!(on.address.as_deref(), Some("http://192.168.1.7:8080/"));
        assert!(on.error.is_none());
        let off = state_dto(&LanCaptionsState::Off);
        assert_eq!(off.state, "off");
        assert!(off.address.is_none() && off.error.is_none());
    }
}
