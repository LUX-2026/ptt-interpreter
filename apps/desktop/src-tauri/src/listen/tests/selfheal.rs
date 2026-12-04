//! 旁听故障自愈（U3a）：VAD 瞬时失败重建（X-05）、识别失败精确归属（V2-02）、识别空/失败取消占位（P3-v1-01-4）、
//! 重新检测重建识别引擎（B365）、补译定时重试与会话作废（X-08/V2-03/P3-v1-01-2）、热词校正与提示词注入（B93/V2-10）。
//! 全是真实 actor + 真实 `AppState` 状态机 + fake 后端，真实时间（小 tick 加速定时器）。

use std::sync::atomic::AtomicU32;
use std::sync::Mutex;

use super::*;
use crate::listen::fakes::FlakyVadFactory;
use crate::listen::ports::{AsrFactory, DraftStage, ListenAsr};
use crate::speak::fakes::FakeAsr;

fn fast(o: &mut RigOpts) {
    // 定时自愈按 tick 的倍数算（VAD 重建 2×tick、补译重试 30×tick）：小 tick 让测试在秒级内跑完。
    o.tick = Duration::from_millis(20);
}

fn silence() -> Vec<f32> {
    tone_stream(0, 0, 0)
}

// ───────────── X-05：VAD 瞬时失败自愈 ─────────────

#[tokio::test]
async fn vad_transient_failure_rebuilds_segmenter_and_listening_continues() {
    let vad = Arc::new(FlakyVadFactory::new(0, 1)); // 第 1 次推理失败一次，之后正常
    let mut o = RigOpts::new(Box::new(script(&["after the glitch"])), ok_steps(1));
    fast(&mut o);
    o.vad = Some(vad.clone());
    let rig = Rig::new(o);
    rig.start_session().await;
    rig.play(&silence()).await; // 第一帧推理即失败
    assert!(
        wait_until(5, || vad.creates() >= 2).await,
        "失败后应重建 VAD/Segmenter，实际创建 {} 次",
        vad.creates()
    );
    tokio::time::sleep(Duration::from_millis(80)).await;
    rig.play(&tone_stream(1, 1000, 1000)).await;
    assert!(
        wait_until(5, || rig.sink.finals().len() == 1).await,
        "重建后应继续出句"
    );
    assert!(
        banners(&rig).is_empty(),
        "瞬时失败不打扰用户：{:?}",
        banners(&rig)
    );
}

/// R-B4：说话到一半 VAD 瞬时失败，缓冲的半句先冲出来成句，而不是随 Segmenter 一起被丢。
#[tokio::test]
async fn vad_transient_failure_mid_speech_keeps_the_buffered_half_sentence() {
    // 前 0.5s 静音（≈16 帧）后进入语音；第 40 次推理失败一次，此时已在语音中。
    let vad = Arc::new(FlakyVadFactory::new(40, 1));
    let mut o = RigOpts::new(Box::new(script(&["half sentence kept"])), ok_steps(1));
    fast(&mut o);
    o.vad = Some(vad.clone());
    let rig = Rig::new(o);
    rig.start_session().await;
    rig.play(&tone_stream(1, 1500, 0)).await;
    assert!(
        wait_until(5, || rig.sink.finals().len() == 1).await,
        "半句应在失败时被冲出并成句"
    );
    assert!(banners(&rig).is_empty());
}

