//! 译中纠错：同一次翻译调用返回 `{translation, fixes}`，本地裁决哪些错词就地采纳。
//!
//! 移植自 Cicada（`Translator.swift:282-325` 的提示词与 JSON 形状、`Correction.swift:28-95`
//! 的 `core` / `decide` / `soundsAlike` / `distance` / `parse`），按票 10 的常量调整：
//! 置信 ≥0.8（Cicada `applyAt` 为 0.6；票 10 与研究表 §8 A3 统一要求 0.8，见 `docs` 的对照）。
//!
//! 设计要点：
//! - **一次调用**：纠错与翻译共用一次请求，不引入第二轮，零额外延迟；
//! - **解析失败回落纯文本**：模型没按 JSON 回时，整段回复按普通译文清洗，不整句失败；
//! - **只裁决不生成**：服务只“提议”，`decide` 才决定 apply / ask / drop；新名字（中文→拉丁名）
//!   只到 `ask`，本版没有确认 UI，故不自动替换；
//! - **上限**：`FIX_MAX` 条、每条 `FIX_ITEM_MAX_CHARS` 字符，避免 fixes 挤占译文输出预算；
//! - 日志/错误不写识别或译文文本（红线）。

use std::cmp::min;

/// 采纳的最低置信度（票 10 / 研究表 §8 A3：≥0.8）。
pub const APPLY_CONFIDENCE: f64 = 0.8;
/// 拉丁词近拼写的额外门槛（Cicada `spellingAt` = 0.8）。
pub const SPELLING_CONFIDENCE: f64 = 0.8;
/// 新名字“待确认”的门槛（Cicada `askAt` = 0.8）。
pub const ASK_CONFIDENCE: f64 = 0.8;
/// 中文同音/近音相似度下限（Cicada `soundsAlike` ≥0.75）。
pub const SOUND_ALIKE_MIN: f64 = 0.75;
/// 拉丁词允许的最大编辑距离（Cicada `distance` ≤2）。
pub const EDIT_DISTANCE_MAX: usize = 2;
/// 被替换部分至少两个字符（Cicada `core`：单字拒绝不阻断同字的其它改法）。
pub const CORE_MIN_CHARS: usize = 2;
/// 一次回复最多采纳/待确认的修复条数（票 10：“fixes 不得挤占译文输出预算”）。
pub const FIX_MAX: usize = 8;
/// 单条 `from` / `to` 的字符上限（防模型整段复述）。
pub const FIX_ITEM_MAX_CHARS: usize = 40;

/// 服务提议的一处修复。Debug 不输出文本（字幕/纠错内容敏感）。
#[derive(Clone, PartialEq)]
pub struct Edit {
    pub from: String,
    pub to: String,
    pub confidence: f64,
}

impl std::fmt::Debug for Edit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Edit")
            .field("from_chars", &self.from.chars().count())
            .field("to_chars", &self.to.chars().count())
            .field("confidence", &self.confidence)
            .finish()
    }
}

/// 本地裁决结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixAction {
    /// 有依据（中文同音/近音或拉丁近拼写）：就地采纳。
    Apply,
    /// 新名字，声音无法校验：只报告，等用户确认；本版没有确认 UI，故不改原文。
    Ask,
}

/// 对外携带的一处修复（`TranslateResponse.fixes`）。Debug 不输出文本。
#[derive(Clone, PartialEq)]
pub struct SourceFix {
    pub from: String,
    pub to: String,
    pub confidence: f64,
    pub action: FixAction,
}

impl std::fmt::Debug for SourceFix {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SourceFix")
            .field("from_chars", &self.from.chars().count())
            .field("to_chars", &self.to.chars().count())
            .field("confidence", &self.confidence)
            .field("action", &self.action)
            .finish()
    }
}

/// 服务回复的解析结果。Debug 不输出文本。
#[derive(Clone, PartialEq)]
pub struct ParsedReply {
    pub translation: String,
    pub edits: Vec<Edit>,
}

impl std::fmt::Debug for ParsedReply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ParsedReply")
            .field("translation_chars", &self.translation.chars().count())
            .field("edits", &self.edits.len())
            .finish()
    }
}

