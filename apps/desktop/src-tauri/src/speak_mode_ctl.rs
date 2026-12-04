//! 发言工作模式的读/写/热键切换（U7b；V2 G01 三态 off/hold/auto，规则见 spec/audio-pipeline.md §15、ipc/02「发言两种模式」）。
//!
//! 切换只改配置（`speak.mode`，必要时同一次写入把 `speak.trigger` 的 `live`/`off` 改回 `hold`），
//! 经既有的配置通道落盘并通知两条链路；会话中即时生效（发言 actor 收到 `Configure` 后启停连续监听、
//! 直通控制器随 `configure` 重新判定）。事件 `speak_mode_state` 由组合根的 `SpeakModeLifecycle` 在配置变化时发出。

use ptt_core::{AppError, ErrorCode, SpeakMode};
use serde_json::json;

use crate::ipc::{AppState, Applied};
use crate::ipc_events::SpeakModeStateData;

impl AppState {
    /// 当前有效模式与确认窗口（页面打开时取一次）。
    pub fn speak_mode_get(&self) -> SpeakModeStateData {
        SpeakModeStateData::of(&self.services().config.get())
    }

    /// 切到「一直说」前的前置门（票 16，WC-2）：同传箱麦克风没装时不切换发言方式、不开始采集，
    /// 就地出安装引导；前端读 `speak_mic_state{state:"vmic_setup"}`。
    fn auto_gate_state(&self) -> Option<&'static str> {
        let vmic_ready = self
            .services()
            .vmic
            .get()
            .map(|v| matches!(v.detect(), Ok(ptt_platform::VmicState::Present { .. })))
            .unwrap_or(true); // 未装配（测试/降级）时不误拦
        (!vmic_ready).then_some("vmic_setup")
    }

    /// 切到指定模式（已是该模式不写盘）。返回切换后的状态与应推送的链路事件。
    pub fn speak_mode_set(
        &self,
        mode: SpeakMode,
    ) -> Result<(SpeakModeStateData, Applied), AppError> {
        if mode == SpeakMode::Auto {
            if let Some(state) = self.auto_gate_state() {
                let ev =
                    self.global_out(|env| crate::ipc_events::speak_mic_state_event(env, state));
                return Ok((
                    self.speak_mode_get(),
                    Applied {
                        events: vec![ev],
                        tray: self.tray_inputs(),
                        handled: true,
                    },
                ));
            }
        }
        let (_, applied, _) = self.commit_config(|cur| {
            if cur.speak_mode() == mode {
                return Ok((None, ()));
            }
            let mut v = cur.as_value().clone();
            v["speak"]["mode"] = json!(mode.as_str());
            if mode == SpeakMode::Hold
                && matches!(cur.get_str("speak.trigger"), Some("live" | "off"))
            {
                v["speak"]["trigger"] = json!("hold");
            }
            let next = ptt_core::Config::from_value(v).map_err(|issues| {
                AppError::with_detail(
                    ErrorCode::Internal,
                    format!("config_invalid:speak.mode:{}", issues.len()),
                )
            })?;
            Ok((Some(next), ()))
        })?;
        // 2026-12-03 票 06：三态控件点「一直说」必须是“开一直说”，包括模式本来就是 auto、
        // 但上一轮因降级/失败停下来的情况（旧实现同值早退 → 什么都不发生，用户以为彻底坏了）。
        // 仍只在配置已是 auto（写入成功或本来就是）时发；被虚拟麦前置门拦下的分支已在上面返回。
        if mode == SpeakMode::Auto && self.services().config.get().speak_mode() == SpeakMode::Auto {
            if let Some(rt) = self.services().speak.get() {
                rt.handle.send(crate::speak::Input::LiveResume);
            }
        }
        Ok((self.speak_mode_get(), applied))
    }

    /// 热键：三态循环（不翻译 → 按键翻译 → 自动翻译 → 不翻译）。
    pub fn speak_mode_toggle(&self) -> Result<(SpeakModeStateData, Applied), AppError> {
        let cur = self.services().config.get().speak_mode();
        self.speak_mode_set(cur.other())
    }
}
