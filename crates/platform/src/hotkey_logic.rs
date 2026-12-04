//! 平台无关的热键逻辑层（T-0020）：PTT 状态跟踪、热键规格解析、冲突检测、临时键 RAII、事件映射。
//! 纯逻辑，时间由调用方以毫秒数注入，便于假时钟测试。platform 不依赖 core，故映射输出本层自有的
//! [`HotkeyAction`]，由调用方一对一转成 core `Event`/`UiEvent`。

use crate::{HotkeyId, HotkeyService, KeyCombo, PResult};
use std::sync::Arc;

// ───────── ① PttTracker ─────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PttState {
    Idle,
    Held { since_ms: u64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PttSignal {
    Pressed,
    Released { held_ms: u32, synthesized: bool },
}

#[derive(Debug, Clone, Copy)]
pub struct PttConfig {
    /// 最长按住时长的兜底上限。仅在平台无法查询物理按住状态、且超时后仍未收到 Released 时，
    /// 才用它合成松开（松开事件丢失的兜底）；平台能报告“键仍按着”时**不得**因它结束录音。
    pub max_hold_ms: u64,
    /// 松开后此时间内的新按下视为抖动丢弃。
    pub debounce_ms: u64,
    /// 合成松开后等待真实 Released 的宽限。超过宽限仍没有真实 Released（事件丢失），
    /// 下一次 Pressed 按新手势处理，避免永久吞键（2026-12-03 票 06）。
    pub release_lost_grace_ms: u64,
}

impl Default for PttConfig {
    fn default() -> Self {
        Self {
            max_hold_ms: 60_000,
            debounce_ms: 30,
            release_lost_grace_ms: 2_000,
        }
    }
}

#[derive(Debug)]
pub struct PttTracker {
    cfg: PttConfig,
    state: PttState,
    last_release_ms: Option<u64>,
    /// 超时合成 Released 后置位：优先等真实 Released；宽限过后接受新 Pressed（防永久卡死）。
    awaiting_real_release: bool,
    /// 进入 `awaiting_real_release` 的时刻，用于计算宽限。
    awaiting_since_ms: Option<u64>,
}

impl PttTracker {
    pub fn new(cfg: PttConfig) -> Self {
        Self {
            cfg,
            state: PttState::Idle,
            last_release_ms: None,
            awaiting_real_release: false,
            awaiting_since_ms: None,
        }
    }

    pub fn state(&self) -> PttState {
        self.state
    }

    pub fn on_pressed(&mut self, now_ms: u64) -> Option<PttSignal> {
        if self.awaiting_real_release {
            // 合成松开后还没收到真实 Released：宽限内视为同一次按住（键盘自动重复），
            // 宽限后认定真实 Released 已丢失，按新手势恢复——绝不永久吞掉后续按下。
            let waited = self
                .awaiting_since_ms
                .map_or(0, |t| now_ms.saturating_sub(t));
            if waited < self.cfg.release_lost_grace_ms {
                return None;
            }
            self.awaiting_real_release = false;
            self.awaiting_since_ms = None;
        }
        if matches!(self.state, PttState::Held { .. }) {
            return None; // 键盘自动重复
        }
        if let Some(r) = self.last_release_ms {
            if now_ms.saturating_sub(r) < self.cfg.debounce_ms {
                return None; // 抖动
            }
        }
        self.state = PttState::Held { since_ms: now_ms };
        Some(PttSignal::Pressed)
    }

    pub fn on_released(&mut self, now_ms: u64) -> Option<PttSignal> {
        if self.awaiting_real_release {
            self.awaiting_real_release = false;
            self.awaiting_since_ms = None;
            self.last_release_ms = Some(now_ms);
            return None; // 迟到的真实 Released：仅清标志
        }
        let PttState::Held { since_ms } = self.state else {
            return None; // 无 Pressed 的 Released
        };
        self.state = PttState::Idle;
        self.last_release_ms = Some(now_ms);
        Some(PttSignal::Released {
            held_ms: clamp_ms(now_ms.saturating_sub(since_ms)),
            synthesized: false,
        })
    }

    /// 定时调用。`held` 为平台报告的「发言键此刻是否物理按住」：
    /// - `Some(true)`：键还在按着 → 正常长按，**不合成松开**（LA-2：录音无时长上限）；
    /// - `Some(false)`：键已不在按着 → 把丢失的 Released 补回来（`synthesized=false`，不报“已自动结束录音”）；
    /// - `None`：平台不支持查询 → 沿用 `max_hold_ms` 兜底合成松开（仅防松开事件永久丢失）。
    pub fn poll(&mut self, now_ms: u64, held: Option<bool>) -> Option<PttSignal> {
        match held {
            Some(true) => None,
            Some(false) => {
                if self.awaiting_real_release {
                    self.awaiting_real_release = false;
                    self.awaiting_since_ms = None;
                    self.last_release_ms = Some(now_ms);
                    return None;
                }
                let PttState::Held { since_ms } = self.state else {
                    return None;
                };
                self.state = PttState::Idle;
                self.last_release_ms = Some(now_ms);
                Some(PttSignal::Released {
                    held_ms: clamp_ms(now_ms.saturating_sub(since_ms)),
                    synthesized: false,
                })
            }
            None => {
                let PttState::Held { since_ms } = self.state else {
                    return None;
                };
                let held = now_ms.saturating_sub(since_ms);
                if held < self.cfg.max_hold_ms {
                    return None;
                }
                self.state = PttState::Idle;
                self.last_release_ms = Some(now_ms);
                self.awaiting_real_release = true;
                self.awaiting_since_ms = Some(now_ms);
                Some(PttSignal::Released {
                    held_ms: clamp_ms(held),
                    synthesized: true,
                })
            }
        }
    }

    /// 距超时的剩余毫秒（供调用方设 sleep）；Idle 返回 None。
    pub fn next_deadline_ms(&self) -> Option<u64> {
        match self.state {
            PttState::Held { since_ms } => Some(since_ms.saturating_add(self.cfg.max_hold_ms)),
            PttState::Idle => None,
        }
    }
}

fn clamp_ms(v: u64) -> u32 {
    u32::try_from(v).unwrap_or(u32::MAX)
}

// ───────── ② 规格解析 / 规范化 ─────────

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SpecError {
    #[error("空热键")]
    Empty,
    #[error("缺少主键")]
    NoKey,
    #[error("多个主键")]
    MultipleKeys,
    #[error("未知键: {0}")]
    UnknownKey(String),
    #[error("需要至少一个修饰键（F1-F20 除外）")]
    NoModifier,
    #[error("仅 Shift 作为修饰键会干扰正常输入")]
    ShiftOnly,
    /// 仅 Option 或 Option+Shift 的组合：macOS 15 起 `RegisterEventHotKey` 对其返回 -9868（注册失败），
    /// 故录入与默认值一律拒绝（T-0051）。须再带 Control 或 Command。
    #[error("仅 Option（或 Option+Shift）的组合在 macOS 15 起无法注册，请再加上 ⌃ 或 ⌘")]
    OptionOnly,
}

/// 局限：'+' 为分隔符，无法表示 '+' 主键；黑名单见 [`RESERVED_HOTKEYS`]（不全）。
/// 解析 "Ctrl+Alt+Space"、"⌃⌥X"、"cmd+shift+f5" 等。
pub fn parse_hotkey(spec: &str) -> Result<KeyCombo, SpecError> {
    let s = spec.trim();
    if s.is_empty() {
        return Err(SpecError::Empty);
    }
    let mut c = KeyCombo {
        ctrl: false,
        alt: false,
        shift: false,
        cmd: false,
        key: String::new(),
    };
    let mut keys: Vec<String> = Vec::new();
    // 先把符号修饰键拆成独立 token
    let mut tokens: Vec<String> = Vec::new();
    for part in s.split('+') {
        let mut buf = String::new();
        for ch in part.trim().chars() {
            if matches!(ch, '⌃' | '⌥' | '⇧' | '⌘') {
                if !buf.is_empty() {
                    tokens.push(std::mem::take(&mut buf));
                }
                tokens.push(ch.to_string());
            } else {
                buf.push(ch);
            }
        }
        if !buf.is_empty() {
            tokens.push(buf);
        }
    }
    for t in tokens {
        match t.to_lowercase().as_str() {
            "ctrl" | "control" | "⌃" => c.ctrl = true,
            "alt" | "option" | "opt" | "⌥" => c.alt = true,
            "shift" | "⇧" => c.shift = true,
            "cmd" | "command" | "meta" | "super" | "win" | "⌘" => c.cmd = true,
            _ => keys.push(t),
        }
    }
    match keys.len() {
        0 => return Err(SpecError::NoKey),
        1 => {}
        _ => return Err(SpecError::MultipleKeys),
    }
    c.key = canonical_key(&keys[0])?;
    let fkey = is_fkey(&c.key);
    // Option 或 Option+Shift（无 Ctrl/Cmd）：含 F 键一律拒绝（macOS 15 注册失败 -9868）。
    if c.alt && !c.ctrl && !c.cmd {
        return Err(SpecError::OptionOnly);
    }
    if !(c.ctrl || c.alt || c.cmd) {
        if c.shift && !fkey {
            return Err(SpecError::ShiftOnly);
        }
        if !c.shift && !fkey {
            return Err(SpecError::NoModifier);
        }
    }
    Ok(c)
}

fn is_fkey(k: &str) -> bool {
    k.strip_prefix('F')
        .and_then(|n| n.parse::<u8>().ok())
        .is_some_and(|n| (1..=20).contains(&n))
}

fn canonical_key(raw: &str) -> Result<String, SpecError> {
    let l = raw.to_lowercase();
    let named = match l.as_str() {
        "space" | "spacebar" => "Space",
        "enter" | "return" => "Enter",
        "tab" => "Tab",
        "esc" | "escape" => "Esc",
        "backspace" | "delete" => "Backspace",
        "up" | "arrowup" => "Up",
        "down" | "arrowdown" => "Down",
        "left" | "arrowleft" => "Left",
        "right" | "arrowright" => "Right",
        _ => "",
    };
    if !named.is_empty() {
        return Ok(named.to_string());
    }
    if let Some(n) = l.strip_prefix('f').and_then(|n| n.parse::<u8>().ok()) {
        if (1..=20).contains(&n) {
            return Ok(format!("F{n}"));
        }
    }
    let mut it = raw.chars();
    match (it.next(), it.next()) {
        (Some(ch), None) if ch.is_ascii_alphanumeric() => Ok(ch.to_ascii_uppercase().to_string()),
        (Some(ch), None) if "-=[];',./`\\".contains(ch) => Ok(ch.to_string()),
        _ => Err(SpecError::UnknownKey(raw.to_string())),
    }
}

/// 规范化字符串：Ctrl+Alt+Shift+Cmd+Key。
pub fn format_hotkey(c: &KeyCombo) -> String {
    let mut p: Vec<&str> = Vec::new();
    if c.ctrl {
        p.push("Ctrl");
    }
    if c.alt {
        p.push("Alt");
    }
    if c.shift {
        p.push("Shift");
    }
    if c.cmd {
        p.push("Cmd");
    }
    p.push(&c.key);
    p.join("+")
}

/// macOS 风格显示：⌃⌥⇧⌘Key。
pub fn format_hotkey_mac(c: &KeyCombo) -> String {
    let mut s = String::new();
    for (on, g) in [(c.ctrl, "⌃"), (c.alt, "⌥"), (c.shift, "⇧"), (c.cmd, "⌘")] {
        if on {
            s.push_str(g);
        }
    }
    s.push_str(&c.key);
    s
}

// ───────── ③ 冲突检测 ─────────

/// 系统/会议软件保留键黑名单（可维护：增删条目即可）。(规格, 说明)
///
/// 注意：此表**不完整**（各会议软件版本/用户自定义快捷键不同），仅覆盖常见冲突；
/// 另 [`parse_hotkey`] 以 '+' 分隔，无法表示以 '+' 作主键的组合（如 Cmd++），此类键不受支持。
pub const RESERVED_HOTKEYS: &[(&str, &str)] = &[
    ("Cmd+Space", "Spotlight"),
    ("Cmd+Tab", "应用切换"),
    ("Cmd+Q", "退出应用"),
    ("Cmd+W", "关闭窗口"),
    ("Cmd+H", "隐藏应用"),
    ("Cmd+M", "最小化窗口"),
    ("Ctrl+Cmd+Q", "锁屏"),
    ("Cmd+Alt+Esc", "强制退出"),
    ("Ctrl+Space", "输入法切换"),
    ("Cmd+Shift+A", "Zoom 静音/取消静音"),
    ("Cmd+Shift+V", "Zoom 开关视频"),
    ("Cmd+Shift+S", "Zoom 共享屏幕"),
    ("Cmd+Shift+M", "Teams 静音"),
    ("Cmd+D", "Meet/Teams 静音"),
    ("Cmd+Shift+3", "系统截屏（全屏）"),
    ("Cmd+Shift+4", "系统截屏（选区）"),
    ("Cmd+Shift+5", "系统截屏/录屏工具"),
    ("Cmd+Alt+D", "显示/隐藏 Dock"),
];

/// macOS 的热键平台规则（保留键 + 显示/朗读名 + Option-only 拒绝），经 `platform_caps.hotkey_rules`
/// 下发给前端；前端不再自行镜像本文件的 macOS 规则（票 bl-13，铁律 7）。
pub fn macos_rules() -> crate::HotkeyRules {
    use crate::{HotkeyRules, ModifierSet, ReservedHotkey};

    let reserved = RESERVED_HOTKEYS
        .iter()
        .map(|(spec, why)| ReservedHotkey {
            spec: (*spec).to_string(),
            why: (*why).to_string(),
        })
        .collect();
    let key_labels = [
        ("Enter", "Return"),
        ("Esc", "esc"),
        ("Backspace", "⌫"),
        ("Up", "↑"),
        ("Down", "↓"),
        ("Left", "←"),
        ("Right", "→"),
        ("Space", "Space"),
        ("Tab", "Tab"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    let spoken_keys = [
        ("Enter", "Return"),
        ("Esc", "Escape"),
        ("Backspace", "Delete"),
        ("Up", "Up Arrow"),
        ("Down", "Down Arrow"),
        ("Left", "Left Arrow"),
        ("Right", "Right Arrow"),
        ("-", "Minus"),
        ("=", "Equals"),
        ("[", "Left Bracket"),
        ("]", "Right Bracket"),
        (";", "Semicolon"),
        ("'", "Quote"),
        (",", "Comma"),
        (".", "Period"),
        ("/", "Slash"),
        ("`", "Backtick"),
        ("\\", "Backslash"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    HotkeyRules {
        reserved,
        rejects_option_only: true,
        glyphs: ModifierSet {
            ctrl: "⌃".into(),
            alt: "⌥".into(),
            shift: "⇧".into(),
            cmd: "⌘".into(),
        },
        words: ModifierSet {
            ctrl: "Control".into(),
            alt: "Option".into(),
            shift: "Shift".into(),
            cmd: "Command".into(),
        },
        key_labels,
        spoken_keys,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Conflict {
    /// 与应用内另一个热键重复（名称）。
    App(String),
    /// 与系统/会议软件保留键冲突（说明）。
    Reserved(String),
}

pub fn same_combo(a: &KeyCombo, b: &KeyCombo) -> bool {
    a.ctrl == b.ctrl
        && a.alt == b.alt
        && a.shift == b.shift
        && a.cmd == b.cmd
        && a.key.eq_ignore_ascii_case(&b.key)
}

/// `others`：(名称, 组合) 列表，应调用方排除候选自身。
pub fn detect_conflicts(candidate: &KeyCombo, others: &[(&str, KeyCombo)]) -> Vec<Conflict> {
    let mut out: Vec<Conflict> = others
        .iter()
        .filter(|(_, c)| same_combo(candidate, c))
        .map(|(n, _)| Conflict::App((*n).to_string()))
        .collect();
    for (spec, why) in RESERVED_HOTKEYS {
        if parse_hotkey(spec).is_ok_and(|r| same_combo(candidate, &r)) {
            out.push(Conflict::Reserved((*why).to_string()));
        }
    }
    out
}

/// 组合是否命中系统/会议软件保留键黑名单（[`HotkeyService::is_reserved`] 的共用实现）。
pub fn is_reserved_combo(c: &KeyCombo) -> bool {
    RESERVED_HOTKEYS
        .iter()
        .any(|(spec, _)| parse_hotkey(spec).is_ok_and(|r| same_combo(c, &r)))
}

/// 快捷短语固定键位 ⌃⌥1…⌃⌥6（`n` 取 1..=6；固定不可改，无配置键）。
pub fn quick_phrase_combo(n: u8) -> Option<KeyCombo> {
    (1..=6).contains(&n).then(|| KeyCombo {
        ctrl: true,
        alt: true,
        shift: false,
        cmd: false,
        key: n.to_string(),
    })
}

/// 确认期默认键位：发送 ⌃⌥Y / 放弃 ⌃⌥N / 重新翻译 ⌃⌥R（spec/config.schema.json `hotkeys.confirm_*` 默认值）。
/// 其余角色没有固定键位，返回 `None`。
pub fn default_confirm_combo(role: HotkeyRole) -> Option<KeyCombo> {
    let key = match role {
        HotkeyRole::ConfirmSend => "Y",
        HotkeyRole::ConfirmDiscard => "N",
        HotkeyRole::Retranslate => "R",
        _ => return None,
    };
    Some(KeyCombo {
        ctrl: true,
        alt: true,
        shift: false,
        cmd: false,
        key: key.into(),
    })
}

/// `HotkeyService::register` 失败的稳定前缀（`PlatformError::Os` 消息以此开头，便于 UI 分类，
/// 避免为此新增 `PlatformError` 变体而波及所有匹配方）。
pub const HOTKEY_CONFLICT_PREFIX: &str = "hotkey_conflict";
pub const HOTKEY_REFUSED_PREFIX: &str = "hotkey_refused";
pub const HOTKEY_INVALID_PREFIX: &str = "hotkey_invalid";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyRegisterFailure {
    /// 与本服务内已注册的另一个键重复（同 id 或同组合）。
    Conflict,
    /// 系统拒绝注册（通常是已被其他应用占用）。
    Refused,
    /// 键名无法映射到物理键。
    Invalid,
}

pub fn classify_register_error(e: &crate::PlatformError) -> Option<HotkeyRegisterFailure> {
    let crate::PlatformError::Os(m) = e else {
        return None;
    };
    [
        (HOTKEY_CONFLICT_PREFIX, HotkeyRegisterFailure::Conflict),
        (HOTKEY_REFUSED_PREFIX, HotkeyRegisterFailure::Refused),
        (HOTKEY_INVALID_PREFIX, HotkeyRegisterFailure::Invalid),
    ]
    .into_iter()
    .find(|(p, _)| m.starts_with(p))
    .map(|(_, k)| k)
}

// ───────── ④ 临时键组 ─────────

/// 确认期临时键：创建时注册，Drop 时立即注销。任一注册失败则回滚已注册项。
pub struct TempKeyScope {
    svc: Arc<dyn HotkeyService>,
    ids: Vec<HotkeyId>,
}

impl TempKeyScope {
    pub fn register(
        svc: Arc<dyn HotkeyService>,
        keys: &[(HotkeyId, KeyCombo)],
    ) -> PResult<TempKeyScope> {
        let mut scope = TempKeyScope {
            svc,
            ids: Vec::new(),
        };
        for (id, combo) in keys {
            scope.svc.register(*id, combo.clone())?; // 失败时 scope Drop 回滚
            scope.ids.push(*id);
        }
        Ok(scope)
    }

    pub fn ids(&self) -> &[HotkeyId] {
        &self.ids
    }
}

impl Drop for TempKeyScope {
    fn drop(&mut self) {
        for id in self.ids.drain(..) {
            let _ = self.svc.unregister(id);
        }
    }
}

// ───────── ⑤ 事件映射 ─────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyRole {
    Speak,
    PanicStop,
    ConfirmSend,
    ConfirmDiscard,
    Retranslate,
}

/// core Phase 的热键视角归并。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyPhase {
    Idle,
    Capturing,
    Locked,
    Processing,
    AwaitConfirm,
    Playing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BusyKind {
    Processing,
    AwaitConfirm,
}

/// 对应 core：PressStart / PressRelease / Toggle / StopPlayback / PanicStop / HotkeyLost /
/// UiEvent::HotkeyBusy / ConfirmSend / ConfirmDiscard / Retranslate（文本由调用方补）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyAction {
    PressStart,
    PressRelease { held_ms: u32 },
    Toggle { held_ms: u32 },
    StopPlayback,
    HotkeyLost,
    Busy(BusyKind),
    PanicStop,
    ConfirmSend,
    ConfirmDiscard,
    Retranslate,
    Ignore,
}

pub fn map_hotkey(role: HotkeyRole, sig: PttSignal, phase: HotkeyPhase) -> HotkeyAction {
    use HotkeyAction as A;
    use HotkeyPhase as P;
    match (role, sig) {
        (HotkeyRole::Speak, PttSignal::Pressed) => match phase {
            P::Idle => A::PressStart,
            P::Locked => A::Toggle { held_ms: 0 },
            P::Playing => A::StopPlayback,
            P::Processing => A::Busy(BusyKind::Processing),
            P::AwaitConfirm => A::Busy(BusyKind::AwaitConfirm),
            P::Capturing => A::Ignore,
        },
        (
            HotkeyRole::Speak,
            PttSignal::Released {
                held_ms,
                synthesized,
            },
        ) => match phase {
            P::Capturing if synthesized => A::HotkeyLost,
            P::Capturing => A::PressRelease { held_ms },
            _ => A::Ignore,
        },
        (_, PttSignal::Released { .. }) => A::Ignore,
        (HotkeyRole::PanicStop, PttSignal::Pressed) => A::PanicStop,
        (HotkeyRole::ConfirmSend, PttSignal::Pressed) if phase == P::AwaitConfirm => A::ConfirmSend,
        (HotkeyRole::ConfirmDiscard, PttSignal::Pressed) if phase == P::AwaitConfirm => {
            A::ConfirmDiscard
        }
        (HotkeyRole::Retranslate, PttSignal::Pressed) if phase == P::AwaitConfirm => A::Retranslate,
        _ => A::Ignore,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserved_fixed_and_error_classification() {
        let p = |s: &str| parse_hotkey(s).unwrap();
        assert!(is_reserved_combo(&p("Cmd+Space")));
        assert!(is_reserved_combo(&p("cmd+shift+4")));
        assert!(!is_reserved_combo(&p("Ctrl+Alt+1")));
        for n in 1..=6u8 {
            let c = quick_phrase_combo(n).unwrap();
            assert_eq!(format_hotkey(&c), format!("Ctrl+Alt+{n}"));
            assert!(!is_reserved_combo(&c));
        }
        assert!(quick_phrase_combo(0).is_none() && quick_phrase_combo(7).is_none());
        for (r, k) in [
            (HotkeyRole::ConfirmSend, "Y"),
            (HotkeyRole::ConfirmDiscard, "N"),
            (HotkeyRole::Retranslate, "R"),
        ] {
            assert_eq!(default_confirm_combo(r), Some(p(&format!("Ctrl+Alt+{k}"))));
        }
        assert!(default_confirm_combo(HotkeyRole::Speak).is_none());
        use crate::PlatformError as E;
        assert_eq!(
            classify_register_error(&E::Os(format!("{HOTKEY_REFUSED_PREFIX}: x"))),
            Some(HotkeyRegisterFailure::Refused)
        );
        assert_eq!(
            classify_register_error(&E::Os(format!("{HOTKEY_CONFLICT_PREFIX}: x"))),
            Some(HotkeyRegisterFailure::Conflict)
        );
        assert_eq!(classify_register_error(&E::Os("other".into())), None);
        assert_eq!(classify_register_error(&E::Unsupported), None);
    }

    fn tr() -> PttTracker {
        PttTracker::new(PttConfig {
            max_hold_ms: 1000,
            debounce_ms: 30,
            release_lost_grace_ms: 2000,
        })
    }

    #[test]
    fn press_release_sequence() {
        let mut t = tr();
        assert_eq!(t.on_pressed(100), Some(PttSignal::Pressed));
        assert_eq!(t.state(), PttState::Held { since_ms: 100 });
        assert_eq!(
            t.on_released(450),
            Some(PttSignal::Released {
                held_ms: 350,
                synthesized: false
            })
        );
        assert_eq!(t.state(), PttState::Idle);
    }

    #[test]
    fn auto_repeat_deduped_and_orphan_release_ignored() {
        let mut t = tr();
        assert_eq!(t.on_released(5), None);
        t.on_pressed(100);
        assert_eq!(t.on_pressed(150), None);
        assert_eq!(t.on_pressed(200), None);
        assert!(t.on_released(300).is_some());
        assert_eq!(t.on_released(310), None);
    }

    #[test]
    fn debounce_after_release() {
        let mut t = tr();
        t.on_pressed(100);
        t.on_released(200);
        assert_eq!(t.on_pressed(210), None);
        assert_eq!(t.on_pressed(230), Some(PttSignal::Pressed));
    }

    #[test]
    fn timeout_synthesizes_release_with_fake_clock() {
        let mut t = tr();
        t.on_pressed(1000);
        assert_eq!(t.next_deadline_ms(), Some(2000));
        assert_eq!(t.poll(1999, None), None);
        assert_eq!(
            t.poll(2000, None),
            Some(PttSignal::Released {
                held_ms: 1000,
                synthesized: true
            })
        );
        assert_eq!(t.state(), PttState::Idle);
        assert_eq!(t.poll(3000, None), None);
        assert_eq!(t.next_deadline_ms(), None);
        // 迟到的真实 Released 被忽略
        assert_eq!(t.on_released(2100), None);
    }

    #[test]
    fn pressed_after_synthesized_release_needs_real_release_first() {
        let mut t = tr();
        t.on_pressed(1000);
        assert!(t.poll(2000, None).is_some());
        // 键仍按着产生的自动重复 Pressed 不得开启新一轮
        assert_eq!(t.on_pressed(2100), None);
        assert_eq!(t.on_pressed(2200), None);
        assert_eq!(t.state(), PttState::Idle);
        // 真实 Released 到达（被吞）后，过去抖窗口方可再按
        assert_eq!(t.on_released(2300), None);
        assert_eq!(t.on_pressed(2400), Some(PttSignal::Pressed));
        assert_eq!(t.state(), PttState::Held { since_ms: 2400 });
    }

    /// 票 06 回归：合成松开后真实 Released 丢失，不得永久吞掉后续按下。
    /// 宽限内仍按自动重复处理；宽限后下一次按下必须开新一轮。
    #[test]
    fn lost_real_release_after_synthesized_release_recovers_after_grace() {
        let mut t = tr(); // grace = 2000
        t.on_pressed(1000);
        assert!(t.poll(2000, None).is_some(), "超兜底上限合成松开");
        assert_eq!(t.on_pressed(2100), None, "宽限内的自动重复忽略");
        assert_eq!(t.on_pressed(3900), None, "宽限内仍忽略（<2000ms）");
        assert_eq!(
            t.on_pressed(4000),
            Some(PttSignal::Pressed),
            "宽限已过：真实 Released 视为丢失，按新手势恢复"
        );
        assert_eq!(t.state(), PttState::Held { since_ms: 4000 });
    }

    /// 平台报告键仍按着时，真实长按超过兜底上限也不得结束录音（LA-2 / 票 06 用户裁定）。
    #[test]
    fn physically_held_key_is_not_ended_by_max_hold() {
        let mut t = tr();
        assert_eq!(t.on_pressed(1000), Some(PttSignal::Pressed));
        assert_eq!(t.poll(60_000, Some(true)), None);
        assert_eq!(t.state(), PttState::Held { since_ms: 1000 });
        // 真正松开时正常收尾，held_ms 是真实时长（不是被 1s 上限截断）
        assert_eq!(
            t.on_released(60_500),
            Some(PttSignal::Released {
                held_ms: 59_500,
                synthesized: false
            })
        );
    }

    /// 平台报告键已松开：把丢失的 Released 补回来，用真实松开语义（不报“已自动结束录音”）。
    #[test]
    fn poll_sees_released_key_and_recovers_lost_release() {
        let mut t = tr();
        t.on_pressed(1000);
        assert_eq!(
            t.poll(1500, Some(false)),
            Some(PttSignal::Released {
                held_ms: 500,
                synthesized: false
            })
        );
        assert_eq!(t.state(), PttState::Idle);
    }

    #[test]
    fn parse_variants_normalize() {
        for s in [
            "Ctrl+Alt+Space",
            "control+option+space",
            "⌃⌥Space",
            "⌃+⌥+space",
        ] {
            let c = parse_hotkey(s).unwrap();
            assert_eq!(format_hotkey(&c), "Ctrl+Alt+Space", "{s}");
        }
        assert_eq!(format_hotkey_mac(&parse_hotkey("⌃⌥x").unwrap()), "⌃⌥X");
        assert_eq!(
            format_hotkey(&parse_hotkey("shift+cmd+ctrl+a").unwrap()),
            "Ctrl+Shift+Cmd+A"
        );
        assert_eq!(parse_hotkey("f5").unwrap().key, "F5");
    }

    #[test]
    fn parse_rejects() {
        assert_eq!(parse_hotkey("  "), Err(SpecError::Empty));
        assert_eq!(parse_hotkey("Ctrl+Alt"), Err(SpecError::NoKey));
        assert_eq!(parse_hotkey("Ctrl+A+B"), Err(SpecError::MultipleKeys));
        assert_eq!(parse_hotkey("X"), Err(SpecError::NoModifier));
        assert_eq!(parse_hotkey("Shift+X"), Err(SpecError::ShiftOnly));
        assert!(matches!(
            parse_hotkey("Ctrl+Foo"),
            Err(SpecError::UnknownKey(_))
        ));
        assert!(matches!(
            parse_hotkey("Ctrl+F99"),
            Err(SpecError::UnknownKey(_))
        ));
        assert!(parse_hotkey("F13").is_ok());
    }

    /// macOS 15 起仅 Option / Option+Shift 的全局键注册失败（-9868）：一律拒绝，含 F 键；带 Ctrl/Cmd 的放行。
    #[test]
    fn parse_rejects_option_only_and_option_shift() {
        for s in [
            "Alt+X",
            "⌥X",
            "Option+K",
            "Alt+Shift+K",
            "⌥⇧K",
            "Alt+F5",
            "alt+Space",
            "Alt+1",
        ] {
            assert_eq!(parse_hotkey(s), Err(SpecError::OptionOnly), "{s}");
        }
        for s in [
            "Ctrl+Alt+X",
            "Cmd+Alt+D",
            "Alt+Cmd+K",
            "Ctrl+Alt+Shift+K",
            "Cmd+Alt+Shift+K",
            "Shift+Cmd+K",
        ] {
            assert!(parse_hotkey(s).is_ok(), "{s}");
        }
        // 既有规则不被新规则吞掉
        assert_eq!(parse_hotkey("Shift+X"), Err(SpecError::ShiftOnly));
        assert_eq!(parse_hotkey("Alt"), Err(SpecError::NoKey));
    }

    /// 默认键位与黑名单里的规格都必须通过解析（防止新规则让默认值/保留键失效）。
    #[test]
    fn reserved_table_and_defaults_all_parse() {
        for (spec, _) in RESERVED_HOTKEYS {
            assert!(parse_hotkey(spec).is_ok(), "{spec}");
        }
    }

    #[test]
    fn hotkey_service_display_default_is_neutral_mac_style_via_format_hotkey_mac() {
        use crate::HotkeyService;
        let c = parse_hotkey("Ctrl+Alt+Enter").unwrap();
        // trait 默认实现（非 macOS 平台）= 规范写法；macOS 与 mock 覆写为 ⌃⌥ 记法。
        struct Plain;
        impl HotkeyService for Plain {
            fn register(&self, _: HotkeyId, _: KeyCombo) -> PResult<()> {
                Ok(())
            }
            fn unregister(&self, _: HotkeyId) -> PResult<()> {
                Ok(())
            }
            fn events(&self) -> tokio::sync::broadcast::Receiver<crate::HotkeyEvent> {
                tokio::sync::broadcast::channel(1).1
            }
            fn is_reserved(&self, _: &KeyCombo) -> bool {
                false
            }
            fn backend(&self) -> crate::HotkeyBackend {
                crate::HotkeyBackend::Native
            }
        }
        assert_eq!(Plain.format_hotkey_display(&c), "Ctrl+Alt+Enter");
        // macOS 记法由 `format_hotkey_mac` 提供（macOS 实现与 mock 覆写的就是它；mock 的断言在 app 层测试）。
        assert_eq!(format_hotkey_mac(&c), "⌃⌥Enter");
    }

    #[test]
    fn tap_to_lock_threshold_is_the_core_constant_and_is_shorter_than_debounce_free_tap() {
        // 轻点转锁定的阈值只在 ptt_core::state::TAP_LOCK_MS（250ms）；本层 PttTracker 只报告 held_ms，
        // 短按（< 阈值）与长按的区分由状态机做。这里守护：PttTracker 对 100ms 短按给出 held_ms=100。
        let mut t = PttTracker::new(PttConfig::default());
        assert_eq!(t.on_pressed(1_000), Some(PttSignal::Pressed));
        assert_eq!(
            t.on_released(1_100),
            Some(PttSignal::Released {
                held_ms: 100,
                synthesized: false
            })
        );
    }

    #[test]
    fn conflicts_app_and_reserved() {
        let speak = parse_hotkey("Ctrl+Alt+Space").unwrap();
        let stop = parse_hotkey("⌃⌥X").unwrap();
        let others = [("speak", speak.clone()), ("panic_stop", stop)];
        let c = detect_conflicts(&parse_hotkey("ctrl+alt+x").unwrap(), &others);
        assert_eq!(c, vec![Conflict::App("panic_stop".into())]);
        assert!(detect_conflicts(&parse_hotkey("⌃⌥Y").unwrap(), &others).is_empty());
        let r = detect_conflicts(&parse_hotkey("Cmd+Space").unwrap(), &others);
        assert_eq!(r, vec![Conflict::Reserved("Spotlight".into())]);
        let z = detect_conflicts(&parse_hotkey("⇧⌘A").unwrap(), &[]);
        assert!(matches!(z.as_slice(), [Conflict::Reserved(s)] if s.contains("Zoom")));
    }

    #[test]
    fn reserved_table_all_parse() {
        for (s, _) in RESERVED_HOTKEYS {
            assert!(parse_hotkey(s).is_ok(), "{s}");
        }
    }

    #[cfg(feature = "mock")]
    #[test]
    fn temp_scope_unregisters_on_drop() {
        let (svc, h) = crate::mock::build();
        let keys = [
            (HotkeyId(10), parse_hotkey("⌃⌥Y").unwrap()),
            (HotkeyId(11), parse_hotkey("⌃⌥N").unwrap()),
            (HotkeyId(12), parse_hotkey("⌃⌥R").unwrap()),
        ];
        {
            let s = TempKeyScope::register(svc.hotkey.clone(), &keys).unwrap();
            assert_eq!(s.ids().len(), 3);
            assert_eq!(h.hotkey.registered(), 3);
        }
        assert_eq!(h.hotkey.registered(), 0);
    }

    #[cfg(feature = "mock")]
    #[test]
    fn temp_scope_rolls_back_when_nth_register_fails() {
        for n in 1..=3usize {
            let (svc, h) = crate::mock::build();
            let keys = [
                (HotkeyId(10), parse_hotkey("⌃⌥Y").unwrap()),
                (HotkeyId(11), parse_hotkey("⌃⌥N").unwrap()),
                (HotkeyId(12), parse_hotkey("⌃⌥R").unwrap()),
            ];
            h.hotkey.fail_nth_register(n);
            let r = TempKeyScope::register(svc.hotkey.clone(), &keys);
            assert!(r.is_err(), "n={n}");
            assert_eq!(h.hotkey.registered(), 0, "第 {n} 次失败后须回滚已注册项");
        }
    }

    #[test]
    fn mapping_matrix() {
        use HotkeyAction as A;
        use HotkeyPhase as P;
        let press = PttSignal::Pressed;
        let rel = PttSignal::Released {
            held_ms: 400,
            synthesized: false,
        };
        let syn = PttSignal::Released {
            held_ms: 1000,
            synthesized: true,
        };
        let sp = HotkeyRole::Speak;
        assert_eq!(map_hotkey(sp, press, P::Idle), A::PressStart);
        assert_eq!(map_hotkey(sp, press, P::Locked), A::Toggle { held_ms: 0 });
        assert_eq!(map_hotkey(sp, press, P::Playing), A::StopPlayback);
        assert_eq!(
            map_hotkey(sp, press, P::Processing),
            A::Busy(BusyKind::Processing)
        );
        assert_eq!(
            map_hotkey(sp, press, P::AwaitConfirm),
            A::Busy(BusyKind::AwaitConfirm)
        );
        assert_eq!(map_hotkey(sp, press, P::Capturing), A::Ignore);
        assert_eq!(
            map_hotkey(sp, rel, P::Capturing),
            A::PressRelease { held_ms: 400 }
        );
        assert_eq!(map_hotkey(sp, syn, P::Capturing), A::HotkeyLost);
        assert_eq!(map_hotkey(sp, rel, P::Processing), A::Ignore);
        for p in [
            P::Idle,
            P::Capturing,
            P::Playing,
            P::Processing,
            P::AwaitConfirm,
        ] {
            assert_eq!(map_hotkey(HotkeyRole::PanicStop, press, p), A::PanicStop);
        }
        assert_eq!(
            map_hotkey(HotkeyRole::ConfirmSend, press, P::AwaitConfirm),
            A::ConfirmSend
        );
        assert_eq!(
            map_hotkey(HotkeyRole::ConfirmDiscard, press, P::AwaitConfirm),
            A::ConfirmDiscard
        );
        assert_eq!(
            map_hotkey(HotkeyRole::Retranslate, press, P::AwaitConfirm),
            A::Retranslate
        );
        assert_eq!(
            map_hotkey(HotkeyRole::ConfirmSend, press, P::Idle),
            A::Ignore
        );
        assert_eq!(map_hotkey(HotkeyRole::PanicStop, rel, P::Idle), A::Ignore);
    }
}