#[tokio::test]
async fn vad_repeated_failures_escalate_to_banner_after_k_and_stop_rebuilding() {
    let vad = Arc::new(FlakyVadFactory::new(0, u32::MAX)); // 永远失败
    let mut o = RigOpts::new(Box::new(script(&[])), vec![]);
    fast(&mut o);
    o.vad = Some(vad.clone());
    let rig = Rig::new(o);
    rig.start_session().await;
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while banners(&rig).is_empty() && std::time::Instant::now() < deadline {
        rig.play(&silence()).await;
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert!(
        !banners(&rig).is_empty(),
        "连续失败 K 次后应升级为横幅（实际没有）"
    );
    // 初次创建 + 两次重建 = 3；第三次失败后不再自动重建
    assert_eq!(vad.creates(), 3, "K=3：不再重试");
    tokio::time::sleep(Duration::from_millis(200)).await;
    rig.play(&silence()).await;
    assert_eq!(vad.creates(), 3);
    assert_eq!(banners(&rig).len(), 1, "横幅只发一次：{:?}", banners(&rig));
}

// ───────────── V2-02：识别失败精确归属 + 占位取消 ─────────────

#[tokio::test]
async fn asr_failure_only_drops_the_failed_utterance_not_the_one_being_translated() {
    // 句 1 识别成功、翻译要 800ms；句 2 识别失败。旧行为：按“最老在途句”摘除 → 句 1 的 TrOk 被丢，字幕与落库都没了。
    let asr = OnceAsrFactory::scripted(vec![Ok("first one stays"), Err("boom")]);
    let rig = Rig::new(RigOpts::new(
        Box::new(asr),
        vec![Step::ok("译文一").delayed(800)],
    ));
    rig.start_session().await;
    rig.play(&tone_stream(2, 1000, 1000)).await;
    assert!(
        wait_until(5, || rig.sink.finals().len() == 1).await,
        "句 1 必须定稿；实际 {:?}",
        rig.sink.finals()
    );
    let f = &rig.sink.finals()[0];
    assert_eq!(f.raw, Secret("first one stays".into()));
    assert_eq!(f.translated, Some(Secret("译文一".into())));
    // 落库：句 1 在库里（含译文）
    let sid = i64::try_from(rig.state.snapshot().session_id.unwrap()).unwrap();
    let rows = rig
        .state
        .services()
        .store
        .lock()
        .unwrap()
        .list_utterances(sid);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].translated.as_deref(), Some("译文一"));
    // 失败的那句取消了占位
    let cancelled: Vec<u64> = rig
        .sink
        .drafts()
        .iter()
        .filter(|d| d.stage == DraftStage::Cancel)
        .map(|d| d.utt_id)
        .collect();
    assert_eq!(cancelled.len(), 1);
    assert_ne!(cancelled[0], f.utt_id);
}

#[tokio::test]
async fn empty_recognition_cancels_the_placeholder_draft() {
    let rig = Rig::new(RigOpts::new(Box::new(script(&[""])), vec![]));
    rig.start_session().await;
    rig.play(&tone_stream(1, 1000, 1000)).await;
    assert!(
        wait_until(5, || rig
            .sink
            .drafts()
            .iter()
            .any(|d| d.stage == DraftStage::Cancel))
        .await,
        "识别为空：占位要被取消，不靠超时；drafts={:?}",
        rig.sink.drafts()
    );
    assert!(rig.sink.finals().is_empty());
    // IPC 出口把取消映射成 stage:"cancel"（raw/translated 为空）
    assert!(rig.emitted().iter().any(|o| matches!(
        o,
        Outbound::Ui(UiOut::SubtitleDraft(e)) if e.data.stage == "cancel" && e.data.raw.is_none()
    )));
}

// ───────────── B365：重新检测要真的重建识别引擎 ─────────────

struct CountingAsr {
    creates: AtomicU32,
}
struct CountingAsrFactory(Arc<CountingAsr>);

impl AsrFactory for CountingAsrFactory {
    fn create(&self) -> Result<Box<dyn ListenAsr>, ptt_asr::AsrError> {
        let n = self.0.creates.fetch_add(1, Ordering::SeqCst);
        let script = if n == 0 {
            vec![Err("boom"), Err("boom"), Err("boom")]
        } else {
            vec![Ok("healthy again")]
        };
        Ok(Box::new(AsrAdapter(FakeAsr::new(script))))
    }
}

#[tokio::test]
async fn recheck_after_asr_down_rebuilds_the_recognizer() {
    let counter = Arc::new(CountingAsr {
        creates: AtomicU32::new(0),
    });
    let rig = Rig::new(RigOpts::new(
        Box::new(CountingAsrFactory(counter.clone())),
        ok_steps(1),
    ));
    rig.start_session().await;
    rig.play(&tone_stream(3, 1000, 1000)).await;
    assert!(
        wait_until(5, || rig.state.tray_state().health
            == crate::quick::ListenHealth::AsrDown)
        .await,
        "连续 3 次失败应判 asr_down"
    );
    assert_eq!(counter.creates.load(Ordering::SeqCst), 1);
    // “重新检测”= 暂停再继续（quick_run 的 cmd.listen.recheck）
    rig.state.listen_pause().unwrap();
    assert!(wait_until(5, || !rig.caps.capture.is_active()).await);
    rig.state.listen_resume().unwrap();
    assert!(wait_until(5, || rig.caps.capture.is_active()).await);
    assert_eq!(
        counter.creates.load(Ordering::SeqCst),
        2,
        "asr_down 之后重新检测必须新建识别引擎，而不是沿用坏的"
    );
    rig.play(&tone_stream(1, 1000, 1000)).await;
    assert!(wait_until(5, || rig.sink.finals().len() == 1).await);
    assert_eq!(rig.sink.finals()[0].raw, Secret("healthy again".into()));
}

