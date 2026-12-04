//! 合成前文本清理 + 数字归一化 + 分块（spec/audio-pipeline.md §7.1「文本归一化/切句」、state-machine「TTS 分块」）。
//!
//! 取消粒度=一块，所以块不能太大；首块优先低延迟（尽早在 ≥`first_min_units` 处的标点切开）。
//! 长度用“单位”计：CJK 字符 2 单位、其它 1 单位（汉字约 4 字/秒、英文约 15 字符/秒，单位近似等时长）。
//! 纯函数，不依赖语言注册表：数字读法风格由调用方传入（`ReadingStyle`）。

use crate::numeric_norm::{normalize, ReadingStyle};

/// 分块参数。首块上限按 Kokoro int8 真机首包延迟标定（N-1124，见 README.md「已知限制」）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChunkConfig {
    /// 首块至少这么长才允许在标点处提前切开（避免首块只有一两个词、后块赶不上）。
    pub first_min_units: usize,
    /// 首块上限（N-1124：24 单位≈12 汉字；24 与 18 单位实测持平，取满足「首块 ≤24」的最大值。见 README.md「已知限制」）。
    pub first_max_units: usize,
    /// 后续块上限（N-1132）：只约束首块之后，**不再取首块实际单位数**——首块为低延迟可能早切到标点
    /// （英文无标点时常只有 ~18 单位），若拿它当全局上限会把整句切碎、块边界静音叠加。
    /// 取 N-1062 之前的默认值 48（≈24 汉字）。
    pub later_max_units: usize,
    /// 其余块上限（spec 原文“单句 >200 字符再切”按单位折算为 120 单位≈60 汉字）。
    pub max_units: usize,
    /// 后续块低于该值时并入相邻句（避免 “OK.” 单独一块）。
    pub min_units: usize,
}

impl Default for ChunkConfig {
    fn default() -> Self {
        Self {
            first_min_units: 16,
            first_max_units: 24,
            later_max_units: 48,
            max_units: 120,
            min_units: 10,
        }
    }
}

/// 分块选项。
#[derive(Debug, Clone)]
pub struct ChunkOptions {
    pub cfg: ChunkConfig,
    pub style: ReadingStyle,
    /// 对应 `audio.normalize_numbers`。
    pub normalize_numbers: bool,
}

impl ChunkOptions {
    pub fn new(style: ReadingStyle) -> Self {
        Self {
            cfg: ChunkConfig::default(),
            style,
            normalize_numbers: true,
        }
    }
}

/// 一块待合成文本。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextChunk {
    pub index: usize,
    pub text: String,
    pub is_first: bool,
    pub is_last: bool,
}

fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x2E80..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF)
}

fn unit(c: char) -> usize {
    if is_cjk(c) {
        2
    } else {
        1
    }
}

fn units_of(s: &str) -> usize {
    s.chars().map(unit).sum()
}

fn is_emoji(c: char) -> bool {
    matches!(c as u32,
        0x1F000..=0x1FAFF | 0x2600..=0x27BF | 0xFE00..=0xFE0F | 0x200D | 0x20E3)
}

/// 去行首的 markdown 标记：标题 `#`（1~6 个且其后是空白才算，`#1 priority` 保留）、引用 `>`、列表点 `•`。
fn strip_line_marker(line: &str) -> &str {
    let line = line.trim_start_matches(['>', '•']).trim_start();
    let hashes = line.chars().take_while(|c| *c == '#').count();
    if (1..=6).contains(&hashes) {
        let rest = line.get(hashes..).unwrap_or("");
        if rest.chars().next().is_some_and(char::is_whitespace) {
            return rest.trim();
        }
    }
    line.trim()
}

