//! 会话编排（W1）：app 层驱动 `ptt_core::step`，两条链路各持一份 `ChainState`。
//!
//! 纯同步、无 Tauri/IO，便于单测；`AppState` 把它放在与 seq/gen 同一把锁里，
//! 变更后由 ipc 层发 `state` 事件并驱动托盘。命令（session_start/end、listen_pause/resume、panic_stop）都经这里。
//!
//! **状态机权威（W7，FT-72）**：旁听链路由本模块的 `step()` 驱动（旁听 actor 只执行动作并回灌事件）；
//! 发言链路的唯一状态机在发言 actor（`speak::Actor`，决策与动作执行同在一个串行队列里）。本模块里的 `speak`
//! `ChainState` 只是**镜像**：相位、输出锁定、代际号只经 [`SessionCore::speak_observe`]（发言 actor 的 `Notice`）更新，
//! **从不自己 `step` 发言链路**——两处各跑一份会在 PTT/确认/撤回窗口等多步流程里漂移（见 FT-72）。
//! 联动：发言侧宣告锁定时旁听同步锁定，发言侧解锁时旁听补发 `OutputUnlock`（旁听没有自己的解锁入口）。

use ptt_core::run::{capture_allowed, chain_may_start, Consumers};
use ptt_core::state::DegradeStep;
use ptt_core::UiEvent;
use ptt_core::{
    step, Action, AppError, Chain, ChainState, Config, ErrorCode, Event, Phase, StepCfg,
};

use crate::tray::{ListenMode, TrayInputs};

/// 一次分发的结果。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Dispatch {
    /// 至少有一个事件被状态机处理。
    pub handled: bool,
    /// 要落到实际链路的动作（已去掉 `Emit`/`BumpGen`）。
    pub pipeline_actions: Vec<(Chain, Action)>,
    /// 需要 +1 的代际号（`BumpGen` 与会话起止/暂停恢复）。
    pub gen_bumps: Vec<Chain>,
    /// 状态机要求给用户的非模态提示/横幅。
    pub ui: Vec<(Chain, UiEvent)>,
    /// 状态机要求显示的错误横幅（`ShowBanner`）。
    pub banners: Vec<(Chain, ErrorCode)>,
}

impl Dispatch {
    fn merge(&mut self, other: Dispatch) {
        self.handled |= other.handled;
        self.pipeline_actions.extend(other.pipeline_actions);
        self.gen_bumps.extend(other.gen_bumps);
        self.ui.extend(other.ui);
        self.banners.extend(other.banners);
    }

    /// 同一次操作里每条链路的代际号只 +1（多处产生的 `BumpGen` 合并）。
    fn finish(mut self) -> Self {
        let mut seen: Vec<Chain> = Vec::new();
        self.gen_bumps.retain(|c| {
            if seen.contains(c) {
                false
            } else {
                seen.push(*c);
                true
            }
        });
        self
    }
}

/// 发言 actor 对会话编排的观测（由 `speak::Notice` 映射而来；见模块说明）。
#[derive(Debug, Clone, PartialEq)]
pub enum SpeakObs {
    /// 发言链路相位变化。
    Phase(Phase),
    /// 发言链路代际号 +1。
    GenBumped,
    /// 发言状态机要求给用户的非模态提示（`OutputLocked/Unlocked` 会同步镜像的锁定状态）。
    Ui(UiEvent),
    /// 发言状态机要求显示的错误横幅。
    Banner(ErrorCode),
}

/// 两条链路的状态机驱动器。
#[derive(Debug, Clone)]
pub struct SessionCore {
    listen: ChainState,
    speak: ChainState,
    /// 记录区间的库 id（`Some` = 记录开）。V2：记录与旁听解耦，旁听可在无记录时常开（内存态）。
    session_id: Option<u64>,
    listen_paused: bool,
    /// 暂停是系统/故障造成的（V2-8c：自测自动修复只恢复这种；用户自己点的暂停不自动恢复，D55）。
    listen_paused_by_system: bool,
    /// 旁听链路已启动（应用启动 `listen_boot` 或旧 `session_start` 触发）。
    live: bool,
    /// 旁听由旧式 `session_start` 触发（未 boot）：此时 `session_end` 仍连带停旁听（旧行为不变）。
    live_by_session: bool,
    /// 运行总闸镜像（`run.enabled`，票 10）：关着时两条链路都不启动，重开恢复消费者组合。
    run_enabled: bool,
    /// 全停时旁听正在运行（且未被用户暂停）：全停恢复时由 `panic_resume_listen` 重新开始旁听（2026-11-29 G08）。
    listen_stopped_by_panic: bool,
}

impl Default for SessionCore {
    fn default() -> Self {
        Self::new()
    }
}

impl SessionCore {
    pub fn new() -> Self {
        Self {
            listen: ChainState::new(Chain::Listen),
            speak: ChainState::new(Chain::Speak),
            session_id: None,
            listen_paused: false,
            listen_paused_by_system: false,
            listen_stopped_by_panic: false,
            live: false,
            live_by_session: false,
            run_enabled: true,
        }
    }

    /// 运行总闸当前是否打开（`tray_state`/测试读）。
    pub fn run_enabled(&self) -> bool {
        self.run_enabled
    }

    /// 旁听链路此刻是否还有在途工作（运行关时据此决定是否告知「这一句没送出去」）。
    pub fn listen_busy(&self) -> bool {
        self.listen.phase != Phase::Idle
            || self.listen.inflight > 0
            || !self.listen.inflight_ids.is_empty()
    }

    /// 旁听链在途句数（已送识别、尚未出字幕）：HUD 阶段据此区分「在听」与「处理中」
    /// （旁听状态机的相位整场停在 Capturing，单看它无法知道识别/翻译还在跑）。
    pub fn listen_inflight(&self) -> u32 {
        self.listen.inflight
    }

    /// 配置里的运行总闸（旧配置缺键按 `true`，U-12）。
    fn run_of(cfg: &Config) -> bool {
        cfg.get_bool("run.enabled").unwrap_or(true)
    }

