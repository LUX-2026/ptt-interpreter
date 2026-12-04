//! TTS 引擎测试：切块与文本清洗。

use super::*;

// ───────────── 切块 ─────────────

#[test]
fn tts_chunk_empty_and_punct_only_yield_nothing() {
    let cfg = ChunkConfig::default();
    assert!(split_chunks("", &cfg).is_empty());
    assert!(split_chunks("   \n  ", &cfg).is_empty());
    assert!(split_chunks("……。！？ ...", &cfg).is_empty());
    assert!(plan_chunks("😀 ** ~~", &ChunkOptions::new(ReadingStyle::Cjk)).is_empty());
}

#[test]
fn tts_chunk_short_text_is_single_chunk() {
    let cs = split_chunks("好的，没问题。", &ChunkConfig::default());
    assert_eq!(cs, vec!["好的，没问题。"]);
}

#[test]
fn tts_chunk_zh_sentences_split_at_terminators() {
    let cs = split_chunks(
        "今天的会议很重要。我们先看第一项。然后讨论预算。",
        &ChunkConfig::default(),
    );
    assert_eq!(cs.len(), 3);
    assert!(cs.iter().all(|c| c.ends_with('。')));
}

#[test]
fn tts_chunk_tiny_sentences_merge_into_first_chunk() {
    let cs = split_chunks("好的。明白了。可以。我们开始吧。", &ChunkConfig::default());
    assert_eq!(cs, vec!["好的。明白了。可以。", "我们开始吧。"]);
}

#[test]
fn tts_chunk_english_merges_short_lead_and_keeps_spaces() {
    let cs = split_chunks(
        "Okay. We will start now. First topic is the budget review for next quarter.",
        &ChunkConfig::default(),
    );
    assert_eq!(cs[0], "Okay. We will start now.");
    // N-1132：首块之后的块受独立的 `later_max_units` 约束（不再取首块实际单位数）。
    let cfg = ChunkConfig::default();
    assert!(
        cs[1..].iter().all(|c| units(c) <= cfg.later_max_units),
        "{cs:?}"
    );
    assert_eq!(
        cs.join(" "),
        "Okay. We will start now. First topic is the budget review for next quarter."
    );
}

#[test]
fn tts_chunk_mixed_zh_en_boundaries() {
    let cs = split_chunks(
        "我们讨论 the Q3 roadmap。Then we ship it!",
        &ChunkConfig::default(),
    );
    assert_eq!(cs.len(), 2);
    assert!(cs[0].starts_with("我们讨论 the Q3") && cs[0].ends_with('。'));
    assert_eq!(cs[1], "Then we ship it!");
}

#[test]
fn tts_chunk_long_cjk_without_punctuation_is_hard_cut_losslessly() {
    let text: String = "好".repeat(200);
    let cfg = ChunkConfig::default();
    let cs = split_chunks(&text, &cfg);
    assert!(cs.len() >= 4);
    assert_eq!(units(&cs[0]), cfg.first_max_units);
    assert!(cs.iter().all(|c| units(c) <= cfg.max_units));
    assert_eq!(cs.concat(), text);
}

#[test]
fn tts_chunk_long_english_without_punctuation_splits_on_spaces() {
    let text = vec!["word"; 100].join(" ");
    let cfg = ChunkConfig::default();
    let cs = split_chunks(&text, &cfg);
    assert!(cs.len() >= 4);
    assert!(units(&cs[0]) <= cfg.first_max_units);
    assert!(cs.iter().all(|c| units(c) <= cfg.max_units));
    for c in &cs {
        assert!(c.split(' ').all(|w| w == "word"), "不得切坏单词：{c:?}");
        assert_eq!(c.as_str(), c.trim());
    }
    assert_eq!(cs.join(" "), text);
}

#[test]
fn tts_chunk_first_chunk_cuts_early_at_comma_for_low_latency() {
    let cs = split_chunks(
        "我们今天要讨论的第一件事情，是关于下个季度的预算安排，然后是人员招聘计划，最后是风险。",
        &ChunkConfig::default(),
    );
    assert_eq!(cs[0], "我们今天要讨论的第一件事情，");
    // N-1132：后续块受 `later_max_units` 约束，与首块早切后的实际长度解耦。
    let cfg = ChunkConfig::default();
    assert!(cs.len() > 1);
    assert!(
        cs[1..].iter().all(|c| units(c) <= cfg.later_max_units),
        "{cs:?}"
    );
    assert_eq!(
        cs.concat(),
        "我们今天要讨论的第一件事情，是关于下个季度的预算安排，然后是人员招聘计划，最后是风险。"
    );
}

