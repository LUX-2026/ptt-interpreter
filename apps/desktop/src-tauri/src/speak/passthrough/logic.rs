//! 直通状态的纯判定（spec/audio-pipeline.md §14.1/2/4）。

/// `speak.passthrough` 取值。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PassMode {
    /// 自动：按条件直通，风险时自动暂停（默认）。
    #[default]
    Auto,
    /// 强制开：忽略外放/自环风险的自动暂停（仍遵守 live/演练/互斥）。
    On,
    /// 永不直通。
    Off,
}

impl PassMode {
    /// 未知取值按默认 `Auto`（配置层已由 schema 限定枚举）。
    pub fn parse(s: &str) -> Self {
        match s {
            "on" => Self::On,
            "off" => Self::Off,
            _ => Self::Auto,
        }
    }
}

/// 暂停/关闭的原因（事件 `reason` 字段）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PassReason {
    Live,
    /// 发言静音（“静音我的发言”）：原声同样不进会议。
    Muted,
    /// 一键全停（⌃⌥X/全停按钮）：译音与原声一起停，手动恢复前不解除（N-140）。
    Panic,
    SpeakerOutput,
    SelfLoop,
    Rehearsal,
    NoVmic,
    NoMic,
    /// 用户把 `speak.passthrough` 设成了 `off`。
    ConfigOff,
}

impl PassReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Muted => "muted",
            Self::Panic => "panic",
            Self::SpeakerOutput => "speaker_output",
            Self::SelfLoop => "self_loop",
            Self::Rehearsal => "rehearsal",
            Self::NoVmic => "no_vmic",
            Self::NoMic => "no_mic",
            Self::ConfigOff => "config_off",
        }
    }
}

/// 直通态（与发言状态机并行，只读其相位）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PassState {
    /// 关闭；带原因（配置关闭/无虚拟麦/无麦克风权限，N-210：不再静默无原因）。
    Off(Option<PassReason>),
    Passing,
    Translating,
    Paused(PassReason),
}

impl PassState {
    pub const fn state_str(self) -> &'static str {
        match self {
            Self::Off(_) => "off",
            Self::Passing => "passing",
            Self::Translating => "translating",
            Self::Paused(_) => "paused",
        }
    }

    pub const fn reason(self) -> Option<PassReason> {
        match self {
            Self::Off(r) => r,
            Self::Paused(r) => Some(r),
            Self::Passing | Self::Translating => None,
        }
    }

    /// 直通生效（会话中、没有被配置/权限/设备关掉，也不是 live/风险暂停）：麦克风要常开。
    pub const fn wants_mic(self) -> bool {
        matches!(self, Self::Passing | Self::Translating)
    }
}

/// 判定输入（全部是“当下事实”，不含时间）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PassInputs {
    pub mode: PassMode,
    pub session_active: bool,
    pub trigger_live: bool,
    /// 一直说降级相位（`MicFallback`，票 15 / IA-1）：配置仍是 `auto`，但连续翻译已停，直通必须回 `Passing`。
    pub mic_fallback: bool,
    pub rehearsal: bool,
    /// 发言静音中（`SpeakMuteChanged`）。
    pub speak_muted: bool,
    /// 一键全停造成的输出锁定中（直到用户手动恢复：再按 ⌃⌥X / 恢复输出 / 下一次按发言键）。
    pub panic_locked: bool,
    /// 发言键按住/译音链路在忙（相位非 Idle、同步静音标志、恢复滞后内）。
    pub busy: bool,
    pub speaker_output: bool,
    pub self_loop: bool,
    pub vmic_ok: bool,
    pub mic_ok: bool,
}

impl Default for PassInputs {
    fn default() -> Self {
        Self {
            mode: PassMode::Auto,
            session_active: false,
            trigger_live: false,
            mic_fallback: false,
            rehearsal: false,
            speak_muted: false,
            panic_locked: false,
            busy: false,
            speaker_output: false,
            self_loop: false,
            vmic_ok: true,
            mic_ok: true,
        }
    }
}

/// 状态判定。优先级：关闭类（配置/会话/权限/设备）> 一键全停 > 发言静音 > live > 演练 > 译音中 > 风险暂停（仅 auto）> 直通中。
pub fn decide(i: &PassInputs) -> PassState {
    if i.mode == PassMode::Off {
        return PassState::Off(Some(PassReason::ConfigOff));
    }
    // N-121 已裁定（2026-11-02）：直通**不需要会话**——应用运行即常开（会议软件的麦克风已是 BlackHole，应用就是用户的麦克风）；
    // `session_active` 只保留为信息字段，不参与判定。
    if !i.mic_ok {
        return PassState::Off(Some(PassReason::NoMic));
    }
    if !i.vmic_ok {
        return PassState::Off(Some(PassReason::NoVmic));
    }
    // 一键全停 = 真全停（用户 2026-11-02 裁定，N-140）：原声也不发，优先于静音/live，手动恢复前不自动回直通。
    if i.panic_locked {
        return PassState::Paused(PassReason::Panic);
    }
    // 静音优先于 live：用户说“静音我的发言”，原声绝不能漏进会议（P2，路径审核 2026-11-02）。
    if i.speak_muted {
        return PassState::Paused(PassReason::Muted);
    }
    // IA-1（票 15）：`mic_fallback` 期间连续路已不在跑，`Paused(live)` 必须失效，原声才真正送得出去。
    if i.trigger_live && !i.mic_fallback {
        return PassState::Paused(PassReason::Live);
    }
    if i.rehearsal {
        return PassState::Paused(PassReason::Rehearsal);
    }
    if i.busy {
        return PassState::Translating;
    }
    if i.mode == PassMode::Auto {
        if i.speaker_output {
            return PassState::Paused(PassReason::SpeakerOutput);
        }
        if i.self_loop {
            return PassState::Paused(PassReason::SelfLoop);
        }
    }
    PassState::Passing
}