/// 解析 `{"translation": "...", "fixes": [{"from","to","confidence"}]}`。
///
/// 提示词要求“只回 JSON”，但**不依赖**厂商 JSON mode（部分宿主拒绝，重试会多一次往返，Cicada
/// 同样不用）。取最外层 `{…}`，允许代码围栏或前后夹带思考文字；不是该形状 → `None`，调用方回落纯文本。
/// Fixes 的 `from` 必须**原样出现在原字幕**里（服务偶尔会改写引述）；空/相同/超长/超条数一律丢弃。
pub fn parse_reply(reply: &str, subtitle: &str) -> Option<ParsedReply> {
    let open = reply.find('{')?;
    let close = reply.rfind('}')?;
    if open >= close {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(&reply[open..=close]).ok()?;
    let translation = value.get("translation")?.as_str()?.trim().to_string();
    let mut edits = Vec::new();
    if let Some(items) = value.get("fixes").and_then(|v| v.as_array()) {
        for f in items {
            if edits.len() >= FIX_MAX {
                break;
            }
            let (Some(from), Some(to)) = (
                f.get("from").and_then(|v| v.as_str()),
                f.get("to").and_then(|v| v.as_str()),
            ) else {
                continue;
            };
            if from.is_empty()
                || to.is_empty()
                || from == to
                || !subtitle.contains(from)
                || from.chars().count() > FIX_ITEM_MAX_CHARS
                || to.chars().count() > FIX_ITEM_MAX_CHARS
            {
                continue;
            }
            let confidence = f.get("confidence").and_then(|v| v.as_f64()).unwrap_or(0.0);
            edits.push(Edit {
                from: from.to_string(),
                to: to.to_string(),
                confidence,
            });
        }
    }
    Some(ParsedReply { translation, edits })
}

/// 回复像被截断/包裹的 JSON 或分析文本（不得当译文上屏）：以 `{` 开头、含 `{`（JSON 片段，
/// 包括分析文字前面、键被截断的 `{"transla`）、`"translation"` 键或代码围栏。
pub fn looks_like_markup(reply: &str) -> bool {
    let t = reply.trim_start();
    t.contains('{') || t.contains("```") || t.contains("\"translation\"")
}

/// 坏 JSON 里抢救 `translation` 字段：键存在时修出它后面的 JSON 字符串并解码；没有/解不出 → `None`。
pub fn salvage_translation(reply: &str) -> Option<String> {
    let key = reply.find("\"translation\"")?;
    let rest = &reply[key + "\"translation\"".len()..];
    let colon = rest.find(':')?;
    let rest = rest[colon + 1..].trim_start();
    let rest = rest.strip_prefix('"')?;
    // 找到未转义的收尾引号，交给 serde_json 解码转义。
    let mut escaped = false;
    for (i, c) in rest.char_indices() {
        if escaped {
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == '"' {
            let quoted = format!("\"{}\"", &rest[..i]);
            return serde_json::from_str::<String>(&quoted)
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
        }
    }
    None
}

/// 裁决一组提议；丢弃 `drop`，保留 apply / ask。
pub fn decide_all(edits: &[Edit]) -> Vec<SourceFix> {
    let mut out = Vec::new();
    for e in edits {
        if out.len() >= FIX_MAX {
            break;
        }
        if let Some(action) = decide(e) {
            out.push(SourceFix {
                from: e.from.clone(),
                to: e.to.clone(),
                confidence: e.confidence,
                action,
            });
        }
    }
    out
}

/// 单条裁决（Cicada `Correction.decide`，常量按票 10 统一为 0.8）。
///
/// 判断顺序（与出处一致，漏一条行为就会变）：
/// 1. 取被替换的核心词（[`core`]，至少两字，拉丁词取整词）；空/相同 → drop；
/// 2. 置信 < [`APPLY_CONFIDENCE`] → drop（ask 也用它，先挡低置信）；
/// 3. 中→中、都是汉字、拼音相似 ≥0.75 → apply；
/// 4. 拉丁→拉丁、全 ASCII、编辑距离 ≤2 → apply（`confidence` 已 ≥0.8）；
/// 5. 中文听错成拉丁名（含大写字母或数字）→ ask，不自动替换；
/// 6. 其余 → drop（含“翻译”型改动：平台 → platform）。
pub fn decide(e: &Edit) -> Option<FixAction> {
    let (from, to) = core(&e.from, &e.to);
    if from.is_empty() || to.is_empty() || from.to_lowercase() == to.to_lowercase() {
        return None;
    }
    if e.confidence < APPLY_CONFIDENCE {
        return None;
    }
    let latin_from = from.chars().any(|c| c.is_ascii_alphabetic());
    let latin_to = to.chars().any(|c| c.is_ascii_alphabetic());
    if !latin_from && !latin_to && is_han(&from) && is_han(&to) && sounds_alike(&from, &to) {
        return Some(FixAction::Apply);
    }
    if latin_from
        && latin_to
        && from.is_ascii()
        && to.is_ascii()
        && e.confidence >= SPELLING_CONFIDENCE
        && from.to_lowercase() != to.to_lowercase()
        && distance(&from.to_lowercase(), &to.to_lowercase()) <= EDIT_DISTANCE_MAX
    {
        return Some(FixAction::Apply);
    }
    if latin_to && e.confidence >= ASK_CONFIDENCE && name_shaped(&to) {
        return Some(FixAction::Ask);
    }
    None
}

/// 一处改动真正改到的“词”（Cicada `Correction.core`）：
/// “解除质压”→“解除质押” 是 “质压”→“质押”（至少两字，单字拒绝不阻断所有 压→押）；
/// 拉丁词取整词（“Un450P三”→“Uniswap V3”，不是 “450P三”→“iswap V3”）。
pub fn core(from: &str, to: &str) -> (String, String) {
    let a: Vec<char> = from.chars().collect();
    let b: Vec<char> = to.chars().collect();
    let mut i = 0;
    while i < min(a.len(), b.len()) && a[i] == b[i] {
        i += 1;
    }
    let mut j = 0;
    while j < min(a.len(), b.len()).saturating_sub(i) && a[a.len() - 1 - j] == b[b.len() - 1 - j] {
        j += 1;
    }
    let word = |c: char| c.is_ascii_alphanumeric();
    // 只有改动起点/终点落在拉丁词内部时，才把整个拉丁词带上。
    let from_edge = |k: usize| (k < a.len() && word(a[k])) || (k < b.len() && word(b[k]));
    if from_edge(i) {
        while i > 0 && word(a[i - 1]) {
            i -= 1;
        }
    }
    let a_edge = a.len().checked_sub(j + 1).is_some_and(|k| word(a[k]));
    let b_edge = b.len().checked_sub(j + 1).is_some_and(|k| word(b[k]));
    if a_edge || b_edge {
        while j > 0 && word(a[a.len() - j]) {
            j -= 1;
        }
    }
    // 至少两字，从中文一侧取（“FFT制押”→“FFT质押” 是 “制押”→“质押”）。
    while a.len() - j - i < CORE_MIN_CHARS || b.len() - j - i < CORE_MIN_CHARS {
        if j > 0 && !word(a[a.len() - j]) {
            j -= 1;
        } else if i > 0 && !word(a[i - 1]) {
            i -= 1;
        } else {
            break;
        }
    }
    let f: String = a[i..a.len() - j].iter().collect();
    let t: String = b[i..b.len() - j].iter().collect();
    (f, t)
}

/// 无声调拼音，一字一音节（多音字取首读音；`ü` 写作 `v`）。未知字为空串。
pub fn pinyin(s: &str) -> Vec<String> {
    use pinyin::{Pinyin, ToPinyinMulti};
    s.chars()
        .map(|ch| {
            ch.to_pinyin_multi()
                .and_then(|m| m.into_iter().next())
                .map(|p| Pinyin::plain(p).replace('ü', "v"))
                .unwrap_or_default()
        })
        .collect()
}

const INITIALS: [&str; 23] = [
    "zh", "ch", "sh", "b", "p", "m", "f", "d", "t", "n", "l", "g", "k", "h", "j", "q", "x", "r",
    "z", "c", "s", "y", "w",
];

fn split_syllable(syllable: &str) -> (String, String) {
    for i in INITIALS {
        if let Some(rest) = syllable.strip_prefix(i) {
            return (i.to_string(), rest.to_string());
        }
    }
    (String::new(), syllable.to_string())
}

/// 同音节数、平均相似度 ≥ [`SOUND_ALIKE_MIN`]：音节相等算 1，声母或韵母相同算 0.5
/// （质/追、销/照）；前后鼻音按 Cicada 把 `ng` 视作 `n`。苍蝇/方向 只有 0.25。
pub fn sounds_alike(a: &str, b: &str) -> bool {
    let x = pinyin(a);
    let y = pinyin(b);
    if x.is_empty() || x.len() != y.len() || x.iter().any(String::is_empty) {
        return false;
    }
    let mut score = 0.0;
    for (p, q) in x.iter().zip(&y) {
        if p == q {
            score += 1.0;
            continue;
        }
        let (i1, f1) = split_syllable(p);
        let (i2, f2) = split_syllable(q);
        if i1 == i2 || f1 == f2 || f1.replace("ng", "n") == f2.replace("ng", "n") {
            score += 0.5;
        }
    }
    score / x.len() as f64 >= SOUND_ALIKE_MIN
}

/// 全部是汉字（Cicada 用 Unicode `isIdeographic`；这里用 CJK 区段覆盖常用与扩展区）。
pub fn is_han(s: &str) -> bool {
    !s.is_empty()
        && s.chars().all(|c| {
            matches!(
                c as u32,
                0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x2FA1F | 0x30000..=0x3134F
            )
        })
}

/// 可能是名字的拉丁文本：含大写字母或数字（Nova、GPT4o），不是 “platform”。
pub fn name_shaped(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_ascii() && (c.is_ascii_uppercase() || c.is_ascii_digit()))
}

/// Levenshtein 编辑距离（Cicada `Correction.distance`）。
pub fn distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut prev = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cur = row[j + 1];
            row[j + 1] = min(
                min(row[j + 1] + 1, row[j] + 1),
                prev + usize::from(ca != cb),
            );
            prev = cur;
        }
    }
    row[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(from: &str, to: &str, confidence: f64) -> Edit {
        Edit {
            from: from.into(),
            to: to.into(),
            confidence,
        }
    }

    #[test]
    fn parse_takes_outermost_json_and_ignores_analysis() {
        let raw = r#"Let me analyze.
        ```json
        {"translation": "我们今天见了 Nova", "fixes": [
          {"from": "莫拉", "to": "摩拉", "confidence": 0.9},
          {"from": "不存在的词", "to": "X", "confidence": 1.0}
        ]}
        ```"#;
        let p = parse_reply(raw, "我们今天见了莫拉").expect("json");
        assert_eq!(p.translation, "我们今天见了 Nova");
        assert_eq!(p.edits.len(), 1, "不在原字幕里的 from 丢弃");
        assert_eq!(p.edits[0].from, "莫拉");
        assert_eq!(p.edits[0].confidence, 0.9);
    }

    #[test]
    fn parse_fails_to_plain_text_not_error() {
        assert!(parse_reply("Translated text", "hello").is_none());
        assert!(parse_reply("{not json", "hello").is_none());
        assert!(
            parse_reply(r#"{"fixes": []}"#, "hello").is_none(),
            "缺 translation"
        );
    }

    #[test]
    fn parse_caps_count_and_item_length() {
        let items: Vec<String> = (0..20)
            .map(|i| format!(r#"{{"from":"a{i}","to":"b{i}","confidence":0.9}}"#))
            .collect();
        let raw = format!(r#"{{"translation":"x","fixes":[{}]}}"#, items.join(","));
        let subtitle: String = (0..20).map(|i| format!("a{i} ")).collect();
        let p = parse_reply(&raw, &subtitle).unwrap();
        assert_eq!(p.edits.len(), FIX_MAX);
        let long = format!(
            r#"{{"translation":"x","fixes":[{{"from":"{}","to":"{}","confidence":0.9}}]}}"#,
            "长".repeat(FIX_ITEM_MAX_CHARS + 1),
            "短"
        );
        let sub = "长".repeat(FIX_ITEM_MAX_CHARS + 1);
        assert!(parse_reply(&long, &sub).unwrap().edits.is_empty());
    }

    #[test]
    fn core_takes_the_changed_word() {
        assert_eq!(core("解除质压", "解除质押"), ("质压".into(), "质押".into()));
        assert_eq!(
            core("Un450P三", "Uniswap V3"),
            ("Un450P三".into(), "Uniswap V3".into())
        );
        assert_eq!(core("FFT制押", "FFT质押"), ("制押".into(), "质押".into()));
        assert_eq!(core("abc", "abc"), (String::new(), String::new()));
    }

    #[test]
    fn sound_alike_thresholds() {
        assert!(sounds_alike("质压", "质押"));
        assert!(sounds_alike("莫拉", "摩拉"));
        assert!(!sounds_alike("苍蝇", "方向"));
        assert!(!sounds_alike("完全无关", "甲乙丙丁"));
    }

    #[test]
    fn decide_order_and_thresholds() {
        // 中文同音：≥0.8 采纳，0.79 丢弃（票 10 常量）。
        assert_eq!(decide(&edit("质压", "质押", 0.8)), Some(FixAction::Apply));
        assert_eq!(decide(&edit("质压", "质押", 0.79)), None);
        // 拉丁近拼写：距离 ≤2 且 ≥0.8。
        assert_eq!(decide(&edit("novo", "Nova", 0.8)), Some(FixAction::Apply));
        assert_eq!(decide(&edit("novo", "Nova", 0.79)), None);
        // 距离 >2 且目标带大写：不是近拼写，按“新名字”只问不换（与 Cicada 同序）。
        assert_eq!(decide(&edit("Nova", "Morning", 0.99)), Some(FixAction::Ask));
        assert_eq!(
            decide(&edit("Nova", "morning", 0.99)),
            None,
            "距离 6 且非名字形状"
        );
        // 中文听成拉丁名：只 ask，不自动替换。
        assert_eq!(decide(&edit("莫拉", "Nova", 0.9)), Some(FixAction::Ask));
        assert_eq!(decide(&edit("莫拉", "Nova", 0.79)), None);
        // 中文 → 普通英文单词是翻译，不是听错。
        assert_eq!(decide(&edit("平台", "platform", 0.99)), None);
        // 低置信度的"全部采纳"对照组：下面这条在全部采纳时也会被拒。
        assert_eq!(decide(&edit("苍蝇", "方向", 0.99)), None);
    }

    #[test]
    fn decide_all_keeps_apply_and_ask_but_drops_low_confidence() {
        let edits = vec![
            edit("莫拉", "摩拉", 0.9),
            edit("质压", "质押", 0.4),
            edit("莫拉", "Nova", 0.9),
        ];
        let out = decide_all(&edits);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].action, FixAction::Apply);
        assert_eq!(out[1].action, FixAction::Ask);
    }

    #[test]
    fn distance_is_levenshtein() {
        assert_eq!(distance("nova", "novo"), 1);
        assert_eq!(distance("nova", "morning"), 6);
        assert_eq!(distance("", "abc"), 3);
    }

    #[test]
    fn salvage_translation_extracts_inner_string() {
        assert_eq!(
            salvage_translation(r#"分析：{"translation": "我们用质押", "fixes": [{"#).as_deref(),
            Some("我们用质押")
        );
        assert_eq!(
            salvage_translation(r#"{"translation": "a\"b", "fixes": ["#).as_deref(),
            Some("a\"b")
        );
        assert_eq!(salvage_translation("no json here"), None);
        assert_eq!(salvage_translation(r#"{"fixes": []}"#), None);
        assert!(looks_like_markup(r#"{"translation": "x"}"#));
        assert!(looks_like_markup("```json\n{\n```"));
        // 分析前缀 + 被截断的 JSON（键还没出现）也要判坏句，不能当译文上屏。
        assert!(looks_like_markup("Let me analyze.\n{\"transla"));
        assert!(!looks_like_markup("Translated text"));
    }

    #[test]
    fn debug_hides_sensitive_text() {
        let e = edit("质压", "质押", 0.9);
        let s = format!("{e:?}");
        assert!(!s.contains("质压") && !s.contains("质押"));
        let p = ParsedReply {
            translation: "我们用质押".into(),
            edits: vec![e],
        };
        let s = format!("{p:?}");
        assert!(!s.contains("质押"));
        let f = decide_all(&[edit("莫拉", "Nova", 0.9)]);
        let s = format!("{f:?}");
        assert!(!s.contains("莫拉") && !s.contains("Nova"));
    }
}
