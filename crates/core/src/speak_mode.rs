//! 发言两种工作模式（U7b，规则见 spec/audio-pipeline.md §15）与逐句语种判定。
//!
//! - [`SpeakMode`]：`off`（不翻译，默认）/ 模式 A（`hold`，直说＋按键翻译）/ 模式 B（`auto`，全自动翻译）。有效模式由 [`effective_mode`] 给出：
//!   `speak.mode` 优先（`off` 无视 `speak.trigger`）；`hold` 下旧值 `speak.trigger=="live"` 算 `auto`、`"off"` 算 `off`。
//! - [`classify_sentence`]：模式 B 逐句判定“这句已经是目标语言（不必翻译）/ 是我的语言（照常翻译）/ 不确定”。
//!   只看文字系（CJK / 拉丁）占比，不依赖识别引擎给语种；“我的语言”与目标语言同文字系时不判（恒 `Mine`）。

use crate::config::Config;
use crate::types::Lang;

/// 发言工作模式（V2 G01 增 `Off`：D3 三态「不翻译｜按键翻译｜自动翻译」）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeakMode {
    /// 不翻译：只直通原声（无论 `speak.trigger` 取何值一律不翻译，D37；全新安装默认）。
    Off,
    /// 模式 A：直说＋按键翻译（原声直通 + 按住/轻点说中文走翻译）。
    Hold,
    /// 模式 B：全自动翻译（连续监听，说中文或英文都以克隆声英文发出；可选发出前确认窗口 `speak.auto_confirm_s`）。
    Auto,
}

impl SpeakMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Hold => "hold",
            Self::Auto => "auto",
        }
    }

    /// 未知值按 `hold`（旧默认）。
    pub fn parse(s: &str) -> Self {
        match s {
            "auto" => Self::Auto,
            "off" => Self::Off,
            _ => Self::Hold,
        }
    }

    /// 热键 `hotkeys.speak_mode` 的三态循环：不翻译 → 按键翻译 → 自动翻译 → 不翻译。
    pub const fn other(self) -> Self {
        match self {
            Self::Off => Self::Hold,
            Self::Hold => Self::Auto,
            Self::Auto => Self::Off,
        }
    }
}

/// 有效模式（07 §C-2）：`speak.mode` 为 `off`/`auto` 时以它为准（`off` 无视 `speak.trigger`）；
/// 为 `hold` 时旧值 `speak.trigger=live` 仍读作 `Auto`、`speak.trigger=off` 读作 `Off`，否则 `Hold`。
pub fn effective_mode(cfg: &Config) -> SpeakMode {
    match cfg.get_str("speak.mode") {
        Some("off") => SpeakMode::Off,
        Some("auto") => SpeakMode::Auto,
        _ => match cfg.get_str("speak.trigger") {
            Some("live") => SpeakMode::Auto,
            Some("off") => SpeakMode::Off,
            _ => SpeakMode::Hold,
        },
    }
}

/// 模式 B 的发出前确认窗口秒数（`speak.auto_confirm_s`；0=关闭；非法/越界按 0）。仅模式 B 有效。
pub fn auto_confirm_s(cfg: &Config) -> f64 {
    match cfg.get_f64("speak.auto_confirm_s") {
        Some(s) if (0.5..=5.0).contains(&s) => s,
        _ => 0.0,
    }
}

impl Config {
    /// 发言的有效工作模式（见 [`effective_mode`]）。
    pub fn speak_mode(&self) -> SpeakMode {
        effective_mode(self)
    }
}

// ───────────── 逐句语种判定 ─────────────

/// 文字系。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Script {
    /// 汉字/假名/谚文。
    Cjk,
    /// 拉丁字母。
    Latin,
}

/// 语言代码 → 主要文字系（只认 `languages.json` 里常见的；未知返回 `None` = 不判定）。
pub fn script_of_lang(l: &Lang) -> Option<Script> {
    let primary = l.0.split(['-', '_']).next().unwrap_or("");
    match primary.to_ascii_lowercase().as_str() {
        "zh" | "ja" | "ko" => Some(Script::Cjk),
        "en" | "fr" | "de" | "es" | "pt" | "it" | "nl" | "pl" | "tr" | "id" | "vi" | "sv"
        | "da" | "nb" | "fi" | "cs" | "ro" | "hu" => Some(Script::Latin),
        _ => None,
    }
}

fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x3040..=0x30FF      // 平假名/片假名
        | 0x3400..=0x4DBF    // 扩展 A
        | 0x4E00..=0x9FFF    // 基本汉字
        | 0xAC00..=0xD7AF    // 谚文音节
        | 0xF900..=0xFAFF    // 兼容汉字
        | 0x20000..=0x2A6DF) // 扩展 B
}

/// 至少这么多个“字母”才敢判（太短不可靠）。
pub const SENTENCE_MIN_LETTERS: usize = 3;
/// 目标文字系占字母的比例达到它 → 已是目标语言（不翻译；偏严，避免把中文句误当英文跳过翻译）。
pub const TARGET_RATIO: f32 = 0.85;
/// 目标文字系占比不超过它 → 是“我的语言”（偏宽：中文夹英文术语仍照常翻译）；两者之间 → 不确定。
pub const MINE_RATIO: f32 = 0.35;

/// 文本里属于 `s` 文字系的字母占比；字母太少（<3）返回 `None`。数字、标点、空白不计；
/// 非 CJK、非拉丁的字母（西里尔等）只计入分母。
pub fn script_ratio(text: &str, s: Script) -> Option<f32> {
    let (mut hit, mut total) = (0usize, 0usize);
    for c in text.chars().filter(|c| c.is_alphabetic()) {
        total += 1;
        let this = if is_cjk(c) {
            Some(Script::Cjk)
        } else if (c as u32) < 0x250 {
            Some(Script::Latin)
        } else {
            None
        };
        if this == Some(s) {
            hit += 1;
        }
    }
    (total >= SENTENCE_MIN_LETTERS).then(|| hit as f32 / total as f32)
}

/// 这一句说的是哪边。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SentenceLang {
    /// 已经是目标语言：不必翻译。
    Target,
    /// 是“我的语言”（或无法与之区分）：照常翻译。
    Mine,
    /// 判不准（混合/过短）：按“我的语言”处理，并给一次轻提示。
    Uncertain,
}