#[test]
fn tts_chunk_first_chunk_lookahead_avoids_cjk_word_split() {
    // N-1124：首块上限 24 单位。24 单位内无弱标点、但 6 单位内（此处 28）有逗号时，
    // 延伸到逗号而不是在「事情」这类中文词中间硬切。
    let cs = split_chunks(
        "我们今天要讨论的第一件事情，是关于下个季度的预算安排，然后是人员招聘计划，最后是风险。",
        &ChunkConfig::default(),
    );
    assert_eq!(cs[0], "我们今天要讨论的第一件事情，");
    // 逗号在延伸窗口之外（42 单位）：仍按 24 单位硬切，保证首包延迟。
    let cs = split_chunks(
        "我们今天下午三点在二楼会议室开项目同步会，请大家提前十分钟到。",
        &ChunkConfig::default(),
    );
    assert_eq!(units(&cs[0]), 24);
    assert_eq!(
        cs.concat(),
        "我们今天下午三点在二楼会议室开项目同步会，请大家提前十分钟到。"
    );
}

#[test]
fn tts_chunk_first_chunk_absorbs_short_tail_below_min_units() {
    // N-1141：首块按 24 单位切分后，余量 < min_units（10 单位）的尾块不单独成块，
    // 整句并为首块（上限 24+9=33 单位），避免 3–5 个汉字的尾块单独合成造成句内韵律断裂。
    let cfg = ChunkConfig::default();
    // 30 单位（15 汉字），无标点：旧行为切成 [24, 6]，尾块 3 汉字单独合成。
    let cs = split_chunks("今天上午我们开会讨论预算和招聘", &cfg);
    assert_eq!(
        cs,
        vec!["今天上午我们开会讨论预算和招聘".to_string()],
        "{cs:?}"
    );
    assert_eq!(units(&cs[0]), 30);
    // 33 单位（15 汉字 + 空格 + "ok"）：仍整体为首块，正好落在 24+9 上限。
    let cs = split_chunks("今天上午我们开会讨论预算和招聘 ok", &cfg);
    assert_eq!(cs.len(), 1, "{cs:?}");
    assert_eq!(units(&cs[0]), 33);
}

#[test]
fn tts_chunk_first_chunk_cuts_when_tail_reaches_min_units() {
    // 34 单位（17 汉字）：切点后余量 10 = min_units，仍按 24+10 切分。
    let cfg = ChunkConfig::default();
    let cs = split_chunks("今天上午我们开会讨论预算和招聘计划", &cfg);
    assert_eq!(
        cs,
        vec![
            "今天上午我们开会讨论预算".to_string(),
            "和招聘计划".to_string()
        ],
        "{cs:?}"
    );
    assert_eq!(units(&cs[0]), cfg.first_max_units);
    assert_eq!(units(&cs[1]), cfg.min_units);
}

#[test]
fn tts_chunk_first_chunk_early_cut_only_at_punctuation_not_spaces() {
    // N-1062：首块只在标点处早切。无标点时取上限内最晚的空格（旧行为取 ≥16 单位的第一个空格，
    // 首块只有十几个字符；块长非增后整句被切成 20+ 小块，块间停顿叠加）。
    let cs = split_chunks(
        "Please send me the report before tomorrow's meeting starts. We also need more.",
        &ChunkConfig::default(),
    );
    assert_eq!(cs[0], "Please send me the");
    assert!(units(&cs[0]) > 16);
    let cfg = ChunkConfig::default();
    assert!(
        cs[1..].iter().all(|c| units(c) <= cfg.later_max_units),
        "{cs:?}"
    );
    assert_eq!(
        cs.join(" "),
        "Please send me the report before tomorrow's meeting starts. We also need more."
    );
}

#[test]
fn tts_chunk_later_chunks_respect_later_max_not_first_chunk() {
    // N-1132：无标点长文本首块仍按 first_max 低延迟切开；后续块用 later_max_units（48），
    // 不再被首块实际单位数压成同样短、避免长句块数翻倍。
    let text: String = "好".repeat(300);
    let cfg = ChunkConfig::default();
    let cs = split_chunks(&text, &cfg);
    assert!(cs.len() >= 3);
    assert_eq!(units(&cs[0]), cfg.first_max_units);
    assert!(
        cs[1..].iter().all(|c| units(c) <= cfg.later_max_units),
        "{:?}",
        cs.iter().map(|c| units(c)).collect::<Vec<_>>()
    );
    // 首块之后的块应明显长于首块（旧实现全部 ≤24）。
    assert!(
        cs[1..].iter().any(|c| units(c) > cfg.first_max_units),
        "{:?}",
        cs.iter().map(|c| units(c)).collect::<Vec<_>>()
    );
    assert_eq!(cs.concat(), text);
}

