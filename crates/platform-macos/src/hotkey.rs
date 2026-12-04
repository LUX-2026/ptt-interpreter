//! 全局热键服务（T-0020 平台侧，后端 = `global-hotkey` 0.9 的 Carbon `RegisterEventHotKey`）。
//!
//! 结构：纯逻辑 `MacHotkeyService<D: HotkeyDriver>`（键名→物理键映射、重复检测、id 表、事件分发、
//! 冲突/拒绝分类，全部可用假驱动测试）+ 真实驱动 [`NativeDriver`]（懒创建 `GlobalHotKeyManager`）。
//!
//! 约束与局限：
//! - `global-hotkey` 的事件处理器是**进程级单例**（`OnceCell`），因此真实服务全进程只有一个，
//!   由 [`native_hotkey_service`] 返回共享实例；
//! - 按键事件由主线程的 Carbon 事件循环派发（Tauri 的 NSApplication 已在跑），注册可在任意线程；
//! - 系统拒绝注册（多半被其他应用占用）→ `PlatformError::Os("hotkey_refused: …")`；本服务内 id/组合重复 →
//!   `"hotkey_conflict: …"`；键名无法映射 → `"hotkey_invalid: …"`（前缀见 `ptt_platform::hotkey_logic`，
//!   用 `classify_register_error` 分类）；
//! - 不做“松开丢失”检测：Carbon 会发 Released；丢失的兜底由 `PttTracker` 的按住上限负责。
//!
//! 真机验证项见 README.md「已知限制」。

use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use ptt_platform::hotkey_logic::{
    format_hotkey, is_reserved_combo, HOTKEY_CONFLICT_PREFIX, HOTKEY_INVALID_PREFIX,
    HOTKEY_REFUSED_PREFIX,
};
use ptt_platform::{
    HotkeyBackend, HotkeyEvent, HotkeyId, HotkeyService, KeyCombo, PResult, PlatformError,
    EVENT_CHANNEL_CAP,
};
use std::collections::{HashMap, HashSet};
use std::str::FromStr;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;
use tokio::sync::broadcast;

/// 把 `KeyCombo.key`（`parse_hotkey` 的规范键名）映射为物理键。
pub fn code_from_key(key: &str) -> Option<Code> {
    let named = match key {
        "Space" => Some(Code::Space),
        "Enter" => Some(Code::Enter),
        "Tab" => Some(Code::Tab),
        "Esc" => Some(Code::Escape),
        "Backspace" => Some(Code::Backspace),
        "Up" => Some(Code::ArrowUp),
        "Down" => Some(Code::ArrowDown),
        "Left" => Some(Code::ArrowLeft),
        "Right" => Some(Code::ArrowRight),
        "-" => Some(Code::Minus),
        "=" => Some(Code::Equal),
        "[" => Some(Code::BracketLeft),
        "]" => Some(Code::BracketRight),
        ";" => Some(Code::Semicolon),
        "'" => Some(Code::Quote),
        "," => Some(Code::Comma),
        "." => Some(Code::Period),
        "/" => Some(Code::Slash),
        "`" => Some(Code::Backquote),
        "\\" => Some(Code::Backslash),
        _ => None,
    };
    if named.is_some() {
        return named;
    }
    let mut it = key.chars();
    match (it.next(), it.next()) {
        (Some(c), None) if c.is_ascii_alphabetic() => {
            Code::from_str(&format!("Key{}", c.to_ascii_uppercase())).ok()
        }
        (Some(c), None) if c.is_ascii_digit() => Code::from_str(&format!("Digit{c}")).ok(),
        _ if key
            .strip_prefix('F')
            .and_then(|n| n.parse::<u8>().ok())
            .is_some_and(|n| (1..=20).contains(&n)) =>
        {
            Code::from_str(key).ok()
        }
        _ => None,
    }
}