/// 清理：去 markdown 符号与 emoji，折叠空白（换行保留为单个 `\n`，作为句边界）。
/// 括号内注释（spec §7.1 提到）不在此处删除：会静默丢内容，留待 app 层按需处理（见 docs/pitfalls.md）。
pub fn clean_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for line in s.lines() {
        let line = strip_line_marker(line);
        let mut buf = String::new();
        let mut last_space = true;
        let mut it = line.chars().peekable();
        while let Some(c) = it.next() {
            // `~` 仅成对（`~~删除线~~`）才是 markdown；单个 `~` 是“到”（10~20），保留。
            if c == '~' && it.peek() == Some(&'~') {
                it.next();
                continue;
            }
            if matches!(c, '*' | '`') || is_emoji(c) {
                continue;
            }
            if c.is_whitespace() {
                if !last_space {
                    buf.push(' ');
                }
                last_space = true;
            } else {
                buf.push(c);
                last_space = false;
            }
        }
        let buf = buf.trim();
        if buf.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(buf);
    }
    out
}

const ABBREVS: [&str; 10] = [
    "mr", "mrs", "ms", "dr", "prof", "vs", "e.g", "i.e", "inc", "ltd",
];

fn is_digit_at(cs: &[char], i: Option<usize>) -> bool {
    i.and_then(|i| cs.get(i)).is_some_and(char::is_ascii_digit)
}

/// `cs[i]` 是否句末标点（强边界）。
fn is_strong(cs: &[char], i: usize) -> bool {
    match cs.get(i).copied().unwrap_or(' ') {
        '。' | '！' | '？' | '!' | '?' | '；' | ';' | '\n' | '…' => true,
        '.' => {
            let next_ok = cs.get(i + 1).is_none_or(|n| n.is_whitespace());
            if !next_ok {
                return false;
            }
            // 缩写：取点前连续的字母/点，小写后查表。
            let mut j = i;
            while j > 0
                && cs
                    .get(j - 1)
                    .is_some_and(|c| c.is_ascii_alphabetic() || *c == '.')
            {
                j -= 1;
            }
            let word: String = cs
                .get(j..i)
                .unwrap_or(&[])
                .iter()
                .collect::<String>()
                .to_ascii_lowercase()
                .trim_matches('.')
                .to_string();
            !ABBREVS.contains(&word.as_str())
        }
        _ => false,
    }
}

/// 弱边界（逗号类）。数字之间的 `,`/`:`（`3,500`、`3:30`）不算。
fn is_weak(cs: &[char], i: usize) -> bool {
    match cs.get(i).copied().unwrap_or(' ') {
        '，' | '、' | '：' | '—' | '–' => true,
        ',' | ':' => !(is_digit_at(cs, i.checked_sub(1)) && is_digit_at(cs, Some(i + 1))),
        _ => false,
    }
}

/// 先按句末标点切成句（保留标点；连续标点与收尾引号/括号并入本句），丢弃不含可读字符的句。
fn split_sentences(text: &str) -> Vec<String> {
    let cs: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut i = 0;
    while let Some(&ci) = cs.get(i) {
        cur.push(ci);
        if is_strong(&cs, i) {
            while let Some(&nx) = cs.get(i + 1).filter(|nx| {
                matches!(
                    **nx,
                    '"' | '\''
                        | '”'
                        | '’'
                        | '」'
                        | '』'
                        | '）'
                        | ')'
                        | '!'
                        | '?'
                        | '！'
                        | '？'
                        | '…'
                ) || (**nx == '.' && cs.get(i + 2).is_none_or(|n| n.is_whitespace()))
            }) {
                i += 1;
                cur.push(nx);
            }
            push_sentence(&mut out, &mut cur);
        }
        i += 1;
    }
    push_sentence(&mut out, &mut cur);
    out
}

fn push_sentence(out: &mut Vec<String>, cur: &mut String) {
    let t = cur.trim();
    if t.chars().any(char::is_alphanumeric) {
        out.push(t.to_string());
    }
    cur.clear();
}

