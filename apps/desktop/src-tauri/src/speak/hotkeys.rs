//! 发言链路的全局热键：注册、冲突/失败上报、事件分发（T-0010 遗留，backlog C「确认热键 ⌃⌥Y/N/R 未注册」）。
//!
//! 常驻键（会话期间一直注册）：发言 `hotkeys.hold`/`hotkeys.toggle`、全停 `hotkeys.panic`、重播 `hotkeys.replay`、
//! 快捷短语固定键位 ⌃⌥1…⌃⌥6（`hotkey_logic::quick_phrase_combo`，固定不可改）。
//! 临时键：确认期 ⌃⌥Y/N/R，由 `meeting_ux::ConfirmKeyHost`（`TempKeyScope` RAII）在 `Notice::ConfirmKeys(true/false)`
//! 时注册/注销（面板按钮始终可用，热键只是加速）。
//!
//! 失败/冲突不静默：每个注册失败的键产生一条 [`HotkeyFailure`]（`ErrorCode::HotkeyConflict` + 配置键名 + 原因分类），
//! 由调用方转成错误事件；其余键照常注册（部分可用优于全不可用）。
//!
//! 时间戳：事件里的 `ts` 是各平台服务自己的时钟，与 actor 的 `now_ms`（`PttTracker` 与 `spawn_ticker` 同源）不是一回事，
//! 所以分发时一律用调用方给的 `now_ms`（app 单调时钟）重新打戳。

use std::sync::Arc;

use ptt_core::state::Trigger;
use ptt_core::{Config, ErrorCode};
use ptt_platform::hotkey_logic::{
    classify_register_error, parse_hotkey, quick_phrase_combo, HotkeyRegisterFailure, SpecError,
    TempKeyScope,
};
use ptt_platform::{HotkeyEvent, HotkeyId, HotkeyService, KeyCombo, PlatformError};

use crate::meeting_ux::{ConfirmKeyAction, ConfirmKeyFailure, ConfirmKeyHost};

use super::quick_speak::{QuickSpeak, Sent};
use super::{Input, SpeakHandle};

/// 常驻键的稳定 id（确认期临时键占 10–12，见 `meeting_ux`；本组占 1–4 与 21–26，其它模块避开）。
pub const HK_HOLD: HotkeyId = HotkeyId(1);
pub const HK_TOGGLE: HotkeyId = HotkeyId(2);
pub const HK_PANIC: HotkeyId = HotkeyId(3);
pub const HK_REPLAY: HotkeyId = HotkeyId(4);
/// 录音期间的取消键 `hotkeys.cancel`（临时键，仅 Capturing/Locked 期间注册；id 13 紧接确认键 10–12，T-0051）。
pub const HK_CANCEL: HotkeyId = HotkeyId(13);
/// `hotkeys.cancel` 默认键位（与 schema 一致）。
const DEFAULT_CANCEL: &str = "Ctrl+Alt+C";
/// 快捷短语 n（1..=6）的 id = `HK_PHRASE_BASE + n`。
pub const HK_PHRASE_BASE: u32 = 20;

pub const fn phrase_hotkey_id(n: u8) -> HotkeyId {
    HotkeyId(HK_PHRASE_BASE + n as u32)
}

/// 某个键没注册成功。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotkeyFailure {
    /// 配置键名（`hold`/`toggle`/`panic`/`replay`/`phrase_1`…/`confirm`）。
    pub key: String,
    /// 固定为 `ErrorCode::HotkeyConflict`（“该快捷键已被占用，换一个”）。
    pub code: ErrorCode,
    /// 细分原因（None = 平台未分类的失败）。
    pub reason: Option<HotkeyRegisterFailure>,
}

impl HotkeyFailure {
    /// 上报用的键名标签：`<键名>[:<原因>]`，原因取值同预检的 `E_HOTKEY_CONFLICT` detail（`app|refused|invalid|register_failed`），
    /// 前端 `parseHotkeyConflict` 已按此格式解析（B380：运行中异步上报的冲突也带原因）。
    pub fn detail_tag(&self) -> String {
        let reason = match self.reason {
            Some(HotkeyRegisterFailure::Conflict) => "app",
            Some(HotkeyRegisterFailure::Refused) => "refused",
            Some(HotkeyRegisterFailure::Invalid) => "invalid",
            None => "register_failed",
        };
        format!("{}:{reason}", self.key)
    }
}

fn failure(key: &str, e: &PlatformError) -> HotkeyFailure {
    HotkeyFailure {
        key: key.to_string(),
        code: ErrorCode::HotkeyConflict,
        reason: classify_register_error(e),
    }
}

/// 确认期临时键的失败已按真实配置键名分类（`confirm_send` 等），这里只换成统一上报结构。
fn confirm_failure(f: ConfirmKeyFailure) -> HotkeyFailure {
    HotkeyFailure {
        key: f.key.to_string(),
        code: ErrorCode::HotkeyConflict,
        reason: f.reason,
    }
}

/// 分发结果（给上层做界面提示/测试断言）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Dispatched {
    /// 已投递给发言 actor。
    Input,
    /// 快捷短语已发送（`direct`=命中缓存直发，否则现翻）。
    Phrase { n: u8, direct: bool },
    /// 该槽位没有配置常用语。
    PhraseSlotEmpty(u8),
    /// 常驻键与当前触发模式无关或不是按下，忽略。
    Ignored,
    /// 发言方式关着（`Trigger::Off`）时按了按住说话热键：上层给一行就地提示。
    /// 每次按下都返回（不再一次性），让人第二次按也知道为什么没反应。
    SpeakOffHold,
    /// 一直说开着（`Trigger::Live`）时按了按住说话热键：上层给一行就地提示
    /// （要按住说话得先把发言方式切回来）。每次按下都返回。
    SpeakLiveHold,
}

/// 全停热键的外部处理器（见 [`SpeakHotkeys::set_panic_handler`]）。
pub type PanicHandler = Arc<dyn Fn() + Send + Sync>;