#[tokio::test]
async fn pause_resume_without_asr_down_keeps_the_loaded_recognizer() {
    let counter = Arc::new(CountingAsr {
        creates: AtomicU32::new(1), // 直接走“健康”脚本
    });
    let rig = Rig::new(RigOpts::new(
        Box::new(CountingAsrFactory(counter.clone())),
        ok_steps(1),
    ));
    rig.start_session().await;
    rig.state.listen_pause().unwrap();
    assert!(wait_until(5, || !rig.caps.capture.is_active()).await);
    rig.state.listen_resume().unwrap();
    assert!(wait_until(5, || rig.caps.capture.is_active()).await);
    assert_eq!(
        counter.creates.load(Ordering::SeqCst),
        2,
        "健康时暂停/恢复不重载模型（只在 start 时建过一次）"
    );
}

// ───────────── X-08 / V2-03 / P3-v1-01-2：补译 ─────────────

/// 第 1 次翻译立即失败（不可重试→进补译队列），之后每次要 `delay_ms` 才完成；记录开始/完成次数与并发峰值。
struct BackfillProbe {
    delay_ms: u64,
    started: AtomicU32,
    finished: AtomicU32,
    live: AtomicU32,
    peak: AtomicU32,
}

impl BackfillProbe {
    fn new(delay_ms: u64) -> Arc<Self> {
        Arc::new(Self {
            delay_ms,
            started: AtomicU32::new(0),
            finished: AtomicU32::new(0),
            live: AtomicU32::new(0),
            peak: AtomicU32::new(0),
        })
    }
}

impl Translator for BackfillProbe {
    fn translate<'a>(
        &'a self,
        _: &'a TranslateRequest,
    ) -> BoxFuture<'a, Result<TranslateResponse, TranslateError>> {
        Box::pin(async move {
            let n = self.started.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                return Err(TranslateError::new(TrKind::Auth));
            }
            let live = self.live.fetch_add(1, Ordering::SeqCst) + 1;
            self.peak.fetch_max(live, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(self.delay_ms)).await;
            self.live.fetch_sub(1, Ordering::SeqCst);
            self.finished.fetch_add(1, Ordering::SeqCst);
            Ok(TranslateResponse {
                text: "补译文".into(),
                backend: "probe".into(),
                model: "probe".into(),
                engine: None,
                fixes: Vec::new(),
            })
        })
    }
}

#[tokio::test]
async fn backfill_retries_on_timer_without_a_network_edge() {
    // 网络一直在线、LLM 故障（熔断）：没有“离线→在线”边沿；恢复后要靠定时重试自动补译。
    let probe = BackfillProbe::new(10);
    let mut o = RigOpts::new(Box::new(script(&["needs a late translation"])), vec![]);
    fast(&mut o);
    o.translator = Some(probe.clone());
    let rig = Rig::new(o);
    rig.start_session().await;
    rig.play(&tone_stream(1, 1000, 1000)).await;
    assert!(wait_until(5, || rig.sink.finals().len() == 1).await);
    assert!(rig.sink.finals()[0].translated.is_none(), "译文待补");
    assert!(
        wait_until(5, || rig.sink.patches().len() == 1).await,
        "没有联网事件也应由定时重试补上译文；patches={:?}",
        rig.sink.patches()
    );
    assert_eq!(rig.sink.patches()[0].text, Secret("补译文".into()));
}

/// 第 1 次（实时翻译）鉴权失败进补译队列；之后每次补译都返回“乱码/被拒”。
struct RejectingProbe {
    calls: AtomicU32,
}

impl Translator for RejectingProbe {
    fn translate<'a>(
        &'a self,
        _: &'a TranslateRequest,
    ) -> BoxFuture<'a, Result<TranslateResponse, TranslateError>> {
        Box::pin(async move {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            Err(TranslateError::new(if n == 0 {
                TrKind::Auth
            } else {
                TrKind::Bad
            }))
        })
    }
}

