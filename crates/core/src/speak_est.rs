//! 译文朗读时长估算（V2-5 确认窗“本句预计 N 秒”）。纯函数，无 IO；只是估算，不是合成实测。
//!
//! 口径（spec/ipc/15「确认窗后端填充」）：CJK 字符按 4.5 字/秒、拉丁词按 2.6 词/秒、数字按 3 字符/秒累加，
//! 再除以语速倍率，保留 0.1 秒；标点与空白不计时。

/// 语速倍率的合法范围（与 `voice.speed` 一致）。
pub const RATE_MIN: f64 = 0.7;
pub const RATE_MAX: f64 = 1.5;

const CJK_CPS: f64 = 4.5;
const WORD_WPS: f64 = 2.6;
const DIGIT_CPS: f64 = 3.0;

fn is_cjk(c: char) -> bool {
    matches!(c,
        '\u{3040}'..='\u{30FF}' // 假名
        | '\u{3400}'..='\u{4DBF}'
        | '\u{4E00}'..='\u{9FFF}'
        | '\u{AC00}'..='\u{D7AF}' // 谚文
        | '\u{F900}'..='\u{FAFF}'
    )
}

/// 估算朗读 `text` 所需秒数；`rate` 非有限数按 1.0、超出范围夹到 `[RATE_MIN, RATE_MAX]`。空文本返回 0。
pub fn est_speak_seconds(text: &str, rate: f64) -> f64 {
    let rate = if rate.is_finite() {
        rate.clamp(RATE_MIN, RATE_MAX)
    } else {
        1.0
    };
    let (mut cjk, mut digits, mut words) = (0u32, 0u32, 0u32);
    let mut in_word = false;
    for c in text.chars() {
        if is_cjk(c) {
            cjk += 1;
            in_word = false;
        } else if c.is_ascii_digit() {
            digits += 1;
            in_word = false;
        } else if c.is_alphabetic() {
            if !in_word {
                words += 1;
            }
            in_word = true;
        } else if c == '\'' || c == '\u{2019}' {
            // 缩写里的撇号不切词（don't）
        } else {
            in_word = false;
        }
    }
    let secs =
        f64::from(cjk) / CJK_CPS + f64::from(words) / WORD_WPS + f64::from(digits) / DIGIT_CPS;
    ((secs / rate) * 10.0).round() / 10.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_punctuation_only_cost_nothing() {
        assert_eq!(est_speak_seconds("", 1.0), 0.0);
        assert_eq!(est_speak_seconds("  ，。！ ", 1.0), 0.0);
    }

    #[test]
    fn cjk_counts_characters() {
        // 9 个汉字 / 4.5 = 2.0 秒
        assert_eq!(est_speak_seconds("今天下午三点开会吧", 1.0), 2.0);
    }

    #[test]
    fn latin_counts_words_and_keeps_apostrophes() {
        // 13 个词 / 2.6 = 5.0 秒；“don't”算一个词
        let t = "we don't know when the meeting will start but please join us soon";
        assert_eq!(est_speak_seconds(t, 1.0), 5.0);
    }

    #[test]
    fn digits_count_per_character() {
        assert_eq!(est_speak_seconds("123456", 1.0), 2.0);
    }

    #[test]
    fn rate_scales_inversely_and_is_clamped() {
        let base = est_speak_seconds("今天下午三点开会吧", 1.0);
        assert!(est_speak_seconds("今天下午三点开会吧", 1.5) < base);
        assert!(est_speak_seconds("今天下午三点开会吧", 0.7) > base);
        // 越界/非有限数按边界或 1.0 处理，不 panic
        assert_eq!(
            est_speak_seconds("今天下午三点开会吧", 99.0),
            est_speak_seconds("今天下午三点开会吧", RATE_MAX)
        );
        assert_eq!(est_speak_seconds("今天下午三点开会吧", f64::NAN), base);
    }
}