/// 可配置的四个常驻键：（id, 配置键名, 默认键位）。快捷短语 ⌃⌥1–6 固定不可改，不在此列。
const CONFIGURABLE: [(HotkeyId, &str, &str); 4] = [
    (HK_HOLD, "hold", "Ctrl+Alt+Return"),
    (HK_TOGGLE, "toggle", "Ctrl+Alt+T"),
    (HK_PANIC, "panic", "Ctrl+Alt+X"),
    (HK_REPLAY, "replay", "Ctrl+Alt+Z"),
];

pub struct SpeakHotkeys {
    svc: Arc<dyn HotkeyService>,
    confirm: ConfirmKeyHost,
    registered: Vec<HotkeyId>,
    trigger: Trigger,
    panic_handler: Option<PanicHandler>,
    /// 可配置键最近一次**尝试**注册的键位（成败都记，热更新时据此跳过未变化的键，避免每次保存设置都重复报同一个冲突）。
    attempted: std::collections::HashMap<HotkeyId, KeyCombo>,
    /// 可配置键当前**已注册成功**的键位（热更新失败时回滚用）。
    active: std::collections::HashMap<HotkeyId, KeyCombo>,
    /// `hotkeys.cancel` 当前有效键位（None = 配置非法，取消键不注册）。
    cancel_combo: Option<KeyCombo>,
    /// 取消键最近一次读到的规格串（未变化的热更新不重复处理/上报）。
    cancel_spec: String,
    /// 录音/锁定录音期间持有的临时注册；离开即 Drop 注销。`Some` = 取消键当前生效。
    cancel_scope: Option<TempKeyScope>,
    /// 最近一次注册失败的取消键位（同一个坏键位不在每次录音时重复上报）。
    cancel_failed: Option<KeyCombo>,
    /// 取消键刚被按下（离开录音时据此区分“按键取消”与“正常结束”，给“已取消本次录音”反馈；读后清零）。
    cancel_pressed: std::sync::atomic::AtomicBool,
}

impl SpeakHotkeys {
    /// 取消键的显示串（⌃⌥ 记法，经平台抽象取）；规格非法时回落原串。给“再按一次结束，XX 取消”提示用。
    pub fn cancel_display(&self) -> String {
        match &self.cancel_combo {
            Some(c) => self.svc.format_hotkey_display(c),
            None => self.cancel_spec.clone(),
        }
    }

    /// 取消键刚按过吗（读后清零）。
    pub fn take_cancel_pressed(&self) -> bool {
        self.cancel_pressed
            .swap(false, std::sync::atomic::Ordering::SeqCst)
    }

    /// 注册常驻键并准备确认键组。返回注册失败的键（不含确认键：它们到确认期才注册）。
    pub fn register(
        svc: Arc<dyn HotkeyService>,
        cfg: &Config,
        trigger: Trigger,
    ) -> Result<(Self, Vec<HotkeyFailure>), SpecError> {
        let confirm = ConfirmKeyHost::from_config(Arc::clone(&svc), cfg)?;
        let mut keys: Vec<(HotkeyId, String, KeyCombo)> = Vec::new();
        let mut failures = Vec::new();
        for (id, name, default) in CONFIGURABLE {
            let spec = cfg.get_str(&format!("hotkeys.{name}")).unwrap_or(default);
            match parse_hotkey(spec) {
                Ok(c) => keys.push((id, name.to_string(), c)),
                Err(_) => failures.push(HotkeyFailure {
                    key: name.to_string(),
                    code: ErrorCode::HotkeyConflict,
                    reason: Some(HotkeyRegisterFailure::Invalid),
                }),
            }
        }
        for n in 1..=6u8 {
            if let Some(c) = quick_phrase_combo(n) {
                keys.push((phrase_hotkey_id(n), format!("phrase_{n}"), c));
            }
        }
        let mut registered = Vec::new();
        let (mut attempted, mut active) = (
            std::collections::HashMap::new(),
            std::collections::HashMap::new(),
        );
        for (id, name, combo) in keys {
            if CONFIGURABLE.iter().any(|(i, _, _)| *i == id) {
                attempted.insert(id, combo.clone());
            }
            match svc.register(id, combo.clone()) {
                Ok(()) => {
                    registered.push(id);
                    if CONFIGURABLE.iter().any(|(i, _, _)| *i == id) {
                        active.insert(id, combo);
                    }
                }
                Err(e) => failures.push(failure(&name, &e)),
            }
        }
        // 取消键只解析、不注册（录音期间才临时注册）；非法规格（含仅 Option）启动时就上报一次。
        let cancel_spec = cfg
            .get_str("hotkeys.cancel")
            .unwrap_or(DEFAULT_CANCEL)
            .to_string();
        let cancel_combo = match parse_hotkey(&cancel_spec) {
            Ok(c) => Some(c),
            Err(_) => {
                failures.push(HotkeyFailure {
                    key: "cancel".to_string(),
                    code: ErrorCode::HotkeyConflict,
                    reason: Some(HotkeyRegisterFailure::Invalid),
                });
                None
            }
        };
        Ok((
            Self {
                svc,
                confirm,
                registered,
                trigger,
                panic_handler: None,
                attempted,
                active,
                cancel_combo,
                cancel_spec,
                cancel_scope: None,
                cancel_failed: None,
                cancel_pressed: std::sync::atomic::AtomicBool::new(false),
            },
            failures,
        ))
    }

    /// 进入/离开录音（Capturing/Locked）时调用：只在录音期间注册 `hotkeys.cancel`，离开即注销（**不注册全局 Esc**）。
    /// 幂等。注册失败返回一条 `HotkeyFailure`（同一个坏键位只报一次；按钮/Esc 路径的取消不受影响）。
    pub fn set_cancel_key(&mut self, on: bool) -> Option<HotkeyFailure> {
        if !on {
            self.cancel_scope = None; // Drop → 立即注销
            return None;
        }
        if self.cancel_scope.is_some() {
            return None;
        }
        let combo = self.cancel_combo.clone()?;
        match TempKeyScope::register(Arc::clone(&self.svc), &[(HK_CANCEL, combo.clone())]) {
            Ok(scope) => {
                self.cancel_scope = Some(scope);
                self.cancel_failed = None;
                None
            }
            Err(e) => {
                if self.cancel_failed.as_ref() == Some(&combo) {
                    return None;
                }
                self.cancel_failed = Some(combo);
                Some(failure("cancel", &e))
            }
        }
    }

