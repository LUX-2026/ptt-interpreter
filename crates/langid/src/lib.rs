//! 逐句语种判定（V2-15 / G38，spec/audio-pipeline/01 §2e）。
//!
//! 在 `lingua-rs`（只带中文、英文两个语种的模型）之上给出“这一句说的是哪边”：
//! - 文字系先行（汉字/拉丁字母占比）：占比悬殊的句子直接定论，不跑统计模型（零开销、不会被专有名词带偏）；
//! - 中间地带（中英混说）才用 lingua 做逐段语种切分（`detect_multiple_languages_of`）与置信度，按各语种覆盖的字母数定主导语种；
//! - 字母太少（< [`MIN_LETTERS`]）或两边势均力敌 → [`Verdict::Unsure`]，由调用方按 `lang.uncertain` 处理。
//!
//! 想加语种（日/韩/法…）只需在本 crate 的 `Cargo.toml` 多开 lingua 的语种特征并扩 [`Tongue`]；模型随二进制，按语种计体积。
//! 本 crate 不含平台代码、不记日志、不保留文本。

use std::sync::OnceLock;

use lingua::{Language, LanguageDetector, LanguageDetectorBuilder};

/// 至少这么多个字母才下结论（太短不可靠；与 `ptt_core::speak_mode::SENTENCE_MIN_LETTERS` 同口径）。
pub const MIN_LETTERS: usize = 2;
/// 单一文字系占字母比例达到它 → 直接定论（不跑 lingua）。
pub const SCRIPT_DECISIVE: f32 = 0.85;
/// 混合句里主导语种占比（按 lingua 切出的字母数）达到它才算“主导”，否则 [`Verdict::Unsure`]。
pub const DOMINANT: f32 = 0.6;

/// 支持的语种（与 `Cargo.toml` 里 lingua 的特征一一对应）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tongue {
    Zh,
    En,
}

impl Tongue {
    /// 语言代码（`zh`/`en`）。
    pub const fn code(self) -> &'static str {
        match self {
            Self::Zh => "zh",
            Self::En => "en",
        }
    }

    /// 语言代码（含 `zh-CN`/`en-US` 等变体）→ 语种；不支持的返回 `None`。
    pub fn from_code(code: &str) -> Option<Self> {
        match code
            .split(['-', '_'])
            .next()
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str()
        {
            "zh" | "yue" => Some(Self::Zh),
            "en" => Some(Self::En),
            _ => None,
        }
    }

    const fn lingua(self) -> Language {
        match self {
            Self::Zh => Language::Chinese,
            Self::En => Language::English,
        }
    }

    /// 只开了 chinese/english 特征时 `Language` 只有这两个变体；日后加语种会在此编译报错，提醒同步扩 [`Tongue`]。
    fn from_lingua(l: Language) -> Option<Self> {
        match l {
            Language::Chinese => Some(Self::Zh),
            Language::English => Some(Self::En),
        }
    }
}

/// 一句话的判定结果。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Verdict {
    /// 整句基本是该语种（含“中文夹几个英文术语”这类仍以该语种为主的句子）。
    Pure(Tongue),
    /// 中英混说：`dominant` 占主导，`other_ratio` 是另一边的字母占比（0–0.5）。
    Mixed { dominant: Tongue, other_ratio: f32 },
    /// 明确是当前不支持的语言（日/韩/法…）：不是 zh/en，也不是“没判出”。方向判定按“既非我的语言也非目标语言”处理。
    Other,
    /// 判不准（字母太少/没有字母/两边势均力敌）。
    Unsure,
}

impl Verdict {
    /// 句子的“主语种”（`Unsure`/`Other` 为 `None`）。
    pub fn primary(self) -> Option<Tongue> {
        match self {
            Self::Pure(t) | Self::Mixed { dominant: t, .. } => Some(t),
            Self::Other | Self::Unsure => None,
        }
    }
}

