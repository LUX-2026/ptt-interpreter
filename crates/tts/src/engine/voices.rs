//! Kokoro v1.1 int8 音色目录（票 46 / 票 42）：103 个稳定 id 的语言与性别标记、12 个精选，
//! 以及 `voice.fixed_voice` → speaker id 的解析口径。
//!
//! 口径来自 `spec/audio-pipeline/02-synthesis-tts.md` §7.8：
//! - id `0–2`：英文女声（3 个）
//! - id `3–57`：中文女声（55 个）
//! - id `58–102`：中文男声（45 个）
//! - `default` / 非法值按目标语言默认：中文 → id 82「沉稳男声」，英文 → id 0「英文女声」；
//!   ja/ko/yue 走系统中文声兜底（解析取中文默认）；无语言上下文 → id 0（兼容旧行为，N-1125）。
//!   `zh`/`en` 目标下默认音色还按**文本语言**兜底：文本主体为拉丁字母（英文）→ id 0（N-1136），
//!   显式数字音色永远优先，ja/ko/yue 保持既有口径。
//!
//! **12 个精选的名单、中文可读名与一句听感说明由 `spec/audio-pipeline/kokoro-voices.json`
//! 唯一规定**（票 42 定稿；前端 `apps/desktop/src/lib/panel/voices.ts` 直接读同一文件）。
//! 本文件编译期内嵌该 JSON，运行期解析一次；不再硬编码名单。
//!
//! 纯数据（除 `serde_json` 解析外无运行时依赖），无需模型文件即可编译与测试。

use std::sync::OnceLock;

use super::types::main_lang;

/// Kokoro v1.1 int8 内置音色总数。
pub const KOKORO_VOICE_COUNT: u8 = 103;

/// 中文目标的默认音色 id：82「沉稳男声」（12 精选之一，与槽位默认一致）。
pub const DEFAULT_VOICE_ID_ZH: u8 = 82;

/// 英文目标的默认音色 id：0「英文女声」。
pub const DEFAULT_VOICE_ID_EN: u8 = 0;

/// 12 精选与可读名的唯一真源（前端读取同一文件）。
const VOICES_SPEC_SRC: &str = include_str!("../../../../spec/audio-pipeline/kokoro-voices.json");

#[derive(Debug, Default, serde::Deserialize)]
struct VoicesSpec {
    #[serde(default)]
    featured: Vec<FeaturedSpec>,
    /// `voice.fixed_voice=default`/非法值按目标语言的分流（N-1125）；缺省用编译期常量兜底。
    #[serde(default)]
    defaults: VoiceDefaults,
}

#[derive(Debug, Clone, Copy, Default, serde::Deserialize)]
struct VoiceDefaults {
    zh: Option<u8>,
    en: Option<u8>,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub(crate) struct FeaturedSpec {
    id: u8,
    name: String,
    note: String,
}

/// 解析一次并缓存；JSON 损坏时返回空表（`featured*` 为空，测试会直接报红），不 panic。
fn voices_spec() -> &'static VoicesSpec {
    static SPEC: OnceLock<VoicesSpec> = OnceLock::new();
    SPEC.get_or_init(|| serde_json::from_str::<VoicesSpec>(VOICES_SPEC_SRC).unwrap_or_default())
}

fn featured_spec() -> &'static [FeaturedSpec] {
    &voices_spec().featured
}

/// 12 个精选音色的 id，按 spec 文件顺序。
pub fn featured_ids() -> Vec<u8> {
    featured_spec().iter().map(|f| f.id).collect()
}

/// 单个音色的语言。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VoiceLang {
    Zh,
    En,
}

impl VoiceLang {
    pub const fn code(self) -> &'static str {
        match self {
            Self::Zh => "zh",
            Self::En => "en",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Zh => "中文",
            Self::En => "英文",
        }
    }
}

/// 单个音色的性别（仅用于界面分组与票 42 的覆盖判据）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VoiceGender {
    Female,
    Male,
}

impl VoiceGender {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Female => "女声",
            Self::Male => "男声",
        }
    }
}

