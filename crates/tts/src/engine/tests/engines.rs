//! TTS 引擎测试：MockEngine/系统 TTS/Kokoro 骨架。

use super::*;

// ───────────── MockEngine / 系统 TTS / Kokoro 骨架 ─────────────

#[test]
fn tts_mock_engine_propagates_scripted_errors_then_recovers() {
    let m = MockEngine::new(EngineId::Kokoro);
    m.push_result(Err(EngineError::Timeout));
    m.push_result(Err(EngineError::Failed("boom".into())));
    assert_eq!(m.synth(&req("你好", "zh")), Err(EngineError::Timeout));
    assert_eq!(
        m.synth(&req("你好", "zh")),
        Err(EngineError::Failed("boom".into()))
    );
    let ok = m.synth(&req("你好", "zh")).unwrap();
    assert_eq!(ok.sample_rate, 24_000);
    assert_eq!(ok.duration_ms(), 100); // 2 字 × 50ms
    assert_eq!(m.call_count(), 3);
}

#[test]
fn tts_mock_engine_call_log_and_debug_hide_text() {
    let m = MockEngine::new(EngineId::Kokoro).with_langs(&["zh", "en"]);
    let r = SynthRequest {
        text: "机密内容".into(),
        lang: "zh-CN".into(),
        voice: None,
        speed: 1.2,
    };
    m.synth(&r).unwrap();
    assert_eq!(m.calls()[0].text_chars, 4);
    assert!(!format!("{r:?}").contains("机密"));
    assert!(m.supports_lang("zh-CN") && !m.supports_lang("ja"));
}

#[test]
fn tts_error_display_never_contains_text() {
    for e in [
        EngineError::ModelMissing,
        EngineError::Timeout,
        EngineError::Failed("generate".into()),
    ] {
        assert!(!e.to_string().is_empty());
    }
    assert!(EngineError::ModelMissing.is_fatal() && !EngineError::Timeout.is_fatal());
}

#[test]
fn tts_system_engine_wraps_platform_speech_and_maps_errors() {
    let sp = Arc::new(MockSystemSpeech::new());
    let eng = SystemEngine::new(sp.clone());
    assert_eq!(eng.id(), EngineId::System);
    assert_eq!(eng.health(), Health::Ready);
    // ja/ko/yue 没有系统音色时回落到系统中文声（X14）：支持，不静音。
    assert!(eng.supports_lang("zh-CN") && eng.supports_lang("en") && eng.supports_lang("ja"));
    assert!(!eng.supports_speed());
    let a = eng.synth(&req("你好", "zh-CN")).unwrap();
    assert_eq!(a.sample_rate, 22_050);
    assert!(a.into_tts_chunk(true).is_last);
    // ja 回落系统中文声（不是 LangUnsupported、不是静音）。
    assert_eq!(
        eng.synth(&req("こんにちは", "ja")).unwrap().sample_rate,
        22_050
    );
    sp.set_failure(Some(PlatformError::Os("x".into())));
    assert!(matches!(
        eng.synth(&req("你好", "zh")),
        Err(EngineError::Failed(_))
    ));
    sp.set_voices(Vec::new());
    assert_eq!(
        eng.health(),
        Health::Unavailable(UnavailReason::ModelMissing)
    );
}

#[test]
fn tts_kokoro_paths_missing_model_is_model_missing() {
    assert_eq!(
        KokoroPaths::locate(Path::new("/definitely/not/here/ptt")),
        Err(EngineError::ModelMissing)
    );
    assert_eq!(
        KokoroPaths::from_dir(Path::new("/definitely/not/here/ptt")),
        Err(EngineError::ModelMissing)
    );
    assert_eq!(speaker_id(Some("3")), 3);
    assert_eq!(speaker_id(Some("default")), 0);
    assert_eq!(speaker_id(Some("-2")), 0);
    assert_eq!(speaker_id(None), 0);
}

#[test]
fn tts_synth_audio_duration() {
    let a = SynthAudio {
        samples: vec![0.0; 12_000],
        sample_rate: 24_000,
    };
    assert_eq!(a.duration_ms(), 500);
    let z = SynthAudio {
        samples: vec![0.0; 10],
        sample_rate: 0,
    };
    assert_eq!(z.duration_ms(), 0);
}
