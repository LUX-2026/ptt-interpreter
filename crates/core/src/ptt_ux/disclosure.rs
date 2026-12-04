//! 克隆声预告语（`speak.disclosure`，T-0032 ⑤）。
//!
//! 用克隆声音在会议里发言前，是否先播一句“这是 AI 同传”的说明。**默认“询问”（`ask`），不自动发送**；
//! `auto` 才在本场首次克隆声发言前自动播一次；`off` 不提示。
//! 是否需要披露由用户按所在公司/会议/地区规定自行判断，本逻辑与模板文案**不构成法律意见**。
//!
//! 纯决策：不播放、不写配置；“询问”通过 UI 的非模态卡片完成，回答经 [`DisclosureState::answer`] 记录。

use crate::flags::Disclosure;
use crate::types::VoiceKind;

/// 内置模板（按目标语言代码；数据表，不在业务代码里 match 语言码）。未命中回落英文。
/// 文案是中性的事实陈述，只作默认值，用户可用 `speak.disclosure_text` 覆盖。
pub const TEMPLATES: &[(&str, &str)] = &[
    (
        "en",
        "Just so you know, I'm using an AI voice interpreter in this meeting.",
    ),
    ("zh", "说明一下：我在本次会议中使用 AI 语音同传。"),
    (
        "ja",
        "お知らせです。この会議では AI 音声通訳を使っています。",
    ),
    (
        "ko",
        "참고로 이 회의에서는 AI 음성 통역을 사용하고 있습니다.",
    ),
];

const FALLBACK_LANG: &str = "en";

/// 预告语文本：用户自定义非空则用之，否则按目标语言取模板。
pub fn disclosure_text(custom: &str, target_lang: &str) -> String {
    let custom = custom.trim();
    if !custom.is_empty() {
        return custom.to_string();
    }
    let find = |code: &str| TEMPLATES.iter().find(|(c, _)| *c == code).map(|(_, t)| *t);
    find(target_lang)
        .or_else(|| find(FALLBACK_LANG))
        .unwrap_or_default()
        .to_string()
}

/// 本次发言前应做什么。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisclosureAction {
    /// 不处理（已处理过/关闭/不是克隆声）。
    Skip,
    /// 在 UI 上非模态地询问用户“要不要先播一句说明”；**不得自动播放**。
    Ask,
    /// 自动播放预告语（仅 `auto`）。
    AutoPlay,
}

/// 用户对“询问”的回答。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisclosureAnswer {
    /// 播放说明。
    Play,
    /// 这次不播，本场不再问。
    Skip,
}

/// “询问”没得到答复时，每隔多少句克隆声发言再询问一次（含发出询问的那一句：第 1、1+N、1+2N… 句询问）。
/// 保守默认（P1-2）：没答复就**不播预告语、也不当作已问**；重问是为了让没看到卡片的用户有机会看到，
/// 又不至于句句打扰。
pub const ASK_REPEAT_EVERY: u32 = 5;

/// 一场会议内的预告语状态。
#[derive(Debug, Clone, Default)]
pub struct DisclosureState {
    resolved: bool,
    /// 已发出询问、尚未答复。
    ask_pending: bool,
    /// 上次询问之后又过了几句克隆声发言（只在 `ask_pending` 时累计）。
    since_ask: u32,
}

impl DisclosureState {
    pub fn new() -> Self {
        Self::default()
    }

    /// 本场是否已处理（播过或用户选择不播）。
    pub fn is_resolved(&self) -> bool {
        self.resolved
    }

    /// 在发出一句**将要朗读**的译文前调用。只有克隆声才涉及披露；固定音色不提示。
    /// 返回 `AutoPlay` 时视为已处理（调用方随即播放）；返回 `Ask` 时等待 [`Self::answer`]。
    pub fn before_speak(&mut self, mode: Disclosure, voice: VoiceKind) -> DisclosureAction {
        if self.resolved || voice != VoiceKind::Cloned {
            return DisclosureAction::Skip;
        }
        match mode {
            Disclosure::Off => DisclosureAction::Skip,
            Disclosure::Ask => {
                // 询问不是“已处理”：只有用户答复（[`Self::answer`]）才算。没答复时不播、不记已问，
                // 并按 [`ASK_REPEAT_EVERY`] 节流重问；非模态卡片不阻塞发言。
                if self.ask_pending && self.since_ask + 1 < ASK_REPEAT_EVERY {
                    self.since_ask += 1;
                    return DisclosureAction::Skip;
                }
                self.ask_pending = true;
                self.since_ask = 0;
                DisclosureAction::Ask
            }
            Disclosure::Auto => {
                self.resolved = true;
                DisclosureAction::AutoPlay
            }
        }
    }

    /// 用户对“询问”的回答（可晚于首句发言）；返回是否应播放。
    pub fn answer(&mut self, a: DisclosureAnswer) -> bool {
        self.resolved = true;
        self.ask_pending = false;
        a == DisclosureAnswer::Play
    }

    /// 新会话重置。
    pub fn reset(&mut self) {
        self.resolved = false;
        self.ask_pending = false;
        self.since_ask = 0;
    }
}
