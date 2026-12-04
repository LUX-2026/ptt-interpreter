//! 发言链路的会中体验粘合（T-0032）：把 `ptt_core::ptt_ux` 与 `ptt_tts::numeric_norm` 的纯逻辑接到 Actor。
//! 独立成文件，`mod.rs` 只留几行钩子，避免与其它入口（打字/常用语）的改动交织。
//!
//! 内容：外放串音窗口（对方文本 vs 我方麦克风识别）、克隆声预告语状态、TTS 前数字读法归一化。
//! 日志与 `Debug` 不含文本。

use ptt_core::flags::Disclosure;
use ptt_core::ptt_ux::crosstalk::PeerTextWindow;
use ptt_core::ptt_ux::disclosure::{
    disclosure_text, DisclosureAction, DisclosureAnswer, DisclosureState,
};
use ptt_core::{Config, Lang, LangRegistry, VoiceKind};
use ptt_tts::numeric_norm::{normalize, ReadingStyle};

/// 从配置读取的体验参数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UxCfg {
    /// `speak.disclosure`（默认 ask）。
    pub disclosure: Disclosure,
    /// `speak.disclosure_text`（空=按目标语言用内置模板）。
    pub disclosure_text: String,
    /// `audio.normalize_numbers`（默认 true）。
    pub normalize_numbers: bool,
    /// 今日日期 `YYYY-MM-DD`，由组装层按本机时区注入（`ptt_core::ptt_ux::today::civil_date`）；None=不注入。
    pub today: Option<String>,
}

impl Default for UxCfg {
    fn default() -> Self {
        Self {
            disclosure: Disclosure::Ask,
            disclosure_text: String::new(),
            normalize_numbers: true,
            today: None,
        }
    }
}

impl UxCfg {
    pub fn from_config(cfg: &Config) -> Self {
        let d = Self::default();
        Self {
            disclosure: cfg.feature_flags().disclosure,
            disclosure_text: cfg
                .get_str("speak.disclosure_text")
                .unwrap_or_default()
                .to_string(),
            normalize_numbers: cfg
                .get_bool("audio.normalize_numbers")
                .unwrap_or(d.normalize_numbers),
            today: None,
        }
    }
}

/// 更正前缀模板（按目标语言主标签；数据表，不在业务代码里 match 语言码）。英文即功能设计 §重说前缀的
/// "Sorry, let me rephrase that —"；其余为同义短语，未命中回落英文。
const CORRECTION_PREFIXES: &[(&str, &str)] = &[
    ("en", "Sorry, let me rephrase that —"),
    ("zh", "抱歉，我重新说一下——"),
    ("ja", "失礼しました、言い直します。"),
    ("ko", "죄송합니다, 다시 말씀드리겠습니다."),
    ("de", "Entschuldigung, ich formuliere das neu —"),
    ("fr", "Pardon, je reformule —"),
    ("es", "Perdón, lo digo de otra manera —"),
    ("pt", "Desculpe, deixe-me reformular —"),
    ("ru", "Простите, скажу иначе —"),
    ("it", "Scusate, riformulo —"),
];

/// 目标语言的更正前缀文本（朗读用，不进字幕）。
pub fn correction_prefix_text(dst_lang: &str) -> &'static str {
    let main = dst_lang
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    CORRECTION_PREFIXES
        .iter()
        .find(|(l, _)| *l == main)
        .map_or(CORRECTION_PREFIXES[0].1, |(_, t)| *t)
}

/// 合成前处理结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TtsPrep {
    /// 交给合成的文本（可能前置了预告语、数字已归一化）。
    pub text: String,
    /// 本句需要向用户非模态询问“要不要先播一句说明”。
    pub ask_disclosure: bool,
}

/// Actor 持有的体验状态。
pub struct MeetingUx {
    peer: PeerTextWindow,
    disclosure: DisclosureState,
    /// 用户在“询问”里选了播放：下一句合成前置预告语。
    play_next: bool,
    /// 本句合成前决策出的预告语状态，开闸出声时才提交（见 `commit_spoken`）。
    pending_disclosure: Option<DisclosureState>,
    /// 本句合成文本是否带了预告语前缀。
    prefix_in_flight: bool,
    style: ReadingStyle,
    dst_code: String,
}

impl MeetingUx {
    fn style_of(dst: &Lang) -> ReadingStyle {
        // 读法风格查语言注册表的 number_style，不在业务代码里 match 语言码。
        LangRegistry::builtin()
            .ok()
            .and_then(|r| r.get(&dst.0).ok())
            .map_or(ReadingStyle::Western, |e| {
                ReadingStyle::from_number_style(&e.number_style)
            })
    }

