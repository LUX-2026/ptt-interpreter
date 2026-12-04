//! 外放串音检测（T-0032 ⑥，audio-pipeline §13）。
//!
//! 场景：对方的声音从扬声器漏进我方麦克风，我方“发言”识别出的其实是对方刚说的话。
//! 判定：我方麦克风识别文本与最近 `WINDOW_MS`（5s）内的对方（旁听）文本相似度高 → 命中，
//! 状态机把该句转为**强制确认**（`RiskReason::CrossTalk`），并提示戴耳机。
//!
//! 只在内存里保存最近几条文本，`Debug` 不输出内容；不写日志。
//! 阈值 `SIMILARITY_THRESHOLD=0.6` 与 audio-pipeline §5 的回灌丢弃阈值一致，同为初值，待 M0 语料扫参。

use std::collections::VecDeque;

/// 参与比较的对方文本窗口（ms）。
pub const WINDOW_MS: u64 = 5_000;
/// 命中阈值（归一化编辑相似度或包含关系）。
pub const SIMILARITY_THRESHOLD: f64 = 0.6;
/// 归一化后短于此长度的文本不参与（避免“好的/ok”之类误命中）。
pub const MIN_CHARS: usize = 4;
/// 包含关系要求的最短片段（归一化字符数）。
const MIN_CONTAIN_CHARS: usize = 6;
const MAX_ENTRIES: usize = 16;
/// 单条文本参与比较的上限（编辑距离 O(n·m)）。
const MAX_CHARS: usize = 300;

/// 命中结果。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CrossTalkHit {
    pub similarity: f64,
    /// 命中的对方文本距今多久（ms）。
    pub age_ms: u64,
}

/// 最近对方文本窗口。
#[derive(Default)]
pub struct PeerTextWindow {
    entries: VecDeque<(u64, Vec<char>)>,
}

impl std::fmt::Debug for PeerTextWindow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PeerTextWindow({} entries)", self.entries.len())
    }
}

/// 只留字母数字并转小写：忽略标点、空白、大小写。
fn normalize(text: &str) -> Vec<char> {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .take(MAX_CHARS)
        .collect()
}

fn contains(hay: &[char], needle: &[char]) -> bool {
    !needle.is_empty() && hay.windows(needle.len()).any(|w| w == needle)
}

fn similarity_chars(a: &[char], b: &[char]) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    // 麦克风只拾到对方半句（或我方话里夹着对方的话）：较短串完整出现在较长串里。
    if short.len() >= MIN_CONTAIN_CHARS && contains(long, short) {
        return 1.0;
    }
    // strsim 的 levenshtein 按 char 计编辑距离；文本已限长（MAX_CHARS），拼回 String 的开销可忽略。
    let (sa, sb): (String, String) = (a.iter().collect(), b.iter().collect());
    1.0 - strsim::levenshtein(&sa, &sb) as f64 / long.len() as f64
}

/// 两段文本的相似度（0..=1），忽略标点/大小写。
pub fn similarity(a: &str, b: &str) -> f64 {
    similarity_chars(&normalize(a), &normalize(b))
}

impl PeerTextWindow {
    pub fn new() -> Self {
        Self::default()
    }

    fn prune(&mut self, now_ms: u64) {
        while self
            .entries
            .front()
            .is_some_and(|(t, _)| now_ms.saturating_sub(*t) > WINDOW_MS)
        {
            self.entries.pop_front();
        }
    }

    /// 记录一条对方（旁听）文本。过短的不记。
    pub fn record(&mut self, now_ms: u64, text: &str) {
        let n = normalize(text);
        if n.len() < MIN_CHARS {
            return;
        }
        self.prune(now_ms);
        if self.entries.len() >= MAX_ENTRIES {
            self.entries.pop_front();
        }
        self.entries.push_back((now_ms, n));
    }

    /// 检查我方麦克风识别文本是否像对方刚说的话。取窗口内相似度最高的一条。
    pub fn check(&mut self, now_ms: u64, mic_text: &str) -> Option<CrossTalkHit> {
        self.prune(now_ms);
        let m = normalize(mic_text);
        if m.len() < MIN_CHARS {
            return None;
        }
        self.entries
            .iter()
            .map(|(t, p)| (similarity_chars(&m, p), now_ms.saturating_sub(*t)))
            .filter(|(s, _)| *s >= SIMILARITY_THRESHOLD)
            .max_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(similarity, age_ms)| CrossTalkHit { similarity, age_ms })
    }

    /// 会话结束/隐私清除。
    pub fn clear(&mut self) {
        self.entries.clear();
    }
}