/// 模式 B 逐句判定。`mine`=说话语言（`lang.mine`），`target`=译文语言（`lang.peer`）。
/// 两者文字系相同或未知时返回 `Mine`（无法区分，不旁路也不提示）。
pub fn classify_sentence(text: &str, mine: &Lang, target: &Lang) -> SentenceLang {
    let (Some(ms), Some(ts)) = (script_of_lang(mine), script_of_lang(target)) else {
        return SentenceLang::Mine;
    };
    if ms == ts {
        return SentenceLang::Mine;
    }
    match script_ratio(text, ts) {
        Some(r) if r >= TARGET_RATIO => SentenceLang::Target,
        Some(r) if r <= MINE_RATIO => SentenceLang::Mine,
        _ => SentenceLang::Uncertain,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use serde_json::json;

    fn cfg(mode: Option<&str>, trigger: &str) -> Config {
        let c = Config::default();
        let mut v = c.as_value().clone();
        if let Some(m) = mode {
            v["speak"]["mode"] = json!(m);
        }
        v["speak"]["trigger"] = json!(trigger);
        Config::from_value(v).unwrap()
    }

    #[test]
    fn default_is_off() {
        let c = Config::default();
        assert_eq!(c.speak_mode(), SpeakMode::Off);
        assert_eq!(c.get_str("speak.mode"), Some("off"));
    }

    #[test]
    fn effective_mode_combines_mode_and_legacy_live() {
        assert_eq!(cfg(Some("auto"), "hold").speak_mode(), SpeakMode::Auto);
        assert_eq!(cfg(Some("hold"), "live").speak_mode(), SpeakMode::Auto);
        assert_eq!(cfg(Some("hold"), "toggle").speak_mode(), SpeakMode::Hold);
        // 旧值 trigger=off 在 mode=hold 下读作 off；mode=off 无视 trigger（D37）
        assert_eq!(cfg(Some("hold"), "off").speak_mode(), SpeakMode::Off);
        assert_eq!(cfg(Some("off"), "hold").speak_mode(), SpeakMode::Off);
        assert_eq!(cfg(Some("off"), "live").speak_mode(), SpeakMode::Off);
        assert_eq!(cfg(Some("off"), "toggle").speak_mode(), SpeakMode::Off);
        assert_eq!(cfg(None, "hold").speak_mode(), SpeakMode::Off);
    }

    #[test]
    fn off_mode_forces_off_trigger_in_step_cfg_whatever_the_trigger() {
        use crate::state::Trigger;
        for t in ["hold", "toggle", "live", "off"] {
            assert_eq!(cfg(Some("off"), t).step_cfg().trigger, Trigger::Off, "{t}");
        }
        assert_eq!(cfg(Some("hold"), "off").step_cfg().trigger, Trigger::Off);
    }

    #[test]
    fn auto_mode_forces_live_trigger_in_step_cfg() {
        use crate::state::Trigger;
        assert_eq!(
            cfg(Some("auto"), "toggle").step_cfg().trigger,
            Trigger::Live
        );
        assert_eq!(
            cfg(Some("hold"), "toggle").step_cfg().trigger,
            Trigger::Toggle
        );
        assert_eq!(cfg(Some("hold"), "live").step_cfg().trigger, Trigger::Live);
    }

    #[test]
    fn parse_and_other() {
        assert_eq!(SpeakMode::parse("auto"), SpeakMode::Auto);
        assert_eq!(SpeakMode::parse("bogus"), SpeakMode::Hold);
        assert_eq!(SpeakMode::parse("off"), SpeakMode::Off);
        // 三态循环：不翻译 → 按键翻译 → 自动翻译 → 不翻译
        assert_eq!(SpeakMode::Off.other(), SpeakMode::Hold);
        assert_eq!(SpeakMode::Hold.other(), SpeakMode::Auto);
        assert_eq!(SpeakMode::Auto.other(), SpeakMode::Off);
    }

    #[test]
    fn auto_confirm_window_defaults_off_and_rejects_out_of_range() {
        assert_eq!(auto_confirm_s(&Config::default()), 0.0);
        let with = |s: f64| {
            let mut v = Config::default().as_value().clone();
            v["speak"]["auto_confirm_s"] = json!(s);
            Config::from_value(v).unwrap()
        };
        assert_eq!(auto_confirm_s(&with(1.5)), 1.5);
        assert_eq!(auto_confirm_s(&with(0.0)), 0.0);
    }

    #[test]
    fn classify_zh_to_en_per_sentence() {
        let (zh, en) = (Lang::new("zh"), Lang::new("en"));
        assert_eq!(
            classify_sentence("Let's start the meeting now.", &zh, &en),
            SentenceLang::Target
        );
        assert_eq!(
            classify_sentence("我们现在开始开会吧", &zh, &en),
            SentenceLang::Mine
        );
        // 中文夹少量英文术语仍算我的语言。
        assert_eq!(
            classify_sentence("这个 API 的延迟太高了，需要优化一下", &zh, &en),
            SentenceLang::Mine
        );
        // 数字/标点不计。
        assert_eq!(
            classify_sentence("It costs 1,200 dollars!", &zh, &en),
            SentenceLang::Target
        );
    }

    #[test]
    fn classify_uncertain_when_short_or_mixed() {
        let (zh, en) = (Lang::new("zh"), Lang::new("en"));
        assert_eq!(classify_sentence("OK", &zh, &en), SentenceLang::Uncertain);
        assert_eq!(
            classify_sentence("123 ...", &zh, &en),
            SentenceLang::Uncertain
        );
        assert_eq!(
            classify_sentence("我觉得 this plan is good 对吧", &zh, &en),
            SentenceLang::Uncertain
        );
    }

    #[test]
    fn same_script_pairs_are_never_classified() {
        let (fr, en) = (Lang::new("fr"), Lang::new("en"));
        assert_eq!(
            classify_sentence("Let's start the meeting now.", &fr, &en),
            SentenceLang::Mine
        );
        assert_eq!(
            classify_sentence("anything", &Lang::new("xx"), &en),
            SentenceLang::Mine
        );
    }

    #[test]
    fn reverse_direction_en_to_zh() {
        let (en, zh) = (Lang::new("en"), Lang::new("zh"));
        assert_eq!(
            classify_sentence("我们开始吧", &en, &zh),
            SentenceLang::Target
        );
        assert_eq!(
            classify_sentence("Let's begin", &en, &zh),
            SentenceLang::Mine
        );
    }
}