/// R-B2：句子自己的问题（乱码/被拒）补译限次后放弃，不再每隔几十秒无限调 API，也不堵队列。
#[tokio::test]
async fn backfill_gives_up_on_a_rejected_sentence_instead_of_retrying_forever() {
    let probe = Arc::new(RejectingProbe {
        calls: AtomicU32::new(0),
    });
    let mut o = RigOpts::new(Box::new(script(&["the model keeps refusing this"])), vec![]);
    fast(&mut o);
    o.translator = Some(probe.clone());
    let rig = Rig::new(o);
    rig.start_session().await;
    rig.play(&tone_stream(1, 1000, 1000)).await;
    assert!(wait_until(5, || rig.sink.finals().len() == 1).await);
    // 实时 1 次 + 补译 2 次（BACKFILL_BAD_MAX）后放弃。
    assert!(wait_until(8, || probe.calls.load(Ordering::SeqCst) >= 3).await);
    tokio::time::sleep(Duration::from_millis(2_500)).await; // 远超数个重试周期（30×20ms）
    assert_eq!(probe.calls.load(Ordering::SeqCst), 3, "放弃后不再重试");
    assert!(rig.sink.patches().is_empty());
}

#[tokio::test]
async fn session_end_cancels_in_flight_backfill_and_ignores_its_late_result() {
    let probe = BackfillProbe::new(600);
    let mut o = RigOpts::new(Box::new(script(&["will be cancelled"])), vec![]);
    fast(&mut o);
    o.translator = Some(probe.clone());
    let rig = Rig::new(o);
    rig.start_session().await;
    rig.play(&tone_stream(1, 1000, 1000)).await;
    assert!(wait_until(5, || rig.sink.finals().len() == 1).await);
    // 补译（第 2 次调用）已发出、还没完成
    assert!(wait_until(5, || probe.started.load(Ordering::SeqCst) >= 2).await);
    rig.state.session_end();
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert_eq!(
        probe.finished.load(Ordering::SeqCst),
        0,
        "会话结束要取消在途补译（旧行为：空跑完一次 LLM 调用）"
    );
    assert!(rig.sink.patches().is_empty());
}

#[tokio::test]
async fn backfill_shares_the_translation_concurrency_limit() {
    // 并发上限 1：补译与实时翻译共用名额，任何时刻在途翻译调用 ≤ 1（旧行为补译不占名额，可与实时句并行）。
    let probe = BackfillProbe::new(300);
    let mut o = RigOpts::new(
        Box::new(script(&[
            "first goes to backfill",
            "second live",
            "third live",
        ])),
        vec![],
    );
    fast(&mut o);
    o.translator = Some(probe.clone());
    let rig = Rig::new(o);
    rig.state
        .services()
        .config
        .set_patch(&serde_json::json!({"pipeline": {"translate_concurrency": 1}}))
        .unwrap();
    rig.state
        .config_changed(vec!["pipeline.translate_concurrency".into()]);
    rig.start_session().await;
    rig.play(&tone_stream(3, 1000, 1000)).await;
    assert!(
        wait_until(8, || rig.sink.finals().len() == 3).await,
        "三句都应定稿"
    );
    assert!(wait_until(8, || rig.sink.patches().len() == 1).await);
    assert_eq!(probe.peak.load(Ordering::SeqCst), 1, "补译不得突破并发上限");
}

// ───────────── B93 / V2-10：对方热词 ─────────────

/// 记录收到的请求（system 提示词与原文）。
struct Capture(Mutex<Vec<(String, String)>>);

impl Translator for Capture {
    fn translate<'a>(
        &'a self,
        r: &'a TranslateRequest,
    ) -> BoxFuture<'a, Result<TranslateResponse, TranslateError>> {
        self.0
            .lock()
            .unwrap()
            .push((r.system.clone(), r.text.clone()));
        Box::pin(async {
            Ok(TranslateResponse {
                text: "译文".into(),
                backend: "cap".into(),
                model: "cap".into(),
                engine: None,
                fixes: Vec::new(),
            })
        })
    }
}

fn set_hotwords(rig: &Rig, patch: serde_json::Value) {
    rig.state.services().config.set_patch(&patch).unwrap();
    rig.state.config_changed(vec!["hotwords".into()]);
}