    /// `hotkeys.cancel` 热更新：规格变了才处理。非法规格保留旧键并上报；录音期间（已注册）改键则先注销旧键再注册新键，
    /// 新键失败回滚到旧键并上报；非录音期间只记下，下次录音才注册（冲突到那时才会发现并上报）。
    fn reload_cancel(&mut self, cfg: &Config) -> Option<HotkeyFailure> {
        let spec = cfg
            .get_str("hotkeys.cancel")
            .unwrap_or(DEFAULT_CANCEL)
            .to_string();
        if spec == self.cancel_spec {
            return None;
        }
        self.cancel_spec = spec.clone();
        let combo = match parse_hotkey(&spec) {
            Ok(c) => c,
            Err(_) => {
                return Some(HotkeyFailure {
                    key: "cancel".to_string(),
                    code: ErrorCode::HotkeyConflict,
                    reason: Some(HotkeyRegisterFailure::Invalid),
                });
            }
        };
        self.cancel_failed = None;
        let old = self.cancel_combo.replace(combo.clone());
        if self.cancel_scope.take().is_some() {
            // 旧键已随 Drop 注销；注册新键，失败则回滚旧键。
            match TempKeyScope::register(Arc::clone(&self.svc), &[(HK_CANCEL, combo)]) {
                Ok(s) => self.cancel_scope = Some(s),
                Err(e) => {
                    self.cancel_combo = old.clone();
                    if let Some(o) = old {
                        self.cancel_scope =
                            TempKeyScope::register(Arc::clone(&self.svc), &[(HK_CANCEL, o)]).ok();
                    }
                    return Some(failure("cancel", &e));
                }
            }
        }
        None
    }

    /// 配置热更新：`hotkeys.hold/toggle/panic/replay` 变了就重新注册（先注销旧键再注册新键；新键失败则回滚到旧键，
    /// 保证“改坏了也不丢原来的键”），返回本次注册失败的键（调用方转 `E_HOTKEY_CONFLICT` 错误事件）。
    /// 未变化的键不动，也不重复上报它们早先的失败。非法键位（解析失败）按 `Invalid` 上报并保留旧键。
    pub fn reload(&mut self, cfg: &Config) -> Vec<HotkeyFailure> {
        let mut failures = Vec::new();
        for (id, name, default) in CONFIGURABLE {
            let spec = cfg.get_str(&format!("hotkeys.{name}")).unwrap_or(default);
            let combo = match parse_hotkey(spec) {
                Ok(c) => c,
                Err(_) => {
                    failures.push(HotkeyFailure {
                        key: name.to_string(),
                        code: ErrorCode::HotkeyConflict,
                        reason: Some(HotkeyRegisterFailure::Invalid),
                    });
                    continue;
                }
            };
            if self.attempted.get(&id) == Some(&combo) {
                continue;
            }
            self.attempted.insert(id, combo.clone());
            let old = self.active.remove(&id);
            if old.is_some() || self.registered.contains(&id) {
                let _ = self.svc.unregister(id);
                self.registered.retain(|r| *r != id);
            }
            match self.svc.register(id, combo.clone()) {
                Ok(()) => {
                    self.registered.push(id);
                    self.active.insert(id, combo);
                }
                Err(e) => {
                    failures.push(failure(name, &e));
                    // 回滚：旧键位重新注册；连旧键都回不去就留空（已在失败里报出）。
                    if let Some(o) = old {
                        if self.svc.register(id, o.clone()).is_ok() {
                            self.registered.push(id);
                            self.active.insert(id, o);
                        }
                    }
                }
            }
        }
        failures.extend(self.reload_cancel(cfg));
        failures.extend(self.confirm.reload(cfg).into_iter().map(confirm_failure));
        failures
    }

    /// 全停热键改由外部处理（组合根：经 `AppState::panic_stop` 同时停两条链路并发 `output_lock`）。
    /// 设置后按下全停键只调处理器、**不再**直接给发言 actor 投 `PanicStop`（由处理器经链路句柄投递，避免重复）。
    pub fn set_panic_handler(&mut self, h: PanicHandler) {
        self.panic_handler = Some(h);
    }

    /// 已注册的常驻键数量。
    pub fn registered_count(&self) -> usize {
        self.registered.len()
    }

    /// 进入/离开确认态（对应 `Notice::ConfirmKeys(bool)`）。返回各键的注册失败（按真实配置键名；面板按钮仍可用）。
    pub fn set_confirm_keys(&mut self, on: bool) -> Vec<HotkeyFailure> {
        self.confirm
            .set_active(on)
            .into_iter()
            .map(confirm_failure)
            .collect()
    }

    /// 进入/离开撤回窗口（对应 `Phase::Holding`，N-351）：临时注册/注销 ⌃⌥N。失败返回一条 `HotkeyFailure`。
    pub fn set_undo_key(&mut self, on: bool) -> Option<HotkeyFailure> {
        self.confirm.set_undo_active(on).map(confirm_failure)
    }

    pub fn trigger(&self) -> Trigger {
        self.trigger
    }

    /// 触发模式变化（配置热更新）时同步，避免按键语义错位。
    pub fn set_trigger(&mut self, t: Trigger) {
        self.trigger = t;
    }

    /// 分发一个热键事件。`now_ms` 与 actor 的 `HotkeyPressed/Released` 同一时钟。
    pub fn dispatch(
        &self,
        ev: &HotkeyEvent,
        now_ms: u64,
        h: &SpeakHandle,
        quick: &QuickSpeak,
    ) -> Dispatched {
        let (d, panic) = self.dispatch_deferred(ev, now_ms, h, quick);
        if let Some(f) = panic {
            f();
        }
        d
    }