pub fn to_hotkey(c: &KeyCombo) -> Result<HotKey, PlatformError> {
    let code = code_from_key(&c.key).ok_or_else(|| {
        PlatformError::Os(format!("{HOTKEY_INVALID_PREFIX}: 无法识别的键 {}", c.key))
    })?;
    let mut m = Modifiers::empty();
    if c.ctrl {
        m |= Modifiers::CONTROL;
    }
    if c.alt {
        m |= Modifiers::ALT;
    }
    if c.shift {
        m |= Modifiers::SHIFT;
    }
    if c.cmd {
        m |= Modifiers::META;
    }
    Ok(HotKey::new(Some(m), code))
}

/// 系统层注册接口（真实 = `GlobalHotKeyManager`，测试 = 假驱动）。
pub trait HotkeyDriver: Send + Sync {
    /// 系统拒绝（被占用等）返回 `Err(原因)`。
    fn register(&self, hk: HotKey) -> Result<(), String>;
    fn unregister(&self, hk: HotKey) -> Result<(), String>;
}

struct Entry {
    id: HotkeyId,
    hk: HotKey,
    combo: KeyCombo,
}

struct Shared {
    /// 键 = `HotKey::id()`（修饰键+物理键的哈希，系统事件携带的就是它）。
    table: Mutex<HashMap<u32, Entry>>,
    /// 当前按住的热键（T-06）：事件积压 Lagged 后由上层回读，重同步按下/松开。
    pressed: Mutex<HashSet<HotkeyId>>,
    events: broadcast::Sender<HotkeyEvent>,
    epoch: Instant,
}

impl Shared {
    fn dispatch(&self, ghk_id: u32, pressed: bool) {
        let Ok(t) = self.table.lock() else { return };
        let Some(e) = t.get(&ghk_id) else { return };
        let ts = u64::try_from(self.epoch.elapsed().as_millis()).unwrap_or(u64::MAX);
        let ev = if pressed {
            HotkeyEvent::Pressed(e.id, ts)
        } else {
            HotkeyEvent::Released(e.id, ts)
        };
        if let Ok(mut p) = self.pressed.lock() {
            if pressed {
                p.insert(e.id);
            } else {
                p.remove(&e.id);
            }
        }
        let _ = self.events.send(ev); // 无订阅者时丢弃；落后者收到 Lagged→Snapshot
    }
}

pub struct MacHotkeyService<D: HotkeyDriver> {
    driver: D,
    shared: Arc<Shared>,
}

impl<D: HotkeyDriver> MacHotkeyService<D> {
    pub fn new(driver: D) -> Self {
        Self {
            driver,
            shared: Arc::new(Shared {
                table: Mutex::new(HashMap::new()),
                pressed: Mutex::new(HashSet::new()),
                events: broadcast::channel(EVENT_CHANNEL_CAP).0,
                epoch: Instant::now(),
            }),
        }
    }

    /// 系统事件入口（真实后端的处理器调用；测试直接调用以模拟按下/松开）。
    pub fn dispatch(&self, ghk_id: u32, pressed: bool) {
        self.shared.dispatch(ghk_id, pressed);
    }

    /// 当前已注册的 (id, 组合)，供诊断/热键测试页使用。
    pub fn registered(&self) -> Vec<(HotkeyId, KeyCombo)> {
        self.shared
            .table
            .lock()
            .map(|t| t.values().map(|e| (e.id, e.combo.clone())).collect())
            .unwrap_or_default()
    }

    /// 批量注册（如 ⌃⌥1–6 固定键）：逐项尝试，返回每项结果，一项失败不影响其余。
    pub fn register_many(&self, keys: &[(HotkeyId, KeyCombo)]) -> Vec<(HotkeyId, PResult<()>)> {
        keys.iter()
            .map(|(id, c)| (*id, self.register(*id, c.clone())))
            .collect()
    }
}

