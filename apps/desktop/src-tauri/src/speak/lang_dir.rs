//! 发言逐句判方向（V2-15 / G38，`lang.per_sentence=true`；规则见 spec/audio-pipeline/01 §2e）。
//!
//! 一句话识别完后判它说的是“我的语言”还是“目标语言”：
//! - 是目标语言（例：`lang.mine=zh`、`lang.peer=en`，用户直接说了英文）→ **原样发出，不调翻译**（省一次 LLM、译文不会被改坏）；
//! - 是我的语言、或中英混说（以我的语言为主 / 以目标语言为主但夹了我的语言的词）→ 照常翻译（LLM 处理混说）；
//! - 判不准（字母太少、两边势均力敌）→ 按 `lang.uncertain`：`ask` 照常翻译并给一次轻提示（`lang_hint`）、
//!   `keep_source` 原样发出、`drop` 丢弃本句（只对识别后的话筒句生效；键入发言/连续监听不丢）。
//!
//! 语种判定用 `ptt-langid`（lingua，仅 zh/en）。`mine`/`peer` 里有一边不是 zh/en 时没法用统计模型分，退回文字系粗判
//! （`ptt_core::classify_sentence`，同文字系语对仍分不出，登记在 git 历史）。

use ptt_core::{classify_sentence, Lang, SentenceLang};
use ptt_langid::{Tongue, Verdict};

/// `lang.uncertain`：判不准语种时怎么办。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Uncertain {
    /// 照常翻译并提示一次（默认）。
    #[default]
    Ask,
    /// 保留原文：原样发出，不翻译。
    KeepSource,
    /// 丢弃本句。
    Drop,
}

impl Uncertain {
    /// 未知值按默认 `ask`。
    pub fn parse(s: &str) -> Self {
        match s {
            "keep_source" => Self::KeepSource,
            "drop" => Self::Drop,
            _ => Self::Ask,
        }
    }
}

/// 判定结果：这一句怎么处理。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// 照常翻译。
    Translate,
    /// 照常翻译，并提示一次“没认准语种”。
    TranslateAndHint,
    /// 已是目标语言（或 `keep_source`）：原样发出，不翻译。
    Passthrough,
    /// 丢弃本句。
    Drop,
}

/// 按语种判定结果与 `lang.uncertain` 决定处理方式（纯函数，表驱动测试）。
pub fn decide_from(
    verdict: Verdict,
    mine: Tongue,
    target: Tongue,
    uncertain: Uncertain,
) -> Decision {
    if mine == target {
        return Decision::Translate; // 同语种：无法也无需分方向
    }
    match verdict {
        // 整句基本是目标语言 → 原样发出。
        Verdict::Pure(t) if t == target => Decision::Passthrough,
        // 我的语言为主，或混说（含“目标语言为主夹了几个我的语言词”）→ 交给 LLM 翻译。
        Verdict::Pure(_) | Verdict::Mixed { .. } => Decision::Translate,
        // 明确是当前不支持的语言（日/韩/法…，只剩引擎标签能给这个结论）：既不是我的语言也不是目标语言 → 照常翻译，
        // 绝不因为“不是我的语言”就原样发出。
        Verdict::Other => Decision::Translate,
        Verdict::Unsure => match uncertain {
            Uncertain::Ask => Decision::TranslateAndHint,
            Uncertain::KeepSource => Decision::Passthrough,
            Uncertain::Drop => Decision::Drop,
        },
    }
}

/// 判一句话（识别后的原文）。`mine`/`target` 是 `lang.mine`/`lang.peer`。
pub fn decide_text(text: &str, mine: &Lang, target: &Lang, uncertain: Uncertain) -> Decision {
    decide_text_labeled(text, None, mine, target, uncertain)
}

