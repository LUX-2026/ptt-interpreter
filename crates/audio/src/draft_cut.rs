//! 长草稿自切（卡 09；算法移植自 Cicada `ListenEngine.swift:1503-1590` 与 `HeardText.swift`）。
//!
//! 现有 `Segmenter` 只在 `max_speech_s`（默认 15s）强切，`early_cut` 只认句末终止符；
//! 本模块按 Cicada 的实测参数在“正在说的长句”上再叠一层切点裁决：
//! 句末标点、静音、停顿中点、从句边界、上限后的词间，以及久无新词时的停滞切。
//! **不替换** Silero VAD / 0.4s 静音基线 / 碎句合并——它们仍在 `Segmenter` 里。
//!
//! 移植对照（源码 ↔ 本文件）：
//! - `maybeCutSentence` 的 `long`（中文 24 字 / 英文 10 词）、`needed`（8s 后 0.15s，否则 0.3s）、
//!   判断顺序（sentence → quiet → pause → boundary → stalled）、2s 冷却 → [`DraftCutter::decide`]。
//! - `HeardText.Boundary` 的三级顺序（word < clause < sentence）→ [`BoundaryKind`]。
//! - `HeardText.clauseFrom`（zh 24 / ja 40 / 其余 20）与 `capped`（zh/ja 60 / 其余 25），
//!   字幕栏模式（我们始终是 bar）取 patient=false → [`clause_from`] / [`capped`]。
//! - `HeardText.boundaries`：句末标点、逗号、中文连接词与语气词、每个词起点 → [`boundaries`]。
//! - `noteBoundaries` 的“边界首次出现时记下 fed 时刻，随草稿修订小幅移动保留原时刻” → [`DraftCutter::observe`]。
//! - `boundaryCut` 的 `fit` 条件（头段 ≥12 汉字 / 5 词、`fed - end >= 0.4`、past-cap 时从句优先）→
//!   [`DraftCutter::boundary_cut`]。
//!
//! 没有移植的部分（本卡不做）：`patient`（notes 窗口）分支——我们的字幕栏始终按 bar 的节奏。

/// 边界等级：数值越大越“强”。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum BoundaryKind {
    /// 词间：只在上限之后使用。
    Word = 0,
    /// 逗号后、中文连接词前、语气词后。
    Clause = 1,
    /// 句末标点后。
    Sentence = 2,
}

/// 文本里一处可切点。`end_s` 是该边界第一次被草稿看到时的 fed 秒数（绝对时间线）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Boundary {
    pub at: usize,
    pub kind: BoundaryKind,
    pub end_s: f64,
}

/// 切点裁决结果：切在 `at_s`（绝对秒），原因用于日志与断言。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cut {
    pub at_s: f64,
    pub kind: BoundaryKind,
    /// `sentence` / `quiet` / `pause` / `clause` / `word` / `stalled`。
    pub reason: &'static str,
}

/// 一次裁决的输入（全部为绝对时间线，单位秒）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CutInput<'a> {
    pub text: &'a str,
    /// 当前已喂给草稿识别器的音频结束时刻。
    pub fed_s: f64,
    /// 当前进行中语音段的起点（含前导 pad）。
    pub volatile_start_s: f64,
    /// 上一次真正切走的时刻。
    pub last_cut_through_s: f64,
    /// 当前段尾连续静音时长。
    pub silence_s: f64,
    /// 最近一次停顿：`(时长, 结束时刻, 中点时刻)`。
    pub pause: Option<(f64, f64, f64)>,
    /// 最后一个句末终止符的绝对时刻（草稿识别器给的时间戳）。
    pub terminator_s: Option<f64>,
    /// 当前草稿文本最后一次变化的时刻。
    pub changed_at_s: f64,
    /// 当前时刻（与 fed_s 同源）。
    pub now_s: f64,
    /// 段已到硬上限（`max_speech_s`）仍无静音：不要求「长」，直接在词边界强制切（卡 20）。
    pub force: bool,
}