/// 一个 Kokoro 音色。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KokoroVoice {
    /// 稳定 id（0–102），也是 `voice.fixed_voice` 的数字取值与 sherpa speaker id。
    pub id: u8,
    pub lang: VoiceLang,
    pub gender: VoiceGender,
    /// 稳定可读名（中文）：12 精选用 spec 文件里的风格名，其余为机械名（如「中文女声 3」）。
    pub name: String,
    /// 12 精选的一句听感说明；非精选为 `None`。
    pub note: Option<String>,
}

impl KokoroVoice {
    /// 本音色是否覆盖该语言（参数取主语言标签，如 `zh` / `en`）。
    pub fn speaks(&self, lang: &str) -> bool {
        self.lang.code() == lang
    }
}

fn featured_for(id: u8) -> Option<&'static FeaturedSpec> {
    featured_spec().iter().find(|f| f.id == id)
}

/// 非精选音色的机械可读名（如「中文女声 3」）。始终非空。
fn mechanical_name(lang: VoiceLang, gender: VoiceGender, ordinal: u8) -> String {
    format!("{}{} {}", lang.label(), gender.label(), ordinal)
}

/// `voice.fixed_voice` 兜底值：id 0（英文女声 1）。目录规则内 `get(0)` 必命中；
/// 即使未来目录规则变化，也绝不返回空名音色。
fn default_voice() -> KokoroVoice {
    KokoroVoice {
        id: 0,
        lang: VoiceLang::En,
        gender: VoiceGender::Female,
        name: mechanical_name(VoiceLang::En, VoiceGender::Female, 1),
        note: None,
    }
}

/// 解析 `kokoro-voices.json`；解析失败返回空表，精选退化为机械名（非空、可读），不 panic。
/// 仅测试用：生产路径走 [`voices_spec`]（一次解析、同时覆盖 featured 与 defaults）。
#[cfg(test)]
pub(crate) fn parse_featured_spec(src: &str) -> Vec<FeaturedSpec> {
    serde_json::from_str::<VoicesSpec>(src)
        .map(|s| s.featured)
        .unwrap_or_default()
}

/// 取某个 id 的音色；越界返回 `None`。
pub fn get(id: u8) -> Option<KokoroVoice> {
    let (lang, gender, ordinal) = match id {
        0..=2 => (VoiceLang::En, VoiceGender::Female, id + 1),
        3..=57 => (VoiceLang::Zh, VoiceGender::Female, id - 3 + 1),
        58..=102 => (VoiceLang::Zh, VoiceGender::Male, id - 58 + 1),
        _ => return None,
    };
    let featured = featured_for(id);
    Some(KokoroVoice {
        id,
        lang,
        gender,
        name: featured
            .map(|f| f.name.clone())
            .unwrap_or_else(|| mechanical_name(lang, gender, ordinal)),
        note: featured.map(|f| f.note.clone()),
    })
}

/// 完整目录（103 项，按 id 升序）。
pub fn catalog() -> Vec<KokoroVoice> {
    (0..KOKORO_VOICE_COUNT).filter_map(get).collect()
}

/// 12 个精选（按 spec 文件顺序；越界 id 自动略过）。
pub fn featured() -> Vec<KokoroVoice> {
    featured_ids().into_iter().filter_map(get).collect()
}

/// 显式音色 id：数字字符串且落在 0–102 内 → 对应音色；其余（`default`/负数/越界/非数字）→ `None`。
fn explicit_voice(voice: Option<&str>) -> Option<KokoroVoice> {
    let n = voice?.trim().parse::<i32>().ok()?;
    let id = u8::try_from(n).ok()?;
    if id < KOKORO_VOICE_COUNT {
        get(id)
    } else {
        None
    }
}

/// 目标语言 → 默认音色 id（映射读 `spec/audio-pipeline/kokoro-voices.json` 的 `defaults`）：
/// 英文 → 0；其余（中文与 ja/ko/yue 的系统中文声兜底）→ 82。JSON 缺省时用编译期常量兜底。
pub fn default_id_for_lang(lang: &str) -> u8 {
    let defaults = &voices_spec().defaults;
    if main_lang(lang) == "en" {
        defaults.en.unwrap_or(DEFAULT_VOICE_ID_EN)
    } else {
        defaults.zh.unwrap_or(DEFAULT_VOICE_ID_ZH)
    }
}

