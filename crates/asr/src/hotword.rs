//! 热词后校正（T-0025，移植 smitea/parrots `hotwords.rs` 的思路，references/adopted.md R-03）。
//!
//! SenseVoice 没有原生热词（见 docs/pitfalls.md），所以在识别后做字符串校正，流程固定为两遍：
//! 1. **精确遍**：整词、大小写不敏感命中的位置先“占住”（不再被别的热词改写）；大小写不同则统一成热词写法。
//! 2. **拼音遍**：无声调拼音滑窗，只做**同长度**替换，窗口不得跨标点/空白/非汉字，已占位置不重叠；
//!    热词按长度降序（先长后短）。
//!
//! 防误改（“不误改普通词”）：窗口里任何一个字拼音未知则不匹配；1–2 字热词不做拼音匹配（只精确遍，见 [`MIN_PINYIN_LEN`]）；
//! 近音（zh/z、ch/c、sh/s、n/l 等模糊）命中的窗口要求近音字数 ≤ 总字数的 1/3；
//! 被检查文本里的高频多音字（的/了/都/还/长/行…）只取主读音（热词侧取全部读音），
//! 所以热词“地图”不会改“我的图片”、“迪士尼”不会改“的是你”。
//!
//! 数量约束：识别侧**不再按条数截断**——票 59 后同方向可合并多张启用表（每表 ≤200 条），合计常 >200 条。
//! 改为按**总字符预算**约束（[`MAX_HOTWORD_CHARS`]，直接绑定滑窗成本），超出部分丢弃并由 `dropped()`
//! 报告，同时记一条**不含词条文本**的结构化日志（红线：日志不写识别/热词内容）。本模块不记录任何识别文本或热词内容。
//!
//! 汉字→拼音由 [`PinyinSource`] 提供，默认实现 [`CratePinyin`] 适配成熟的 `pinyin` crate（MIT，全字表含多音字）。
//! 该 crate 只给出声调信息，本模块只用其无声调（`plain`）读音；2 字热词仍只做精确遍（见 [`MIN_PINYIN_LEN`]）。

#[cfg(test)]
use std::collections::HashMap;

use pinyin::{Pinyin, ToPinyinMulti};

/// **每张术语表**的条目上限（UI 与存储口径，UI设计 §8.8）。
///
/// 注意：这是**表容量**，不是识别侧上限——识别侧按方向合并多张启用表后可超过 200 条，见 [`MAX_HOTWORD_CHARS`]。
pub const MAX_HOTWORDS: usize = 200;
/// 识别侧热词的总字符预算（按方向合计）。
///
/// 取值依据：旧口径 200 条 × 单条 ≤40 字符 = 8000 字符（最坏情况），此处取 16384（约 2 倍余量），
/// 再把“条数”换成“字符总量”——滑窗成本随热词字符数线性增长，字符预算比条数更贴合实际开销。
pub const MAX_HOTWORD_CHARS: usize = 16_384;
/// 近音匹配要求的最少字数。
pub const MIN_NEAR_LEN: usize = 3;
/// 参与拼音遍的最少字数。2 字热词只做精确遍：内置表无声调数据，且“权限/全线”这类 2 字同音同调的普通词
/// 即使要求声调一致也拦不住，仅精确匹配误改最少（代价：2 字热词的 ASR 同音错字不再自动纠正，改靠翻译提示词注入）。
pub const MIN_PINYIN_LEN: usize = 3;

/// 汉字 → 无声调拼音（多音字返回全部读音，去重；`ü` 写作 `v`）。未知字返回空。
pub trait PinyinSource: Send + Sync {
    fn readings(&self, ch: char) -> Vec<String>;

    /// 被检查文本一侧使用的读音。默认等于 [`Self::readings`]；
    /// [`CratePinyin`] 对高频多音字（的/了/都/还/长/行…）只返回主读音，避免“我的图片”被改成“地图”；
    /// 自实现 `PinyinSource` 时若不覆盖本方法，这类误改会回来。
    fn text_readings(&self, ch: char) -> Vec<String> {
        self.readings(ch)
    }
}