/// 长草稿自切器。持有状态：已见边界首次出现时刻、当前文本与变化时刻、上次切点。
#[derive(Debug, Default)]
pub struct DraftCutter {
    boundaries: Vec<Boundary>,
    text: String,
    changed_at_s: f64,
    last_cut_s: f64,
    last_cut_text: String,
    last_cut_at_s: f64,
    started: bool,
}

/// 中文连接词：从句从此开始（Cicada `HeardText.connectives`，逐字一致）。
pub const CONNECTIVES: [&str; 18] = [
    "所以",
    "但是",
    "因为",
    "然后",
    "可是",
    "而且",
    "不过",
    "其实",
    "反正",
    "如果",
    "虽然",
    "或者",
    "另外",
    "接下来",
    "总之",
    "因此",
    "于是",
    "就是说",
];

/// 中文语气词：从句在此结束（Cicada `HeardText.particles`）。
pub const PARTICLES: [char; 7] = ['吧', '呢', '吗', '啊', '嘛', '呀', '啦'];

/// 开始一段新的长草稿：清空边界与文本状态，保留上次切点时间（用于 `lastCutThrough`）。
pub fn restart(cutter: &mut DraftCutter, start_s: f64) {
    cutter.boundaries.clear();
    cutter.text.clear();
    cutter.changed_at_s = start_s;
    cutter.last_cut_text.clear();
    cutter.started = true;
}

fn is_cjk_char(c: char) -> bool {
    matches!(
        c as u32,
        0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0xAC00..=0xD7AF
    )
}

/// 文本是否 CJK（含日文假名、韩文）。
pub fn is_cjk(text: &str) -> bool {
    text.chars().any(is_cjk_char)
}

/// 行长：CJK 数有效字母；其它按空白分词计数（Cicada `HeardText.size`）。
pub fn size(text: &str) -> usize {
    if is_cjk(text) {
        text.chars().filter(|c| c.is_alphabetic()).count()
    } else {
        text.split_whitespace().count()
    }
}

/// 从句切起点：中文 24 字、日文 40 字、其它 20 词。
pub fn clause_from(code: &str) -> usize {
    if code.starts_with("zh") {
        24
    } else if code == "ja" {
        40
    } else {
        20
    }
}

/// 单行上限：中文/日文 60，其它 25 词。
pub fn capped(code: &str) -> usize {
    if code.starts_with("zh") || code.starts_with("ja") {
        60
    } else {
        25
    }
}

fn is_terminal(c: char) -> bool {
    matches!(c, '。' | '！' | '？' | '.' | '!' | '?')
}

/// 当前句文本的语种代码：有假名 → `ja`，有汉字/谚文 → `zh`，其余 → `en`。
/// 长句门槛、`clause_from`/`capped` 与标点集合按它选（Cicada 用 `activeLang.code`；
/// 我们尚无 09b 的识别器语种，只能按文本判，混说时不会再把中文按 25 词上限切）。
fn code_for(text: &str) -> &'static str {
    if text.chars().any(|c| matches!(c as u32, 0x3040..=0x30FF)) {
        "ja"
    } else if is_cjk(text) {
        "zh"
    } else {
        "en"
    }
}

/// 中文词起点（Cicada `NLTokenizer(unit: .word)` 的对应实现）。
/// 每次整段重切：草稿修订会改写前面的词，边界必须跟着重建，不能只增不减。
fn token_starts(text: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    for t in jieba().cut(text, false) {
        // 空白 token 也有起点，但边界最后会越过空白；保留真实词 token。
        if !t.word.chars().all(char::is_whitespace) {
            out.push((t.start, t.end));
        }
    }
    out
}

fn jieba() -> &'static jieba_rs::Jieba {
    static JIEBA: std::sync::OnceLock<jieba_rs::Jieba> = std::sync::OnceLock::new();
    JIEBA.get_or_init(jieba_rs::Jieba::new)
}