    /// 目标语言变化（配置热更新）：只刷新读法风格与前缀语言，串音窗口/预告语状态保留。
    pub fn set_dst(&mut self, dst: &Lang) {
        self.style = Self::style_of(dst);
        self.dst_code = dst.0.to_string();
    }

    pub fn new(dst: &Lang) -> Self {
        let style = Self::style_of(dst);
        Self {
            peer: PeerTextWindow::new(),
            disclosure: DisclosureState::new(),
            play_next: false,
            pending_disclosure: None,
            prefix_in_flight: false,
            style,
            dst_code: dst.0.to_string(),
        }
    }

    /// 记录一条对方（旁听）文本，供串音比对。
    pub fn note_peer_text(&mut self, now_ms: u64, text: &str) {
        self.peer.record(now_ms, text);
    }

    /// 我方麦克风识别文本是否像对方刚说的话（外放串音）。
    pub fn is_crosstalk(&mut self, now_ms: u64, mic_text: &str) -> bool {
        self.peer.check(now_ms, mic_text).is_some()
    }

    /// 用户回答预告语询问。
    pub fn answer_disclosure(&mut self, play: bool) {
        let play = self.disclosure.answer(if play {
            DisclosureAnswer::Play
        } else {
            DisclosureAnswer::Skip
        });
        self.play_next = play;
    }

    /// 只做合成前的读法归一化（不加预告语/更正前缀）：试听与正式合成同一口径。
    /// `lang` 是**这次合成句子的语言**（试听的语言可能与会话目标语言不同），
    /// 读法风格按该语言注册表的 `number_style` 取，不按字面语言码猜。
    pub fn normalize_for_lang(&self, cfg: &UxCfg, lang: &Lang, text: &str) -> String {
        if cfg.normalize_numbers {
            normalize(text, Self::style_of(lang))
        } else {
            text.to_string()
        }
    }

    /// 合成前处理：预告语（仅克隆声）+ 数字读法归一化（只改朗读文本，不改字幕/面板）。
    ///
    /// `correction=true`（打断后重说，`speak.correction_prefix`）时在正文前读“更正前缀”；与预告语同时出现时
    /// 预告语在最前（先说明身份，再说“我重说一遍”）。
    pub fn prepare_tts(
        &mut self,
        cfg: &UxCfg,
        text: &str,
        voice: VoiceKind,
        correction: bool,
    ) -> TtsPrep {
        // 预告语只有真正出声（OpenGate）才算“已处理”：先在副本上决策，出声时才提交；
        // 撤回/全停/合成失败后，下一句仍会补播（auto）或沿用用户的“播放”回答（ask）。
        let mut trial = self.disclosure.clone();
        let action = trial.before_speak(cfg.disclosure, voice);
        if action == DisclosureAction::AutoPlay {
            self.pending_disclosure = Some(trial);
        } else {
            // “询问”只是弹卡片，不是出声：`ask_pending` 立即生效（撤回后不重复弹）；但**未答复不算已问**——
            // `DisclosureState` 里 `resolved` 只有 `answer` 才置位，没答复就按节流重问（P1-2）。
            self.pending_disclosure = None;
            self.disclosure = trial;
        }
        let body = if cfg.normalize_numbers {
            normalize(text, self.style)
        } else {
            text.to_string()
        };
        let prefix = matches!(action, DisclosureAction::AutoPlay) || self.play_next;
        self.prefix_in_flight = prefix;
        let body = if correction {
            format!("{} {body}", correction_prefix_text(&self.dst_code))
        } else {
            body
        };
        let text = if prefix {
            format!(
                "{} {body}",
                disclosure_text(&cfg.disclosure_text, &self.dst_code)
            )
        } else {
            body
        };
        TtsPrep {
            text,
            ask_disclosure: action == DisclosureAction::Ask,
        }
    }

    /// 译文真正开闸出声（`OpenGate`）：此刻才把预告语状态记为已处理。
    pub fn commit_spoken(&mut self) {
        if let Some(t) = self.pending_disclosure.take() {
            self.disclosure = t;
        }
        if self.prefix_in_flight {
            self.play_next = false;
        }
        self.prefix_in_flight = false;
    }

    /// 本句未出声（撤回/全停/取消/失败/重播）：丢弃待提交的预告语状态。
    pub fn discard_spoken(&mut self) {
        self.pending_disclosure = None;
        self.prefix_in_flight = false;
    }

    /// 会话结束：清掉对方文本与本场预告语状态（隐私 + 新会话重新询问）。
    pub fn session_end(&mut self) {
        self.peer.clear();
        self.disclosure.reset();
        self.play_next = false;
        self.discard_spoken();
    }
}
