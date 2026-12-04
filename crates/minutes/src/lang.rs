//! 语种不符检测：只提示，绝不自动切换（ADR-0009 §5）。
//!
//! 解读（待确认，见方案对照清单）：把转写文本的文字系（CJK / 拉丁）与期望语言所属文字系比较，
//! 连续 N 段不符触发一次提示。无法判断的段（数字、符号、过短）不计入也不打断计数。

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Script {
    Cjk,
    Latin,
}

fn is_cjk(c: char) -> bool {
    matches!(c as u32, 0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xAC00..=0xD7AF)
}

/// 主导文字系；有效字符 <4 个返回 None。
pub fn dominant_script(text: &str) -> Option<Script> {
    let (mut cjk, mut latin) = (0usize, 0usize);
    for c in text.chars() {
        if is_cjk(c) {
            cjk += 1;
        } else if c.is_ascii_alphabetic() {
            latin += 1;
        }
    }
    if cjk + latin < 4 {
        None
    } else if cjk >= latin {
        Some(Script::Cjk)
    } else {
        Some(Script::Latin)
    }
}

/// 自动语言判定的最低加权样本量：CJK 记 1、拉丁字母记 0.5（与 `ptt-langid` 的信息密度口径一致）。
/// 低于它视为样本不足，回退用户设定（N-1118）。
pub const AUTO_MIN_SAMPLE: f32 = 20.0;
/// 自动语言判定的主导占比下限；低于它视为中英各半，回退用户设定（与 `ptt_langid::DOMINANT` 同口径）。
pub const AUTO_DOMINANT_SHARE: f32 = 0.6;

/// 按输入文本累计的语种构成（只为自动判定服务；不保存文本，不写日志）。
///
/// 实现 crate 之间不得互相依赖（ADR-0012），故不直接调用 `ptt-langid`；这里复用本 crate 已有的
/// 文字系口径（CJK / 拉丁字母），对送入纪要的定稿句做加权累计，再由 `resolved` 按样本量与主导占比裁决。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct LangTally {
    zh: f32,
    en: f32,
}

impl LangTally {
    /// 喂一段送入纪要的定稿句：CJK 记 1、拉丁字母记 0.5（英文单词字母多、信息密度低于汉字）。
    pub fn observe(&mut self, text: &str) {
        let mut cjk = 0usize;
        let mut latin = 0usize;
        for c in text.chars() {
            if is_cjk(c) {
                cjk += 1;
            } else if c.is_alphabetic() {
                latin += 1;
            }
        }
        self.zh += cjk as f32;
        self.en += latin as f32 * 0.5;
    }

    /// 自动判定的语言代码（`zh`/`en`）；样本不足或势均力敌返回 `None`（调用方回退用户设定）。
    pub fn resolved(&self) -> Option<&'static str> {
        let total = self.zh + self.en;
        if total < AUTO_MIN_SAMPLE {
            return None;
        }
        let share = if self.zh >= self.en {
            self.zh / total
        } else {
            self.en / total
        };
        if share < AUTO_DOMINANT_SHARE {
            return None;
        }
        Some(if self.zh >= self.en { "zh" } else { "en" })
    }
}

/// 语言代码所属文字系（zh/ja/ko → CJK，其余按拉丁处理；未知代码返回拉丁）。
pub fn script_of_lang(code: &str) -> Script {
    let base = code
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    match base.as_str() {
        "zh" | "ja" | "ko" => Script::Cjk,
        _ => Script::Latin,
    }
}

#[derive(Debug, Clone)]
pub struct LangGuard {
    expected: Script,
    n: u32,
    streak: u32,
    warned: bool,
}

impl LangGuard {
    pub fn new(expected_lang: &str, n: u32) -> Self {
        Self {
            expected: script_of_lang(expected_lang),
            n: n.max(1),
            streak: 0,
            warned: false,
        }
    }

    /// 喂一段转写；返回 true 表示“本次达到连续 N 段不符，应提示一次”（之后不再重复，直到恢复一致）。
    pub fn observe(&mut self, text: &str) -> bool {
        let Some(s) = dominant_script(text) else {
            return false;
        };
        if s == self.expected {
            self.streak = 0;
            self.warned = false;
            return false;
        }
        self.streak += 1;
        if self.streak >= self.n && !self.warned {
            self.warned = true;
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_detects_chinese_dominant() {
        let mut t = LangTally::default();
        t.observe("我们下周一开会讨论预算和排期");
        t.observe("然后把接口联调的时间定下来");
        assert_eq!(t.resolved(), Some("zh"));
    }

    #[test]
    fn auto_detects_english_dominant() {
        let mut t = LangTally::default();
        t.observe("Let's review the budget next Monday morning.");
        t.observe("Please send the report to the whole team before the meeting.");
        assert_eq!(t.resolved(), Some("en"));
    }

    #[test]
    fn auto_falls_back_when_balanced() {
        let mut t = LangTally::default();
        t.observe("我们今天讨论项目排期和交付时间");
        t.observe("We will discuss the project schedule");
        assert!(t.zh + t.en >= AUTO_MIN_SAMPLE, "样本足够，回退是因为各半");
        assert_eq!(t.resolved(), None);
    }

    #[test]
    fn auto_falls_back_when_sample_too_small() {
        let mut t = LangTally::default();
        t.observe("我们下周开会");
        assert_eq!(t.resolved(), None);
        t.observe("");
        t.observe("123 ... 456");
        assert_eq!(t.resolved(), None);
    }

    #[test]
    fn warns_once_after_n_consecutive_and_resets() {
        let mut g = LangGuard::new("zh", 3);
        assert!(!g.observe("let's ship it on friday"));
        assert!(!g.observe("the budget looks fine"));
        assert!(g.observe("we need another review"));
        assert!(!g.observe("and one more sentence"), "不重复提示");
        assert!(!g.observe("好的我们继续讨论下一项"));
        assert!(!g.observe("let's ship it on friday"));
        assert!(!g.observe("the budget looks fine"));
        assert!(g.observe("we need another review"), "恢复一致后可再次提示");
    }

    #[test]
    fn short_or_symbol_segments_ignored() {
        let mut g = LangGuard::new("zh", 2);
        assert!(!g.observe("ok"));
        assert!(!g.observe("12345"));
        assert!(!g.observe("good morning all"));
        assert!(g.observe("good afternoon all"));
    }
}