fn boundaries_for(text: &str) -> Vec<(usize, BoundaryKind)> {
    let chars: Vec<char> = text.chars().collect();
    let len = chars.len();
    let code = code_for(text);
    let mut out: std::collections::BTreeMap<usize, BoundaryKind> =
        std::collections::BTreeMap::new();
    let mut add = |at: usize, kind: BoundaryKind| {
        if at == 0 || at >= len {
            return;
        }
        let e = out.entry(at).or_insert(kind);
        if kind > *e {
            *e = kind;
        }
    };
    let commas: &[char] = if code == "zh" {
        &['，', ',']
    } else if code == "ja" {
        &['、', '，']
    } else {
        &[',']
    };
    for (i, ch) in chars.iter().enumerate() {
        if "。！？!?".contains(*ch) || (*ch == '.' && i + 1 < len) {
            add(i + 1, BoundaryKind::Sentence);
        }
        if commas.contains(ch) {
            add(i + 1, BoundaryKind::Clause);
        }
    }
    // 词起点：与 Cicada 相同，每个 token 的起点都是词间边界；中文额外认语气词与连接词。
    let tokens = token_starts(text);
    let starts: std::collections::HashSet<usize> = tokens.iter().map(|(s, _)| *s).collect();
    for &(start, end) in &tokens {
        add(start, BoundaryKind::Word);
        if code == "zh" && end == start + 1 && PARTICLES.contains(&chars[start]) {
            add(end, BoundaryKind::Clause);
        }
    }
    if code == "zh" {
        // 连接词必须整词落在词边界上（“所” “以” 这种分词切开的不算），
        // 连续两个连接词（“因为如果…”）只认第一个。
        let mut found: std::collections::BTreeMap<usize, usize> = std::collections::BTreeMap::new();
        for p in &starts {
            for c in CONNECTIVES {
                let n = c.chars().count();
                if *p + n <= len
                    && chars[*p..*p + n].iter().collect::<String>() == c
                    && (starts.contains(&(*p + n)) || *p + n == len)
                {
                    found.insert(*p, n);
                }
            }
        }
        for p in found.keys() {
            if !found.iter().any(|(q, n)| q + n == *p) {
                add(*p, BoundaryKind::Clause);
            }
        }
        // 连接词内部不是词间切点（“所 | 以”）。
        for (p, n) in &found {
            for i in (p + 1)..(p + n) {
                if out.get(&i) == Some(&BoundaryKind::Word) {
                    out.remove(&i);
                }
            }
        }
    }
    // 空白属于前一行：切点挪到空白之后（Cicada `boundaries` 尾部）。
    let mut moved: std::collections::BTreeMap<usize, BoundaryKind> =
        std::collections::BTreeMap::new();
    for (at, kind) in out {
        let mut a = at;
        while a < chars.len() && chars[a].is_whitespace() {
            a += 1;
        }
        if a > 0 && a < chars.len() {
            let e = moved.entry(a).or_insert(kind);
            if kind > *e {
                *e = kind;
            }
        }
    }
    moved.into_iter().collect()
}

impl DraftCutter {
    pub fn new() -> Self {
        Self::default()
    }

    /// 记录草稿与边界首次出现时刻。`changed_at_s` 只在文本变化时推进。
    pub fn observe(&mut self, text: &str, fed_s: f64) {
        if text == self.text {
            return;
        }
        self.changed_at_s = fed_s;
        self.text.clear();
        self.text.push_str(text);
        // Cicada `noteBoundaries`：每次按当前草稿整体重建，旧边界只为同一位置保留首次时刻。
        // 只增不减会让切点落在上一版草稿才有的位置（陈旧边界）。
        let mut next = Vec::new();
        for (at, kind) in boundaries_for(text) {
            let old = self
                .boundaries
                .iter()
                .find(|b| b.kind == kind && b.at.abs_diff(at) <= 1);
            next.push(Boundary {
                at,
                kind,
                end_s: old.map_or(fed_s, |b| b.end_s),
            });
        }
        self.boundaries = next;
    }