    /// 听侧消费者并集（U-18：运行开但全关仍不采集）。翻译字幕真值由 `listen.enabled`（意愿）
    /// 与依赖（`listen.voice` / 及时总结）共同决定，见 `Consumers::subtitle_effective`。
    fn consumers_of(&self, cfg: &Config) -> Consumers {
        Consumers {
            listen: cfg.get_bool("listen.enabled").unwrap_or(false),
            listen_voice: cfg.get_bool("listen.voice").unwrap_or(false),
            // 记录**不是**启动采集的消费者（G07：开始记录本身不拉起采集）。
            // 记录开着时收起字幕要保持采集见 `record_keeps_capture`。
            record: false,
            minutes: cfg.get_bool("llm.tasks.minutes.enabled").unwrap_or(false),
        }
    }

    /// 旁听链路是否允许按当前运行闸与消费者组合采集（U-18）。显式“开始记录/继续旁听”是本次的用户意图，
    /// 只受运行闸约束（见 `session_start` / `listen_resume`）。
    fn listen_may_capture(&self, cfg: &Config) -> bool {
        chain_may_start(self.run_enabled)
            && capture_allowed(self.run_enabled, self.consumers_of(cfg))
    }

    /// 已有记录会话时，收起字幕（消费者并集变空）**不**停采集：记录还在等这些句子（WB-9 / 字幕窗 §8）。
    /// 只影响“别停”，不影响“开始”：G07 仍是记录本身不拉起采集。
    fn record_keeps_capture(&self) -> bool {
        self.session_id.is_some()
    }

    /// 旁听链路是否已启动（常开旁听，不依赖记录）。
    pub fn live(&self) -> bool {
        self.live
    }
    /// 记录与旁听已解耦（应用已 boot）：此时结束记录不会连带停旁听。未 boot 的旧路径下会话 = 旁听，不适用。
    pub fn record_independent(&self) -> bool {
        self.live && !self.live_by_session
    }
    pub fn listen_paused(&self) -> bool {
        self.listen_paused
    }
    /// 当前暂停是系统/故障造成的（非用户）。
    pub fn listen_paused_by_system(&self) -> bool {
        self.listen_paused && self.listen_paused_by_system
    }

    /// 应用启动：起旁听（内存态，不建库行、无 `session_id`）。幂等。
    pub fn listen_boot(&mut self, cfg: &Config) -> Dispatch {
        if self.live {
            return Dispatch::default();
        }
        self.live = true;
        self.live_by_session = false;
        self.listen_paused = false;
        self.listen_paused_by_system = false;
        self.run_enabled = Self::run_of(cfg);
        let mut d = Dispatch {
            handled: true,
            gen_bumps: vec![Chain::Listen],
            ..Dispatch::default()
        };
        if self.listen_may_capture(cfg) {
            d.merge(self.dispatch(Chain::Listen, Event::SessionStart, &cfg.step_cfg()));
        }
        d.finish()
    }

    pub fn session_id(&self) -> Option<u64> {
        self.session_id
    }
    pub fn phase(&self, chain: Chain) -> Phase {
        self.chain(chain).phase
    }
    pub fn output_locked(&self, chain: Chain) -> bool {
        self.chain(chain).output_locked
    }

    fn chain(&self, c: Chain) -> &ChainState {
        match c {
            Chain::Listen => &self.listen,
            Chain::Speak => &self.speak,
        }
    }

    fn chain_mut(&mut self, c: Chain) -> &mut ChainState {
        match c {
            Chain::Listen => &mut self.listen,
            Chain::Speak => &mut self.speak,
        }
    }

    /// 给**旁听**链路的状态机一个事件（链路自己的状态表决定是否有效）。
    ///
    /// 发言链路不经这里：它的状态机在发言 actor 里，见模块说明与 [`Self::speak_observe`]。
    pub fn dispatch(&mut self, chain: Chain, ev: Event, cfg: &StepCfg) -> Dispatch {
        let t = step(self.chain(chain), ev, cfg);
        if !t.handled {
            return Dispatch::default();
        }
        *self.chain_mut(chain) = t.state;
        let mut d = Dispatch {
            handled: true,
            ..Dispatch::default()
        };
        for a in t.actions {
            match a {
                Action::Emit(u) => d.ui.push((chain, u)),
                Action::BumpGen(c) => d.gen_bumps.push(c),
                Action::ShowBanner(code) => d.banners.push((chain, code)),
                other => d.pipeline_actions.push((chain, other)),
            }
        }
        d
    }

    /// 发言 actor 的观测 → 镜像状态 + 对外事件。
    ///
    /// - `OutputLocked`：首次宣告才发事件（发言侧在“锁定期间打字被拒”时会重发该事件，这里按镜像去重）；
    ///   旁听链路尚未锁定（发言侧自行进入锁定、不是经 [`Self::panic_stop`]）时同步让旁听也处理一次 `PanicStop`；
    /// - `OutputUnlocked`：镜像由锁定变为解锁才发事件，并让旁听补发 `OutputUnlock`
    ///   （一键全停会同时锁两条链路，而旁听没有自己的解锁入口，不补发则旁听朗读永远被锁，backlog C 节 P0）。
    pub fn speak_observe(&mut self, obs: SpeakObs, cfg: &StepCfg) -> Dispatch {
        let mut d = Dispatch {
            handled: true,
            ..Dispatch::default()
        };
        match obs {
            SpeakObs::Phase(p) => self.speak.phase = p,
            SpeakObs::GenBumped => d.gen_bumps.push(Chain::Speak),
            SpeakObs::Banner(code) => d.banners.push((Chain::Speak, code)),
            SpeakObs::Ui(UiEvent::OutputLocked) => {
                if self.speak.output_locked {
                    return Dispatch::default();
                }
                self.speak.output_locked = true;
                d.ui.push((Chain::Speak, UiEvent::OutputLocked));
                if !self.listen.output_locked {
                    d.merge(self.dispatch(Chain::Listen, Event::PanicStop, cfg));
                }
            }
            SpeakObs::Ui(UiEvent::OutputUnlocked) => {
                if !self.speak.output_locked {
                    return Dispatch::default();
                }
                self.speak.output_locked = false;
                d.ui.push((Chain::Speak, UiEvent::OutputUnlocked));
                d.merge(self.dispatch(Chain::Listen, Event::OutputUnlock, cfg));
            }
            // 发言静音（T-0048）：状态机标志在发言 actor 里，这里只镜像给 `tray_state`（不单独外发事件）。
            SpeakObs::Ui(UiEvent::SpeakMuteChanged { muted }) => {
                if self.speak.speak_muted == muted {
                    return Dispatch::default();
                }
                self.speak.speak_muted = muted;
                d.ui.push((Chain::Speak, UiEvent::SpeakMuteChanged { muted }));
            }
            // 全局事实（网络/后端切换/熔断）由外部事件同时喂给两条链路，两边的状态机都会 `Emit` 同一个 UiEvent；
            // 只让旁听那份对外发（它在会话外也始终被驱动），发言侧这份丢弃，否则前端会收到成对的重复事件。
            SpeakObs::Ui(
                UiEvent::NetworkStatus { .. }
                | UiEvent::BackendSwitched { .. }
                | UiEvent::BreakerChanged { .. },
            ) => return Dispatch::default(),
            SpeakObs::Ui(u) => d.ui.push((Chain::Speak, u)),
        }
        d.finish()
    }