/// `voice.fixed_voice` → 音色（**无语言上下文**的兼容入口）：数字字符串且落在 0–102 内直接映射，
/// 其余（含 `default`、负数、越界数字、非数字）取旧默认音色 0（spec §7.8）。
///
/// 合成路径应使用 [`resolve_for`]，按目标语言分流默认音色（N-1125）。
pub fn resolve(voice: Option<&str>) -> KokoroVoice {
    explicit_voice(voice).unwrap_or_else(default_voice)
}

/// `voice.fixed_voice` + 目标语言 → 音色（N-1125）：显式 id 原样；`default`/非法值按语言取默认
/// （中文 → 82「沉稳男声」、英文 → 0「英文女声」；ja/ko/yue 等其余语言取中文默认，实际由系统中文声兜底）。
pub fn resolve_for(lang: &str, voice: Option<&str>) -> KokoroVoice {
    explicit_voice(voice).unwrap_or_else(|| {
        // id 已限定在 0–102，`get` 必然命中；兜底也给出真实可读名，绝不返回空名音色。
        get(default_id_for_lang(lang)).unwrap_or_else(default_voice)
    })
}

/// 文本主体是否为拉丁字母（英文）：ASCII 字母数多于 CJK 字符数才算（N-1136）。
///
/// 只做计数启发式，不依赖模型：中文句里夹 `OK`/`AI`/专有名词时 CJK 仍占多数，不会翻转；
/// 纯标点/数字（两边都为 0）按「非英文」处理，沿用配置语言。仅统计常用 CJK 区段。
pub fn text_is_latin_majority(text: &str) -> bool {
    let mut latin = 0usize;
    let mut cjk = 0usize;
    for c in text.chars() {
        if c.is_ascii_alphabetic() {
            latin += 1;
        } else if is_cjk(c) {
            cjk += 1;
        }
    }
    latin > cjk
}

/// 常用 CJK 区段：基本区、扩展 A、兼容表意字。
fn is_cjk(c: char) -> bool {
    matches!(c, '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}')
}

/// `voice.fixed_voice` + 目标语言 + 待合成文本 → 默认音色 id（N-1136）。
///
/// `zh`/`en` 目标下，文本主体是拉丁字母（英文）时取英文默认 0，避免中文音色读整句英文；
/// 否则（含中文句子、`ja`/`ko`/`yue` 目标）沿用 [`default_id_for_lang`] 的既有口径。
fn default_id_for_text(lang: &str, text: &str) -> u8 {
    let base = main_lang(lang);
    if matches!(base.as_str(), "zh" | "en") && text_is_latin_majority(text) {
        voices_spec().defaults.en.unwrap_or(DEFAULT_VOICE_ID_EN)
    } else {
        default_id_for_lang(lang)
    }
}

/// `voice.fixed_voice` + 目标语言 + 待合成文本 → 音色（N-1136，Kokoro 合成路径使用）：
/// 显式 id 原样（用户选的音色优先）；`default`/非法值先按**文本语言**兜底（英文主体 → 0），
/// 否则按目标语言取默认；无语言上下文（`lang` 为空）沿用旧行为 → 0。
pub fn resolve_for_text(lang: &str, voice: Option<&str>, text: &str) -> KokoroVoice {
    if let Some(v) = explicit_voice(voice) {
        return v;
    }
    if main_lang(lang).is_empty() {
        return default_voice();
    }
    // id 已限定在 0–102，`get` 必然命中；兜底也给出真实可读名，绝不返回空名音色。
    get(default_id_for_text(lang, text)).unwrap_or_else(default_voice)
}

/// `voice.fixed_voice` → sherpa speaker id（无语言上下文的兼容入口，默认 0）。
pub fn speaker_id(voice: Option<&str>) -> i32 {
    i32::from(resolve(voice).id)
}

/// `voice.fixed_voice` + 目标语言 → sherpa speaker id（按配置语言，无文本上下文）。
pub fn speaker_id_for(lang: &str, voice: Option<&str>) -> i32 {
    i32::from(resolve_for(lang, voice).id)
}

/// `voice.fixed_voice` + 目标语言 + 待合成文本 → sherpa speaker id（Kokoro 合成路径使用，N-1136）。
pub fn speaker_id_for_text(lang: &str, voice: Option<&str>, text: &str) -> i32 {
    i32::from(resolve_for_text(lang, voice, text).id)
}
