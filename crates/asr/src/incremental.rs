//! 增量分句：移植 parrots（MIT）`incremental.rs` 的三条规则并加 15s 窗口强切（R-01）。
//! 规则：有标点且其后还有内容 → 提交到该标点；停顿 ≥ pause_s 且有效字 ≥ min_chars → 整段提交；
//! 未提交音频 ≥ max_window_s → 强切提交（优先取稳定前缀，否则整段）。

use crate::hypothesis::{tokenize, HypothesisBuffer};

#[derive(Debug, Clone)]
pub struct IncrementalConfig {
    pub pause_s: f32,
    pub min_chars: usize,
    pub max_window_s: f32,
}

impl Default for IncrementalConfig {
    fn default() -> Self {
        Self {
            pause_s: 0.4,
            min_chars: 6,
            max_window_s: 15.0,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SessionUpdate {
    /// 本次提交的完整句子（可能多句）。
    pub commits: Vec<String>,
    /// 已稳定、尚未成句的前缀。
    pub stable: String,
    /// 尚不稳定的尾部。
    pub tentative: String,
    /// 本次提交含强切。
    pub forced: bool,
}

pub struct DraftSession {
    cfg: IncrementalConfig,
    buf: HypothesisBuffer,
}

const ENDERS: [char; 6] = ['。', '！', '？', '.', '!', '?'];

fn effective_chars(s: &str) -> usize {
    s.chars().filter(|c| c.is_alphanumeric()).count()
}

/// 第一个句末标点之后仍有有效内容时，返回切点（含标点的字节位置）。
fn punct_split(text: &str) -> Option<usize> {
    let mut prev: Option<char> = None;
    let mut it = text.char_indices().peekable();
    while let Some((i, c)) = it.next() {
        let is_end = ENDERS.contains(&c)
            && (c != '.'
                // ASCII '.'：须后接空白，且前一字符不是数字（版本号/小数）
                || (it.peek().is_some_and(|(_, n)| n.is_whitespace())
                    && !prev.is_some_and(|p| p.is_ascii_digit())));
        if is_end {
            let end = i + c.len_utf8();
            if effective_chars(&text[end..]) > 0 && effective_chars(&text[..i]) > 0 {
                return Some(end);
            }
        }
        prev = Some(c);
    }
    None
}

impl DraftSession {
    pub fn new(cfg: IncrementalConfig) -> Self {
        Self {
            cfg,
            buf: HypothesisBuffer::new(),
        }
    }

    /// 输入对“未提交音频”的最新整段假设；`audio_s` 为未提交音频时长，`silence_s` 为其尾部静音时长。
    pub fn on_hypothesis(&mut self, text: &str, audio_s: f32, silence_s: f32) -> SessionUpdate {
        let mut up = SessionUpdate::default();
        let mut text = text.to_string();
        // 标点提交（可能连续多句）
        while let Some(end) = punct_split(&text) {
            up.commits.push(text[..end].trim().to_string());
            text = text[end..].trim_start().to_string();
        }
        if !up.commits.is_empty() {
            self.buf.restart_with(&text);
            return self.finish(up, &text);
        }
        if silence_s >= self.cfg.pause_s && effective_chars(&text) >= self.cfg.min_chars {
            up.commits.push(text.trim().to_string());
            self.buf.restart_with("");
            return self.finish(up, "");
        }
        if audio_s >= self.cfg.max_window_s && effective_chars(&text) > 0 {
            up.forced = true;
            up.commits.push(text.trim().to_string());
            self.buf.restart_with("");
            return self.finish(up, "");
        }
        self.buf.insert(&text);
        self.buf.flush();
        self.finish(up, &text)
    }

    fn finish(&self, mut up: SessionUpdate, text: &str) -> SessionUpdate {
        if up.commits.is_empty() {
            up.stable = self.buf.committed_text();
            up.tentative = self.buf.tentative();
        } else {
            up.stable = String::new();
            up.tentative = text.to_string();
        }
        up
    }

    /// 流结束：把剩余假设（若有）作为最后一句。
    pub fn finalize(&mut self, last_text: &str) -> Option<String> {
        self.buf.restart_with("");
        let t = last_text.trim();
        (!tokenize(t).is_empty()).then(|| t.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s() -> DraftSession {
        DraftSession::new(IncrementalConfig::default())
    }

    #[test]
    fn punct_commits_only_when_followed_by_content() {
        let mut d = s();
        let u = d.on_hypothesis("今天天气很好。", 3.0, 0.0);
        assert!(u.commits.is_empty()); // 标点后无内容，不提交
        let u = d.on_hypothesis("今天天气很好。我们出去", 4.0, 0.0);
        assert_eq!(u.commits, ["今天天气很好。"]);
        assert_eq!(u.tentative, "我们出去");
    }

    #[test]
    fn ascii_dot_needs_space_after_and_non_digit_before() {
        let mut d = s();
        assert!(d.on_hypothesis("版本3.5很好", 2.0, 0.0).commits.is_empty());
        assert!(d.on_hypothesis("v3. 5很好", 2.0, 0.0).commits.is_empty());
        let u = d.on_hypothesis("It works. Next one", 3.0, 0.0);
        assert_eq!(u.commits, ["It works."]);
    }

    #[test]
    fn long_stable_prefix_reported_without_duplication() {
        let mut d = s();
        let mut last = SessionUpdate::default();
        for t in [
            "一二三四五六七",
            "一二三四五六七八九",
            "一二三四五六七八九十",
            "一二三四五六七八九十甲乙",
            "一二三四五六七八九十甲乙丙",
        ] {
            last = d.on_hypothesis(t, 2.0, 0.0);
        }
        assert_eq!(last.stable, "一二三四五六七八九十甲乙");
        assert_eq!(last.tentative, "丙");
    }

    #[test]
    fn multiple_sentences_commit_together() {
        let mut d = s();
        let u = d.on_hypothesis("你好。再见！明天", 5.0, 0.0);
        assert_eq!(u.commits, ["你好。", "再见！"]);
    }

    #[test]
    fn pause_commit_needs_min_chars() {
        let mut d = s();
        assert!(d.on_hypothesis("好的", 1.0, 0.6).commits.is_empty());
        let u = d.on_hypothesis("我们今天开会讨论", 2.0, 0.5);
        assert_eq!(u.commits, ["我们今天开会讨论"]);
        assert!(!u.forced);
    }

    #[test]
    fn window_force_cut_at_15s() {
        let mut d = s();
        let u = d.on_hypothesis("一直在说话没有标点", 15.0, 0.0);
        assert!(u.forced);
        assert_eq!(u.commits.len(), 1);
        assert!(d.on_hypothesis("", 15.0, 0.0).commits.is_empty());
    }

    #[test]
    fn stable_prefix_reported_between_commits() {
        let mut d = s();
        d.on_hypothesis("今天天气", 1.0, 0.0);
        let u = d.on_hypothesis("今天天气不错", 1.5, 0.0);
        assert_eq!(u.stable, "今天天气");
        assert_eq!(u.tentative, "不错");
        assert_eq!(d.finalize("今天天气不错 ").as_deref(), Some("今天天气不错"));
        assert_eq!(d.finalize("  "), None);
    }
}
