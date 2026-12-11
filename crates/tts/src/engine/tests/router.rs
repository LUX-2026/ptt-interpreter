//! TTS 引擎测试：引擎选择与降级链。

use super::*;

// ───────────── 引擎选择与降级链 ─────────────

struct Rig {
    kokoro: Arc<MockEngine>,
    system: Arc<MockEngine>,
    clock: Arc<ManualClock>,
    router: EngineRouter,
}

fn rig() -> Rig {
    let kokoro = Arc::new(MockEngine::new(EngineId::Kokoro).with_langs(&["zh", "en"]));
    let system = Arc::new(MockEngine::new(EngineId::System).with_native_speed(false));
    let clock = ManualClock::new(1_000);
    let router = EngineRouter::new(
        vec![
            kokoro.clone() as Arc<dyn TtsEngine>,
            system.clone() as Arc<dyn TtsEngine>,
        ],
        RouterConfig::default(),
        clock.clone(),
    );
    Rig {
        kokoro,
        system,
        clock,
        router,
    }
}

/// P3-v2-13-1：用户取消不是引擎故障——不计失败、不降级、不换下一个引擎。
#[test]
fn tts_router_user_cancel_is_not_a_failure_and_does_not_fall_back() {
    let r = rig();
    for _ in 0..5 {
        r.kokoro.fail_next(1, EngineError::Cancelled);
        assert!(r.router.synth(&req("你好", "zh")).is_err());
    }
    assert!(!r.router.is_demoted(EngineId::Kokoro), "取消不得累计成降级");
    assert_eq!(r.system.call_count(), 0, "取消不应改用后备引擎出声");
    let out = r.router.synth(&req("你好", "zh")).unwrap();
    assert_eq!(out.engine, EngineId::Kokoro);
}

#[test]
fn tts_router_prefers_primary_without_degrade() {
    let r = rig();
    let out = r.router.synth(&req("你好", "zh")).unwrap();
    assert_eq!(out.engine, EngineId::Kokoro);
    assert!(out.native_speed && out.degrade.is_none());
    assert_eq!(r.router.select("zh"), Selection::Engine(EngineId::Kokoro));
    assert!(r.router.notice("zh").is_none());
}

/// 统计 `list_voices` 次数的系统朗读包装（X-22 回归）。
struct CountingSpeech {
    inner: MockSystemSpeech,
    lists: std::sync::atomic::AtomicUsize,
}

impl ptt_platform::SystemSpeech for CountingSpeech {
    fn list_voices(&self) -> ptt_platform::PResult<Vec<ptt_platform::SystemVoice>> {
        self.lists.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.inner.list_voices()
    }
    fn synthesize(
        &self,
        text: &str,
        voice: Option<&str>,
        lang: &str,
        rate: f32,
    ) -> ptt_platform::PResult<ptt_platform::TtsChunk> {
        self.inner.synthesize(text, voice, lang, rate)
    }
}

#[test]
fn tts_system_engine_caches_voice_list_across_supports_lang_and_synth() {
    use ptt_platform::SystemSpeech;
    let sp = Arc::new(CountingSpeech {
        inner: MockSystemSpeech::new(),
        lists: std::sync::atomic::AtomicUsize::new(0),
    });
    let eng = SystemEngine::new(sp.clone());
    let mut r = req("你好", "zh-CN");
    r.voice = Some("mock.zh".into());
    for _ in 0..5 {
        assert!(eng.supports_lang("zh"));
        eng.synth(&r).unwrap();
    }
    assert_eq!(
        sp.lists.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "10 次调用只查一次音色清单"
    );
    // health 是探活：总是重新查询。
    assert_eq!(eng.health(), Health::Ready);
    assert_eq!(sp.lists.load(std::sync::atomic::Ordering::SeqCst), 2);
    let _ = sp.list_voices();
}

#[test]
fn tts_router_kokoro_failure_falls_back_to_system_with_kokoro_voice_name() {
    // 回归：Kokoro 音色名（如 af_bella）不是系统音色 id，SystemEngine 必须不透传，改用语言默认音色。
    let kokoro = Arc::new(MockEngine::new(EngineId::Kokoro).with_langs(&["zh", "en"]));
    let speech = Arc::new(MockSystemSpeech::new());
    let system = Arc::new(SystemEngine::new(speech.clone()));
    let router = EngineRouter::new(
        vec![
            kokoro.clone() as Arc<dyn TtsEngine>,
            system as Arc<dyn TtsEngine>,
        ],
        RouterConfig::default(),
        ManualClock::new(1_000),
    );
    kokoro.fail_next(1, EngineError::LoadFailed);
    let mut rq = req("你好", "zh");
    rq.voice = Some("af_bella".into());
    let out = router.synth(&rq).unwrap();
    assert_eq!(out.engine, EngineId::System);
    assert_eq!(speech.calls(), 1);
    // 命中系统音色 id 时照常透传。
    let mut rq2 = req("你好", "zh");
    rq2.voice = Some("mock.zh".into());
    assert!(SystemEngine::new(speech).synth(&rq2).is_ok());
}

