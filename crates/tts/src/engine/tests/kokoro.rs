//! 票 46：Kokoro 音色目录与语言降级契约用例（`kokoro_*`）。
//!
//! 覆盖：103 个音色 id 唯一且语言标记正确；12 精选在范围内；`voice.fixed_voice` 解析口径；
//! ja/ko/yue 在没有本地 TTS 后端时路由到系统中文声（不是静音），以及系统中文声也没有时落到仅字幕。

use std::sync::{Arc, Mutex};

use super::*;
use ptt_platform::{PResult, SystemSpeech, SystemVoice, TtsChunk};

const LANG_FALLBACKS: [&str; 3] = ["ja", "ko", "yue"];

#[test]
fn kokoro_catalog_has_103_unique_ids_with_correct_language_markers() {
    let cat = kokoro_catalog();
    assert_eq!(cat.len(), usize::from(KOKORO_VOICE_COUNT));
    assert_eq!(cat.len(), 103);

    let ids: Vec<u8> = cat.iter().map(|v| v.id).collect();
    let unique: std::collections::BTreeSet<u8> = ids.iter().copied().collect();
    assert_eq!(unique.len(), 103, "id 必须唯一");
    assert_eq!(ids.first(), Some(&0));
    assert_eq!(ids.last(), Some(&102));

    for v in &cat {
        let expect_lang = if v.id <= 2 {
            VoiceLang::En
        } else {
            VoiceLang::Zh
        };
        assert_eq!(v.lang, expect_lang, "id {} 语言标记错误", v.id);
        assert!(v.speaks(v.lang.code()), "id {} 应覆盖自己的语言", v.id);
        assert!(!v.name.is_empty(), "id {} 应有可读名", v.id);
    }
    // 0–2 英文女声、3–57 中文女声、58–102 中文男声（spec §7.8）。
    assert_eq!(cat.iter().filter(|v| v.lang == VoiceLang::En).count(), 3);
    assert_eq!(
        cat.iter()
            .filter(|v| v.lang == VoiceLang::Zh && v.gender == VoiceGender::Female)
            .count(),
        55
    );
    assert_eq!(
        cat.iter()
            .filter(|v| v.lang == VoiceLang::Zh && v.gender == VoiceGender::Male)
            .count(),
        45
    );
}

#[test]
fn kokoro_featured_voices_are_twelve_unique_in_range_and_cover_both_genders() {
    let featured = kokoro_featured();
    assert_eq!(featured.len(), 12, "默认一级列表 12 个精选");
    let unique: std::collections::BTreeSet<u8> = featured.iter().map(|v| v.id).collect();
    assert_eq!(unique.len(), 12, "精选 id 不得重复");
    assert_eq!(
        featured.iter().map(|v| v.id).collect::<Vec<_>>(),
        kokoro_featured_ids(),
        "featured() 顺序 = spec/audio-pipeline/kokoro-voices.json 的顺序"
    );
    for v in &featured {
        assert!(v.id < KOKORO_VOICE_COUNT);
        assert!(!v.name.is_empty(), "id {} 应有中文可读名", v.id);
        assert!(
            !v.name.starts_with("中文女声 ")
                && !v.name.starts_with("中文男声 ")
                && !v.name.starts_with("英文女声 "),
            "id {} 精选不应再是机械名：{}",
            v.id,
            v.name
        );
        let note = v.note.as_deref().unwrap_or_default();
        let len = note.chars().count();
        assert!(
            (12..=20).contains(&len),
            "id {} 听感说明应为 12–20 字（实际 {len}）：{note}",
            v.id
        );
    }
    // 票 42 覆盖判据：至少 4 男 4 女。
    assert!(
        featured
            .iter()
            .filter(|v| v.gender == VoiceGender::Female)
            .count()
            >= 4
    );
    assert!(
        featured
            .iter()
            .filter(|v| v.gender == VoiceGender::Male)
            .count()
            >= 4
    );
    // 非精选保持机械名、无听感说明。
    let other = kokoro_voice(10).expect("id 10 存在");
    assert_eq!(other.name, "中文女声 8");
    assert!(other.note.is_none());
}

#[test]
fn kokoro_speaker_id_maps_only_valid_ids_and_defaults_to_zero() {
    assert_eq!(speaker_id(Some("0")), 0);
    assert_eq!(speaker_id(Some("57")), 57);
    assert_eq!(speaker_id(Some("102")), 102);
    assert_eq!(speaker_id(Some(" 5 ")), 5);
    // 非数字 / 负数 / 越界 / 其它历史值一律取默认音色 0。
    for v in [
        Some("default"),
        Some("-1"),
        Some("103"),
        Some("999"),
        Some("af_bella"),
        None,
    ] {
        assert_eq!(speaker_id(v), 0, "{v:?} 应回默认音色");
    }
    assert_eq!(resolve_kokoro_voice(Some("58")).lang, VoiceLang::Zh);
    assert_eq!(resolve_kokoro_voice(Some("58")).gender, VoiceGender::Male);
    assert_eq!(resolve_kokoro_voice(None).id, 0);
}

