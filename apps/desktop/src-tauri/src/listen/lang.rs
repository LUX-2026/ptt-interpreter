//! 旁听语种判定（兜底）：引擎不报语种时按文字系粗分，只分 CJK 与拉丁。
//!
//! 局限（git 历史 E 节「语种检测只分文字系」）：英/法等拉丁语系互相区分不开——期望语言本身是拉丁系
//! 且文本主导文字系为拉丁时，直接回报“与期望一致”，不会误报。日/韩与中文也不区分（统一报期望语言或 `zh`）。
//! 想真正区分需接 ASR 语种检测或语言检测库（须按 C16 评估）。

use ptt_core::Lang;

fn is_cjk(c: char) -> bool {
    matches!(c as u32, 0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xAC00..=0xD7AF)
}

fn base(l: &Lang) -> String {
    l.0.split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn is_cjk_lang(code: &str) -> bool {
    matches!(code, "zh" | "ja" | "ko")
}

/// 按主导文字系给出语种；有效字符（CJK + ASCII 字母）不足 4 个返回 `None`（不下结论）。
/// 文字系与期望语言同属一系时返回期望语言本身；否则 CJK→`zh`、拉丁→`en`。
pub fn detect_by_script(text: &str, expected: &Lang) -> Option<Lang> {
    let (mut cjk, mut latin) = (0usize, 0usize);
    for c in text.chars() {
        if is_cjk(c) {
            cjk += 1;
        } else if c.is_ascii_alphabetic() {
            latin += 1;
        }
    }
    if cjk + latin < 4 {
        return None;
    }
    let text_cjk = cjk >= latin;
    let exp = base(expected);
    if text_cjk == is_cjk_lang(&exp) {
        return Some(expected.clone());
    }
    Some(Lang::new(if text_cjk { "zh" } else { "en" }))
}

/// 逐句判语种（V2-15，`lang.per_sentence`）：用语种统计模型（lingua，仅 zh/en）判这一句的主语种；
/// 判不出（太短/势均力敌/不是 zh/en）返回 `None`，由调用方退回引擎报的语种/文字系兜底。
pub fn detect_sentence(text: &str) -> Option<Lang> {
    ptt_langid::detect(text)
        .primary()
        .map(|t| Lang::new(t.code()))
}

/// 逐句判语种（09c）：引擎内置标签（SenseVoice `language=auto` 的 `lang`）优先，标签缺失/占位时回退
/// [`detect_sentence`]。`<|zh/en|>` 这类混说标签只提供“混说”事实，主导仍由文本判定；标签明确是不支持的语言
/// （`<|ja|>`/`<|ko|>`…）时不给 zh/en 结论（返回 `None`），不硬映射。
pub fn detect_sentence_labeled(text: &str, raw_label: Option<&str>) -> Option<Lang> {
    ptt_langid::detect_with_label(text, raw_label)
        .primary()
        .map(|t| Lang::new(t.code()))
}

/// 标签 → 语种（只认单一支持语种；混说/占位/不支持 → `None`）。用于“引擎 auto 但没开逐句判语种”时给语种提示。
pub fn lang_from_label(raw_label: Option<&str>) -> Option<Lang> {
    match raw_label.and_then(ptt_langid::parse_label) {
        Some(ptt_langid::Label::Pure(t)) => Some(Lang::new(t.code())),
        _ => None,
    }
}

/// 旁听这一句是否**不必翻译**（已经是我的语言）。`peer` = 对方语言（原文），`mine` = 我的语言（译文）。
/// `keep_source` 的判不准句也原样显示；`drop` 对旁听按 `ask` 处理（丢对方的话风险太大，照常翻译）。
pub fn skip_translation(
    text: &str,
    peer: &Lang,
    mine: &Lang,
    uncertain: crate::speak::lang_dir::Uncertain,
) -> bool {
    skip_translation_labeled(text, None, peer, mine, uncertain)
}

/// 同 [`skip_translation`]，多一个引擎内置标签（09c）：标签优先，缺标签时行为与原函数一致。
pub fn skip_translation_labeled(
    text: &str,
    raw_label: Option<&str>,
    peer: &Lang,
    mine: &Lang,
    uncertain: crate::speak::lang_dir::Uncertain,
) -> bool {
    use crate::speak::lang_dir::{decide_text_labeled, Decision, Uncertain};
    let u = if uncertain == Uncertain::Drop {
        Uncertain::Ask
    } else {
        uncertain
    };
    // 以“对方语言”为说话语言、“我的语言”为目标：Passthrough = 这句已是我的语言（或 keep_source 的判不准句）。
    decide_text_labeled(text, raw_label, peer, mine, u) == Decision::Passthrough
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_script_keeps_expected_language() {
        assert_eq!(
            detect_by_script("hello everyone", &Lang::new("fr")),
            Some(Lang::new("fr"))
        );
        assert_eq!(
            detect_by_script("大家好今天开会", &Lang::new("ja")),
            Some(Lang::new("ja"))
        );
    }

    #[test]
    fn different_script_reports_zh_or_en() {
        assert_eq!(
            detect_by_script("大家好今天开会", &Lang::new("en")),
            Some(Lang::new("zh"))
        );
        assert_eq!(
            detect_by_script("hello everyone", &Lang::new("zh")),
            Some(Lang::new("en"))
        );
    }

    #[test]
    fn sentence_lang_uses_the_statistical_model() {
        assert_eq!(
            detect_sentence("我们下周一开会讨论预算"),
            Some(Lang::new("zh"))
        );
        assert_eq!(
            detect_sentence("Let's review the budget next Monday"),
            Some(Lang::new("en"))
        );
        assert_eq!(detect_sentence("a"), None);
    }

    #[test]
    fn peer_speaking_my_language_skips_translation() {
        use crate::speak::lang_dir::Uncertain::{Ask, Drop, KeepSource};
        let (peer, mine) = (Lang::new("en"), Lang::new("zh"));
        // 对方（英文会议）夹了一句中文：已是我的语言，不翻
        assert!(skip_translation(
            "好的，我们下周再讨论这个方案",
            &peer,
            &mine,
            Ask
        ));
        // 英文照常翻
        assert!(!skip_translation(
            "Let's discuss it next week",
            &peer,
            &mine,
            Ask
        ));
        // 中英混说：翻
        assert!(!skip_translation(
            "我们把这个 service 部署到 Kubernetes 集群上然后看一下 latency",
            &peer,
            &mine,
            Ask
        ));
        // 判不准：ask 翻；keep_source 原样；drop 对旁听按 ask（翻）
        assert!(!skip_translation("好", &peer, &mine, Ask));
        assert!(skip_translation("好", &peer, &mine, KeepSource));
        assert!(!skip_translation("好", &peer, &mine, Drop));
    }

    #[test]
    fn too_short_or_symbols_are_inconclusive() {
        assert_eq!(detect_by_script("ok", &Lang::new("zh")), None);
        assert_eq!(detect_by_script("123 ... 456", &Lang::new("zh")), None);
    }

    #[test]
    fn engine_label_wins_over_the_text_model() {
        // 短句/术语多的句子：文本判定可能给不出结论，标签直接定。
        assert_eq!(
            detect_sentence_labeled("OK", Some("<|en|>")),
            Some(Lang::new("en"))
        );
        assert_eq!(
            detect_sentence_labeled("Kubernetes", Some("<|zh|>")),
            Some(Lang::new("zh"))
        );
        // 混说标签：标签只给“混说”，主导交文本判定。
        assert_eq!(
            detect_sentence_labeled(
                "我们把这个 service 部署到 Kubernetes 集群上然后看一下 latency",
                Some("<|zh/en|>")
            ),
            Some(Lang::new("zh"))
        );
        // 占位标签 = 没有标签。
        assert_eq!(
            detect_sentence_labeled("我们下周一开会讨论预算", Some("<|nospeech|>")),
            detect_sentence("我们下周一开会讨论预算")
        );
        // 不支持的语言：不给 zh/en 结论（不硬映射）。
        assert_eq!(
            detect_sentence_labeled("これはテストです", Some("<|ja|>")),
            None
        );
        assert_eq!(lang_from_label(Some("<|ja|>")), None);
        assert_eq!(lang_from_label(Some("<|yue|>")), Some(Lang::new("zh")));
        assert_eq!(lang_from_label(Some("<|zh/en|>")), None);
        assert_eq!(lang_from_label(None), None);
    }

    #[test]
    fn labeled_skip_translation_follows_the_label() {
        use crate::speak::lang_dir::Uncertain::Ask;
        let (peer, mine) = (Lang::new("en"), Lang::new("zh"));
        // 英文会议里的一句英文：标签说英文 = 对方语言 → 照常翻。
        assert!(!skip_translation_labeled(
            "Let's discuss it next week",
            Some("<|en|>"),
            &peer,
            &mine,
            Ask
        ));
        // 标签说中文 = 我的语言 → 不翻（文本判定在短句上给不出结论时也成立）。
        assert!(skip_translation_labeled(
            "好",
            Some("<|zh|>"),
            &peer,
            &mine,
            Ask
        ));
        // 没有标签：与原行为一致。
        assert_eq!(
            skip_translation_labeled("好", None, &peer, &mine, Ask),
            skip_translation("好", &peer, &mine, Ask)
        );
        // 日语：既不是我的语言也不是对方语言 → 照常翻（不因标签原样发出）。
        assert!(!skip_translation_labeled(
            "これはテストです",
            Some("<|ja|>"),
            &peer,
            &mine,
            Ask
        ));
    }
}
