//! CER/WER（编辑距离），用于 golden 回归。比较前去除标点与空白并统一大小写。

fn norm_chars(s: &str) -> Vec<char> {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// 字错误率（参考为空时：假设也为空则 0，否则 1）。
pub fn cer(reference: &str, hypothesis: &str) -> f32 {
    let (r, h) = (norm_chars(reference), norm_chars(hypothesis));
    if r.is_empty() {
        return if h.is_empty() { 0.0 } else { 1.0 };
    }
    strsim::generic_levenshtein(&r, &h) as f32 / r.len() as f32
}

/// 词错误率：按空白分词，去标点、小写；CJK 请用 [`cer`]。
pub fn wer(reference: &str, hypothesis: &str) -> f32 {
    let w = |s: &str| -> Vec<String> {
        s.split_whitespace()
            .map(|t| {
                t.chars()
                    .filter(|c| c.is_alphanumeric())
                    .flat_map(char::to_lowercase)
                    .collect::<String>()
            })
            .filter(|t| !t.is_empty())
            .collect()
    };
    let (r, h) = (w(reference), w(hypothesis));
    if r.is_empty() {
        return if h.is_empty() { 0.0 } else { 1.0 };
    }
    strsim::generic_levenshtein(&r, &h) as f32 / r.len() as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cer_wer_basic() {
        assert_eq!(cer("今天天气好。", "今天天气好"), 0.0);
        assert!((cer("今天天气", "今天天汽") - 0.25).abs() < 1e-6);
        assert_eq!(cer("", ""), 0.0);
        assert_eq!(cer("", "a"), 1.0);
        assert!((wer("The cat sat", "the cat sit") - 1.0 / 3.0).abs() < 1e-6);
    }
}