/// 审核 P2#7：兜底路径不得返回空名音色；spec JSON 解析失败时精选退化为机械名（仍非空）。
#[test]
fn kokoro_resolve_and_spec_fallback_never_yield_empty_names() {
    for input in [
        None,
        Some("0"),
        Some("102"),
        Some("103"),
        Some("999"),
        Some("default"),
        Some("abc"),
        Some("-1"),
    ] {
        let v = resolve_kokoro_voice(input);
        assert!(!v.name.is_empty(), "{input:?} 不得返回空名音色");
        assert!(
            (0..=KOKORO_VOICE_COUNT - 1).contains(&v.id),
            "{input:?} 的 id 必须落在目录内"
        );
    }
    // 内嵌 JSON 坏了：解析返回空表（不 panic），目录本身仍给出机械名。
    assert!(super::voices::parse_featured_spec("{ not json").is_empty());
    let fallback = kokoro_voice(0).expect("id 0 始终存在");
    assert!(!fallback.name.is_empty());
    assert_eq!(fallback.id, 0);
}

/// 记录每次合成的 (lang, voice)，用于断言降级后确实用了系统中文声。
struct RecordingSpeech {
    inner: ptt_platform::mock::MockSystemSpeech,
    calls: Mutex<Vec<(String, Option<String>)>>,
}

impl RecordingSpeech {
    fn new() -> Self {
        Self {
            inner: ptt_platform::mock::MockSystemSpeech::new(),
            calls: Mutex::new(Vec::new()),
        }
    }
    fn calls(&self) -> Vec<(String, Option<String>)> {
        self.calls.lock().unwrap().clone()
    }
}

impl SystemSpeech for RecordingSpeech {
    fn list_voices(&self) -> PResult<Vec<SystemVoice>> {
        self.inner.list_voices()
    }
    fn synthesize(
        &self,
        text: &str,
        voice: Option<&str>,
        lang: &str,
        rate: f32,
    ) -> PResult<TtsChunk> {
        self.calls
            .lock()
            .unwrap()
            .push((lang.to_string(), voice.map(str::to_string)));
        self.inner.synthesize(text, voice, lang, rate)
    }
}

#[test]
fn kokoro_ja_ko_yue_route_to_system_chinese_voice_not_silence() {
    for lang in LANG_FALLBACKS {
        let speech = Arc::new(RecordingSpeech::new());
        let system = Arc::new(SystemEngine::new(speech.clone()));
        assert!(system.supports_lang(lang), "{lang} 应可用系统中文声兜底");

        // 与生产装配同构：Kokoro（只支持 zh/en）→ 系统朗读。
        let kokoro = Arc::new(MockEngine::new(EngineId::Kokoro).with_langs(&["zh", "en"]));
        let router = EngineRouter::new(
            vec![
                kokoro.clone() as Arc<dyn TtsEngine>,
                system as Arc<dyn TtsEngine>,
            ],
            RouterConfig::default(),
            ManualClock::new(1_000),
        );
        let out = router
            .synth(&req("こんにちは", lang))
            .unwrap_or_else(|e| panic!("{lang} 不应落到仅字幕：{e}"));
        assert_eq!(out.engine, EngineId::System, "{lang} 应走系统声");
        assert!(!out.audio.samples.is_empty(), "{lang} 绝不能静音");
        assert_eq!(
            kokoro.call_count(),
            0,
            "{lang} 不该让 Kokoro 合成本地不支持的语言"
        );
        assert_eq!(
            speech.calls(),
            vec![("zh".to_string(), None)],
            "{lang} 应使用系统中文声（语言 zh、语言默认音色）"
        );
    }
}

#[test]
fn kokoro_unknown_lang_without_chinese_voice_is_lang_unsupported() {
    // 系统只有英文音色：ja 无中文声可回落 → 明确 LangUnsupported（调用方据此仅字幕），不是静音。
    let speech = Arc::new(ptt_platform::mock::MockSystemSpeech::new());
    speech.set_voices(vec![SystemVoice {
        id: "mock.en".into(),
        name: "Mock English".into(),
        lang: "en-US".into(),
    }]);
    let system = SystemEngine::new(speech);
    assert!(!system.supports_lang("ja"));
    assert_eq!(
        system.synth(&req("こんにちは", "ja")),
        Err(EngineError::LangUnsupported)
    );
    // 不在 ja/ko/yue 集合里的语言同样不静默降级。
    assert_eq!(
        system.synth(&req("bonjour", "fr")),
        Err(EngineError::LangUnsupported)
    );
}