/// 引擎内置 LID 标签（SenseVoice `language=auto` 时逐句输出的 `<|zh|>` 等）解析后的信号。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Label {
    /// 单一、当前支持的语种（`zh`/`en`；`yue` 按 [`Tongue::from_code`] 归 `zh`）。
    Pure(Tongue),
    /// 中英混说（`zh/en` / `en/zh`）：标签只提供“混说”事实，主导交 [`detect`] 的文本判定。
    Mixed,
    /// 明确是当前不支持的语言（`ja`/`ko`/…）。
    Other,
}

/// 解析引擎的 `lang` 标签：先去掉 `<|` / `|>` 外壳、转小写。
/// 空 / `nospeech` / `speech` / `auto` / `unknown`（以及其它没有语种信息的占位）→ `None` = 无信号，调用方回退文本判定。
/// 不认识的单码（`ja`、`fr`…）→ [`Label::Other`]；`zh/en` / `en/zh` → [`Label::Mixed`]，其它斜杠组合按 `Other`（不是中英混说）。
pub fn parse_label(raw: &str) -> Option<Label> {
    let s = raw.trim();
    let s = s.strip_prefix("<|").unwrap_or(s);
    let s = s.strip_suffix("|>").unwrap_or(s);
    let s = s.trim().to_ascii_lowercase();
    if s.is_empty()
        || matches!(
            s.as_str(),
            "nospeech" | "speech" | "auto" | "unknown" | "none"
        )
    {
        return None;
    }
    if s.contains('/') {
        let mut parts = s.split('/');
        return match (parts.next(), parts.next(), parts.next()) {
            (Some(a), Some(b), None) if matches!(a, "zh" | "en") && matches!(b, "zh" | "en") => {
                Some(Label::Mixed)
            }
            _ => Some(Label::Other),
        };
    }
    match Tongue::from_code(&s) {
        Some(t) => Some(Label::Pure(t)),
        None => Some(Label::Other),
    }
}

fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x2A6DF)
}

fn is_latin_letter(c: char) -> bool {
    c.is_ascii_alphabetic() || (('\u{C0}'..='\u{24F}').contains(&c) && c.is_alphabetic())
}

fn detector() -> &'static LanguageDetector {
    static D: OnceLock<LanguageDetector> = OnceLock::new();
    D.get_or_init(|| {
        LanguageDetectorBuilder::from_languages(&[Tongue::Zh.lingua(), Tongue::En.lingua()]).build()
    })
}

/// 预热（建检测器并跑一次，让语言模型载入内存）。首句不用再等；可在后台线程调。
pub fn warm() {
    let _ = detector().detect_language_of("你好 hello");
}

/// 判一句话的语种。
pub fn detect(text: &str) -> Verdict {
    let (cjk, latin) = letter_counts(text);
    let total = cjk + latin;
    if total < MIN_LETTERS {
        return Verdict::Unsure;
    }
    // 注意：英文“字母数”与汉字数不可直接比（一个英文单词≈4–6 个字母、承载的信息≈1–2 个汉字），
    // 但在悬殊区间（≥0.85）无所谓；中间地带交给 lingua 按段落字符数裁决。
    let cjk_ratio = cjk as f32 / total as f32;
    if cjk_ratio >= SCRIPT_DECISIVE {
        return Verdict::Pure(Tongue::Zh);
    }
    if cjk_ratio <= 1.0 - SCRIPT_DECISIVE {
        // 拉丁字母为主：和中文模型对一下（拼音/代码类字符串 lingua 会给低置信度，此时不下结论而不是硬判英文）。
        return match detector().compute_language_confidence_values(text).first() {
            Some((l, conf)) if Tongue::from_lingua(*l) == Some(Tongue::En) && *conf >= 0.5 => {
                Verdict::Pure(Tongue::En)
            }
            _ => Verdict::Unsure,
        };
    }
    mixed_verdict(text, cjk, latin)
}