/// 同 [`decide_text`]，多一个引擎内置标签（SenseVoice `language=auto` 的 `lang`，09c）：标签优先，
/// 缺标签/占位标签时行为与原函数一致。`mine`/`target` 有一边不是 zh/en 时仍退回文字系粗判（标签帮不上这个语对）。
pub fn decide_text_labeled(
    text: &str,
    raw_label: Option<&str>,
    mine: &Lang,
    target: &Lang,
    uncertain: Uncertain,
) -> Decision {
    match (Tongue::from_code(&mine.0), Tongue::from_code(&target.0)) {
        (Some(m), Some(t)) => decide_from(
            ptt_langid::detect_with_label(text, raw_label),
            m,
            t,
            uncertain,
        ),
        // 有一边不是 zh/en：统计模型帮不上，退回文字系粗判。
        _ => match classify_sentence(text, mine, target) {
            SentenceLang::Target => Decision::Passthrough,
            SentenceLang::Mine => Decision::Translate,
            SentenceLang::Uncertain => match uncertain {
                Uncertain::Ask => Decision::TranslateAndHint,
                Uncertain::KeepSource => Decision::Passthrough,
                Uncertain::Drop => Decision::Drop,
            },
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Decision::{Drop, Passthrough, Translate, TranslateAndHint};
    use Tongue::{En, Zh};

    fn d(text: &str, mine: &str, peer: &str, u: Uncertain) -> Decision {
        decide_text(text, &Lang::new(mine), &Lang::new(peer), u)
    }

    #[test]
    fn table_driven_direction_for_zh_to_en() {
        let pure_zh = Verdict::Pure(Zh);
        let pure_en = Verdict::Pure(En);
        let mixed_zh = Verdict::Mixed {
            dominant: Zh,
            other_ratio: 0.3,
        };
        let mixed_en = Verdict::Mixed {
            dominant: En,
            other_ratio: 0.3,
        };
        for (v, u, want) in [
            (pure_zh, Uncertain::Ask, Translate),
            (pure_en, Uncertain::Ask, Passthrough),
            (mixed_zh, Uncertain::Ask, Translate),
            // 英文为主夹了中文词：交给 LLM（原样发出会把中文词读成中文）。
            (mixed_en, Uncertain::Ask, Translate),
            (Verdict::Unsure, Uncertain::Ask, TranslateAndHint),
            (Verdict::Unsure, Uncertain::KeepSource, Passthrough),
            (Verdict::Unsure, Uncertain::Drop, Drop),
            (pure_en, Uncertain::Drop, Passthrough),
        ] {
            assert_eq!(decide_from(v, Zh, En, u), want, "{v:?} {u:?}");
        }
        // 反向（mine=en, peer=zh）对称。
        assert_eq!(decide_from(pure_zh, En, Zh, Uncertain::Ask), Passthrough);
        assert_eq!(decide_from(pure_en, En, Zh, Uncertain::Ask), Translate);
        // 同语种：不分方向。
        assert_eq!(decide_from(pure_en, En, En, Uncertain::Drop), Translate);
    }

    #[test]
    fn real_sentences_end_to_end() {
        let a = Uncertain::Ask;
        assert_eq!(d("我们下周一开会讨论预算", "zh", "en", a), Translate);
        assert_eq!(
            d("Let's review the budget next Monday.", "zh", "en", a),
            Passthrough
        );
        // 中英混说：中文夹术语 → 翻译
        assert_eq!(
            d(
                "我们把这个 service 部署到 Kubernetes 集群上然后看一下 latency",
                "zh",
                "en",
                a
            ),
            Translate
        );
        // 区域变体码
        assert_eq!(
            d("How are you doing today", "zh-CN", "en-US", a),
            Passthrough
        );
        // 太短
        assert_eq!(d("a", "zh", "en", Uncertain::Drop), Drop);
        assert_eq!(d("", "zh", "en", Uncertain::KeepSource), Passthrough);
    }

    #[test]
    fn non_zh_en_pairs_fall_back_to_script_rule() {
        // ja→en：文字系可分（假名 vs 拉丁）
        assert_eq!(
            d("Please send me the file today", "ja", "en", Uncertain::Ask),
            Passthrough
        );
        assert_eq!(
            d("ファイルを送ってください", "ja", "en", Uncertain::Ask),
            Translate
        );
        // fr→en：同文字系，分不出 → 照常翻译（不旁路）
        assert_eq!(
            d("Bonjour tout le monde", "fr", "en", Uncertain::Ask),
            Translate
        );
    }

    #[test]
    fn uncertain_parse() {
        assert_eq!(Uncertain::parse("drop"), Uncertain::Drop);
        assert_eq!(Uncertain::parse("keep_source"), Uncertain::KeepSource);
        assert_eq!(Uncertain::parse("ask"), Uncertain::Ask);
        assert_eq!(Uncertain::parse("x"), Uncertain::Ask);
    }

    #[test]
    fn other_language_is_translated_not_passed_through() {
        // 只可能来自引擎标签：日/韩… 既不是我的语言也不是目标语言 → 照常翻；`drop` 也不丢（标签已确定不是判不准）。
        for u in [Uncertain::Ask, Uncertain::KeepSource, Uncertain::Drop] {
            assert_eq!(decide_from(Verdict::Other, Zh, En, u), Translate, "{u:?}");
        }
    }

    #[test]
    fn engine_label_decides_the_direction() {
        let a = Uncertain::Ask;
        let d = |text: &str, label: Option<&str>| {
            decide_text_labeled(text, label, &Lang::new("zh"), &Lang::new("en"), a)
        };
        // 短句：文本判定给不出结论，标签说英文（目标语言）→ 原样发出。
        assert_eq!(d("OK", Some("<|en|>")), Passthrough);
        // 标签压过文字判定：内容是中文但标签说英文（目标语言）→ 原样发出（模型听到的语种比字面可信）。
        assert_eq!(d("好的", Some("<|en|>")), Passthrough);
        // 标签说中文（我的语言）→ 翻。
        assert_eq!(d("Kubernetes", Some("<|zh|>")), Translate);
        // 混说标签：主导交文本判定（中文为主 → 翻）。
        assert_eq!(
            d(
                "我们把这个 service 部署到 Kubernetes 集群上然后看一下 latency",
                Some("<|zh/en|>")
            ),
            Translate
        );
        // 日文标签：照常翻（不硬映射成 zh/en）。
        assert_eq!(d("これはテストです", Some("<|ja|>")), Translate);
        // 没有标签/占位标签：与原行为一致。
        assert_eq!(
            d("OK", None),
            decide_text("OK", &Lang::new("zh"), &Lang::new("en"), a)
        );
        assert_eq!(
            d("我们下周一开会讨论预算", Some("<|nospeech|>")),
            decide_text(
                "我们下周一开会讨论预算",
                &Lang::new("zh"),
                &Lang::new("en"),
                a
            )
        );
    }
}