#[test]
fn tts_chunk_long_sentence_chunk_count_stays_close_to_uncapped_baseline() {
    // N-1132 回归：同一段 ~330 字符英文，旧实现 cap_to_first(18) 切出 23 块；
    // 解耦后应与 48 单位基线（11 块）同量级，而不是翻倍。
    let text = "Please send me the report before tomorrow's meeting starts. We also need to increase the \
                budget by ten percent, and the main risk of this plan is the delivery date. We should \
                confirm the progress again next Wednesday afternoon, because the customer wants to see \
                a demo next month and the engineering team has finished the integration.";
    let cfg = ChunkConfig::default();
    let cs = split_chunks(text, &cfg);
    assert!(cs.len() <= 14, "块数 {} 仍偏多：{cs:?}", cs.len());
    assert!(cs.len() >= 8, "块数 {} 意外偏少：{cs:?}", cs.len());
    assert!(units(&cs[0]) <= cfg.first_max_units + 6);
    assert!(cs[1..].iter().all(|c| units(c) <= cfg.later_max_units));
    assert_eq!(cs.join(" "), text);
}

#[test]
fn tts_sentence_end_detection_keeps_sentence_pauses() {
    assert!(is_sentence_end("meeting starts."));
    assert!(is_sentence_end("会议开始了。"));
    assert!(is_sentence_end("Are you ready?"));
    assert!(is_sentence_end("他说：“好。”"));
    assert!(is_sentence_end("wait…"));
    assert!(!is_sentence_end("budget by ten percent,"));
    assert!(!is_sentence_end("please send me the"));
    assert!(!is_sentence_end("e.g."));
}

#[test]
fn tts_chunk_never_splits_inside_numbers() {
    let cfg = ChunkConfig {
        first_min_units: 3,
        first_max_units: 9,
        later_max_units: 9,
        max_units: 9,
        min_units: 1,
    };
    let cs = split_chunks("ab 1,200,000 cd", &cfg);
    assert!(cs.contains(&"1,200,000".to_string()), "{cs:?}");
    let cs = split_chunks(
        "Pay 3.5 dollars now. Then 1,200 more.",
        &ChunkConfig::default(),
    );
    assert!(cs[0].contains("3.5") && cs[1].contains("1,200"), "{cs:?}");
}

#[test]
fn tts_chunk_abbreviation_period_is_not_a_boundary() {
    let cs = split_chunks("Dr. Smith arrived. He sat.", &ChunkConfig::default());
    assert_eq!(cs, vec!["Dr. Smith arrived.", "He sat."]);
}

#[test]
fn tts_chunk_numbers_are_normalized_before_splitting() {
    let opts = ChunkOptions::new(ReadingStyle::Cjk);
    let cs = plan_chunks("增长了3.5%，预计2024年。", &opts);
    let all: String = cs.iter().map(|c| c.text.as_str()).collect();
    assert!(!all.chars().any(|c| c.is_ascii_digit()), "{all}");
    let mut off = ChunkOptions::new(ReadingStyle::Cjk);
    off.normalize_numbers = false;
    let all: String = plan_chunks("增长了3.5%。", &off)
        .iter()
        .map(|c| c.text.clone())
        .collect();
    assert!(all.contains("3.5"));
}

#[test]
fn tts_chunk_flags_and_indices() {
    let cs = plan_chunks(
        "今天的会议很重要。我们先看第一项。然后讨论预算。",
        &ChunkOptions::new(ReadingStyle::Cjk),
    );
    assert_eq!(cs.len(), 3);
    assert!(cs[0].is_first && !cs[0].is_last);
    assert!(!cs[1].is_first && !cs[1].is_last);
    assert!(cs[2].is_last);
    assert_eq!(
        cs.iter().map(|c| c.index).collect::<Vec<_>>(),
        vec![0, 1, 2]
    );
}

#[test]
fn tts_clean_text_strips_markdown_emoji_and_folds_space() {
    assert_eq!(
        clean_text("**重点**：`code` 😀 hello   world\n\n# 标题\n> 引用"),
        "重点：code hello world\n标题\n引用"
    );
}

#[test]
fn tts_clean_text_keeps_range_tilde_and_hash_numbers() {
    // 回归：单个 ~ 是“到”（10~20），行首 #数字 不是标题。只有成对 ~~ 才是删除线，# 后需空白才是标题。
    assert_eq!(clean_text("10~20 人"), "10~20 人");
    assert_eq!(clean_text("#1 priority"), "#1 priority");
    assert_eq!(clean_text("~~旧~~新"), "旧新");
    assert_eq!(clean_text("## Title"), "Title");
    let cs = plan_chunks("预计 10~20 人参加", &ChunkOptions::new(ReadingStyle::Cjk));
    assert!(!cs.is_empty() && cs.iter().all(|c| !c.text.contains("1020")));
}