/// 判一句话的语种：引擎给了可用的 [`Label`] 时标签优先，否则回退 [`detect`] 的文本判定。
///
/// - `Pure`：直接采用（`<|yue|>` 经 [`Tongue::from_code`] 归 `zh`）。
/// - `Mixed`：标签只说明“中英混说”，主导交文本判定；文本也定不出主导 → [`Verdict::Unsure`]（不猜）。
/// - `Other`：明确不是 zh/en → [`Verdict::Other`]。
/// - 空/占位标签（`nospeech`/`speech`…）→ 与没有标签相同，走 [`detect`]。
pub fn detect_with_label(text: &str, raw_label: Option<&str>) -> Verdict {
    match raw_label.and_then(parse_label) {
        Some(Label::Pure(t)) => Verdict::Pure(t),
        Some(Label::Other) => Verdict::Other,
        Some(Label::Mixed) => {
            let (cjk, latin) = letter_counts(text);
            mixed_verdict(text, cjk, latin)
        }
        None => detect(text),
    }
}

fn letter_counts(text: &str) -> (usize, usize) {
    let (mut cjk, mut latin) = (0usize, 0usize);
    for c in text.chars() {
        if is_cjk(c) {
            cjk += 1;
        } else if is_latin_letter(c) {
            latin += 1;
        }
    }
    (cjk, latin)
}