    /// 裁决是否切、切在哪。返回 `None` = 继续攒。
    pub fn decide(&mut self, input: CutInput<'_>) -> Option<Cut> {
        if !self.started || input.text.is_empty() {
            return None;
        }
        self.observe(input.text, input.fed_s);
        // Cicada guard：同一段文本不重复切。
        if input.text == self.last_cut_text {
            return None;
        }
        // 卡 20：段到硬上限仍无静音——不必等「长」（文本可能还不够 24 字），
        // 只在词/从句边界切，绝不切在词中。无可用边界返回 `None`，交给 `Segmenter` 的 VAD 兜底。
        if input.force {
            let (at_s, kind) = self.force_cut(input)?;
            let at_s = self.record_cut(input, at_s);
            return Some(Cut {
                at_s,
                kind,
                reason: "forced",
            });
        }
        // Cicada guard：刚切过 2s 内不再问。
        if input.now_s - self.last_cut_at_s < 2.0 {
            return None;
        }
        let cjk = is_cjk(input.text);
        // 「长」门槛：中文 24 字 / 英文 10 词（Cicada `long`）。
        let long = if cjk {
            size(input.text) >= 24
        } else {
            input.text.split_whitespace().count() >= 10
        };
        if !long {
            return None;
        }
        let held = (input.now_s - input.volatile_start_s).max(0.0);
        // 说得越久，能结束它的停顿越小（Cicada `needed`）。
        let needed = if held >= 8.0 { 0.15 } else { 0.3 };
        let start_clock = input.volatile_start_s;
        let (at_s, kind, reason) = if let Some(s) = self.sentence_cut(input, start_clock) {
            (s, BoundaryKind::Sentence, "sentence")
        } else if input.silence_s >= needed {
            (input.now_s, BoundaryKind::Word, "quiet")
        } else if let Some((len, end, mid)) = input.pause {
            // Cicada：停顿长度本身要够 `needed`（`c.pause.length >= needed`），不是“有停顿就切”。
            if len >= needed
                && end <= input.now_s
                && mid > start_clock + 1.5
                && mid > input.last_cut_through_s
            {
                (mid, BoundaryKind::Word, "pause")
            } else {
                self.boundary_or_stall(input, held, start_clock)?
            }
        } else {
            self.boundary_or_stall(input, held, start_clock)?
        };
        let at_s = self.record_cut(input, at_s);
        Some(Cut { at_s, kind, reason })
    }

    /// 记录一次切点（含与上次切点的最小间隔保护），返回修正后的绝对秒。
    fn record_cut(&mut self, input: CutInput<'_>, at_s: f64) -> f64 {
        let at_s = at_s.max(input.last_cut_through_s + 0.01);
        self.last_cut_s = at_s;
        self.last_cut_text.clear();
        self.last_cut_text.push_str(input.text);
        self.last_cut_at_s = input.now_s;
        at_s
    }

    /// 强制切点（卡 20）：取最晚的可用词/从句边界，沿用 09 的 min_head；
    /// 与常规裁决不同，不要求边界已落后 0.4s——到上限就得切，但绝不切在词中。
    fn force_cut(&self, input: CutInput<'_>) -> Option<(f64, BoundaryKind)> {
        let min_head = if is_cjk(input.text) { 12 } else { 5 };
        self.boundaries
            .iter()
            .filter(|b| {
                b.end_s > input.last_cut_through_s
                    && b.end_s > input.volatile_start_s + 0.5
                    && size(&input.text.chars().take(b.at).collect::<String>()) >= min_head
            })
            .max_by_key(|b| b.at)
            .map(|b| (b.end_s, b.kind))
    }