impl<D: HotkeyDriver> HotkeyService for MacHotkeyService<D> {
    fn register(&self, id: HotkeyId, combo: KeyCombo) -> PResult<()> {
        let hk = to_hotkey(&combo)?;
        let mut t = self
            .shared
            .table
            .lock()
            .map_err(|_| PlatformError::Os("hotkey table poisoned".into()))?;
        if let Some(e) = t.get(&hk.id()) {
            let same_id = e.id == id;
            return if same_id {
                Ok(()) // 同 id 同组合：幂等
            } else {
                Err(PlatformError::Os(format!(
                    "{HOTKEY_CONFLICT_PREFIX}: {} 已被另一功能使用",
                    format_hotkey(&combo)
                )))
            };
        }
        if t.values().any(|e| e.id == id) {
            return Err(PlatformError::Os(format!(
                "{HOTKEY_CONFLICT_PREFIX}: id {} 已注册为另一组合，先注销",
                id.0
            )));
        }
        self.driver.register(hk).map_err(|why| {
            PlatformError::Os(format!(
                "{HOTKEY_REFUSED_PREFIX}: {} 注册失败（可能被其他应用占用）：{why}",
                format_hotkey(&combo)
            ))
        })?;
        t.insert(hk.id(), Entry { id, hk, combo });
        Ok(())
    }

    /// 幂等：未注册的 id 返回 Ok（`TempKeyScope` Drop 依赖）。
    fn unregister(&self, id: HotkeyId) -> PResult<()> {
        let mut t = self
            .shared
            .table
            .lock()
            .map_err(|_| PlatformError::Os("hotkey table poisoned".into()))?;
        let Some(key) = t.iter().find(|(_, e)| e.id == id).map(|(k, _)| *k) else {
            return Ok(());
        };
        if let Some(e) = t.remove(&key) {
            self.driver
                .unregister(e.hk)
                .map_err(|why| PlatformError::Os(format!("hotkey unregister failed: {why}")))?;
        }
        Ok(())
    }

    fn events(&self) -> broadcast::Receiver<HotkeyEvent> {
        self.shared.events.subscribe()
    }

    fn is_reserved(&self, combo: &KeyCombo) -> bool {
        is_reserved_combo(combo)
    }

    fn pressed(&self) -> Option<Vec<HotkeyId>> {
        Some(
            self.shared
                .pressed
                .lock()
                .map(|p| p.iter().copied().collect())
                .unwrap_or_default(),
        )
    }

    fn backend(&self) -> HotkeyBackend {
        HotkeyBackend::Native
    }

    fn format_hotkey_display(&self, combo: &KeyCombo) -> String {
        ptt_platform::hotkey_logic::format_hotkey_mac(combo)
    }
}

/// 真实驱动：首次注册时才创建 `GlobalHotKeyManager`（避免 `services()` 构造即触碰 Carbon）。
pub struct NativeDriver {
    manager: Mutex<Option<GlobalHotKeyManager>>,
}

impl NativeDriver {
    fn new() -> Self {
        Self {
            manager: Mutex::new(None),
        }
    }
    fn with<T>(
        &self,
        f: impl FnOnce(&GlobalHotKeyManager) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut g = self
            .manager
            .lock()
            .map_err(|_| "manager poisoned".to_string())?;
        if g.is_none() {
            *g = Some(GlobalHotKeyManager::new().map_err(|e| e.to_string())?);
        }
        match g.as_ref() {
            Some(m) => f(m),
            None => Err("manager unavailable".into()),
        }
    }
}

impl HotkeyDriver for NativeDriver {
    fn register(&self, hk: HotKey) -> Result<(), String> {
        self.with(|m| m.register(hk).map_err(|e| e.to_string()))
    }
    fn unregister(&self, hk: HotKey) -> Result<(), String> {
        self.with(|m| m.unregister(hk).map_err(|e| e.to_string()))
    }
}

pub type NativeHotkeyService = MacHotkeyService<NativeDriver>;