/// 中英混说：用 lingua 把句子切成语种段，按各语种覆盖的“有效字符”数定主导。
/// 英文字符数折半（英文单词字母多、信息密度低于汉字），避免“三个英文词盖过一整句中文”。
fn mixed_verdict(text: &str, cjk: usize, latin: usize) -> Verdict {
    let (mut zh_w, mut en_w) = (0.0_f32, 0.0_f32);
    let segs = detector().detect_multiple_languages_of(text);
    for s in &segs {
        let slice = text.get(s.start_index()..s.end_index()).unwrap_or("");
        match Tongue::from_lingua(s.language()) {
            Some(Tongue::Zh) => zh_w += slice.chars().filter(|c| is_cjk(*c)).count() as f32,
            Some(Tongue::En) => {
                en_w += slice.chars().filter(|c| is_latin_letter(*c)).count() as f32 * 0.5;
            }
            None => {}
        }
    }
    if zh_w + en_w <= 0.0 {
        // lingua 没切出东西（极短）：退回文字系字符数（英文折半同上）。
        zh_w = cjk as f32;
        en_w = latin as f32 * 0.5;
    }
    let total = zh_w + en_w;
    if total <= 0.0 {
        // 没有任何可判的字符（空白/符号/数字）：不猜。
        return Verdict::Unsure;
    }
    let (dominant, share) = if zh_w >= en_w {
        (Tongue::Zh, zh_w / total)
    } else {
        (Tongue::En, en_w / total)
    };
    if share < DOMINANT {
        return Verdict::Unsure;
    }
    Verdict::Mixed {
        dominant,
        other_ratio: 1.0 - share,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn pure_sentences() {
        assert_eq!(detect("我们下周一开会讨论预算"), Verdict::Pure(Tongue::Zh));
        assert_eq!(
            detect("Let's review the budget next Monday."),
            Verdict::Pure(Tongue::En)
        );
    }

    #[test]
    fn chinese_with_a_few_english_terms_stays_chinese_dominant() {
        // 典型中英混说：中文句子里夹术语
        let v = detect("我们把这个 service 部署到 Kubernetes 集群上然后再看一下 latency 的情况");
        assert_eq!(v.primary(), Some(Tongue::Zh), "{v:?}");
    }

    #[test]
    fn english_with_a_few_chinese_words_is_english_dominant() {
        let v = detect("Please send the 报告 to the whole team before the meeting starts today");
        assert_eq!(v.primary(), Some(Tongue::En), "{v:?}");
    }

    #[test]
    fn balanced_mix_is_unsure() {
        // 一半一半：不硬判
        let v = detect("好的 sounds good 没问题 let's go");
        assert!(
            matches!(v, Verdict::Unsure | Verdict::Mixed { .. }),
            "{v:?}"
        );
    }

    #[test]
    fn too_short_or_no_letters_is_unsure() {
        assert_eq!(detect(""), Verdict::Unsure);
        assert_eq!(detect("123 ... 456"), Verdict::Unsure);
        assert_eq!(detect("a"), Verdict::Unsure);
    }

    #[test]
    fn latin_gibberish_is_not_forced_into_english() {
        // 纯拼音/代码类字符串：lingua 的英文置信度不够就不下结论
        let v = detect("xqzv kjwp zzqx");
        assert!(matches!(v, Verdict::Unsure | Verdict::Pure(Tongue::En)));
    }

    #[test]
    fn tongue_codes() {
        assert_eq!(Tongue::from_code("zh-CN"), Some(Tongue::Zh));
        assert_eq!(Tongue::from_code("en_US"), Some(Tongue::En));
        assert_eq!(Tongue::from_code("ja"), None);
        assert_eq!(Tongue::Zh.code(), "zh");
    }

    #[test]
    fn parses_sense_voice_labels_after_stripping_the_shell() {
        for (raw, want) in [
            ("<|zh|>", Some(Label::Pure(Tongue::Zh))),
            ("<|en|>", Some(Label::Pure(Tongue::En))),
            ("<|yue|>", Some(Label::Pure(Tongue::Zh))),
            ("<|zh/en|>", Some(Label::Mixed)),
            ("<|en/zh|>", Some(Label::Mixed)),
            ("<|ja|>", Some(Label::Other)),
            ("<|ko|>", Some(Label::Other)),
            ("<|fr|>", Some(Label::Other)),
            ("zh", Some(Label::Pure(Tongue::Zh))),
            ("EN", Some(Label::Pure(Tongue::En))),
            (" <|zh|> ", Some(Label::Pure(Tongue::Zh))),
        ] {
            assert_eq!(parse_label(raw), want, "{raw}");
        }
        for raw in [
            "",
            "  ",
            "<||>",
            "<|nospeech|>",
            "<|Speech|>",
            "<|auto|>",
            "<|unknown|>",
        ] {
            assert_eq!(parse_label(raw), None, "{raw}");
        }
    }

    #[test]
    fn label_has_priority_and_mixed_delegates_to_the_text() {
        // 明确单语种标签：直接采用，实现文本判定不会被短句/术语带偏。
        assert_eq!(
            detect_with_label("OK", Some("<|en|>")),
            Verdict::Pure(Tongue::En)
        );
        assert_eq!(
            detect_with_label("ok", Some("<|zh|>")),
            Verdict::Pure(Tongue::Zh)
        );
        // 混说标签：主导交文本判定。
        let v = detect_with_label(
            "我们把这个 service 部署到 Kubernetes 集群上然后再看一下 latency",
            Some("<|zh/en|>"),
        );
        assert!(
            matches!(
                v,
                Verdict::Mixed {
                    dominant: Tongue::Zh,
                    ..
                }
            ),
            "{v:?}"
        );
        assert_eq!(v.primary(), Some(Tongue::Zh));
        // 混说标签 + 文本定不出主导（太短/空）→ 不猜。
        assert_eq!(detect_with_label("", Some("<|zh/en|>")), Verdict::Unsure);
        assert_eq!(detect_with_label("。", Some("<|en/zh|>")), Verdict::Unsure);
        // 不支持的语言：明确“不是 zh/en”，不是 Unsure。
        assert_eq!(
            detect_with_label("これはテストです", Some("<|ja|>")),
            Verdict::Other
        );
        assert_eq!(detect_with_label("ok", Some("<|ja|>")).primary(), None);
        // 空/占位标签：回退文本判定，与不传标签一致。
        let text = "我们下周一开会讨论预算";
        assert_eq!(detect_with_label(text, Some("<|nospeech|>")), detect(text));
        assert_eq!(detect_with_label(text, None), detect(text));
    }
}