    /// 句末标点优先：最后终止符在草稿尾部（后面最多 5 个字符）、且已落后 0.5s。
    fn sentence_cut(&self, input: CutInput<'_>, start_clock: f64) -> Option<f64> {
        let s = input.terminator_s?;
        let chars: Vec<char> = input.text.chars().collect();
        let last = chars.iter().rposition(|c| is_terminal(*c))?;
        // Cicada：草稿越过句子（head 之后还有内容），且终止符落在尾部 5 个字符内。
        if last + 1 >= chars.len() || chars.len() - last > 6 {
            return None;
        }
        if s <= input.last_cut_through_s || s <= start_clock + 1.0 || input.fed_s - s < 0.5 {
            return None;
        }
        Some(s)
    }

    fn boundary_or_stall(
        &mut self,
        input: CutInput<'_>,
        held: f64,
        start_clock: f64,
    ) -> Option<(f64, BoundaryKind, &'static str)> {
        if let Some((end, kind)) = self.boundary_cut(input, held, start_clock) {
            return Some((
                end,
                kind,
                if kind == BoundaryKind::Clause {
                    "clause"
                } else {
                    "word"
                },
            ));
        }
        // 久无新词：说得久 0.6s，否则 1.2s（Cicada `stalled`）。`observe` 只在文本变化时推进。
        let stall = if held >= 8.0 { 0.6 } else { 1.2 };
        if input.now_s - self.changed_at_s >= stall {
            return Some((input.now_s, BoundaryKind::Word, "stalled"));
        }
        None
    }

    /// Cicada `boundaryCut`：过上限/说太久 → 词间；过长句（中文 24/日文 40/其它 20 词）→ 从句。
    fn boundary_cut(
        &self,
        input: CutInput<'_>,
        held: f64,
        start_clock: f64,
    ) -> Option<(f64, BoundaryKind)> {
        let line = size(input.text);
        let code = code_for(input.text);
        // 我们始终是字幕栏（displayMode == "bar"），patient=false。
        let cap = capped(code);
        let kind = if line >= cap || held >= 12.0 {
            BoundaryKind::Word
        } else if line >= clause_from(code) {
            BoundaryKind::Clause
        } else {
            return None;
        };
        let char_count = input.text.chars().count();
        let min_head = if is_cjk(input.text) { 12 } else { 5 };
        let mut fit: Vec<&Boundary> = self
            .boundaries
            .iter()
            .filter(|b| {
                b.kind >= kind
                    && b.end_s > input.last_cut_through_s
                    && b.end_s > start_clock + 0.5
                    && input.fed_s - b.end_s >= 0.4
                    && size(&input.text.chars().take(b.at).collect::<String>()) >= min_head
            })
            .collect();
        // 过上限后，从句仍优于词间——只要它留下至少半行（Cicada 同条）。
        if kind == BoundaryKind::Word {
            if let Some(clause) = fit
                .iter()
                .copied()
                .filter(|b| b.kind >= BoundaryKind::Clause && b.at * 2 >= char_count)
                .max_by_key(|b| b.at)
            {
                return Some((clause.end_s, clause.kind));
            }
        }
        // 取最晚的可用边界，不按种类二次筛选（Cicada `fit.max { $0.at < $1.at }`）。
        fit.sort_by_key(|b| b.at);
        fit.last().map(|b| (b.end_s, b.kind))
    }