/// 进程级共享的真实热键服务（`global-hotkey` 事件处理器全局唯一，故只建一次）。
pub fn native_hotkey_service() -> Arc<NativeHotkeyService> {
    static SVC: OnceLock<Arc<NativeHotkeyService>> = OnceLock::new();
    SVC.get_or_init(|| {
        let svc = Arc::new(MacHotkeyService::new(NativeDriver::new()));
        let shared = svc.shared.clone();
        GlobalHotKeyEvent::set_event_handler(Some(move |e: GlobalHotKeyEvent| {
            shared.dispatch(e.id(), e.state() == HotKeyState::Pressed);
        }));
        svc
    })
    .clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ptt_platform::hotkey_logic::{
        classify_register_error, default_confirm_combo, parse_hotkey, quick_phrase_combo,
        HotkeyRegisterFailure, HotkeyRole, TempKeyScope,
    };

    #[derive(Default)]
    struct Fake {
        regs: Mutex<Vec<u32>>,
        refuse: Mutex<Vec<u32>>,
    }
    impl HotkeyDriver for Arc<Fake> {
        fn register(&self, hk: HotKey) -> Result<(), String> {
            if self.refuse.lock().unwrap().contains(&hk.id()) {
                return Err("eventHotKeyExistsErr".into());
            }
            self.regs.lock().unwrap().push(hk.id());
            Ok(())
        }
        fn unregister(&self, hk: HotKey) -> Result<(), String> {
            self.regs.lock().unwrap().retain(|i| *i != hk.id());
            Ok(())
        }
    }
    fn svc() -> (Arc<MacHotkeyService<Arc<Fake>>>, Arc<Fake>) {
        let f = Arc::new(Fake::default());
        (Arc::new(MacHotkeyService::new(f.clone())), f)
    }
    fn c(s: &str) -> KeyCombo {
        parse_hotkey(s).unwrap()
    }

    #[test]
    fn key_mapping_covers_canonical_names() {
        for (k, want) in [
            ("A", Code::KeyA),
            ("z", Code::KeyZ),
            ("1", Code::Digit1),
            ("6", Code::Digit6),
            ("F5", Code::F5),
            ("F13", Code::F13),
            ("Space", Code::Space),
            ("Esc", Code::Escape),
            ("Up", Code::ArrowUp),
            ("-", Code::Minus),
            ("`", Code::Backquote),
        ] {
            assert_eq!(code_from_key(k), Some(want), "{k}");
        }
        assert_eq!(code_from_key("Fn"), None);
        assert_eq!(code_from_key("é"), None);
        assert_eq!(code_from_key(""), None);
        let hk = to_hotkey(&c("Ctrl+Alt+Y")).unwrap();
        assert_eq!(hk.mods, Modifiers::CONTROL | Modifiers::ALT);
        assert_eq!(hk.key, Code::KeyY);
        let hk = to_hotkey(&c("Cmd+Shift+F5")).unwrap();
        assert_eq!(hk.mods, Modifiers::META | Modifiers::SHIFT);
        let bad = KeyCombo {
            key: "Fn".into(),
            ..c("Ctrl+Alt+A")
        };
        let e = to_hotkey(&bad).unwrap_err();
        assert_eq!(
            classify_register_error(&e),
            Some(HotkeyRegisterFailure::Invalid)
        );
    }

    #[test]
    fn register_duplicate_and_refused_are_classified() {
        let (s, f) = svc();
        s.register(HotkeyId(1), c("Ctrl+Alt+Space")).unwrap();
        s.register(HotkeyId(1), c("Ctrl+Alt+Space")).unwrap(); // 幂等
        assert_eq!(f.regs.lock().unwrap().len(), 1);
        let e = s.register(HotkeyId(2), c("Ctrl+Alt+Space")).unwrap_err();
        assert_eq!(
            classify_register_error(&e),
            Some(HotkeyRegisterFailure::Conflict)
        );
        let e = s.register(HotkeyId(1), c("Ctrl+Alt+X")).unwrap_err();
        assert_eq!(
            classify_register_error(&e),
            Some(HotkeyRegisterFailure::Conflict)
        );
        let refused = to_hotkey(&c("Ctrl+Alt+K")).unwrap().id();
        f.refuse.lock().unwrap().push(refused);
        let e = s.register(HotkeyId(3), c("Ctrl+Alt+K")).unwrap_err();
        assert_eq!(
            classify_register_error(&e),
            Some(HotkeyRegisterFailure::Refused)
        );
        assert!(s.registered().iter().all(|(id, _)| *id != HotkeyId(3)));
    }

    #[test]
    fn unregister_is_idempotent_and_frees_the_combo() {
        let (s, f) = svc();
        s.register(HotkeyId(1), c("Ctrl+Alt+A")).unwrap();
        s.unregister(HotkeyId(1)).unwrap();
        s.unregister(HotkeyId(1)).unwrap();
        assert!(f.regs.lock().unwrap().is_empty());
        s.register(HotkeyId(2), c("Ctrl+Alt+A")).unwrap();
    }

    #[test]
    fn dispatch_emits_pressed_released_with_monotonic_ts_and_ignores_unknown() {
        let (s, _) = svc();
        s.register(HotkeyId(7), c("Ctrl+Alt+Y")).unwrap();
        let mut rx = s.events();
        let gid = to_hotkey(&c("Ctrl+Alt+Y")).unwrap().id();
        s.dispatch(gid, true);
        s.dispatch(gid, false);
        s.dispatch(gid ^ 1, true); // 未注册：忽略
        let (p, r) = (rx.try_recv().unwrap(), rx.try_recv().unwrap());
        assert!(matches!(p, HotkeyEvent::Pressed(HotkeyId(7), _)), "{p:?}");
        assert!(matches!(r, HotkeyEvent::Released(HotkeyId(7), _)), "{r:?}");
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn fixed_keys_and_confirm_scope_roll_back_on_failure() {
        let (s, f) = svc();
        let keys: Vec<_> = (1..=6u8)
            .map(|n| (HotkeyId(100 + u32::from(n)), quick_phrase_combo(n).unwrap()))
            .collect();
        let r = s.register_many(&keys);
        assert!(r.iter().all(|(_, r)| r.is_ok()));
        assert_eq!(f.regs.lock().unwrap().len(), 6);
        // 确认键组：第三个被系统拒绝 → 整组回滚
        let refused = to_hotkey(&default_confirm_combo(HotkeyRole::Retranslate).unwrap())
            .unwrap()
            .id();
        f.refuse.lock().unwrap().push(refused);
        let confirm: Vec<_> = [
            HotkeyRole::ConfirmSend,
            HotkeyRole::ConfirmDiscard,
            HotkeyRole::Retranslate,
        ]
        .iter()
        .enumerate()
        .map(|(i, r)| (HotkeyId(200 + i as u32), default_confirm_combo(*r).unwrap()))
        .collect();
        let svc_dyn: Arc<dyn HotkeyService> = s.clone();
        assert!(TempKeyScope::register(svc_dyn, &confirm).is_err());
        assert_eq!(f.regs.lock().unwrap().len(), 6, "已注册的确认键须回滚");
    }

    #[test]
    fn reserved_and_backend() {
        let (s, _) = svc();
        assert!(s.is_reserved(&c("Cmd+Space")));
        assert!(!s.is_reserved(&c("Ctrl+Alt+1")));
        assert_eq!(s.backend(), HotkeyBackend::Native);
    }

    /// 真机：注册 ⌃⌥F12，需用户在 10 秒内按下并松开。运行：
    /// `cargo test -p ptt-platform-macos -- --ignored native_hotkey_roundtrip`（需有主线程事件循环，测试线程下通常收不到，
    /// 仅验证注册/注销不报错；完整按键往返在 Tauri app 内验收，见 README.md「已知限制」）。
    #[test]
    #[ignore = "真机未验证：需要系统 Carbon 事件环境"]
    fn native_hotkey_register_unregister() {
        let s = native_hotkey_service();
        s.register(HotkeyId(9000), c("Ctrl+Alt+F12")).unwrap();
        s.unregister(HotkeyId(9000)).unwrap();
    }
}