/// 在 `cs` 里找**软切点**（弱标点或空白），返回要取走的字符数（>0）；没有就返回 `None`。
/// `limit` 为单位上限；`early_min=Some(m)` 时**只对弱标点**优先取累计单位 ≥m 的最早候选（首块低延迟，
/// 只按“标点”早切——空格早切会把首块切得过短，块长非增后整句被切碎）；空白一律取上限内最晚候选。
fn soft_cut(cs: &[char], limit: usize, early_min: Option<usize>) -> Option<usize> {
    let mut acc = 0usize;
    let mut weak: Vec<(usize, usize)> = Vec::new(); // (取走字符数, 累计单位)
    let mut space: Vec<(usize, usize)> = Vec::new();
    for (i, &c) in cs.iter().enumerate() {
        let u = unit(c);
        if acc + u > limit {
            break;
        }
        acc += u;
        if is_weak(cs, i) {
            weak.push((i + 1, acc));
        } else if c.is_whitespace() {
            space.push((i, acc)); // 空白前切，空白被丢弃
        }
    }
    let early = early_min.and_then(|m| weak.iter().find(|(n, a)| *n > 0 && *a >= m));
    let pick = |v: &[(usize, usize)]| v.last().map(|(n, _)| *n);
    early
        .map(|(n, _)| *n)
        .or_else(|| pick(&weak))
        .or_else(|| pick(&space))
        .filter(|n| *n > 0)
}

/// `cs` 在 `limit` 单位内能取走的字符数（硬切上限）。
fn hard_bound(cs: &[char], limit: usize) -> usize {
    let mut acc = 0usize;
    let mut hard = 0usize;
    for (i, &c) in cs.iter().enumerate() {
        let u = unit(c);
        if acc + u > limit {
            break;
        }
        acc += u;
        hard = i + 1;
    }
    hard
}

/// 首块在无软切点时，向后多看这么多单位找弱标点（N-1124）：宁可首块略超 24 单位，
/// 也不在中文词内硬切（如「…第一件事 / 情，…」）。只在首块生效。
const FIRST_WEAK_LOOKAHEAD_UNITS: usize = 6;

/// 首块切点：优先 `limit` 内软切；没有软切点时，若 `limit` 后 `FIRST_WEAK_LOOKAHEAD_UNITS`
/// 单位内出现弱标点，则延伸到该标点（切点最多 `limit + lookahead` 单位），避免词内硬切。
fn find_first_cut(cs: &[char], limit: usize, early_min: usize) -> usize {
    if let Some(n) = soft_cut(cs, limit, Some(early_min)) {
        return n;
    }
    let mut acc = 0usize;
    for (i, &c) in cs.iter().enumerate() {
        acc += unit(c);
        if acc > limit + FIRST_WEAK_LOOKAHEAD_UNITS {
            break;
        }
        if acc > limit && is_weak(cs, i) {
            return i + 1;
        }
    }
    hard_bound(cs, limit).max(1)
}

/// 在 `cs` 里找切点，返回要取走的字符数（≥1）。优先弱标点，其次空白，最后硬切。
fn find_cut(cs: &[char], limit: usize, early_min: Option<usize>) -> usize {
    soft_cut(cs, limit, early_min).unwrap_or_else(|| hard_bound(cs, limit).max(1))
}

/// 把一句切成每段 ≤ `limit` 单位；`first` 给出时，头一段用 `(first_max, first_min)` 规则，
/// 且切点后余量 < `min_units` 时不切（整句作首块，见 N-1141）。
fn split_long(
    sentence: &str,
    limit: usize,
    first: Option<(usize, usize)>,
    min_units: usize,
) -> Vec<String> {
    let mut rest: Vec<char> = sentence.chars().collect();
    let mut out = Vec::new();
    let mut head = first;
    while !rest.is_empty() {
        let lim = head.map_or(limit, |(m, _)| m);
        if rest.iter().map(|c| unit(*c)).sum::<usize>() <= lim {
            out.push(rest.iter().collect::<String>());
            break;
        }
        let n = match head {
            Some((_, early_min)) => find_first_cut(&rest, lim, early_min),
            None => find_cut(&rest, lim, None),
        }
        .min(rest.len());
        // N-1141：首块切点之后余量 < min_units 时不切——整句作首块（上限 first_max+min_units-1 单位），
        // 避免 3–5 个汉字的尾块单独合成、句内韵律重置（Kokoro 每块自带首尾韵律）。
        if head.is_some() {
            let tail_units: usize = rest
                .get(n..)
                .unwrap_or(&[])
                .iter()
                .skip_while(|c| c.is_whitespace())
                .map(|c| unit(*c))
                .sum();
            if tail_units < min_units {
                out.push(rest.iter().collect::<String>());
                break;
            }
        }
        let piece: String = rest.get(..n).unwrap_or(&[]).iter().collect();
        rest = rest.get(n..).unwrap_or(&[]).to_vec();
        while rest.first().is_some_and(|c| c.is_whitespace()) {
            rest.remove(0);
        }
        let piece = piece.trim().to_string();
        if !piece.is_empty() {
            out.push(piece);
        }
        head = None;
    }
    out
}