/// N-1125：`default`/非法值按目标语言分流默认音色；显式 id 不变；ja/ko/yue 兜底与无语言上下文兼容旧行为。
#[test]
fn kokoro_default_voice_splits_by_target_language() {
    // 中文目标 default → 82「沉稳男声」（与槽位默认一致）
    let zh = resolve_kokoro_voice_for("zh", Some("default"));
    assert_eq!(zh.id, DEFAULT_VOICE_ID_ZH);
    assert_eq!(zh.id, 82);
    assert_eq!(zh.name, "沉稳男声");
    assert_eq!(speaker_id_for("zh-CN", Some("default")), 82);
    assert_eq!(speaker_id_for("zh", None), 82);
    assert_eq!(speaker_id_for("zh", Some("not-a-number")), 82);

    // 英文目标 default → 0「英文女声」
    let en = resolve_kokoro_voice_for("en", Some("default"));
    assert_eq!(en.id, DEFAULT_VOICE_ID_EN);
    assert_eq!(en.id, 0);
    assert_eq!(en.name, "英文女声");
    assert_eq!(speaker_id_for("en-US", Some("default")), 0);
    assert_eq!(speaker_id_for("en", Some("999")), 0);
    assert_eq!(speaker_id_for("en", None), 0);

    // 显式 id 原样，与目标语言无关。
    assert_eq!(speaker_id_for("en", Some("25")), 25);
    assert_eq!(speaker_id_for("zh", Some("0")), 0);
    assert_eq!(speaker_id_for("zh", Some("102")), 102);
    assert_eq!(speaker_id_for("zh", Some(" 57 ")), 57);

    // ja/ko/yue：Kokoro 不合成这些语言，解析取中文默认（实际走系统中文声兜底）。
    for lang in LANG_FALLBACKS {
        assert_eq!(
            speaker_id_for(lang, Some("default")),
            i32::from(DEFAULT_VOICE_ID_ZH),
            "{lang} 默认应取中文默认"
        );
    }

    // 无语言上下文的旧入口行为不变（default → 0）。
    assert_eq!(speaker_id(Some("default")), 0);
    assert_eq!(speaker_id(None), 0);
    assert_eq!(resolve_kokoro_voice(None).id, 0);
    assert_eq!(kokoro_default_id_for_lang("zh"), 82);
    assert_eq!(kokoro_default_id_for_lang("en"), 0);
}

/// N-1136：默认音色在 `zh`/`en` 目标下按**文本语言**兜底；显式 id 与 ja/ko/yue 口径不变。
#[test]
fn kokoro_default_voice_falls_back_by_text_language() {
    // 纯英文句 + 中文目标 → 英文默认 0（避免中文音色读整句英文）。
    assert_eq!(
        speaker_id_for_text(
            "zh",
            Some("default"),
            "Thank you. The meeting will start soon."
        ),
        0
    );
    assert_eq!(
        resolve_kokoro_voice_for_text("zh", None, "Please send the report by Friday.").id,
        0
    );
    assert_eq!(
        speaker_id_for_text("zh-CN", Some("not-a-number"), "Hello world"),
        0
    );

    // 中文句 + 中文目标 → 82「沉稳男声」。
    assert_eq!(
        speaker_id_for_text("zh", Some("default"), "会议马上开始。"),
        82
    );
    assert_eq!(
        resolve_kokoro_voice_for_text("zh", None, "大家好，今天讨论三件事。").name,
        "沉稳男声"
    );

    // 中文句夹英文词（专有名词/缩写）不翻转。
    assert_eq!(
        speaker_id_for_text("zh", Some("default"), "请用 OK 确认，AI 部分已上线。"),
        82
    );
    // 纯标点/数字按非英文处理，沿用配置语言。
    assert_eq!(speaker_id_for_text("zh", Some("default"), "123，456。"), 82);

    // 英文目标：英文句仍 0；显式 id 用户优先，英文句也不改。
    assert_eq!(speaker_id_for_text("en", Some("default"), "Hello world"), 0);
    assert_eq!(
        speaker_id_for_text("en", Some("default"), "你好，世界。"),
        0
    );
    assert_eq!(speaker_id_for_text("zh", Some("25"), "Thank you."), 25);
    assert_eq!(speaker_id_for_text("zh", Some("0"), "会议开始。"), 0);
    assert_eq!(speaker_id_for_text("zh", Some("102"), "Hello"), 102);

    // ja/ko/yue：Kokoro 不合成这些语言，保持既有兜底口径（中文默认，实际走系统中文声）。
    for lang in LANG_FALLBACKS {
        assert_eq!(
            speaker_id_for_text(lang, Some("default"), "Thank you very much."),
            i32::from(DEFAULT_VOICE_ID_ZH),
            "{lang} 目标英文句仍走既有兜底口径"
        );
    }

    // 无语言上下文 → 旧行为 0；纯函数口径独立可测。
    assert_eq!(speaker_id_for_text("", None, "Thank you."), 0);
    assert_eq!(speaker_id_for_text("", None, "会议开始。"), 0);
    assert!(text_is_latin_majority("Hello world"));
    assert!(!text_is_latin_majority("好的，OK。"));
    assert!(!text_is_latin_majority("123，456。"));
    assert!(!text_is_latin_majority(""));
}