#[test]
fn tts_router_model_missing_falls_back_to_system_with_plain_notice() {
    let r = rig();
    r.kokoro
        .set_health(Health::Unavailable(UnavailReason::ModelMissing));
    let out = r.router.synth(&req("你好", "zh")).unwrap();
    assert_eq!(out.engine, EngineId::System);
    assert!(!out.native_speed);
    let d = out.degrade.unwrap();
    assert_eq!((d.from, d.to), (EngineId::Kokoro, EngineId::System));
    let n = d.notice();
    assert_eq!(n.level, NoticeLevel::Fallback);
    assert_eq!(n.code, ErrorCode::ModelMissing);
    assert!(n.message.contains("固定音色") && n.message.contains("系统朗读"));
    assert!(n.message.contains("没有装好"));
    // 之后同一引擎不再重复发降级事件。
    assert!(r
        .router
        .synth(&req("你好", "zh"))
        .unwrap()
        .degrade
        .is_none());
    assert_eq!(r.kokoro.call_count(), 0, "不可用的引擎不应被调用");
}

#[test]
fn tts_router_error_on_one_chunk_retries_next_engine_in_same_call() {
    let r = rig();
    r.kokoro.push_result(Err(EngineError::Timeout));
    let out = r.router.synth(&req("你好", "zh")).unwrap();
    assert_eq!(out.engine, EngineId::System);
    assert_eq!(out.degrade.unwrap().reason, UnavailReason::Timeout);
    // 只失败 1 次，未到阈值：不降级，下一块回到主引擎，且不再报降级。
    assert!(!r.router.is_demoted(EngineId::Kokoro));
    let next = r.router.synth(&req("你好", "zh")).unwrap();
    assert_eq!(next.engine, EngineId::Kokoro);
    assert!(next.degrade.is_none());
}

#[test]
fn tts_router_consecutive_timeouts_demote_then_recover_after_window() {
    let r = rig();
    r.kokoro.fail_next(2, EngineError::Timeout);
    r.router.synth(&req("甲", "zh")).unwrap();
    r.router.synth(&req("乙", "zh")).unwrap();
    assert!(r.router.is_demoted(EngineId::Kokoro));
    let before = r.kokoro.call_count();
    r.router.synth(&req("丙", "zh")).unwrap();
    assert_eq!(r.kokoro.call_count(), before, "降级期内不再打扰主引擎");
    assert_eq!(r.router.select("zh"), Selection::Engine(EngineId::System));
    // 窗口到期：探测一次，成功即恢复。
    r.clock.advance(60_000);
    let out = r.router.synth(&req("丁", "zh")).unwrap();
    assert_eq!(out.engine, EngineId::Kokoro);
    assert!(!r.router.is_demoted(EngineId::Kokoro));
}

#[test]
fn tts_router_failed_probe_demotes_again_immediately() {
    let r = rig();
    r.kokoro.fail_next(2, EngineError::Timeout);
    r.router.synth(&req("甲", "zh")).unwrap();
    r.router.synth(&req("乙", "zh")).unwrap();
    r.clock.advance(60_000);
    r.kokoro.push_result(Err(EngineError::Timeout));
    let out = r.router.synth(&req("丙", "zh")).unwrap();
    assert_eq!(out.engine, EngineId::System);
    assert!(r.router.is_demoted(EngineId::Kokoro));
}

#[test]
fn tts_router_fatal_error_demotes_immediately() {
    let r = rig();
    r.kokoro.push_result(Err(EngineError::LoadFailed));
    r.router.synth(&req("你好", "zh")).unwrap();
    assert!(r.router.is_demoted(EngineId::Kokoro));
}

#[test]
fn tts_router_unsupported_language_skips_to_system() {
    let r = rig();
    let out = r.router.synth(&req("こんにちは", "ja")).unwrap();
    assert_eq!(out.engine, EngineId::System);
    assert_eq!(out.degrade.unwrap().reason, UnavailReason::LangUnsupported);
    assert_eq!(r.kokoro.call_count(), 0);
}

#[test]
fn tts_router_all_engines_down_means_subtitle_only() {
    let r = rig();
    r.kokoro
        .set_health(Health::Unavailable(UnavailReason::ModelMissing));
    r.system.push_result(Err(EngineError::Failed("os".into())));
    let err = r.router.synth(&req("你好", "zh")).unwrap_err();
    assert_eq!(err.notice.level, NoticeLevel::SubtitleOnly);
    assert!(err.notice.message.contains("只显示字幕"));
    assert!(err.to_string().contains("字幕"));
    // 系统 TTS 也不可用时：select/notice 一致。
    r.system
        .set_health(Health::Unavailable(UnavailReason::LoadFailed));
    assert!(matches!(r.router.select("zh"), Selection::SubtitleOnly(_)));
    assert_eq!(
        r.router.notice("zh").unwrap().level,
        NoticeLevel::SubtitleOnly
    );
}

#[test]
fn tts_router_external_timeout_report_counts_toward_demotion() {
    let r = rig();
    assert!(!r
        .router
        .report_failure(EngineId::Kokoro, &EngineError::Timeout));
    assert!(r
        .router
        .report_failure(EngineId::Kokoro, &EngineError::Timeout));
    assert_eq!(r.router.select("zh"), Selection::Engine(EngineId::System));
    let n = r.router.notice("zh").unwrap();
    assert_eq!(n.level, NoticeLevel::Fallback);
    assert!(n.message.contains("太慢"));
    r.router.reset();
    assert_eq!(r.router.select("zh"), Selection::Engine(EngineId::Kokoro));
    assert!(r.clock.now_ms() >= 1_000);
}
