//! 字符 3-gram Jaccard 相似度（自写，不引入依赖）。

use std::collections::HashSet;

fn grams(s: &str) -> HashSet<String> {
    let chars: Vec<char> = s
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect();
    let mut set = HashSet::new();
    if chars.is_empty() {
        return set;
    }
    if chars.len() < 3 {
        set.insert(chars.iter().collect());
        return set;
    }
    for w in chars.windows(3) {
        set.insert(w.iter().collect());
    }
    set
}

/// 忽略大小写、空白与标点；两边都无有效字符返回 0。
pub fn jaccard3(a: &str, b: &str) -> f64 {
    let (ga, gb) = (grams(a), grams(b));
    if ga.is_empty() || gb.is_empty() {
        return 0.0;
    }
    let inter = ga.intersection(&gb).count() as f64;
    let union = (ga.len() + gb.len()) as f64 - inter;
    inter / union
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_and_disjoint() {
        assert!((jaccard3("下周三发布新版本", "下周三发布新版本") - 1.0).abs() < 1e-9);
        assert!(jaccard3("下周三发布新版本", "预算需要重新评估") < 0.1);
        assert_eq!(jaccard3("", "abc"), 0.0);
    }

    #[test]
    fn ignores_case_and_punct_and_short() {
        assert!((jaccard3("Ship v2, Friday!", "ship v2 friday") - 1.0).abs() < 1e-9);
        assert!((jaccard3("ab", "AB") - 1.0).abs() < 1e-9);
    }

    #[test]
    fn near_duplicate_over_threshold() {
        assert!(
            jaccard3(
                "张三负责在周五前完成接口联调",
                "张三负责在周五前完成接口联调工作"
            ) >= 0.6
        );
    }
}