    /// 同 [`Self::dispatch`]，但全停处理器**不在此处调用**而是返回给调用方：
    /// 处理器会走 `AppState::panic_stop → configure → SpeakRuntime::apply_config`，后者要再锁 `SpeakHotkeys`，
    /// 若调用方此时还持着包它的互斥锁就会同线程重入死锁。调用方应先放锁再调用返回的处理器。
    pub fn dispatch_deferred(
        &self,
        ev: &HotkeyEvent,
        now_ms: u64,
        h: &SpeakHandle,
        quick: &QuickSpeak,
    ) -> (Dispatched, Option<PanicHandler>) {
        let mut deferred = None;
        let d = self.dispatch_inner(ev, now_ms, h, quick, &mut deferred);
        (d, deferred)
    }

    /// 热键通道积压丢事件后的重同步（T-06）：把平台的“当前按住集合”折算成 hold 键的一次状态补发。
    ///
    /// 只有 hold 键是状态型（按住=录、松开=停），补发幂等；toggle/live 是边沿型（按一下翻转），
    /// 丢一条后补发会**重复翻转**，所以重同步只覆盖 hold 键。调用方先从
    /// [`HotkeyService::pressed`] 查询；后端返回 `None`（不支持查询）时不得调用本方法，
    /// 否则会把“查不到”误判成“没按住”而提前收句。
    pub fn resync_hold(
        &self,
        held: bool,
        now_ms: u64,
        h: &SpeakHandle,
        quick: &QuickSpeak,
    ) -> Option<PanicHandler> {
        let ev = if held {
            HotkeyEvent::Pressed(HK_HOLD, now_ms)
        } else {
            HotkeyEvent::Released(HK_HOLD, now_ms)
        };
        let (_, panic) = self.dispatch_deferred(&ev, now_ms, h, quick);
        panic
    }

    fn dispatch_inner(
        &self,
        ev: &HotkeyEvent,
        now_ms: u64,
        h: &SpeakHandle,
        quick: &QuickSpeak,
        deferred: &mut Option<PanicHandler>,
    ) -> Dispatched {
        // 确认期临时键优先。
        if let Some(a) = self.confirm.classify(ev) {
            h.send(match a {
                ConfirmKeyAction::Send => Input::Confirm {
                    utt_id: None,
                    text_dst: None,
                },
                ConfirmKeyAction::Discard => Input::Discard { utt_id: None },
                // 撤回窗口内的 ⌃⌥N = Esc 撤回（`speak_undo`，N-351）。
                ConfirmKeyAction::Undo => Input::Cancel,
                ConfirmKeyAction::Retranslate => Input::RetranslatePending,
            });
            return Dispatched::Input;
        }
        let (id, pressed) = match ev {
            HotkeyEvent::Pressed(id, _) => (*id, true),
            HotkeyEvent::Released(id, _) => (*id, false),
            HotkeyEvent::Snapshot => return Dispatched::Ignored,
        };
        if id == HK_HOLD {
            // hold 键只在 hold 触发模式下有意义（按下开始、松开结束）；其它两种「发言方式」
            // 按它不能像坏了：关闭 → 每次按下都提示去打开；一直说 → 每次按下都提示先切回来。
            if self.trigger == Trigger::Off {
                return if pressed {
                    Dispatched::SpeakOffHold
                } else {
                    Dispatched::Ignored
                };
            }
            if self.trigger == Trigger::Live {
                return if pressed {
                    Dispatched::SpeakLiveHold
                } else {
                    Dispatched::Ignored
                };
            }
            if self.trigger != Trigger::Hold {
                return Dispatched::Ignored;
            }
            h.send(if pressed {
                Input::HotkeyPressed { now_ms }
            } else {
                Input::HotkeyReleased { now_ms }
            });
            return Dispatched::Input;
        }
        if id == HK_TOGGLE {
            // toggle 键：toggle 模式按一次开始/再按一次结束；live 模式按一次开/关连续发言。
            if !pressed {
                return Dispatched::Ignored;
            }
            match self.trigger {
                Trigger::Toggle => {
                    h.send(Input::HotkeyPressed { now_ms });
                    // toggle 只用按下；立刻补一个松开，使 PttTracker 回到空闲，下次按下才算新的一次。
                    h.send(Input::HotkeyReleased { now_ms });
                }
                Trigger::Live => h.send(Input::LiveToggle),
                Trigger::Hold | Trigger::Off => return Dispatched::Ignored,
            }
            return Dispatched::Input;
        }
        if !pressed {
            return Dispatched::Ignored;
        }
        if id == HK_CANCEL {
            // 只在录音/锁定录音期间有效（临时键已注册）：丢弃本次录音，不翻译不发声。
            if self.cancel_scope.is_none() {
                return Dispatched::Ignored;
            }
            self.cancel_pressed
                .store(true, std::sync::atomic::Ordering::SeqCst);
            h.send(Input::Cancel);
            return Dispatched::Input;
        }
        if id == HK_PANIC {
            match &self.panic_handler {
                Some(f) => *deferred = Some(Arc::clone(f)),
                None => h.send(Input::PanicStop),
            }
            return Dispatched::Input;
        }
        if id == HK_REPLAY {
            h.send(Input::Replay);
            return Dispatched::Input;
        }
        if let Some(n) = (1..=6u8).find(|n| phrase_hotkey_id(*n) == id) {
            return match quick.send_phrase_slot(h, usize::from(n)) {
                Ok(sent) => Dispatched::Phrase {
                    n,
                    direct: sent == Sent::Direct,
                },
                Err(_) => Dispatched::PhraseSlotEmpty(n),
            };
        }
        Dispatched::Ignored
    }

    /// 会话结束/退出：注销全部常驻键与确认键（含撤回窗口的临时 ⌃⌥N）。
    pub fn unregister_all(&mut self) {
        self.confirm.set_active(false);
        let _ = self.confirm.set_undo_active(false);
        self.cancel_scope = None;
        for id in self.registered.drain(..) {
            let _ = self.svc.unregister(id);
        }
    }
}