/// 多音字主读音（文本侧只取它）。热词侧仍取全部读音，所以热词“长城”“银行”不受影响。
const PRIMARY: &[(char, &str)] = &[
    ('的', "de"),
    ('了', "le"),
    ('都', "dou"),
    ('还', "hai"),
    ('长', "chang"),
    ('行', "xing"),
    ('重', "zhong"),
    ('曾', "ceng"),
    ('差', "cha"),
    ('称', "cheng"),
    ('调', "diao"),
    ('觉', "jue"),
    ('薄', "bao"),
];

/// 从 crate 全读音里剔除的（字, 读音）：结构助词“地”读 de，若计入热词侧，“买的图册”会被热词“地图册”改掉
/// （的/地同读 de）。旧内置表同样不收“地=de”；这属于误改防线，不是数据缺失。
const SKIPPED_READINGS: &[(char, &str)] = &[('地', "de")];

/// 基于 `pinyin` crate 的读音源：全字表（含生僻字），表外（非汉字等）返回空。
#[derive(Debug, Clone, Copy, Default)]
pub struct CratePinyin;

impl PinyinSource for CratePinyin {
    fn readings(&self, ch: char) -> Vec<String> {
        let Some(multi) = ch.to_pinyin_multi() else {
            return Vec::new();
        };
        let mut out: Vec<String> = Vec::new();
        for p in multi {
            // 不同声调的同一音节去重；ü 统一写成 v（lv、nv），与 normalize 的声母规则一致。
            let plain = Pinyin::plain(p).replace('ü', "v");
            if SKIPPED_READINGS.contains(&(ch, plain.as_str())) {
                continue;
            }
            if !out.contains(&plain) {
                out.push(plain);
            }
        }
        out
    }

    fn text_readings(&self, ch: char) -> Vec<String> {
        if let Some((_, p)) = PRIMARY.iter().find(|(c, _)| *c == ch) {
            return vec![(*p).to_string()];
        }
        self.readings(ch)
    }
}

/// 近音规则开关。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FuzzyConfig {
    /// zh/ch/sh 与 z/c/s 视为相近。
    pub retroflex: bool,
    /// n 与 l 视为相近。
    pub n_l: bool,
    /// 前后鼻音（an/ang、en/eng、in/ing）视为相近；默认关（误改风险高）。
    pub nasal_final: bool,
}

