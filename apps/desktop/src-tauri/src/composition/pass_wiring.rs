//! 原声直通的组合根接线（U7，规则见 spec/audio-pipeline.md §14）。
//!
//! - [`MicArbiter`]：麦克风开关的**唯一仲裁点**——发言 actor 要采集（`Notice::Capture`）或直通生效都要开麦，两者都不要才关；
//!   “只有 actor 要采集时帧才转给识别缓冲”（不按键时常开的麦克风帧只进直通，不进识别）。
//! - [`PassLifecycle`]：`PipelineHandle`，把会话起止、全停、配置快照（`speak.passthrough`、`speak.trigger`）喂给控制器。
//! - [`PassPoller`]：约 100ms 一次拉取外部输入（演练标志、输出设备风险、自环风险）、推进恢复滞后、让引擎收尾、对账麦克风。
//!
//! 事件 `passthrough_state` 由控制器的变化回调发出（回调在 `root` 里绑定，因为 `AppState` 晚于控制器创建）。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use ptt_core::{Action, Chain, Config};
use tokio::task::JoinHandle;

use super::mic_wiring::MicPump;
use super::pipeline::PipelineHandle;
use super::platform_events::{OutputRisk, PlatformPump};
use crate::speak::gate::EchoGate;
use crate::speak::passthrough::{PassController, PassEngine, PassMode};

/// 拉取外部输入的周期。恢复滞后 300ms 的精度由它决定。
pub const POLL_EVERY: Duration = Duration::from_millis(100);

/// 配置快照 → （直通取值，是否因连续模式强制暂停）（U7b，audio-pipeline §15）。
/// 模式 A/D：`speak.passthrough`（缺省/未知 = `auto`）原样（D 与 A 同为按键触发，按住期间直通静音、松开恢复）；
/// 模式 B/C（连续监听）：强制暂停（`Paused(live)`）。配置值从不被改写。
pub fn pass_cfg_of(cfg: &Config) -> (PassMode, bool) {
    (
        PassMode::parse(cfg.get_str("speak.passthrough").unwrap_or("auto")),
        cfg.speak_mode() == ptt_core::SpeakMode::Auto,
    )
}

/// 向导未完成（`onboarding.done=false` 且本次流程未走完）时原声直通按 `Off` 处理，不开麦
/// （F5：权限弹窗不得早于向导讲解；WA-13：引导期不采集）。配置值本身不改写，放行后下一次配置快照即恢复。
/// `read_only` = 配置只读（更新版本 / 迁移失败）：视为已 onboarded，直通照常（path-review-1201/01）。
pub fn gate_by_onboarding(mode: PassMode, cfg: &Config, read_only: bool) -> PassMode {
    if crate::onboarding_runtime::released(cfg, read_only) {
        mode
    } else {
        PassMode::Off
    }
}

/// 麦克风仲裁：actor 采集需求 ∪ 直通需求。
pub struct MicArbiter {
    pump: Arc<MicPump>,
    ctrl: Arc<PassController>,
    actor_on: Arc<AtomicBool>,
    /// 「我」的本地识别（记录开 + 不翻译）也要麦克风流：直通关着（配置关/无虚拟麦）时同样要开麦。
    self_rec: Arc<super::self_rec::SelfRecognizer>,
}

impl MicArbiter {
    pub fn new(
        pump: Arc<MicPump>,
        ctrl: Arc<PassController>,
        actor_on: Arc<AtomicBool>,
        self_rec: Arc<super::self_rec::SelfRecognizer>,
    ) -> Arc<Self> {
        Arc::new(Self {
            pump,
            ctrl,
            actor_on,
            self_rec,
        })
    }

    /// 直通需要 ∪ 「我」识别需要；一键全停（直通 `Paused(panic)`）或麦克风权限/设备坏了时，识别需求不单独把麦打开。
    fn wants_mic(&self) -> bool {
        use crate::speak::passthrough::{PassReason, PassState};
        self.ctrl.wants_mic()
            || (self.self_rec.wants_mic()
                && !matches!(
                    self.ctrl.state(),
                    PassState::Paused(PassReason::Panic) | PassState::Off(Some(PassReason::NoMic))
                ))
    }