fn join(a: &mut String, b: &str) {
    let need_space = a
        .chars()
        .last()
        .is_some_and(|c| !is_cjk(c) && !c.is_whitespace())
        && b.chars().next().is_some_and(|c| !is_cjk(c));
    if need_space {
        a.push(' ');
    }
    a.push_str(b);
}

/// 纯切块（不做归一化）。空文本或无可读字符返回空。
pub fn split_chunks(text: &str, cfg: &ChunkConfig) -> Vec<String> {
    let cfg = ChunkConfig {
        first_min_units: cfg.first_min_units,
        first_max_units: cfg.first_max_units.max(cfg.first_min_units).max(2),
        later_max_units: cfg.later_max_units.max(2),
        max_units: cfg.max_units.max(cfg.later_max_units).max(2),
        min_units: cfg.min_units,
    };
    let mut parts: Vec<String> = Vec::new();
    for (si, s) in split_sentences(text).iter().enumerate() {
        if si == 0 {
            parts.extend(split_long(
                s,
                cfg.max_units,
                Some((cfg.first_max_units, cfg.first_min_units)),
                cfg.min_units,
            ));
        } else {
            parts.extend(split_long(s, cfg.max_units, None, cfg.min_units));
        }
    }
    // 打包：首块攒到 ≥first_min（≤first_max），其余攒到 ≥min（≤max）。
    let mut out: Vec<String> = Vec::new();
    let mut it = parts.into_iter().peekable();
    while let Some(first) = it.next() {
        let (lo, hi) = if out.is_empty() {
            (cfg.first_min_units, cfg.first_max_units)
        } else {
            (cfg.min_units, cfg.max_units)
        };
        let mut cur = first;
        while units_of(&cur) < lo {
            match it.peek() {
                Some(n) if units_of(&cur) + units_of(n) <= hi => {
                    let n = it.next().unwrap_or_default();
                    join(&mut cur, &n);
                }
                _ => break,
            }
        }
        out.push(cur);
    }
    // 末块过短且能并入前一块则并入（首块除外：它的短由低延迟需要决定）。
    if out.len() >= 3 {
        let last_u = out.last().map_or(0, |s| units_of(s));
        let prev_u = out
            .len()
            .checked_sub(2)
            .and_then(|i| out.get(i))
            .map_or(0, |s| units_of(s));
        if last_u < cfg.min_units && prev_u + last_u <= cfg.max_units {
            let last = out.pop().unwrap_or_default();
            if let Some(p) = out.last_mut() {
                join(p, &last);
            }
        }
    }
    cap_later(out, cfg.later_max_units)
}

/// 首块之后的每块不超过 `later_max_units`（N-1062 的「块长非增」在 N-1132 改为显式后续上限）：
/// 本地引擎整块合成，后续块过大、合成赶不上播放会欠载；而拿**首块实际单位数**当上限（旧实现）
/// 会让首块早切到的 18 单位变成全局上限，长句被切碎、每个块边界多出一份 Kokoro 首尾静音。
/// 首块仍只受 `first_max_units`（+弱标点前瞻）约束，二者解耦。见 spec/audio-pipeline/02 §7.1。
/// 只在弱标点/空白处切；找不到软切点时保留原块（宁可偶发超出，也不硬切坏数字/单词）。
fn cap_later(out: Vec<String>, limit: usize) -> Vec<String> {
    let mut capped = Vec::with_capacity(out.len());
    for (i, c) in out.into_iter().enumerate() {
        if i == 0 || units_of(&c) <= limit {
            capped.push(c);
        } else {
            capped.extend(split_soft(&c, limit));
        }
    }
    capped
}