    pub fn session_start(&mut self, cfg: &Config, session_id: u64) -> Result<Dispatch, AppError> {
        if self.session_id.is_some() {
            return Err(AppError::internal("session_already_active"));
        }
        if self.live {
            // 旁听已常开：记录开始只登记记录 id，不重置链路（在途字幕/锁定/降级台阶保持）。
            self.session_id = Some(session_id);
            return Ok(Dispatch {
                handled: true,
                ..Dispatch::default()
            });
        }
        self.live = true;
        self.live_by_session = true;
        // 新会话从干净状态开始（含输出锁定、积压、降级台阶）。
        self.listen = ChainState::new(Chain::Listen);
        // 发言静音是运行态：会前就开了静音的，到会议里仍然有效（发言 actor 的标志也不会在会话开始时复位），镜像要同步保留。
        let muted = self.speak.speak_muted;
        self.speak = ChainState::new(Chain::Speak);
        self.speak.speak_muted = muted;
        self.session_id = Some(session_id);
        self.listen_paused = false;
        self.listen_paused_by_system = false;
        self.run_enabled = Self::run_of(cfg);
        let mut d = Dispatch {
            handled: true,
            gen_bumps: vec![Chain::Listen, Chain::Speak],
            ..Dispatch::default()
        };
        // 运行关着不启动；消费者全关（`listen.enabled=false` 且无字幕等）也不采集（票 10 / U-18）。
        // 用户显式点“开始旁听”经 `listen_resume` 补一次启动（见 `listen_start`）。
        if self.listen_may_capture(cfg) {
            d.merge(self.dispatch(Chain::Listen, Event::SessionStart, &cfg.step_cfg()));
        }
        Ok(d.finish())
    }

    pub fn session_end(&mut self, cfg: &Config) -> Dispatch {
        if self.session_id.is_none() {
            return Dispatch::default();
        }
        if !self.live_by_session {
            // 记录结束：旁听常开，不停采集、不重置链路。
            self.session_id = None;
            return Dispatch {
                handled: true,
                ..Dispatch::default()
            };
        }
        let sc = cfg.step_cfg();
        let mut d = Dispatch {
            handled: true,
            gen_bumps: vec![Chain::Listen, Chain::Speak],
            ..Dispatch::default()
        };
        // 发言链路的 `SessionEnd` 由发言 actor 自己处理（链路句柄 `session_ended`）；这里只重置镜像。
        d.merge(self.dispatch(Chain::Listen, Event::SessionEnd, &sc));
        // 会话结束后两条链路回到初始状态（含输出锁定标记）。
        self.listen = ChainState::new(Chain::Listen);
        self.speak = ChainState::new(Chain::Speak);
        self.session_id = None;
        self.listen_paused = false;
        self.listen_paused_by_system = false;
        self.live = false;
        self.live_by_session = false;
        d.finish()
    }

    fn need_session(&self) -> Result<(), AppError> {
        if self.live {
            Ok(())
        } else {
            Err(AppError::internal("no_active_session"))
        }
    }

    /// 暂停旁听（运行态，不改配置 `listen.enabled`，否则预设会被翻成 custom）。幂等。
    pub fn listen_pause(&mut self, cfg: &Config) -> Result<Dispatch, AppError> {
        self.need_session()?;
        self.listen_paused = true;
        self.listen_paused_by_system = false;
        Ok(self
            .dispatch(Chain::Listen, Event::ListenPause, &cfg.step_cfg())
            .finish())
    }

    /// 系统/故障暂停旁听（V2-8c 起为自测自动修复 `listen_resume` 的恢复对象；当前生产路径里没有故障暂停的来源，API 先备好）。
    pub fn listen_pause_by_system(&mut self, cfg: &Config) -> Result<Dispatch, AppError> {
        let d = self.listen_pause(cfg)?;
        self.listen_paused_by_system = true;
        Ok(d)
    }

    /// 继续旁听（也用于托盘“开始旁听”在 `listen.enabled=false` 时的显式开启）。幂等。
    pub fn listen_resume(&mut self, cfg: &Config) -> Result<Dispatch, AppError> {
        self.need_session()?;
        self.listen_paused = false;
        self.listen_paused_by_system = false;
        // 运行关着不启动（票 10；运行 = 总闸，不是可被“重新检测”绕过的门禁）。
        // 显式“继续旁听”是本次的用户意图，不受消费者开关存档值限制（U-18 约束的是自动/待命路径）。
        if !chain_may_start(self.run_enabled) {
            return Ok(Dispatch::default());
        }
        Ok(self
            .dispatch(Chain::Listen, Event::ListenResume, &cfg.step_cfg())
            .finish())
    }