    /// `Notice::Capture`：actor 要开/关采集。关时若直通仍需要麦克风则保持。
    pub fn set_actor(&self, on: bool) {
        self.actor_on.store(on, Ordering::Release);
        if on {
            self.pump.set_capture(true);
        } else if !self.wants_mic() {
            self.pump.set_capture(false);
        }
    }

    /// 对账：直通需要而没开 → 开（含全停/设备切换关掉之后的恢复）；都不需要而开着 → 关。
    /// 只对“直通需求”主动重试，actor 的开麦失败不在这里重试（那是按键语义，见 `MicPump`）。
    pub fn refresh(&self) {
        let want = self.wants_mic();
        let on = self.pump.is_on();
        if want && !on {
            self.pump.set_capture(true);
        } else if !want && on && !self.actor_on.load(Ordering::Acquire) {
            self.pump.set_capture(false);
        }
    }
}

/// 会话起止/全停/配置 → 控制器。
pub struct PassLifecycle {
    ctrl: Arc<PassController>,
    /// 发言运行时是否存在：不存在就没有“解除输出锁定”的一方，全停不得把直通锁死。
    speak_present: bool,
    /// 配置是否只读（启动期固定）：只读视为已 onboarded，直通不被 F5 门槛关掉。
    read_only: bool,
    last_mode: Mutex<Option<PassMode>>,
}

impl PassLifecycle {
    pub fn new(ctrl: Arc<PassController>, speak_present: bool, read_only: bool) -> Arc<Self> {
        Arc::new(Self {
            ctrl,
            speak_present,
            read_only,
            last_mode: Mutex::new(None),
        })
    }
}

impl PipelineHandle for PassLifecycle {
    fn run_actions(&self, _chain: Chain, _actions: &[Action]) {}

    /// 全停 = 真全停（用户 2026-11-02 裁定，N-140，§14.4c）：**同步**把直通置为 `Paused(panic)`（原声也停、释放麦克风），
    /// 不等发言 actor 的 `OutputLocked` 往返；解除只由 actor 宣告 `OutputUnlocked`（用户手动恢复）触发。
    /// 无发言运行时 = 没有人能宣告解除，保持旧行为（只短静音，随恢复滞后回直通）。
    fn panic_stop(&self) {
        if self.speak_present {
            self.ctrl.set_panic_locked(true);
        } else {
            self.ctrl.mute_for(50);
        }
    }

    fn session_started(&self, _session_id: u64) {
        self.ctrl.rearm();
        self.ctrl.set_session(true);
    }

    fn session_ended(&self, _session_id: u64) {
        self.ctrl.set_session(false);
    }

    fn configure(&self, cfg: &Config) {
        let (mode, live) = pass_cfg_of(cfg);
        let mode = gate_by_onboarding(mode, cfg, self.read_only);
        self.ctrl.set_mode(mode);
        self.ctrl.set_trigger_live(live);
        // 改过取值（含“恢复自动”）后给一次重试机会：之前的 no_mic/no_vmic 可能已经被用户修好。
        let mut last = self
            .last_mode
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if last.is_some_and(|m| m != mode) {
            self.ctrl.rearm();
        }
        *last = Some(mode);
    }
}

/// 周期拉取外部输入。
pub struct PassPoller {
    pub ctrl: Arc<PassController>,
    pub engine: Arc<PassEngine>,
    pub arbiter: Arc<MicArbiter>,
    pub pump: Arc<PlatformPump>,
    pub gate: Arc<EchoGate>,
    pub rehearsal: Arc<AtomicBool>,
    /// 上一次落日志的通路快照：变化（换设备、装/拔 BlackHole、默认输出被改）才再记一行。
    pub last_route: Mutex<Option<super::route_log::RouteInfo>>,
}

impl PassPoller {
    pub fn poll(&self) {
        let now = self.pump.route_info();
        let mut last = self
            .last_route
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if last.as_ref() != Some(&now) {
            super::route_log::log_route(&now);
            *last = Some(now);
        }
        drop(last);
        let risk = self.pump.output_risk();
        self.ctrl
            .set_rehearsal(self.rehearsal.load(Ordering::SeqCst));
        self.ctrl.set_speaker_output(risk == OutputRisk::Speaker);
        self.ctrl
            .set_self_loop(self.gate.listen_self_loop() || risk == OutputRisk::Virtual);
        self.ctrl.tick();
        self.engine.poke();
        self.arbiter.refresh();
    }