/// 该块文本是否以句末标点收尾（N-1132：块边界静音修剪只作用于非句末边界，句间停顿保留）。
/// 忽略收尾的引号/括号与空白；`Dr.`/`e.g.` 这类缩写不算句末。
pub fn is_sentence_end(s: &str) -> bool {
    let cs: Vec<char> = s.chars().collect();
    let mut end = cs.len();
    while end > 0 {
        let c = cs.get(end - 1).copied().unwrap_or(' ');
        if c.is_whitespace() || matches!(c, '"' | '\'' | '”' | '’' | '」' | '』' | '）' | ')')
        {
            end -= 1;
        } else {
            break;
        }
    }
    if end == 0 {
        return false;
    }
    let last = cs.get(end - 1).copied().unwrap_or(' ');
    match last {
        '。' | '！' | '？' | '!' | '?' | '；' | ';' | '…' => true,
        '.' => is_strong(&cs[..end], end - 1),
        _ => false,
    }
}

/// 把 `s` 按 ≤`limit` 单位切开：优先软切点；没有软切点时只在**不会切坏数字/英文词/标点归属**处硬切
/// （两侧都不是 ASCII 字母/数字、数字分隔符或中文标点），否则整段返回（宁可略超也不切出孤立标点）。
fn split_soft(s: &str, limit: usize) -> Vec<String> {
    fn protected(c: char) -> bool {
        c.is_ascii_alphanumeric()
            || matches!(
                c,
                ',' | '.'
                    | ':'
                    | '%'
                    | '_'
                    | '-'
                    | '/'
                    | '。'
                    | '，'
                    | '、'
                    | '；'
                    | '：'
                    | '！'
                    | '？'
                    | '…'
            )
    }
    let mut rest: Vec<char> = s.chars().collect();
    let mut out = Vec::new();
    while rest.iter().map(|c| unit(*c)).sum::<usize>() > limit {
        let n = match soft_cut(&rest, limit, None) {
            Some(n) => n,
            None => {
                let n = hard_bound(&rest, limit);
                let safe = n > 0
                    && n < rest.len()
                    && !rest.get(n - 1).is_some_and(|c| protected(*c))
                    && !rest.get(n).is_some_and(|c| protected(*c));
                if !safe {
                    break;
                }
                n
            }
        };
        let piece: String = rest.get(..n).unwrap_or(&[]).iter().collect();
        rest = rest.get(n..).unwrap_or(&[]).to_vec();
        while rest.first().is_some_and(|c| c.is_whitespace()) {
            rest.remove(0);
        }
        let piece = piece.trim().to_string();
        if !piece.is_empty() {
            out.push(piece);
        }
    }
    let tail = rest.iter().collect::<String>().trim().to_string();
    if !tail.is_empty() {
        out.push(tail);
    }
    out
}

/// 完整流程：清理 → 数字读法归一化（`audio.normalize_numbers`）→ 分块。
/// 数字归一化先于切块：日期/金额可能跨标点，改写后再切才不会在数字中间断开。
pub fn plan_chunks(text: &str, opts: &ChunkOptions) -> Vec<TextChunk> {
    let cleaned = clean_text(text);
    let spoken = if opts.normalize_numbers {
        normalize(&cleaned, opts.style)
    } else {
        cleaned
    };
    let pieces = split_chunks(&spoken, &opts.cfg);
    let n = pieces.len();
    pieces
        .into_iter()
        .enumerate()
        .map(|(index, text)| TextChunk {
            index,
            text,
            is_first: index == 0,
            is_last: index + 1 == n,
        })
        .collect()
}
