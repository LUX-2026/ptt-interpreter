//! HypothesisBuffer：移植自 ufal/whisper_streaming（MIT）。
//! 相邻两次假设的最长公共前缀视为已稳定并提交；insert 先剥离作为前缀出现的已提交文本，其余情形再用 1–5 token n-gram 与已提交尾部去重。
//! 差异：中文按字切分，英文按空格词；无词级时间戳，仅比较 token 序列。

/// 切分：CJK 字符各为一个 token；其他按空白分词；空白丢弃。
pub fn tokenize(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for c in text.chars() {
        if c.is_whitespace() {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
        } else if is_cjk(c) {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            out.push(c.to_string());
        } else {
            cur.push(c);
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn is_cjk(c: char) -> bool {
    matches!(c as u32, 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x3040..=0x30FF | 0xAC00..=0xD7AF)
        || matches!(c, '，' | '。' | '！' | '？' | '、' | '；' | '：')
}

/// 把 token 渲染回文本：仅两个相邻非 CJK token 之间加空格。
pub fn join_tokens(tokens: &[String]) -> String {
    let mut s = String::new();
    let mut prev_wide = true;
    for t in tokens {
        let wide = t.chars().next().is_some_and(is_cjk);
        if !s.is_empty() && !wide && !prev_wide {
            s.push(' ');
        }
        s.push_str(t);
        prev_wide = wide;
    }
    s
}

#[derive(Debug, Default)]
pub struct HypothesisBuffer {
    committed: Vec<String>,
    /// 上一次假设中尚未提交的部分。
    buffer: Vec<String>,
    /// 本次 insert 的新假设（去重后）。
    new: Vec<String>,
}

impl HypothesisBuffer {
    pub fn new() -> Self {
        Self::default()
    }

    /// 插入新一轮完整假设（针对“未提交音频”的识别结果）。
    pub fn insert(&mut self, text: &str) {
        let mut new = tokenize(text);
        let c = self.committed.len();
        if c > 0 && new.len() >= c && new[..c] == self.committed[..] {
            // 整句假设以已提交文本为前缀（DraftSession 的常态）：整体剥掉已提交部分
            new.drain(..c);
        } else {
            // 否则（新假设只覆盖未提交音频，或已提交部分被改写）：
            // 仅对 committed 尾部与新假设头部的重叠做 1–5 token n-gram 去重
            let max_n = 5.min(new.len()).min(c);
            for n in (1..=max_n).rev() {
                if self.committed[c - n..] == new[..n] {
                    new.drain(..n);
                    break;
                }
            }
        }
        self.new = new;
    }

    /// 取新旧假设最长公共前缀作为稳定部分并提交，返回本次新提交的文本。
    pub fn flush(&mut self) -> String {
        let n = self
            .buffer
            .iter()
            .zip(&self.new)
            .take_while(|(a, b)| a == b)
            .count();
        let commit: Vec<String> = self.new.drain(..n).collect();
        self.committed.extend(commit.iter().cloned());
        self.buffer = std::mem::take(&mut self.new);
        join_tokens(&commit)
    }

    /// 尚未稳定的尾部（草稿）。
    pub fn tentative(&self) -> String {
        join_tokens(&self.buffer)
    }

    pub fn committed_text(&self) -> String {
        join_tokens(&self.committed)
    }

    /// 句子已被外部提交（标点/停顿/强切）：清空已提交历史，`remainder` 作为新的待稳定假设。
    pub fn restart_with(&mut self, remainder: &str) {
        self.committed.clear();
        self.buffer = tokenize(remainder);
        self.new.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokenize_cjk_by_char_and_english_by_word() {
        assert_eq!(
            tokenize("你好 hello world我"),
            ["你", "好", "hello", "world", "我"]
        );
        assert_eq!(
            tokenize("你好hello 世界"),
            ["你", "好", "hello", "世", "界"]
        );
        assert_eq!(
            join_tokens(&tokenize("你好 hello world 世界")),
            "你好hello world世界"
        );
    }

    #[test]
    fn stable_prefix_chinese_by_char() {
        let mut h = HypothesisBuffer::new();
        h.insert("今天天");
        assert_eq!(h.flush(), ""); // 首轮无历史
        h.insert("今天天气不");
        assert_eq!(h.flush(), "今天天");
        assert_eq!(h.tentative(), "气不");
        h.insert("今天天气很好");
        // 上轮 buffer=气不，本轮去重后新假设="气很好"→前缀"气"稳定
        assert_eq!(h.flush(), "气");
        assert_eq!(h.committed_text(), "今天天气");
    }

    #[test]
    fn rewrite_unstable_tail_not_committed() {
        let mut h = HypothesisBuffer::new();
        h.insert("我们去北京");
        h.flush();
        h.insert("我们去背景");
        assert_eq!(h.flush(), "我们去");
        assert_eq!(h.tentative(), "背景");
    }

    #[test]
    fn english_words_and_ngram_dedup() {
        let mut h = HypothesisBuffer::new();
        h.insert("the quick brown");
        h.flush();
        h.insert("the quick brown fox");
        assert_eq!(h.flush(), "the quick brown");
        // 新假设重复了已提交尾部 "quick brown"
        h.insert("quick brown fox jumps");
        assert_eq!(h.flush(), "fox");
        assert_eq!(h.committed_text(), "the quick brown fox");
    }

    #[test]
    fn long_committed_prefix_not_duplicated() {
        let mut h = HypothesisBuffer::new();
        for t in [
            "一二三四五六七八",
            "一二三四五六七八九",
            "一二三四五六七八九十",
            "一二三四五六七八九十甲",
            "一二三四五六七八九十甲乙",
        ] {
            h.insert(t);
            h.flush();
        }
        assert_eq!(h.committed_text(), "一二三四五六七八九十甲");
        assert_eq!(h.tentative(), "乙");
    }

    #[test]
    fn legit_repeated_tokens_kept() {
        let mut h = HypothesisBuffer::new();
        for t in ["好好学习", "好好学习天天", "好好学习天天向上"] {
            h.insert(t);
            h.flush();
        }
        assert_eq!(h.committed_text(), "好好学习天天");
        let mut h = HypothesisBuffer::new();
        for t in ["the the cat", "the the cat sat", "the the cat sat down"] {
            h.insert(t);
            h.flush();
        }
        assert_eq!(h.committed_text(), "the the cat sat");
    }

    #[test]
    fn restart_and_empty_input_safe() {
        let mut h = HypothesisBuffer::new();
        h.insert("");
        assert_eq!(h.flush(), "");
        h.insert("你好吗");
        h.flush();
        h.restart_with("吗");
        assert_eq!(h.committed_text(), "");
        assert_eq!(h.tentative(), "吗");
    }
}