impl Drop for SpeakHotkeys {
    fn drop(&mut self) {
        self.unregister_all();
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::meeting_ux::{HK_CONFIRM_DISCARD, HK_CONFIRM_RETRANSLATE, HK_CONFIRM_SEND};
    use crate::speak::fakes::FakeSynth;
    use crate::speak::testkit::Harness;
    use crate::speak::{Notice, SpeakCfg};
    use ptt_core::{Phase, UiEvent};
    use ptt_platform::mock;
    use ptt_translate::fake::Step;

    fn phrases_cfg() -> Config {
        let mut root = Config::default().as_value().clone();
        root["speak"]["phrases"] = serde_json::json!([
            {"id": "a", "label": "稍等", "text": "请稍等一下", "lang": "auto"},
        ]);
        Config::from_value(root).unwrap()
    }

    fn press(id: HotkeyId) -> HotkeyEvent {
        HotkeyEvent::Pressed(id, 0)
    }

    #[test]
    fn registers_resident_keys_and_phrase_slots_but_not_confirm_keys() {
        let (svc, h) = mock::build();
        let (hk, failures) =
            SpeakHotkeys::register(svc.hotkey.clone(), &Config::default(), Trigger::Hold).unwrap();
        assert!(failures.is_empty(), "{failures:?}");
        assert_eq!(hk.registered_count(), 4 + 6);
        assert_eq!(h.hotkey.registered(), 10, "确认键 Y/N/R 到确认期才注册");
    }

    #[test]
    fn confirm_keys_register_only_in_confirm_phase_via_notice() {
        let (svc, h) = mock::build();
        let (mut hk, _) =
            SpeakHotkeys::register(svc.hotkey.clone(), &Config::default(), Trigger::Hold).unwrap();
        assert!(hk.set_confirm_keys(true).is_empty());
        assert_eq!(h.hotkey.registered(), 13);
        assert!(hk.set_confirm_keys(false).is_empty());
        assert_eq!(h.hotkey.registered(), 10);
    }

    /// 票 01：确认键逐个注册。⌃⌥Y 被占用只影响发送键；失败按真实配置键名上报，且同一坏键不重复刷屏。
    #[test]
    fn confirm_key_conflict_names_real_key_and_keeps_others_usable() {
        let (svc, h) = mock::build();
        // 预先占用 ⌃⌥Y（confirm_send 的默认键位），模拟被别的软件占用。
        svc.hotkey
            .register(HotkeyId(998), parse_hotkey("Ctrl+Alt+Y").unwrap())
            .unwrap();
        let (mut hk, _) =
            SpeakHotkeys::register(svc.hotkey.clone(), &Config::default(), Trigger::Hold).unwrap();
        let failures = hk.set_confirm_keys(true);
        assert_eq!(failures.len(), 1, "{failures:?}");
        assert_eq!(failures[0].key, "confirm_send");
        assert_eq!(failures[0].detail_tag(), "confirm_send:register_failed");
        assert!(!h.hotkey.press(HK_CONFIRM_SEND, 1), "冲突键不可用");
        assert!(h.hotkey.press(HK_CONFIRM_DISCARD, 1), "其余确认键照常注册");
        // 多次进入确认态：同一个坏键不重复上报。
        assert!(hk.set_confirm_keys(false).is_empty());
        assert!(hk.set_confirm_keys(true).is_empty(), "坏键不重复刷屏");
        // 改到空闲键：按热更新注册成功，发送键恢复。
        let mut root = Config::default().as_value().clone();
        root["hotkeys"]["confirm_send"] = serde_json::json!("Ctrl+Alt+K");
        let cfg = Config::from_value(root).unwrap();
        assert!(hk.reload(&cfg).is_empty(), "新键应注册成功");
        assert!(h.hotkey.press(HK_CONFIRM_SEND, 2), "改键后必须真的可用");
    }

    /// 票 01：确认期改键撞上占用时回滚旧键位（不能因为一次坏改键把可用的发送键也弄丢）。
    #[test]
    fn confirm_key_rebind_conflict_rolls_back_to_old_combo() {
        let (svc, h) = mock::build();
        let (mut hk, _) =
            SpeakHotkeys::register(svc.hotkey.clone(), &Config::default(), Trigger::Hold).unwrap();
        assert!(hk.set_confirm_keys(true).is_empty());
        svc.hotkey
            .register(HotkeyId(997), parse_hotkey("Ctrl+Alt+K").unwrap())
            .unwrap();
        let mut root = Config::default().as_value().clone();
        root["hotkeys"]["confirm_send"] = serde_json::json!("Ctrl+Alt+K");
        let cfg = Config::from_value(root).unwrap();
        let failures = hk.reload(&cfg);
        assert_eq!(failures.len(), 1, "{failures:?}");
        assert_eq!(failures[0].key, "confirm_send");
        assert!(h.hotkey.press(HK_CONFIRM_SEND, 1), "回滚后旧键位仍可用");
    }

    #[test]
    fn conflicts_are_reported_not_swallowed_and_others_still_register() {
        let (svc, h) = mock::build();
        // 预先占用 ⌃⌥1：短语 1 注册失败，其余照常。
        svc.hotkey
            .register(HotkeyId(999), quick_phrase_combo(1).unwrap())
            .unwrap();
        let (hk, failures) =
            SpeakHotkeys::register(svc.hotkey.clone(), &Config::default(), Trigger::Hold).unwrap();
        assert_eq!(failures.len(), 1, "{failures:?}");
        assert_eq!(failures[0].key, "phrase_1");
        assert_eq!(failures[0].code, ErrorCode::HotkeyConflict);
        // mock 的错误消息没有真实服务的 `hotkey_conflict` 前缀，所以细分原因为 None（真实服务见 platform-macos 测试）。
        assert_eq!(failures[0].reason, None);
        assert_eq!(hk.registered_count(), 9);
        assert_eq!(h.hotkey.registered(), 10); // 999 + 9
    }

    fn with_hold(spec: &str) -> Config {
        let mut root = Config::default().as_value().clone();
        root["hotkeys"]["hold"] = serde_json::json!(spec);
        Config::from_value(root).unwrap()
    }

    #[test]
    fn reload_rebinds_changed_key_without_duplicating_and_skips_unchanged() {
        let (svc, h) = mock::build();
        let (mut hk, _) =
            SpeakHotkeys::register(svc.hotkey.clone(), &Config::default(), Trigger::Hold).unwrap();
        assert!(hk.reload(&Config::default()).is_empty(), "未变化不动");
        assert!(hk.reload(&with_hold("Ctrl+Alt+K")).is_empty());
        assert_eq!(h.hotkey.registered(), 10, "旧键注销、新键注册，总数不变");
        assert_eq!(hk.registered_count(), 10);
        assert!(h.hotkey.press(HK_HOLD, 0));
        // 再次用同一配置：不再注册（用注入失败证明没有再调 register）
        h.hotkey.fail_nth_register(1);
        assert!(hk.reload(&with_hold("Ctrl+Alt+K")).is_empty());
        // 改回默认键位也能热更
        h.hotkey.fail_nth_register(99);
        assert!(hk.reload(&Config::default()).is_empty());
        assert_eq!(h.hotkey.registered(), 10);
    }

    #[test]
    fn reload_conflict_rolls_back_to_old_key_and_reports_once() {
        let (svc, h) = mock::build();
        let (mut hk, _) =
            SpeakHotkeys::register(svc.hotkey.clone(), &Config::default(), Trigger::Hold).unwrap();
        svc.hotkey
            .register(HotkeyId(999), parse_hotkey("Ctrl+Alt+J").unwrap())
            .unwrap();
        let f = hk.reload(&with_hold("Ctrl+Alt+J"));
        assert_eq!(f.len(), 1, "{f:?}");
        assert_eq!(
            (f[0].key.as_str(), f[0].code),
            ("hold", ErrorCode::HotkeyConflict)
        );
        assert!(h.hotkey.press(HK_HOLD, 0), "回滚后原键仍然可用");
        assert_eq!(h.hotkey.registered(), 11);
        assert!(
            hk.reload(&with_hold("Ctrl+Alt+J")).is_empty(),
            "同一冲突不重复上报"
        );
        // 非法键位：上报并保留旧键
        let f = hk.reload(&with_hold("Ctrl+Alt+"));
        assert_eq!(f[0].reason, Some(HotkeyRegisterFailure::Invalid));
        assert!(h.hotkey.press(HK_HOLD, 0));
        // 换成空闲键位后成功
        assert!(hk.reload(&with_hold("Ctrl+Alt+L")).is_empty());
        assert!(h.hotkey.press(HK_HOLD, 0));
    }

    /// T-06：事件通道积压丢事件后，按平台“当前按住集合”补发 hold 键状态——
    /// 丢掉的“按下”能把录音拉起来，丢掉的“松开”能正常收句，不必等按住上限兜底。
    #[tokio::test(start_paused = true)]
    async fn lagged_events_resync_hold_state_from_the_platform() {
        let (svc, mh) = mock::build();
        let (hk, _) =
            SpeakHotkeys::register(svc.hotkey.clone(), &Config::default(), Trigger::Hold).unwrap();
        let mut h = Harness::new(
            SpeakCfg::new("zh", "en"),
            vec![Ok("你好")],
            vec![Step::ok("Hello")],
            FakeSynth::new(24_000, 500),
        );
        let q = QuickSpeak::new(h.tr.clone(), h.clock.clone());
        // 平台确实记着“按住中” → 补发按下，进入录音。
        assert!(mh.hotkey.press(HK_HOLD, 100));
        assert_eq!(mh.hotkey.pressed(), Some(vec![HK_HOLD]));
        hk.resync_hold(true, 100, &h.h, &q);
        h.wait_phase(Phase::Capturing).await;
        // 通道积压把“松开”丢了：平台已经不在按住集合里 → 补发松开，录音照常结束（不卡到上限）。
        assert!(mh.hotkey.release(HK_HOLD, 600));
        assert_eq!(mh.hotkey.pressed(), Some(vec![]));
        hk.resync_hold(false, 600, &h.h, &q);
        h.wait_for(|n| matches!(n, Notice::Phase(p) if *p != Phase::Capturing))
            .await;
    }

    /// 发言方式关着时按按住说话键，每次按下都给提示（不再一次性，否则第二次按会以为坏了）。
    #[tokio::test(start_paused = true)]
    async fn hold_key_while_off_hints_on_every_press() {
        let (svc, _h) = mock::build();
        let (mut hk, _) =
            SpeakHotkeys::register(svc.hotkey.clone(), &Config::default(), Trigger::Off).unwrap();
        let h = Harness::new(
            SpeakCfg::new("zh", "en"),
            vec![],
            vec![],
            FakeSynth::new(24_000, 500),
        );
        let q = QuickSpeak::new(h.tr.clone(), h.clock.clone());
        assert_eq!(
            hk.dispatch(&press(HK_HOLD), 100, &h.h, &q),
            Dispatched::SpeakOffHold,
            "关着时第一下要提示去哪打开"
        );
        assert_eq!(
            hk.dispatch(&press(HK_HOLD), 200, &h.h, &q),
            Dispatched::SpeakOffHold,
            "再按一次仍要提示"
        );
        assert_eq!(
            hk.dispatch(&HotkeyEvent::Released(HK_HOLD, 300), 300, &h.h, &q),
            Dispatched::Ignored,
            "松开不再提示"
        );
        // 到「按住说话」再回到「关闭」：提示照旧。
        hk.set_trigger(Trigger::Hold);
        assert_eq!(
            hk.dispatch(&press(HK_HOLD), 400, &h.h, &q),
            Dispatched::Input
        );
        hk.set_trigger(Trigger::Off);
        assert_eq!(
            hk.dispatch(&press(HK_HOLD), 500, &h.h, &q),
            Dispatched::SpeakOffHold,
            "重新关着后再按键应再次提示"
        );
    }

    /// 一直说开着时按按住说话键：每次按下都给「先切回来」提示，松开忽略；不投给 actor。
    #[tokio::test(start_paused = true)]
    async fn hold_key_while_live_hints_on_every_press() {
        let (svc, _h) = mock::build();
        let (hk, _) =
            SpeakHotkeys::register(svc.hotkey.clone(), &Config::default(), Trigger::Live).unwrap();
        let h = Harness::new(
            SpeakCfg::new("zh", "en"),
            vec![],
            vec![],
            FakeSynth::new(24_000, 500),
        );
        let q = QuickSpeak::new(h.tr.clone(), h.clock.clone());
        assert_eq!(
            hk.dispatch(&press(HK_HOLD), 100, &h.h, &q),
            Dispatched::SpeakLiveHold,
            "一直说开着时按住说话键要提示先切回来"
        );
        assert_eq!(
            hk.dispatch(&HotkeyEvent::Released(HK_HOLD, 150), 150, &h.h, &q),
            Dispatched::Ignored
        );
        assert_eq!(
            hk.dispatch(&press(HK_HOLD), 200, &h.h, &q),
            Dispatched::SpeakLiveHold,
            "再按一次仍要提示"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn hold_key_only_in_hold_mode_and_toggle_key_ignored_there() {
        let (svc, _h) = mock::build();
        let (hk, _) =
            SpeakHotkeys::register(svc.hotkey.clone(), &Config::default(), Trigger::Hold).unwrap();
        let h = Harness::new(
            SpeakCfg::new("zh", "en"),
            vec![Ok("你好")],
            vec![Step::ok("Hello")],
            FakeSynth::new(24_000, 500),
        );
        let q = QuickSpeak::new(h.tr.clone(), h.clock.clone());
        assert_eq!(
            hk.dispatch(&press(HK_TOGGLE), 100, &h.h, &q),
            Dispatched::Ignored,
            "hold 模式下 toggle 键无效"
        );
        assert_eq!(
            hk.dispatch(&press(HK_HOLD), 100, &h.h, &q),
            Dispatched::Input
        );
        assert_eq!(
            hk.dispatch(&HotkeyEvent::Snapshot, 100, &h.h, &q),
            Dispatched::Ignored
        );
    }

    #[tokio::test(start_paused = true)]
    async fn panic_replay_and_phrase_keys_dispatch_and_empty_slot_is_reported() {
        let (svc, _h) = mock::build();
        let (hk, _) =
            SpeakHotkeys::register(svc.hotkey.clone(), &Config::default(), Trigger::Hold).unwrap();
        let mut h = Harness::new(
            SpeakCfg::new("zh", "en"),
            vec![],
            vec![Step::ok("Please wait")],
            FakeSynth::new(24_000, 500),
        );
        let q = QuickSpeak::new(h.tr.clone(), h.clock.clone());
        q.apply_config(&phrases_cfg(), Some("m/1")).unwrap();
        assert_eq!(
            hk.dispatch(&press(phrase_hotkey_id(6)), 1, &h.h, &q),
            Dispatched::PhraseSlotEmpty(6)
        );
        // 槽位 1 有短语：未预翻译 → 现翻（走确认），不会把原文直接当译文发
        assert_eq!(
            hk.dispatch(&press(phrase_hotkey_id(1)), 1, &h.h, &q),
            Dispatched::Phrase {
                n: 1,
                direct: false
            }
        );
        h.wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
            .await;
        assert_eq!(
            hk.dispatch(&press(HK_PANIC), 2, &h.h, &q),
            Dispatched::Input
        );
        h.wait_phase(Phase::Idle).await;
        assert!(h.saw(|n| matches!(n, Notice::Ui(UiEvent::OutputLocked))));
        assert_eq!(
            hk.dispatch(&press(HK_REPLAY), 3, &h.h, &q),
            Dispatched::Input
        );
    }

    #[tokio::test(start_paused = true)]
    async fn confirm_keys_map_to_retranslate_then_send() {
        let (svc, _h) = mock::build();
        let (mut hk, _) =
            SpeakHotkeys::register(svc.hotkey.clone(), &Config::default(), Trigger::Hold).unwrap();
        let mut h = Harness::new(
            SpeakCfg::new("zh", "en"),
            vec![Ok("你好")],
            vec![Step::ok("Hello"), Step::ok("Hi there")],
            FakeSynth::new(24_000, 500),
        );
        let q = QuickSpeak::new(h.tr.clone(), h.clock.clone());
        // 未进入确认态：Y/N/R 不响应
        assert_eq!(
            hk.dispatch(&press(HK_CONFIRM_SEND), 1, &h.h, &q),
            Dispatched::Ignored
        );
        h.speak(800);
        h.wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
            .await;
        assert!(hk.set_confirm_keys(true).is_empty());
        // ⌃⌥R：用当前原文重译
        assert_eq!(
            hk.dispatch(&press(HK_CONFIRM_RETRANSLATE), 2, &h.h, &q),
            Dispatched::Input
        );
        h.wait_for(|n| matches!(n, Notice::ConfirmRequest { dst, .. } if dst.0 == "Hi there"))
            .await;
        // ⌃⌥Y：发送
        assert_eq!(
            hk.dispatch(&press(HK_CONFIRM_SEND), 3, &h.h, &q),
            Dispatched::Input
        );
        h.wait_phase(Phase::Idle).await;
        assert!(!h.sink.samples().is_empty());
    }

    fn with_cancel(spec: &str) -> Config {
        let mut root = Config::default().as_value().clone();
        root["hotkeys"]["cancel"] = serde_json::json!(spec);
        Config::from_value(root).unwrap()
    }

    #[test]
    fn cancel_key_registers_only_while_recording_and_unregisters_on_leave() {
        let (svc, h) = mock::build();
        let (mut hk, failures) =
            SpeakHotkeys::register(svc.hotkey.clone(), &Config::default(), Trigger::Hold).unwrap();
        assert!(failures.is_empty(), "{failures:?}");
        assert_eq!(
            h.hotkey.registered(),
            10,
            "取消键平时不注册（也不注册全局 Esc）"
        );
        assert!(hk.set_cancel_key(true).is_none());
        assert_eq!(h.hotkey.registered(), 11);
        assert!(hk.set_cancel_key(true).is_none(), "幂等");
        assert_eq!(h.hotkey.registered(), 11);
        assert!(hk.set_cancel_key(false).is_none());
        assert_eq!(h.hotkey.registered(), 10, "离开录音态即注销");
        // 退出时也一并注销
        assert!(hk.set_cancel_key(true).is_none());
        hk.unregister_all();
        assert_eq!(h.hotkey.registered(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn cancel_key_press_discards_recording_without_translating_or_speaking() {
        let (svc, _m) = mock::build();
        let (mut hk, _) =
            SpeakHotkeys::register(svc.hotkey.clone(), &Config::default(), Trigger::Hold).unwrap();
        let mut h = Harness::new(
            SpeakCfg::new("zh", "en"),
            vec![Ok("你好")],
            vec![Step::ok("Hello")],
            FakeSynth::new(24_000, 500),
        );
        let q = QuickSpeak::new(h.tr.clone(), h.clock.clone());
        // 未在录音：取消键未注册，按下被忽略
        assert_eq!(
            hk.dispatch(&press(HK_CANCEL), 1, &h.h, &q),
            Dispatched::Ignored
        );
        assert_eq!(
            hk.dispatch(&press(HK_HOLD), 100, &h.h, &q),
            Dispatched::Input
        );
        h.wait_phase(Phase::Capturing).await;
        assert!(hk.set_cancel_key(true).is_none());
        // 松开事件不触发取消；按下才取消
        assert_eq!(
            hk.dispatch(&HotkeyEvent::Released(HK_CANCEL, 0), 150, &h.h, &q),
            Dispatched::Ignored
        );
        assert_eq!(
            hk.dispatch(&press(HK_CANCEL), 200, &h.h, &q),
            Dispatched::Input
        );
        h.wait_phase(Phase::Idle).await;
        assert!(!h.saw(|n| matches!(n, Notice::ConfirmRequest { .. })));
        assert!(h.sink.samples().is_empty(), "取消不发声");
        assert!(
            h.saw(|n| matches!(
                n,
                Notice::Ui(UiEvent::HotkeyBusy {
                    reason: ptt_core::state::BusyReason::Cancelled
                })
            )),
            "取消有一行反馈"
        );
    }

    #[test]
    fn cancel_key_conflict_is_reported_once_not_on_every_recording() {
        let (svc, h) = mock::build();
        svc.hotkey
            .register(HotkeyId(999), parse_hotkey("Ctrl+Alt+C").unwrap())
            .unwrap();
        let (mut hk, failures) =
            SpeakHotkeys::register(svc.hotkey.clone(), &Config::default(), Trigger::Hold).unwrap();
        assert!(
            failures.is_empty(),
            "启动时不注册取消键，不会在启动时报冲突"
        );
        let f = hk.set_cancel_key(true).expect("被占用 → 上报");
        assert_eq!(
            (f.key.as_str(), f.code),
            ("cancel", ErrorCode::HotkeyConflict)
        );
        assert!(hk.set_cancel_key(false).is_none());
        assert!(
            hk.set_cancel_key(true).is_none(),
            "同一个坏键位不在每次录音时重复上报"
        );
        assert_eq!(h.hotkey.registered(), 11, "999 + 常驻 10，取消键没注册上");
    }

    #[test]
    fn cancel_key_option_only_spec_is_rejected_as_invalid_and_never_registered() {
        let (svc, h) = mock::build();
        let (mut hk, failures) =
            SpeakHotkeys::register(svc.hotkey.clone(), &with_cancel("Alt+C"), Trigger::Hold)
                .unwrap();
        assert!(failures
            .iter()
            .any(|f| f.key == "cancel" && f.reason == Some(HotkeyRegisterFailure::Invalid)));
        let before = h.hotkey.registered();
        assert!(
            hk.set_cancel_key(true).is_none(),
            "无有效键位：不再重复上报，也不注册"
        );
        assert_eq!(h.hotkey.registered(), before);
    }

    #[test]
    fn cancel_key_reload_rebinds_active_key_and_keeps_old_on_conflict() {
        let (svc, h) = mock::build();
        let (mut hk, _) =
            SpeakHotkeys::register(svc.hotkey.clone(), &Config::default(), Trigger::Hold).unwrap();
        assert!(hk.set_cancel_key(true).is_none());
        // 录音期间改键：旧键注销、新键注册
        assert!(hk.reload(&with_cancel("Ctrl+Alt+K")).is_empty());
        assert_eq!(h.hotkey.registered(), 11);
        assert!(h.hotkey.press(HK_CANCEL, 0));
        // 新键被占用：保留旧键并上报
        svc.hotkey
            .register(HotkeyId(999), parse_hotkey("Ctrl+Alt+J").unwrap())
            .unwrap();
        let f = hk.reload(&with_cancel("Ctrl+Alt+J"));
        assert_eq!(f.len(), 1, "{f:?}");
        assert_eq!(f[0].key, "cancel");
        assert!(h.hotkey.press(HK_CANCEL, 0), "回滚后旧键 ⌃⌥K 仍可用");
        // 非录音期间改键：不注册，只记下，下次录音才用新键
        assert!(hk.set_cancel_key(false).is_none());
        assert!(hk.reload(&with_cancel("Ctrl+Alt+L")).is_empty());
        assert!(!h.hotkey.press(HK_CANCEL, 0));
        assert!(hk.set_cancel_key(true).is_none());
        assert!(h.hotkey.press(HK_CANCEL, 0));
    }
}