impl Default for FuzzyConfig {
    fn default() -> Self {
        Self {
            retroflex: true,
            n_l: true,
            nasal_final: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotwordConfig {
    /// 条数硬上限；默认 [`usize::MAX`]（识别侧不按条数截断，多表合并后 >200 条也全部参与）。
    pub max_terms: usize,
    /// 热词总字符预算（参与校正的字符数合计）；默认 [`MAX_HOTWORD_CHARS`]。
    pub max_total_chars: usize,
    /// 关闭后只做精确遍（性能开关，C13）。
    pub pinyin: bool,
    pub fuzzy: FuzzyConfig,
}

impl Default for HotwordConfig {
    fn default() -> Self {
        Self {
            max_terms: usize::MAX,
            max_total_chars: MAX_HOTWORD_CHARS,
            pinyin: true,
            fuzzy: FuzzyConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchKind {
    /// 大小写不同，统一成热词写法。
    Case,
    /// 同音（声调可不同）。
    Homophone,
    /// 近音（zh/z、n/l 等）。
    Near,
}

/// 一处替换；下标是原文的字符（非字节）位置，`end` 不含。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replacement {
    pub start: usize,
    pub end: usize,
    pub from: String,
    pub to: String,
    pub kind: MatchKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Correction {
    pub text: String,
    pub replacements: Vec<Replacement>,
}

struct Entry {
    chars: Vec<char>,
    term: String,
    /// 每个字的读音；任一字拼音未知则为 None（只参与精确遍）。
    readings: Option<Vec<Vec<String>>>,
}

pub struct HotwordCorrector<S: PinyinSource> {
    source: S,
    cfg: HotwordConfig,
    /// 已按字数降序排好。
    entries: Vec<Entry>,
    dropped: usize,
    total_chars: usize,
}

fn is_ascii_word(c: char) -> bool {
    c.is_ascii_alphanumeric()
}

impl<S: PinyinSource> HotwordCorrector<S> {
    /// `terms` 应只含已启用的热词。去空白、去重（大小写不敏感）；超出条数上限或总字符预算的丢弃。
    pub fn new(source: S, terms: &[String], cfg: HotwordConfig) -> Self {
        let mut seen: Vec<String> = Vec::new();
        let mut entries: Vec<Entry> = Vec::new();
        let mut dropped = 0usize;
        let mut total_chars = 0usize;
        for raw in terms {
            let term = raw.trim();
            if term.is_empty() || term.chars().any(char::is_whitespace) {
                continue; // 含空白的词无法做同长度滑窗，交给翻译提示词注入
            }
            let key = term.to_lowercase();
            if seen.contains(&key) {
                continue;
            }
            seen.push(key);
            let chars: Vec<char> = term.chars().collect();
            if entries.len() >= cfg.max_terms
                || total_chars.saturating_add(chars.len()) > cfg.max_total_chars
            {
                dropped += 1;
                continue;
            }
            total_chars += chars.len();
            let readings = if cfg.pinyin {
                let r: Vec<Vec<String>> = chars.iter().map(|c| source.readings(*c)).collect();
                if r.iter().all(|x| !x.is_empty()) {
                    Some(r)
                } else {
                    None
                }
            } else {
                None
            };
            entries.push(Entry {
                chars,
                term: term.to_string(),
                readings,
            });
        }
        if dropped > 0 {
            // 结构化日志只带计数与预算，不含任何词条文本（红线：日志不写识别/热词内容）。
            tracing::warn!(
                target: "ptt::asr",
                dropped,
                total_chars,
                max_total_chars = cfg.max_total_chars,
                max_terms = cfg.max_terms,
                "hotwords over correction budget; extra terms ignored"
            );
        }
        entries.sort_by_key(|e| std::cmp::Reverse(e.chars.len()));
        Self {
            source,
            cfg,
            entries,
            dropped,
            total_chars,
        }
    }

    /// 实际参与校正的热词数。
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 因超过条数上限或总字符预算被丢弃的热词数（调用方可据此上报；UI 告知面归后续票）。
    pub fn dropped(&self) -> usize {
        self.dropped
    }

    /// 实际参与校正的热词字符数合计。
    pub fn total_chars(&self) -> usize {
        self.total_chars
    }

    pub fn correct(&self, text: &str) -> Correction {
        let chars: Vec<char> = text.chars().collect();
        let mut occupied = vec![false; chars.len()];
        let mut reps: Vec<Replacement> = Vec::new();
        if self.entries.is_empty() || chars.is_empty() {
            return Correction {
                text: text.to_string(),
                replacements: reps,
            };
        }

        // ① 精确遍（大小写不敏感，整词）。
        for e in &self.entries {
            let n = e.chars.len();
            if n > chars.len() {
                continue;
            }
            let mut i = 0;
            while i + n <= chars.len() {
                if !range_free(&occupied, i, n) || !self.exact_at(e, &chars, i) {
                    i += 1;
                    continue;
                }
                mark(&mut occupied, i, n);
                if chars[i..i + n] != e.chars[..] {
                    reps.push(Replacement {
                        start: i,
                        end: i + n,
                        from: chars[i..i + n].iter().collect(),
                        to: e.term.clone(),
                        kind: MatchKind::Case,
                    });
                }
                i += n;
            }
        }

        // ② 拼音遍。
        if self.cfg.pinyin && self.entries.iter().any(|e| e.readings.is_some()) {
            let text_read: Vec<Vec<String>> = chars
                .iter()
                .map(|c| self.source.text_readings(*c))
                .collect();
            for e in &self.entries {
                let Some(term_read) = &e.readings else {
                    continue;
                };
                let n = e.chars.len();
                if n < MIN_PINYIN_LEN || n > chars.len() {
                    continue;
                }
                let mut i = 0;
                while i + n <= chars.len() {
                    if !range_free(&occupied, i, n) || text_read[i..i + n].iter().any(Vec::is_empty)
                    {
                        i += 1;
                        continue;
                    }
                    let Some(fuzzy) = self.match_window(term_read, &text_read[i..i + n]) else {
                        i += 1;
                        continue;
                    };
                    if chars[i..i + n] == e.chars[..] {
                        i += 1; // 已是热词本身（精确遍应已占位，兜底）
                        continue;
                    }
                    if fuzzy > 0 && (n < MIN_NEAR_LEN || fuzzy * 3 > n) {
                        i += 1;
                        continue;
                    }
                    mark(&mut occupied, i, n);
                    reps.push(Replacement {
                        start: i,
                        end: i + n,
                        from: chars[i..i + n].iter().collect(),
                        to: e.term.clone(),
                        kind: if fuzzy > 0 {
                            MatchKind::Near
                        } else {
                            MatchKind::Homophone
                        },
                    });
                    i += n;
                }
            }
        }

        reps.sort_by_key(|r| r.start);
        let mut out = String::new();
        let mut pos = 0usize;
        for r in &reps {
            out.extend(&chars[pos..r.start]);
            out.push_str(&r.to);
            pos = r.end;
        }
        out.extend(&chars[pos..]);
        Correction {
            text: out,
            replacements: reps,
        }
    }

    fn exact_at(&self, e: &Entry, chars: &[char], i: usize) -> bool {
        let n = e.chars.len();
        let same = chars[i..i + n]
            .iter()
            .zip(&e.chars)
            .all(|(a, b)| a == b || a.eq_ignore_ascii_case(b));
        if !same {
            return false;
        }
        // 英文/数字词要求整词：两侧不能紧挨着 ASCII 字母数字。
        let first_word = e.chars.first().is_some_and(|c| is_ascii_word(*c));
        let last_word = e.chars.last().is_some_and(|c| is_ascii_word(*c));
        let left_ok = !(first_word && i > 0 && is_ascii_word(chars[i - 1]));
        let right_ok = !(last_word && i + n < chars.len() && is_ascii_word(chars[i + n]));
        left_ok && right_ok
    }

    /// 全部位置匹配则返回“仅靠近音规则才匹配”的字数，否则 None。
    fn match_window(&self, term: &[Vec<String>], window: &[Vec<String>]) -> Option<usize> {
        let mut fuzzy = 0usize;
        for (t, w) in term.iter().zip(window) {
            if t.iter().any(|a| w.contains(a)) {
                continue;
            }
            let near = t.iter().any(|a| {
                let na = normalize(a, &self.cfg.fuzzy);
                w.iter().any(|b| normalize(b, &self.cfg.fuzzy) == na)
            });
            if !near {
                return None;
            }
            fuzzy += 1;
        }
        Some(fuzzy)
    }
}

fn range_free(occupied: &[bool], start: usize, n: usize) -> bool {
    occupied[start..start + n].iter().all(|o| !*o)
}

fn mark(occupied: &mut [bool], start: usize, n: usize) {
    for o in &mut occupied[start..start + n] {
        *o = true;
    }
}

/// 近音归一：zh/ch/sh→z/c/s，n→l（仅声母），可选后鼻音归并。
fn normalize(py: &str, f: &FuzzyConfig) -> String {
    let mut s = py.to_string();
    if f.retroflex {
        for (from, to) in [("zh", "z"), ("ch", "c"), ("sh", "s")] {
            if let Some(rest) = s.strip_prefix(from) {
                s = format!("{to}{rest}");
                break;
            }
        }
    }
    if f.n_l {
        if let Some(rest) = s.strip_prefix('n') {
            // 声母 n；"ng"、"nv" 之类单独的韵母不会出现在开头，直接替换即可
            s = format!("l{rest}");
        }
    }
    if f.nasal_final {
        for fin in ["ang", "eng", "ing"] {
            if s.ends_with(fin) {
                s.pop();
                break;
            }
        }
    }
    s
}

/// 拼音预览（设置页展示“这个词会按什么拼音匹配”）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinyinPreview {
    /// 每个汉字取第一个读音；英文/数字连续段原样小写；标点空白忽略；未知汉字为 `?`。
    pub syllables: Vec<String>,
    /// 全部汉字都有拼音；否则该词只做精确匹配。
    pub complete: bool,
}

pub fn pinyin_preview(source: &dyn PinyinSource, term: &str) -> PinyinPreview {
    let mut syllables = Vec::new();
    let mut word = String::new();
    let mut complete = true;
    for c in term.chars() {
        if c.is_ascii_alphanumeric() {
            word.push(c.to_ascii_lowercase());
            continue;
        }
        if !word.is_empty() {
            syllables.push(std::mem::take(&mut word));
        }
        if c.is_whitespace() || c.is_ascii_punctuation() {
            continue;
        }
        match source.readings(c).into_iter().next() {
            Some(p) => syllables.push(p),
            None => {
                syllables.push("?".to_string());
                complete = false;
            }
        }
    }
    if !word.is_empty() {
        syllables.push(word);
    }
    PinyinPreview {
        syllables,
        complete,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn corr(terms: &[&str]) -> HotwordCorrector<CratePinyin> {
        let v: Vec<String> = terms.iter().map(|s| (*s).to_string()).collect();
        HotwordCorrector::new(CratePinyin, &v, HotwordConfig::default())
    }

    /// 测试用 mock：证明 PinyinSource 可被自定义实现替换。
    struct MockPinyin(HashMap<char, Vec<String>>);
    impl PinyinSource for MockPinyin {
        fn readings(&self, ch: char) -> Vec<String> {
            self.0.get(&ch).cloned().unwrap_or_default()
        }
    }

    #[test]
    fn hotword_pinyin_homophone_replaced() {
        let c = corr(&["科大讯飞"]);
        let r = c.correct("我们用课大训飞的产品");
        assert_eq!(r.text, "我们用科大讯飞的产品");
        assert_eq!(r.replacements.len(), 1);
        assert_eq!(r.replacements[0].kind, MatchKind::Homophone);
        assert_eq!((r.replacements[0].start, r.replacements[0].end), (3, 7));
        assert_eq!(r.replacements[0].from, "课大训飞");
    }

    #[test]
    fn hotword_pinyin_tone_difference_still_matches() {
        // 章 zhang1 / 掌 zhang3：声调不同、无声调拼音相同。
        let c = corr(&["章总理"]);
        assert_eq!(c.correct("掌总理说可以").text, "章总理说可以");
    }

    #[test]
    fn hotword_pinyin_polyphone_text_side_primary_reading_only() {
        // 文本里的“的/了”只取主读音：普通句子不被误改。
        let c = corr(&["地图", "料理", "迪士尼", "地图册"]);
        for s in ["我的图片", "做了理由", "的是你", "买的图册"] {
            let r = c.correct(s);
            assert_eq!(r.text, s, "不应被改：{s}");
            assert!(r.replacements.is_empty());
        }
        // 热词侧取全部读音：热词含“的”(de/di) 时，文本里的同音字（得 de）仍可命中。
        let c = corr(&["目的地"]);
        assert_eq!(c.correct("木得地很远").text, "目的地很远");
    }

    #[test]
    fn hotword_pinyin_two_char_terms_exact_only() {
        // 权限/全线 同音同调，无法靠声调拦截：2 字热词只做精确遍。
        let c = corr(&["权限"]);
        assert_eq!(c.correct("全线开通").text, "全线开通");
        assert_eq!(c.correct("没有权限").text, "没有权限");
        let c = corr(&["地图"]);
        assert_eq!(c.correct("我的图片").text, "我的图片");
    }

    #[test]
    fn hotword_pinyin_near_sound_zh_z_and_n_l() {
        let c = corr(&["智能助手"]);
        let r = c.correct("请问自能助手在吗");
        assert_eq!(r.text, "请问智能助手在吗");
        assert_eq!(r.replacements[0].kind, MatchKind::Near);
        let c = corr(&["南京路"]);
        assert_eq!(c.correct("去兰京路看看").text, "去南京路看看");
    }

    #[test]
    fn hotword_pinyin_near_sound_needs_three_chars_and_low_ratio() {
        // 2 字热词不接受近音：老牛 ≠ 老刘 这类普通词/人名不能被改。
        assert_eq!(corr(&["老牛"]).correct("老刘来了").text, "老刘来了");
        // 3 字热词有 2 个近音字（超过 1/3）也不改。
        let c = corr(&["南牛路"]);
        assert_eq!(c.correct("兰刘路").text, "兰刘路", "两个近音字占 2/3，不改");
    }

    #[test]
    fn hotword_pinyin_nasal_final_off_by_default() {
        // an/ang 默认不算近音。
        let v = vec!["王府井".to_string()];
        let c = HotwordCorrector::new(
            CratePinyin,
            &v,
            HotwordConfig {
                fuzzy: FuzzyConfig {
                    nasal_final: true,
                    ..FuzzyConfig::default()
                },
                ..HotwordConfig::default()
            },
        );
        // 关闭时 wan ≠ wang，打开后 万府井（wan/fu/jing）与 王府井（wang/fu/jing）近音。
        assert_eq!(c.correct("万府井").text, "王府井");
        assert_eq!(corr(&["王府井"]).correct("万府井").text, "万府井");
    }

    #[test]
    fn hotword_pinyin_multi_table_over_200_terms_all_participate() {
        // 票 59 后同方向可合并多张启用表，合计常 >200 条：识别侧不再按条数截断。
        let terms: Vec<String> = (0..450).map(|i| format!("Word{i}")).collect();
        let c = HotwordCorrector::new(CratePinyin, &terms, HotwordConfig::default());
        assert_eq!(c.len(), 450);
        assert_eq!(c.dropped(), 0);
        // 第 201 条之后的热词同样参与校正（旧口径会被静默丢弃）。
        assert_eq!(c.correct("use word449 here").text, "use Word449 here");
    }

    #[test]
    fn hotword_pinyin_scale_budget_drops_and_reports() {
        // 规模约束是总字符预算而非条数：50 条 × 5 字符，预算 100 → 保留 20 条、丢 30 条。
        let terms: Vec<String> = (0..50).map(|i| format!("w{i:04}")).collect();
        let c = HotwordCorrector::new(
            CratePinyin,
            &terms,
            HotwordConfig {
                max_total_chars: 100,
                ..HotwordConfig::default()
            },
        );
        assert_eq!((c.len(), c.dropped(), c.total_chars()), (20, 30, 100));
    }

    #[test]
    fn hotword_pinyin_within_200_unchanged() {
        // 原有 200 条以内行为不变：全部参与、无丢弃。
        let terms: Vec<String> = (0..MAX_HOTWORDS).map(|i| format!("Word{i}")).collect();
        let c = HotwordCorrector::new(CratePinyin, &terms, HotwordConfig::default());
        assert_eq!((c.len(), c.dropped()), (MAX_HOTWORDS, 0));
    }

    #[test]
    fn hotword_pinyin_explicit_term_cap_still_works() {
        let terms: Vec<String> = (0..205).map(|i| format!("词{i}")).collect();
        let small = HotwordCorrector::new(
            CratePinyin,
            &terms,
            HotwordConfig {
                max_terms: 3,
                ..HotwordConfig::default()
            },
        );
        assert_eq!((small.len(), small.dropped()), (3, 202));
    }

    #[test]
    fn hotword_pinyin_does_not_touch_ordinary_text() {
        let c = corr(&["科大讯飞", "智能助手", "章总"]);
        for s in [
            "今天天气很好",
            "我们明天开会，讨论一下预算",
            "Hello world 123",
            "",
        ] {
            let r = c.correct(s);
            assert_eq!(r.text, s);
            assert!(r.replacements.is_empty());
        }
    }

    #[test]
    fn hotword_pinyin_does_not_cross_punctuation_or_unknown_chars() {
        let c = corr(&["科大讯飞"]);
        assert_eq!(c.correct("课大，训飞").text, "课大，训飞");
        assert_eq!(c.correct("课大 训飞").text, "课大 训飞");
        // 窗口内有无拼音的字（符号）不匹配：保守不改。
        assert_eq!(c.correct("课☆训飞").text, "课☆训飞");
    }

    #[test]
    fn hotword_pinyin_longest_first_and_no_overlap() {
        let c = corr(&["讯飞", "科大讯飞"]);
        let r = c.correct("课大训飞很强");
        assert_eq!(r.text, "科大讯飞很强");
        assert_eq!(r.replacements.len(), 1, "长词先占位，短词不重复替换");
    }

    #[test]
    fn hotword_pinyin_exact_hit_is_protected_and_case_normalized() {
        let c = corr(&["科大讯飞", "课大训飞"]);
        // 文本里已是热词本身：不改，也不会被另一条同音热词改写。
        let r = c.correct("科大讯飞和课大训飞");
        assert_eq!(r.text, "科大讯飞和课大训飞");
        assert!(r.replacements.is_empty());
        let c = corr(&["Kubernetes", "OpenAI"]);
        let r = c.correct("we use kubernetes and openai today, not kubernetesx");
        assert_eq!(
            r.text,
            "we use Kubernetes and OpenAI today, not kubernetesx"
        );
        assert!(r.replacements.iter().all(|x| x.kind == MatchKind::Case));
    }

    #[test]
    fn hotword_pinyin_single_char_and_blank_terms_are_ignored_for_fuzzy() {
        let c = corr(&["张", "  ", "", "科大 讯飞"]);
        assert_eq!(c.len(), 1, "空白词、含空白词被跳过");
        assert_eq!(c.correct("章总").text, "章总", "单字热词不做拼音匹配");
        assert_eq!(c.correct("张总").text, "张总");
    }

    #[test]
    fn hotword_pinyin_dedup_case_insensitive_and_toggle_off() {
        let v: Vec<String> = ["OpenAI", "openai", "科大讯飞"].map(String::from).to_vec();
        let c = HotwordCorrector::new(CratePinyin, &v, HotwordConfig::default());
        assert_eq!(c.len(), 2);
        let off = HotwordCorrector::new(
            CratePinyin,
            &v,
            HotwordConfig {
                pinyin: false,
                ..HotwordConfig::default()
            },
        );
        assert_eq!(
            off.correct("课大训飞").text,
            "课大训飞",
            "关闭拼音只剩精确遍"
        );
        assert_eq!(off.correct("openai").text, "OpenAI");
    }

    #[test]
    fn hotword_pinyin_custom_source_via_trait() {
        let mut m = HashMap::new();
        m.insert('甲', vec!["jia".to_string()]);
        m.insert('假', vec!["jia".to_string()]);
        m.insert('乙', vec!["yi".to_string()]);
        m.insert('丙', vec!["bing".to_string()]);
        let v = vec!["甲乙丙".to_string()];
        let c = HotwordCorrector::new(MockPinyin(m), &v, HotwordConfig::default());
        assert_eq!(c.correct("假乙丙").text, "甲乙丙");
    }

    #[test]
    fn hotword_pinyin_polyphone_readings_either_matches() {
        // 重 有 zhong / chong 两读音：热词“重庆”用 chong，文本“冲”也命中；表内“重”登记为多音。
        let src = CratePinyin;
        let r = src.readings('重');
        assert!(r.contains(&"zhong".to_string()) && r.contains(&"chong".to_string()));
        let c = corr(&["重要性"]);
        // “众”(zhong) + 要 + 性 命中（热词侧任一读音相同即可）。
        assert_eq!(c.correct("众要性很大").text, "重要性很大");
    }

    #[test]
    fn hotword_pinyin_preview_and_full_table_coverage() {
        let p = pinyin_preview(&CratePinyin, "中国 AI");
        assert_eq!(p.syllables, vec!["zhong", "guo", "ai"]);
        assert!(p.complete);
        let p = pinyin_preview(&CratePinyin, "☆A");
        assert_eq!(p.syllables, vec!["?", "a"]);
        assert!(!p.complete);
        // 全字表：原 900 字表外的字也有拼音；ü 写作 v。
        assert_eq!(CratePinyin.readings('鑫'), vec!["xin", "xun"]);
        assert!(CratePinyin.readings('绿').contains(&"lv".to_string()));
    }
}