    /// 一键全停：旁听链路处理 `PanicStop`（停朗读、清队列、取消在途、关闸门并锁定输出）。
    /// 发言链路的 `PanicStop` 由调用方经链路句柄（`PipelineHandle::panic_stop`）投给发言 actor，
    /// 它的锁定/解锁事件稍后经 [`Self::speak_observe`] 回来。
    ///
    /// 没有发言运行时（没有 PTT 可解锁）时，调用方必须在**全停动作批之后**单独下发
    /// [`Self::listen_unlock`]：`deliver_to_pipeline` 先跑 UI 事件再跑动作，若把解锁并进同一批，
    /// 同批的 `CloseGate` 会晚于解锁把闸门重新关上，旁听朗读永久静音。
    pub fn panic_stop(&mut self, cfg: &Config) -> Dispatch {
        let sc = cfg.step_cfg();
        // 全停停采集；记下旁听原本在跑（未被用户暂停），恢复时由 `panic_resume_listen` 重新开始。
        self.listen_stopped_by_panic |=
            self.live && !self.listen_paused && self.listen.phase != Phase::Idle;
        let mut d = self.dispatch(Chain::Listen, Event::PanicStop, &sc);
        d.handled = true;
        d.finish()
    }

    /// 无发言运行时的一次性旁听解锁（全停动作批之后单独下发）：发 `UiEvent::OutputUnlocked`，
    /// 让 listen actor 的 `gate_closed` 与云腿 `voice_muted` 清掉。幂等（未锁定 → 空批）。
    pub fn listen_unlock(&mut self, cfg: &Config) -> Dispatch {
        self.dispatch(Chain::Listen, Event::OutputUnlock, &cfg.step_cfg())
    }

    /// 全停恢复后重新开始旁听（G08）：仅当全停前旁听在跑且用户没有暂停、运行总闸开着。幂等（取走即清）。
    pub fn panic_resume_listen(&mut self, cfg: &Config) -> Dispatch {
        if !std::mem::take(&mut self.listen_stopped_by_panic) {
            return Dispatch::default();
        }
        if !self.live || self.listen_paused || !chain_may_start(self.run_enabled) {
            return Dispatch::default();
        }
        // 旁听的输出锁随发言侧解锁异步到达；恢复时先在旁听侧解锁（已解锁则为空操作），再拉起采集。
        let sc = cfg.step_cfg();
        let mut d = self.dispatch(Chain::Listen, Event::OutputUnlock, &sc);
        d.merge(self.dispatch(Chain::Listen, Event::ListenResume, &sc));
        d.finish()
    }

    /// 配置键变化通知（旁听链路据此决定是否重建设备等；发言链路经 `PipelineHandle::configure` 拿整份配置快照）。
    ///
    /// 票 10：`run.enabled` 变化在这里落成「立即停 / 重开恢复」；消费者并集（翻译字幕 /
    /// 听译文 / 及时总结）变化按 U-18 启停采集。运行闸落下后**在途句立即丢弃**（`ListenPause` 内含
    /// `StopCapture + CancelInflight`），不留在途跑完的口子（LC-1）。`subtitle.enabled` 只表示窗口
    /// 可见性，不参与采集判定（2026-11-25「说话并入字幕」）。
    pub fn config_changed(&mut self, cfg: &Config, keys: Vec<String>) -> Dispatch {
        let sc = cfg.step_cfg();
        let mut d = Dispatch::default();
        let run = Self::run_of(cfg);
        let run_changed = run != self.run_enabled;
        self.run_enabled = run;

        let consumers_touched = keys.iter().any(|k| {
            k == "listen.enabled"
                || k == "listen.voice"
                || k == "llm.tasks.minutes.enabled"
                || k.starts_with("llm.tasks.minutes.")
        });

        if run_changed && !run {
            self.drain_listen_for_run_off(&mut d, &sc);
        } else if run_changed && run {
            if self.live && !self.listen_paused && self.listen_may_capture(cfg) {
                d.merge(self.dispatch(Chain::Listen, Event::ListenResume, &sc));
            }
        } else if consumers_touched && self.live && !self.listen_paused {
            let may_start = self.listen_may_capture(cfg);
            // 停止侧多一条：记录还在进行时，消费者并集变空也不停采集、不丢在途句（WB-9）。
            let may_keep = may_start || self.record_keeps_capture();
            let capturing = self.listen.phase == Phase::Capturing;
            if !may_keep && capturing {
                // U-18：消费者全关不采集（不是关运行，故不提示丢弃）。
                d.merge(self.dispatch(Chain::Listen, Event::ListenPause, &sc));
            } else if may_start && !capturing && self.listen.phase == Phase::Idle {
                d.merge(self.dispatch(Chain::Listen, Event::ListenResume, &sc));
            }
        }
        d.merge(self.dispatch(Chain::Listen, Event::ConfigChanged { keys }, &sc));
        d.finish()
    }

    /// 运行关：旁听立即停（含在途句丢弃）；没有在途就不产生动作。
    fn drain_listen_for_run_off(&mut self, d: &mut Dispatch, sc: &StepCfg) {
        if !self.live {
            return;
        }
        if self.listen.phase != Phase::Idle || self.listen.inflight > 0 {
            d.merge(self.dispatch(Chain::Listen, Event::ListenPause, sc));
        }
    }

    /// 托盘状态源。
    pub fn tray_inputs(&self) -> TrayInputs {
        let sp = self.speak.phase;
        let any = |f: fn(&ChainState) -> bool| f(&self.listen) || f(&self.speak);
        TrayInputs {
            listen: match (self.live, self.listen_paused) {
                (false, _) => ListenMode::Off,
                (true, true) => ListenMode::Paused,
                // 全停后采集已停（或已解锁但还没重新采集）：不得仍报「在听」（票 11）。
                (true, false) if self.listen.output_locked || self.listen_stopped_by_panic => {
                    ListenMode::Paused
                }
                // N-1354 / U-18：`live` 只表示旁听链已 boot，不代表正在采集；相位 Idle 说明
                // 消费者全关且没有显式开始旁听 → 「待命」，不得报「工作中」。
                (true, false) if self.listen.phase == Phase::Idle => ListenMode::Off,
                (true, false) => ListenMode::On,
            },
            preparing: false,
            recording: matches!(sp, Phase::Capturing | Phase::Locked),
            await_confirm: sp == Phase::AwaitConfirm,
            on_air: sp == Phase::Outputting,
            degraded: any(|c| c.breaker_open || c.degrade_step != DegradeStep::None),
            offline: any(|c| !c.online),
            emergency_stop: self.speak.output_locked,
            error: false,
            session_active: self.session_id.is_some(),
            speak_muted: self.speak.speak_muted,
            degraded_reason: self.degraded_reason(),
            run_off: !self.run_enabled,
        }
    }