    /// 切点是否与上次相同（DraftState 切句后重喂，避免同一位置反复切）。
    pub fn last_cut_s(&self) -> f64 {
        self.last_cut_s
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn input<'a>(text: &'a str, fed: f64, start: f64, silence: f64) -> CutInput<'a> {
        CutInput {
            text,
            fed_s: fed,
            volatile_start_s: start,
            last_cut_through_s: 0.0,
            silence_s: silence,
            pause: None,
            terminator_s: None,
            changed_at_s: fed,
            now_s: fed,
            force: false,
        }
    }

    #[test]
    fn constants_match_cicada() {
        assert_eq!(clause_from("zh"), 24);
        assert_eq!(clause_from("ja"), 40);
        assert_eq!(clause_from("en"), 20);
        assert_eq!(capped("zh"), 60);
        assert_eq!(capped("ja"), 60);
        assert_eq!(capped("en"), 25);
        assert_eq!(size("我们下周一开会讨论预算"), 11);
        assert_eq!(size("hello everyone in the room"), 5);
    }

    #[test]
    fn boundaries_are_ordered_and_skip_connectives_inside() {
        let bs = boundaries_for("我们因为预算所以下周再讨论，好吗？继续");
        let at = |p: usize| bs.iter().find(|(i, _)| *i == p).map(|(_, k)| *k);
        assert_eq!(at(2), Some(BoundaryKind::Clause)); // 因为
        assert_eq!(at(3), None); // “为”不是边界
        assert!(
            bs.iter()
                .filter(|(_, k)| *k == BoundaryKind::Clause)
                .count()
                >= 2
        );
        assert!(bs.iter().any(|(_, k)| *k == BoundaryKind::Sentence));
    }

    #[test]
    fn short_line_never_cuts() {
        let mut c = DraftCutter::new();
        restart(&mut c, 0.0);
        let t = "我们下周一再讨论这个预算吧";
        assert_eq!(c.decide(input(t, 3.0, 0.0, 0.0)), None);
    }

    #[test]
    fn clause_cut_after_24_chars() {
        let mut c = DraftCutter::new();
        restart(&mut c, 0.0);
        // 24 字（纯字母/汉字计数）后有一个逗号；边界要先被看到（0.4s 前）。
        let t = "我们下周一开会讨论预算和增长计划，然后决定下一步的";
        c.observe(t, 2.0);
        let cut = c.decide(CutInput {
            text: t,
            fed_s: 3.0,
            volatile_start_s: 0.0,
            last_cut_through_s: 0.0,
            silence_s: 0.0,
            pause: None,
            terminator_s: None,
            changed_at_s: 2.0,
            now_s: 3.0,
            force: false,
        });
        let cut = cut.expect("clause cut");
        assert_eq!(cut.reason, "clause");
        assert!((cut.at_s - 2.0).abs() < 1e-6, "{cut:?}");
    }

    #[test]
    fn sentence_cut_wins_over_clause() {
        let mut c = DraftCutter::new();
        restart(&mut c, 0.0);
        let t = "我们下周一开会讨论预算和增长计划，然后再决定下一步怎么做。好";
        c.observe(t, 3.0);
        let cut = c
            .decide(CutInput {
                text: t,
                fed_s: 4.0,
                volatile_start_s: 0.0,
                last_cut_through_s: 0.0,
                silence_s: 0.0,
                pause: None,
                terminator_s: Some(3.2),
                changed_at_s: 3.0,
                now_s: 4.0,
                force: false,
            })
            .expect("sentence cut");
        assert_eq!(cut.reason, "sentence");
        assert!((cut.at_s - 3.2).abs() < 1e-6);
    }

    #[test]
    fn quiet_threshold_is_015_after_8s() {
        let mut c = DraftCutter::new();
        restart(&mut c, 0.0);
        let t = "我们下周一开会讨论预算和增长计划然后再决定下一步怎么做";
        c.observe(t, 2.0);
        let mut i = input(t, 9.0, 0.0, 0.16);
        i.changed_at_s = 8.6;
        let cut = c.decide(i).expect("quiet cut");
        assert_eq!(cut.reason, "quiet");
        assert!((cut.at_s - 9.0).abs() < 1e-6);
    }

    #[test]
    fn stall_cuts_after_1_2s_without_new_words() {
        let mut c = DraftCutter::new();
        restart(&mut c, 0.0);
        let t = "我们今天下午在会议室讨论明年三个季度的市场推广预算安排";
        c.observe(t, 2.0);
        let mut i = input(t, 3.3, 0.0, 0.0);
        i.changed_at_s = 2.0;
        let cut = c.decide(i).expect("stalled cut");
        assert_eq!(cut.reason, "stalled");
    }

    #[test]
    fn cap_cuts_between_words_and_prefers_clause() {
        let mut c = DraftCutter::new();
        restart(&mut c, 0.0);
        let t = "我们下周一开会讨论预算和增长计划然后再决定下一步怎么做以及后续的安排和负责人都要说清楚包括每个季度的目标和检查方式以及复盘时间安排";
        assert!(size(t) >= 60);
        c.observe(t, 3.0);
        let cut = c
            .decide(CutInput {
                text: t,
                fed_s: 4.0,
                volatile_start_s: 0.0,
                last_cut_through_s: 0.0,
                silence_s: 0.0,
                pause: None,
                terminator_s: None,
                changed_at_s: 3.0,
                now_s: 4.0,
                force: false,
            })
            .expect("cap cut");
        assert!(matches!(cut.reason, "word" | "clause"), "{cut:?}");
        assert!(cut.at_s > 3.0 - 1e-6, "{cut:?}");
    }

    #[test]
    fn force_cuts_at_a_word_boundary_even_when_not_yet_long() {
        // 卡 20：段到硬上限仍无静音——文本不足 24 字也必须切，且切在词边界（不切词中）。
        let mut c = DraftCutter::new();
        restart(&mut c, 0.0);
        let t = "我们今天下午在会议室讨论预算安排"; // 16 字（<24），词边界落点含 12
        assert_eq!(size(t), 16);
        c.observe(t, 1.2);
        let mut i = input(t, 3.0, 0.0, 0.0);
        i.force = true;
        let cut = c.decide(i).expect("到上限应强制切");
        assert_eq!(cut.reason, "forced");
        assert!(
            (cut.at_s - 1.2).abs() < 1e-6,
            "切点应落在已见词边界：{cut:?}"
        );
        // 切点之后仍有余段（不是整句），且头部至少 min_head（12 个汉字）。
        assert!(cut.at_s < i.now_s, "必须是段内切点而非整句：{cut:?}");
    }

    #[test]
    fn force_without_an_eligible_boundary_falls_back_to_none() {
        // 只剩一个不足 min_head 的头段：强制也不切（交给 Segmenter 的 VAD 兜底），绝不切在词中。
        let mut c = DraftCutter::new();
        restart(&mut c, 0.0);
        let t = "我们今天下午在讨论"; // 9 字 < min_head 12，且所有边界头段都 < 12
        c.observe(t, 1.2);
        let mut i = input(t, 3.0, 0.0, 0.0);
        i.force = true;
        assert_eq!(c.decide(i), None);
    }

    #[test]
    fn cooldown_blocks_second_cut_within_2s() {
        let mut c = DraftCutter::new();
        restart(&mut c, 0.0);
        let t = "我们下周一开会讨论预算和增长计划然后再决定下一步怎么做";
        c.observe(t, 2.0);
        let mut i = input(t, 3.0, 0.0, 0.5);
        assert!(c.decide(i).is_some());
        i.text = "我们下周一开会讨论预算和增长计划然后再决定下一步怎么做以及后续安排";
        c.observe(i.text, 3.1);
        i.now_s = 3.2;
        i.fed_s = 3.2;
        assert!(c.decide(i).is_none());
    }

    #[test]
    fn restart_clears_boundaries_but_keeps_last_cut() {
        let mut c = DraftCutter::new();
        restart(&mut c, 0.0);
        let t = "我们下周一开会讨论预算和增长计划然后再决定下一步怎么做";
        c.observe(t, 2.0);
        let i = input(t, 3.0, 0.0, 0.5);
        assert!(c.decide(i).is_some());
        let last = c.last_cut_s();
        restart(&mut c, 3.0);
        assert_eq!(c.last_cut_s(), last);
        assert!(c.boundaries.is_empty());
    }

    #[test]
    fn pause_shorter_than_needed_does_not_cut() {
        // Cicada `c.pause.length >= needed`：VAD 微降（0.1s < 0.3s）不是停顿，不得在降中点切。
        let mut c = DraftCutter::new();
        restart(&mut c, 0.0);
        let t = "我们今天下午在会议室讨论明年三个季度的市场推广预算安排";
        let mut i = input(t, 3.0, 0.0, 0.0);
        i.pause = Some((0.1, 3.0, 2.95));
        assert_eq!(c.decide(i), None, "微降不是停顿，不能切在词中间");
    }

    #[test]
    fn clause_threshold_follows_the_text_not_a_configured_language() {
        // 纯英文 22 词：按文本判 en → clauseFrom=20，逗号处可切；若错用 zh（24）则整句不切。
        let mut c = DraftCutter::new();
        restart(&mut c, 0.0);
        let t = "one two three four five six seven eight nine ten eleven twelve, thirteen fourteen fifteen sixteen seventeen eighteen nineteen twenty twentyone twentytwo";
        assert_eq!(t.split_whitespace().count(), 22);
        c.observe(t, 2.0);
        let mut i = input(t, 3.0, 0.0, 0.0);
        i.terminator_s = None;
        let cut = c.decide(i).expect("英文 22 词应可从句切");
        assert_eq!(cut.reason, "clause");
    }

    #[test]
    fn chinese_clause_threshold_is_24_without_a_language_config() {
        let mut c = DraftCutter::new();
        restart(&mut c, 0.0);
        let t = "我们今天下午在会议室讨论明年三个季度的预算，然后继续安排后续工作";
        assert!(size(t) >= 24);
        c.observe(t, 2.0);
        let cut = c.decide(input(t, 3.0, 0.0, 0.0)).expect("中文 24 字起从句");
        assert_eq!(cut.reason, "clause");
    }

    #[test]
    fn chinese_word_boundaries_are_words_not_characters() {
        let bs = boundaries_for("我们下周一开会讨论预算");
        let at = |p: usize| bs.iter().find(|(i, _)| *i == p).map(|(_, k)| *k);
        assert_eq!(at(1), None, "“我们”是整词，词内不是切点");
        assert_eq!(at(2), Some(BoundaryKind::Word), "“下周一”起");
    }

    #[test]
    fn connective_must_start_on_a_word_boundary_and_runs_count_once() {
        let bs = boundaries_for("大家注意因为如果预算不够我们就暂停这个项目再讨论下一步的安排。");
        let at = |p: usize| bs.iter().find(|(i, _)| *i == p).map(|(_, k)| *k);
        // 「因为如果」是连续两个连接词：只有第一个起句（Cicada 同条）。
        assert_eq!(at(4), Some(BoundaryKind::Clause));
        assert_eq!(at(6), Some(BoundaryKind::Word), "第二个连接词只剩词间边界");
    }

    #[test]
    fn observe_rebuilds_boundaries_instead_of_keeping_stale_ones() {
        let mut c = DraftCutter::new();
        restart(&mut c, 0.0);
        let with_comma = "我们今天下午在会议室讨论明年三个季度的预算，然后继续";
        let without = "我们今天下午在会议室讨论明年三个季度的预算的然后继续";
        c.observe(with_comma, 2.0);
        assert!(c.boundaries.iter().any(|b| b.kind == BoundaryKind::Clause));
        c.observe(without, 3.0);
        let expected = boundaries_for(without);
        assert_eq!(c.boundaries.len(), expected.len());
        assert!(c
            .boundaries
            .iter()
            .all(|b| expected.contains(&(b.at, b.kind))));
    }

    #[test]
    fn connective_inside_a_longer_word_is_not_a_clause() {
        // “所以然”是一个词：连接词必须整词落在词边界上（HeardText 同条），不能见字就切。
        let bs = boundaries_for("这是所以然的说法，后面继续讨论预算安排");
        let at = |p: usize| bs.iter().find(|(i, _)| *i == p).map(|(_, k)| *k);
        assert_ne!(at(2), Some(BoundaryKind::Clause));
    }
}