#[tokio::test]
async fn peer_hotwords_correct_recognition_and_reach_the_translation_prompt() {
    let cap = Arc::new(Capture(Mutex::new(Vec::new())));
    let mut o = RigOpts::new(
        Box::new(script(&["we deploy on kubernetes today", "我们去迪斯尼玩"])),
        vec![],
    );
    o.translator = Some(cap.clone());
    let rig = Rig::new(o);
    set_hotwords(
        &rig,
        serde_json::json!({"hotwords": {"peer": [
            {"term": "Kubernetes", "target": "K8s 集群"},
            {"term": "迪士尼", "target": "Disney"}
        ]}}),
    );
    rig.start_session().await;
    rig.play(&tone_stream(2, 1000, 1000)).await;
    assert!(wait_until(5, || rig.sink.finals().len() == 2).await);
    let finals = rig.sink.finals();
    assert_eq!(
        finals[0].raw,
        Secret("we deploy on Kubernetes today".into()),
        "英文热词按热词写法统一大小写"
    );
    assert_eq!(
        finals[1].raw,
        Secret("我们去迪士尼玩".into()),
        "近音（s/sh）按热词纠正"
    );
    // 校正后的文本喂给翻译与 speak 串音比对
    let sent = cap.0.lock().unwrap().clone();
    assert!(sent[0].1.contains("Kubernetes"));
    assert!(sent[0].0.contains("K8s 集群"), "命中的热词注入提示词");
    assert!(sent[1].0.contains("Disney"));
    assert_eq!(
        rig.peer_texts.lock().unwrap()[0],
        "we deploy on Kubernetes today"
    );
}

#[tokio::test]
async fn hotwords_disabled_or_pinyin_off_are_respected() {
    // enabled=false：完全不校正、不注入
    let cap = Arc::new(Capture(Mutex::new(Vec::new())));
    let mut o = RigOpts::new(Box::new(script(&["we deploy on kubernetes today"])), vec![]);
    o.translator = Some(cap.clone());
    let rig = Rig::new(o);
    set_hotwords(
        &rig,
        serde_json::json!({"hotwords": {"enabled": false, "peer": [{"term": "Kubernetes", "target": "K8s 集群"}]}}),
    );
    rig.start_session().await;
    rig.play(&tone_stream(1, 1000, 1000)).await;
    assert!(wait_until(5, || rig.sink.finals().len() == 1).await);
    assert_eq!(
        rig.sink.finals()[0].raw,
        Secret("we deploy on kubernetes today".into())
    );
    assert!(!cap.0.lock().unwrap()[0].0.contains("K8s 集群"));

    // pinyin=false：近音不再改（只做精确遍）
    let o = RigOpts::new(Box::new(script(&["我们去迪斯尼玩"])), ok_steps(1));
    let rig = Rig::new(o);
    set_hotwords(
        &rig,
        serde_json::json!({"hotwords": {"pinyin": false, "peer": [{"term": "迪士尼"}]}}),
    );
    rig.start_session().await;
    rig.play(&tone_stream(1, 1000, 1000)).await;
    assert!(wait_until(5, || rig.sink.finals().len() == 1).await);
    assert_eq!(rig.sink.finals()[0].raw, Secret("我们去迪斯尼玩".into()));
}

// ───────────── T2：设备采样率不被重采样器接受 ─────────────

/// 采样率为 0（或超出重采样器支持范围）= 这台设备的输入格式暂不支持：
/// 必须让用户看见（`E_DEVICE_FORMAT_UNSUPPORTED` 横幅），不能每帧静默丢弃；
/// 同一段故障只上报一次（不刷屏）。
#[tokio::test]
async fn unsupported_system_audio_rate_reports_once_and_is_not_silent() {
    use std::sync::Arc;

    use ptt_platform::{AudioFrame, FrameSource};

    let mut o = RigOpts::new(Box::new(script(&["never"])), ok_steps(0));
    fast(&mut o);
    let rig = Rig::new(o);
    rig.start_session().await;
    // 先跑一帧正常 16k，确保引擎与分段器已就绪、确实在“听”。
    rig.play(&tone_stream(1, 100, 100)).await;
    // 运行中设备切到一个不支持的采样率：连续推几帧，验证去重。
    for _ in 0..4 {
        rig.caps.capture.push_frame(AudioFrame {
            samples: Arc::from(vec![0.1_f32; 1_600]),
            sample_rate: 0,
            channels: 1,
            ts_mono_ns: 0,
            source: FrameSource::SystemMix,
        });
        tokio::task::yield_now().await;
    }
    assert!(
        wait_until(5, || banners(&rig)
            .iter()
            .any(|c| c == "E_DEVICE_FORMAT_UNSUPPORTED"))
        .await,
        "采样率不支持必须上报，不能静默丢帧：{:?}",
        banners(&rig)
    );
    let n = banners(&rig)
        .iter()
        .filter(|c| *c == "E_DEVICE_FORMAT_UNSUPPORTED")
        .count();
    assert_eq!(n, 1, "同一段故障只报一次：{:?}", banners(&rig));
}