    /// 降级原因：翻译熔断优先于性能降级台阶；都没有则 None。
    fn degraded_reason(&self) -> Option<&'static str> {
        let both = [&self.listen, &self.speak];
        if both.iter().any(|c| c.breaker_open) {
            Some("translate_down")
        } else if both.iter().any(|c| c.degrade_step != DegradeStep::None) {
            Some("perf")
        } else {
            None
        }
    }

    /// 会议/发言进行中（退出需确认）。
    pub fn meeting_active(&self) -> bool {
        self.tray_inputs().meeting_active()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ptt_core::state::OutputMode;
    use serde_json::json;

    /// 链路测试的前提是旁听已显式打开（UX-8 起 `listen.enabled` 默认 false）。
    fn cfg() -> Config {
        cfg_with(|v| v["listen"]["enabled"] = json!(true))
    }

    fn cfg_with(f: impl FnOnce(&mut serde_json::Value)) -> Config {
        let mut v = Config::default().as_value().clone();
        f(&mut v);
        Config::from_value(v).unwrap()
    }

    /// U-18：三个「听」消费者全关（运行开）。
    fn all_consumers_off(v: &mut serde_json::Value) {
        v["listen"]["enabled"] = json!(false);
        v["listen"]["voice"] = json!(false);
        v["llm"]["tasks"]["minutes"]["enabled"] = json!(false);
    }

    #[test]
    fn session_start_begins_listening_and_bumps_both_gens() {
        let mut s = SessionCore::new();
        let d = s.session_start(&cfg(), 7).unwrap();
        assert!(d.handled);
        assert_eq!(s.session_id(), Some(7));
        assert_eq!(s.phase(Chain::Listen), Phase::Capturing);
        assert!(d
            .pipeline_actions
            .contains(&(Chain::Listen, Action::StartCapture)));
        assert!(d.gen_bumps.contains(&Chain::Listen) && d.gen_bumps.contains(&Chain::Speak));
        let t = s.tray_inputs();
        assert_eq!(t.listen, ListenMode::On);
        assert!(s.meeting_active());
    }

    #[test]
    fn second_session_start_is_rejected_without_state_change() {
        let mut s = SessionCore::new();
        s.session_start(&cfg(), 1).unwrap();
        let e = s.session_start(&cfg(), 2).unwrap_err();
        assert_eq!(e.code, ErrorCode::Internal);
        assert_eq!(e.detail.as_deref(), Some("session_already_active"));
        assert_eq!(s.session_id(), Some(1));
    }

    #[test]
    fn listen_disabled_still_opens_session_but_does_not_capture() {
        let mut s = SessionCore::new();
        let c = cfg_with(|v| v["listen"]["enabled"] = json!(false));
        let d = s.session_start(&c, 3).unwrap();
        assert_eq!(s.session_id(), Some(3));
        assert_eq!(s.phase(Chain::Listen), Phase::Idle);
        assert!(!d
            .pipeline_actions
            .iter()
            .any(|(_, a)| *a == Action::StartCapture));
        // 会话在进行：退出仍须确认
        assert!(s.meeting_active());
    }

    #[test]
    fn pause_resume_roundtrip_and_gen_bump_on_pause() {
        let mut s = SessionCore::new();
        s.session_start(&cfg(), 1).unwrap();
        let d = s.listen_pause(&cfg()).unwrap();
        assert!(d
            .pipeline_actions
            .contains(&(Chain::Listen, Action::CancelInflight)));
        // spec：listen 链路“暂停→继续”代际号 +1（排空动作里已 +1，resume 不再重复）
        assert!(d.gen_bumps.contains(&Chain::Listen));
        assert_eq!(s.phase(Chain::Listen), Phase::Idle);
        assert_eq!(s.tray_inputs().listen, ListenMode::Paused);
        // 重复暂停幂等
        assert!(s.listen_pause(&cfg()).is_ok());
        assert_eq!(s.tray_inputs().listen, ListenMode::Paused);
        let d = s.listen_resume(&cfg()).unwrap();
        assert_eq!(s.phase(Chain::Listen), Phase::Capturing);
        assert_eq!(s.tray_inputs().listen, ListenMode::On);
        assert!(d
            .pipeline_actions
            .contains(&(Chain::Listen, Action::StartCapture)));
    }

    #[test]
    fn pause_and_resume_without_session_are_errors() {
        let mut s = SessionCore::new();
        assert_eq!(
            s.listen_pause(&cfg()).unwrap_err().detail.as_deref(),
            Some("no_active_session")
        );
        assert_eq!(
            s.listen_resume(&cfg()).unwrap_err().detail.as_deref(),
            Some("no_active_session")
        );
    }

    #[test]
    fn session_end_stops_capture_and_clears_session() {
        let mut s = SessionCore::new();
        s.session_start(&cfg(), 1).unwrap();
        let d = s.session_end(&cfg());
        assert!(d
            .pipeline_actions
            .contains(&(Chain::Listen, Action::StopCapture)));
        assert_eq!(s.session_id(), None);
        assert_eq!(s.phase(Chain::Listen), Phase::Idle);
        assert_eq!(s.tray_inputs().listen, ListenMode::Off);
        assert!(!s.meeting_active());
        assert!(d.gen_bumps.contains(&Chain::Listen) && d.gen_bumps.contains(&Chain::Speak));
    }

    #[test]
    fn panic_stop_locks_listen_then_speak_observations_mirror_lock_and_unlock() {
        let mut s = SessionCore::new();
        let c = cfg();
        let sc = c.step_cfg();
        s.session_start(&c, 1).unwrap();
        let d = s.panic_stop(&c);
        for a in [
            Action::StopPlayback,
            Action::ClearTtsQueue,
            Action::CancelInflight,
            Action::CloseGate,
        ] {
            assert!(
                d.pipeline_actions.contains(&(Chain::Listen, a.clone())),
                "listen 缺 {a:?}"
            );
        }
        assert!(
            !d.pipeline_actions.iter().any(|(c, _)| *c == Chain::Speak),
            "发言链路的动作由发言 actor 自己执行，镜像不产出"
        );
        assert!(s.output_locked(Chain::Listen) && !s.output_locked(Chain::Speak));
        // 发言 actor 宣告锁定 → 镜像锁定并发一次事件，旁听已锁（不重复处理）
        let d = s.speak_observe(SpeakObs::Ui(UiEvent::OutputLocked), &sc);
        assert_eq!(d.ui, vec![(Chain::Speak, UiEvent::OutputLocked)]);
        assert!(d.pipeline_actions.is_empty());
        assert!(s.tray_inputs().emergency_stop);
        // 重复宣告（锁定期间打字被拒会重发）按镜像去重
        assert!(s
            .speak_observe(SpeakObs::Ui(UiEvent::OutputLocked), &sc)
            .ui
            .is_empty());
        // PTT 再按 → 发言侧解锁，旁听侧同步补发 OutputUnlock（两条链路各自宣告，旁听 actor/云腿靠它清闸）
        let d = s.speak_observe(SpeakObs::Ui(UiEvent::OutputUnlocked), &sc);
        assert_eq!(
            d.ui,
            vec![
                (Chain::Speak, UiEvent::OutputUnlocked),
                (Chain::Listen, UiEvent::OutputUnlocked),
            ]
        );
        assert!(!s.output_locked(Chain::Speak));
        assert!(!s.output_locked(Chain::Listen));
        assert!(!s.tray_inputs().emergency_stop);
        // 已解锁后的重复解锁不再发事件
        assert!(s
            .speak_observe(SpeakObs::Ui(UiEvent::OutputUnlocked), &sc)
            .ui
            .is_empty());
    }

    #[test]
    fn speak_side_lock_without_app_panic_also_locks_listen() {
        let mut s = SessionCore::new();
        let c = cfg();
        s.session_start(&c, 1).unwrap();
        // 例如发言命令层直接给 actor 投 PanicStop（没走 AppState::panic_stop）
        let d = s.speak_observe(SpeakObs::Ui(UiEvent::OutputLocked), &c.step_cfg());
        assert!(d
            .pipeline_actions
            .contains(&(Chain::Listen, Action::CloseGate)));
        assert!(s.output_locked(Chain::Listen) && s.output_locked(Chain::Speak));
    }

    #[test]
    fn panic_stop_reports_listen_paused_until_capture_restarts() {
        let mut s = SessionCore::new();
        let c = cfg();
        s.session_start(&c, 1).unwrap();
        assert_eq!(s.tray_inputs().listen, ListenMode::On);
        s.panic_stop(&c);
        assert_eq!(
            s.tray_inputs().listen,
            ListenMode::Paused,
            "全停后采集已停，托盘旁听不得仍报「在听」"
        );
        // 发言侧宣告锁定/解锁（真实时序：actor 的锁定稍后回来）后、旁听采集真正恢复前，仍是暂停（不能闪回 On）。
        s.speak_observe(SpeakObs::Ui(UiEvent::OutputLocked), &c.step_cfg());
        s.speak_observe(SpeakObs::Ui(UiEvent::OutputUnlocked), &c.step_cfg());
        assert_eq!(s.tray_inputs().listen, ListenMode::Paused);
        let d = s.panic_resume_listen(&c);
        assert!(
            d.pipeline_actions
                .contains(&(Chain::Listen, Action::StartCapture)),
            "恢复后应重新拉起采集"
        );
        assert_eq!(s.tray_inputs().listen, ListenMode::On);
    }

    #[test]
    fn listen_unlock_clears_lock_and_emits_after_panic_batch() {
        let mut s = SessionCore::new();
        let c = cfg();
        s.session_start(&c, 1).unwrap();
        // 状态机这一层：全停批只锁定；解锁由调用方在批后单独下发（同批会被 CloseGate 重关）。
        s.panic_stop(&c);
        assert!(s.output_locked(Chain::Listen));
        let d = s.listen_unlock(&c);
        assert!(
            !s.output_locked(Chain::Listen),
            "没有 PTT 可解锁：不得永久锁死"
        );
        assert_eq!(d.ui, vec![(Chain::Listen, UiEvent::OutputUnlocked)]);
        // 已解锁再解锁：空批，不重复发事件。
        assert!(s.listen_unlock(&c).ui.is_empty());
    }

    #[test]
    fn panic_stop_without_session_is_safe() {
        let mut s = SessionCore::new();
        let d = s.panic_stop(&cfg());
        assert!(d
            .pipeline_actions
            .iter()
            .any(|(_, a)| *a == Action::CloseGate));
        assert_eq!(s.session_id(), None);
    }

    #[test]
    fn speak_observations_drive_phase_gen_banner_and_tray() {
        let mut s = SessionCore::new();
        let c = cfg();
        let sc = c.step_cfg();
        assert!(sc.speak_output != OutputMode::Subtitle);
        s.session_start(&c, 1).unwrap();
        s.speak_observe(SpeakObs::Phase(Phase::Capturing), &sc);
        assert_eq!(s.phase(Chain::Speak), Phase::Capturing);
        assert!(s.tray_inputs().recording);
        assert!(s.meeting_active());
        let d = s.speak_observe(SpeakObs::GenBumped, &sc);
        assert_eq!(d.gen_bumps, vec![Chain::Speak]);
        let d = s.speak_observe(SpeakObs::Banner(ErrorCode::DeviceSame), &sc);
        assert_eq!(d.banners, vec![(Chain::Speak, ErrorCode::DeviceSame)]);
        let d = s.speak_observe(
            SpeakObs::Ui(UiEvent::HotkeyBusy {
                reason: ptt_core::state::BusyReason::Processing,
            }),
            &sc,
        );
        assert_eq!(d.ui.len(), 1);
    }

    #[test]
    fn global_facts_observed_from_speak_are_dropped_to_avoid_duplicate_events() {
        let mut s = SessionCore::new();
        let c = cfg();
        let sc = c.step_cfg();
        for u in [
            UiEvent::NetworkStatus { online: false },
            UiEvent::BackendSwitched {
                task: "translate".into(),
                from: "a".into(),
                to: "b".into(),
            },
            UiEvent::BreakerChanged { open: true },
        ] {
            let d = s.speak_observe(SpeakObs::Ui(u), &sc);
            assert!(!d.handled && d.ui.is_empty());
        }
    }

    #[test]
    fn session_end_resets_speak_mirror() {
        let mut s = SessionCore::new();
        let c = cfg();
        let sc = c.step_cfg();
        s.session_start(&c, 1).unwrap();
        s.speak_observe(SpeakObs::Phase(Phase::Outputting), &sc);
        s.speak_observe(SpeakObs::Ui(UiEvent::OutputLocked), &sc);
        s.session_end(&c);
        assert_eq!(s.phase(Chain::Speak), Phase::Idle);
        assert!(!s.output_locked(Chain::Speak) && !s.output_locked(Chain::Listen));
    }

    #[test]
    fn device_config_change_while_capturing_rebuilds_devices() {
        let mut s = SessionCore::new();
        let c = cfg();
        s.session_start(&c, 1).unwrap();
        let d = s.config_changed(&c, vec!["devices.mic_uid".into()]);
        assert!(d
            .pipeline_actions
            .contains(&(Chain::Listen, Action::RebuildDevices)));
        // 非设备键：只有 UI 提示，不重建
        let d = s.config_changed(&c, vec!["subtitle.font_size".into()]);
        assert!(!d
            .pipeline_actions
            .iter()
            .any(|(_, a)| *a == Action::RebuildDevices));
    }

    /// WB-9 / spec 字幕窗 §8：记录开着时收起字幕只关显示，停采集会丢在途句；记录是旁听消费者。
    #[test]
    fn closing_subtitle_while_recording_keeps_capture_and_inflight() {
        let mut s = SessionCore::new();
        let on = cfg_with(|v| {
            v["listen"]["enabled"] = json!(true);
            v["subtitle"]["enabled"] = json!(true);
        });
        s.listen_boot(&on);
        assert_eq!(s.phase(Chain::Listen), Phase::Capturing);
        s.session_start(&on, 9).unwrap();
        let closed = cfg_with(|v| {
            v["listen"]["enabled"] = json!(true);
            v["subtitle"]["enabled"] = json!(false);
        });
        let d = s.config_changed(&closed, vec!["subtitle.enabled".into()]);
        assert_eq!(
            s.phase(Chain::Listen),
            Phase::Capturing,
            "记录开着：收起字幕不清采集；actions={:?}",
            d.pipeline_actions
        );
        assert!(
            !d.pipeline_actions
                .iter()
                .any(|(_, a)| *a == Action::CancelInflight),
            "正在翻的那句不丢；actions={:?}",
            d.pipeline_actions
        );
    }

    /// 对照：没有记录（无会话）时，翻译字幕是唯一消费者，关掉它即停采集并清在途句。
    #[test]
    fn closing_translation_subtitle_without_a_record_stops_capture() {
        let mut s = SessionCore::new();
        let on = cfg_with(|v| {
            v["listen"]["enabled"] = json!(true);
            v["subtitle"]["enabled"] = json!(true);
        });
        s.listen_boot(&on);
        let closed = cfg_with(|v| {
            v["listen"]["enabled"] = json!(false);
            v["subtitle"]["enabled"] = json!(true);
        });
        let d = s.config_changed(&closed, vec!["listen.enabled".into()]);
        assert_eq!(s.phase(Chain::Listen), Phase::Idle);
        assert!(d
            .pipeline_actions
            .iter()
            .any(|(_, a)| *a == Action::CancelInflight));
    }

    #[test]
    fn run_off_immediately_stops_listen_and_run_on_resumes() {
        let mut s = SessionCore::new();
        let c = cfg();
        s.listen_boot(&c);
        assert_eq!(s.phase(Chain::Listen), Phase::Capturing);
        let off = cfg_with(|v| v["run"]["enabled"] = json!(false));
        let d = s.config_changed(&off, vec!["run.enabled".into()]);
        assert!(
            d.pipeline_actions
                .contains(&(Chain::Listen, Action::StopCapture)),
            "关运行立即停采集（LC-1）；actions={:?}",
            d.pipeline_actions
        );
        assert_eq!(s.phase(Chain::Listen), Phase::Idle);
        let on = cfg();
        s.config_changed(&on, vec!["run.enabled".into()]);
        assert_eq!(
            s.phase(Chain::Listen),
            Phase::Capturing,
            "重开按原组合恢复（U-13）"
        );
    }

    #[test]
    fn run_off_boot_does_not_start_capture() {
        let mut s = SessionCore::new();
        let c = cfg_with(|v| v["run"]["enabled"] = json!(false));
        let d = s.listen_boot(&c);
        assert!(
            !d.pipeline_actions
                .iter()
                .any(|(_, a)| *a == Action::StartCapture),
            "运行关着不启动采集（不是启动后丢弃）"
        );
        assert_eq!(s.phase(Chain::Listen), Phase::Idle);
        assert!(!s.run_enabled());
        assert_eq!(
            s.tray_inputs().listen,
            ListenMode::Off,
            "运行关不采集，托盘也不得报「在听」"
        );
        assert!(s.tray_inputs().run_off);
    }

    #[test]
    fn new_session_after_end_starts_with_fresh_unlocked_state() {
        let mut s = SessionCore::new();
        let c = cfg();
        s.session_start(&c, 1).unwrap();
        s.panic_stop(&c);
        s.speak_observe(SpeakObs::Ui(UiEvent::OutputLocked), &c.step_cfg());
        s.session_end(&c);
        s.session_start(&c, 2).unwrap();
        assert!(!s.output_locked(Chain::Listen) && !s.output_locked(Chain::Speak));
        assert_eq!(s.phase(Chain::Listen), Phase::Capturing);
    }

    // ───────────── V2 G07：旁听常开，记录只管落库 ─────────────

    #[test]
    fn boot_starts_listening_without_a_session_and_is_not_a_meeting() {
        let mut s = SessionCore::new();
        let d = s.listen_boot(&cfg());
        assert!(d
            .pipeline_actions
            .contains(&(Chain::Listen, Action::StartCapture)));
        assert_eq!(s.session_id(), None, "常开不产生记录 id");
        assert_eq!(s.phase(Chain::Listen), Phase::Capturing);
        assert_eq!(s.tray_inputs().listen, ListenMode::On);
        assert!(!s.meeting_active(), "旁听常开不等于在开会（退出不需确认）");
        // 无记录时暂停/继续旁听可用
        assert!(s.listen_pause(&cfg()).is_ok());
        assert_eq!(s.tray_inputs().listen, ListenMode::Paused);
        assert!(s.listen_resume(&cfg()).is_ok());
        // 幂等
        assert!(!s.listen_boot(&cfg()).handled);
    }

    /// N-1354 / U-18：boot 后消费者全关（运行开）→ 待命，不是「工作中」。
    #[test]
    fn boot_with_all_listen_consumers_off_reports_idle() {
        let mut s = SessionCore::new();
        let off = cfg_with(all_consumers_off);
        let d = s.listen_boot(&off);
        assert!(
            !d.pipeline_actions
                .iter()
                .any(|(_, a)| *a == Action::StartCapture),
            "消费者全关不启动采集（U-18）"
        );
        assert_eq!(s.phase(Chain::Listen), Phase::Idle);
        assert_eq!(
            s.tray_inputs().listen,
            ListenMode::Off,
            "没在采集就不得报「在听」"
        );
        assert!(!s.tray_inputs().run_off);
    }

    /// N-1354：消费者在开与全关之间切换，托盘随之「工作中 ↔ 待命」。
    #[test]
    fn consumer_toggle_moves_tray_between_idle_and_listening() {
        let mut s = SessionCore::new();
        let off = cfg_with(all_consumers_off);
        s.listen_boot(&off);
        assert_eq!(s.tray_inputs().listen, ListenMode::Off);

        let on = cfg_with(|v| {
            all_consumers_off(v);
            v["listen"]["enabled"] = json!(true);
        });
        s.config_changed(&on, vec!["listen.enabled".into()]);
        assert_eq!(s.phase(Chain::Listen), Phase::Capturing);
        assert_eq!(s.tray_inputs().listen, ListenMode::On);

        s.config_changed(&off, vec!["listen.enabled".into()]);
        assert_eq!(s.phase(Chain::Listen), Phase::Idle);
        assert_eq!(s.tray_inputs().listen, ListenMode::Off);
    }

    /// 用户显式开始旁听后，暂停仍报「暂停」、恢复报「工作中」；不被「消费者全关」吞掉。
    #[test]
    fn explicit_listen_pause_reports_paused_and_resume_reports_on() {
        let mut s = SessionCore::new();
        let off = cfg_with(all_consumers_off);
        s.listen_boot(&off);
        s.listen_resume(&off).unwrap();
        assert_eq!(s.phase(Chain::Listen), Phase::Capturing);
        assert_eq!(s.tray_inputs().listen, ListenMode::On);

        s.listen_pause(&off).unwrap();
        assert_eq!(s.tray_inputs().listen, ListenMode::Paused);

        s.listen_resume(&off).unwrap();
        assert_eq!(s.phase(Chain::Listen), Phase::Capturing);
        assert_eq!(s.tray_inputs().listen, ListenMode::On);
    }

    /// WB-9：记录还在等句子时，最后一个消费者关掉也不停采集，托盘仍报「工作中」。
    #[test]
    fn record_keeps_capture_when_the_last_consumer_turns_off() {
        let mut s = SessionCore::new();
        let on = cfg_with(|v| {
            all_consumers_off(v);
            v["listen"]["enabled"] = json!(true);
        });
        let off = cfg_with(all_consumers_off);
        s.listen_boot(&on);
        s.session_start(&on, 9).unwrap();
        assert_eq!(s.tray_inputs().listen, ListenMode::On);

        let d = s.config_changed(&off, vec!["listen.enabled".into()]);
        assert!(
            !d.pipeline_actions
                .iter()
                .any(|(_, a)| *a == Action::StopCapture),
            "记录开着：消费者全关也不停采集（WB-9）"
        );
        assert_eq!(s.phase(Chain::Listen), Phase::Capturing);
        assert_eq!(s.tray_inputs().listen, ListenMode::On);
    }

    #[test]
    fn record_start_and_end_after_boot_do_not_touch_the_listen_chain() {
        let mut s = SessionCore::new();
        s.listen_boot(&cfg());
        let d = s.session_start(&cfg(), 5).unwrap();
        assert!(
            d.pipeline_actions.is_empty() && d.gen_bumps.is_empty(),
            "不重置链路、不 BumpGen"
        );
        assert_eq!(s.session_id(), Some(5));
        assert_eq!(s.phase(Chain::Listen), Phase::Capturing);
        assert!(s.meeting_active());
        let d = s.session_end(&cfg());
        assert!(!d
            .pipeline_actions
            .iter()
            .any(|(_, a)| *a == Action::StopCapture));
        assert_eq!(s.session_id(), None);
        assert_eq!(s.phase(Chain::Listen), Phase::Capturing, "关记录不停旁听");
        assert_eq!(s.tray_inputs().listen, ListenMode::On);
        // 第二次记录
        assert!(s.session_start(&cfg(), 6).is_ok());
        assert!(s.session_start(&cfg(), 7).is_err());
    }

    #[test]
    fn legacy_session_without_boot_still_starts_and_stops_listening() {
        let mut s = SessionCore::new();
        s.session_start(&cfg(), 1).unwrap();
        assert!(s.live());
        s.session_end(&cfg());
        assert!(
            !s.live(),
            "未 boot 的旧路径：会话结束连带停旁听（旧行为不变）"
        );
    }
}