    pub fn spawn(self: Arc<Self>, rt: &tokio::runtime::Handle) -> JoinHandle<()> {
        rt.spawn(async move {
            let mut tick = tokio::time::interval(POLL_EVERY);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tick.tick().await;
                self.poll();
            }
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use ptt_platform::{AudioDevice, DeviceId, Transport};

    fn dev(name: &str, t: Transport) -> AudioDevice {
        AudioDevice {
            id: DeviceId("1".into()),
            uid: "u".into(),
            name: name.into(),
            is_input: false,
            is_output: true,
            transport: t,
        }
    }

    #[test]
    fn passthrough_is_gated_until_onboarding_done() {
        let c = Config::default();
        assert_eq!(gate_by_onboarding(PassMode::Auto, &c, false), PassMode::Off);
        // 只读配置（更新版本 / 迁移失败）视为已 onboarded：直通放行（path-review-1201/01）。
        assert_eq!(gate_by_onboarding(PassMode::Auto, &c, true), PassMode::Auto);
        let mut v = c.as_value().clone();
        v["onboarding"]["done"] = serde_json::json!(true);
        let c = Config::from_value(v).unwrap();
        assert_eq!(
            gate_by_onboarding(PassMode::Auto, &c, false),
            PassMode::Auto
        );
    }

    #[test]
    fn config_maps_to_mode_and_live_with_auto_default() {
        let c = Config::default();
        assert_eq!(pass_cfg_of(&c), (PassMode::Auto, false));
        // 全新安装默认 speak.mode=off（V2 G01）：直通照常（原声送出），不因 off 暂停
        assert_eq!(c.get_str("speak.mode"), Some("off"));
        let mut v = c.as_value().clone();
        v["speak"]["passthrough"] = serde_json::json!("off");
        v["speak"]["trigger"] = serde_json::json!("live");
        v["speak"]["mode"] = serde_json::json!("hold"); // 旧值 trigger=live 仅在 mode=hold 下读作 auto
        let c = Config::from_value(v).unwrap();
        assert_eq!(pass_cfg_of(&c), (PassMode::Off, true));
        let mut v = c.as_value().clone();
        v["speak"]["trigger"] = serde_json::json!("hold");
        v["speak"]["mode"] = serde_json::json!("auto");
        let c = Config::from_value(v).unwrap();
        assert_eq!(
            pass_cfg_of(&c),
            (PassMode::Off, true),
            "speak.mode=auto 同样强制暂停"
        );
    }

    #[test]
    fn output_risk_classifies_headphone_speaker_and_virtual() {
        use crate::composition::platform_events::output_risk_of as r;
        assert_eq!(
            r(&dev("AirPods Pro", Transport::Bluetooth)),
            OutputRisk::Headphone
        );
        assert_eq!(
            r(&dev("MacBook Pro Speakers", Transport::BuiltIn)),
            OutputRisk::Speaker
        );
        assert_eq!(
            r(&dev("External Headphones", Transport::BuiltIn)),
            OutputRisk::Headphone
        );
        // N-055：外接 USB 声卡接耳机（厂商中性命名）不得误判成外放。
        assert_eq!(
            r(&dev("USB Audio Device", Transport::Usb)),
            OutputRisk::Headphone
        );
        assert_eq!(
            r(&dev("Scarlett 2i2 USB", Transport::Usb)),
            OutputRisk::Headphone
        );
        // 名字明示外放的 USB 设备仍是外放。
        assert_eq!(r(&dev("USB Speaker", Transport::Usb)), OutputRisk::Speaker);
        assert_eq!(
            r(&dev("BlackHole 2ch", Transport::Virtual)),
            OutputRisk::Virtual
        );
        assert_eq!(
            r(&dev("Multi-Output", Transport::Aggregate)),
            OutputRisk::Virtual
        );
    }
}
