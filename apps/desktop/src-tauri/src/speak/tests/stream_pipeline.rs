//! 性能包 A/C/E：原文先上屏、译文流式、降级/预算、预热、句级合成流水线（假时钟 = tokio 暂停时间）。

use super::*;

use ptt_platform::TtsChunk;
use ptt_translate::fake::{FakeStreamTranslator, StreamPlan};
use ptt_translate::Translator;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::super::ports::{SpeechSynth, SynthReq};

fn deltas(h: &Harness) -> Vec<(String, bool)> {
    h.seen
        .iter()
        .filter_map(|n| match n {
            Notice::SpeakDelta { text, reset, .. } => Some((text.0.clone(), *reset)),
            _ => None,
        })
        .collect()
}

fn idx(h: &Harness, f: impl Fn(&Notice) -> bool) -> Option<usize> {
    h.seen.iter().position(f)
}

fn stream_harness(
    plans: Vec<StreamPlan>,
    plain: Vec<Step>,
    c: SpeakCfg,
) -> (Harness, Arc<FakeStreamTranslator>) {
    let tr = Arc::new(FakeStreamTranslator::new(plans, plain));
    let h = Harness::with_translator(
        c,
        vec![Ok("你好")],
        tr.clone() as Arc<dyn Translator>,
        FakeSynth::new(24_000, 500),
        None,
    );
    (h, tr)
}

/// A：识别一完成就发原文（早于任何译文增量与确认请求），译文增量按序到达，整句仍经确认窗。
#[tokio::test(start_paused = true)]
async fn source_first_then_ordered_deltas_then_confirm() {
    let (mut h, _tr) = stream_harness(
        vec![StreamPlan::ok(&[(100, "Hel"), (100, "lo")], "Hello")],
        vec![],
        cfg(),
    );
    h.speak(600);
    h.wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    let src = idx(
        &h,
        |n| matches!(n, Notice::SpeakSrc { src, .. } if src.0 == "你好"),
    )
    .expect("src shown");
    let d0 = idx(&h, |n| matches!(n, Notice::SpeakDelta { .. })).expect("delta");
    let conf = idx(&h, |n| matches!(n, Notice::ConfirmRequest { .. })).unwrap();
    assert!(src < d0 && d0 < conf);
    assert_eq!(
        deltas(&h),
        vec![("Hel".into(), false), ("lo".into(), false)]
    );
}

/// A：`subtitle.trans_stream` 关 → 不发增量，但原文仍先出。
#[tokio::test(start_paused = true)]
async fn trans_stream_off_sends_no_deltas_but_source_still_first() {
    let mut c = cfg();
    c.trans_stream = false;
    let (mut h, _tr) = stream_harness(
        vec![StreamPlan::ok(&[(50, "He"), (50, "llo")], "Hello")],
        vec![],
        c,
    );
    h.speak(600);
    h.wait_for(|n| matches!(n, Notice::ConfirmRequest { dst, .. } if dst.0 == "Hello"))
        .await;
    assert!(h.saw(|n| matches!(n, Notice::SpeakSrc { .. })));
    assert!(deltas(&h).is_empty());
}

/// E：首 token 5 s 超时 → 清空显示 → 非流式重试一次，句子不丢；耗时≈5 s（假时钟）。
#[tokio::test(start_paused = true)]
async fn first_token_timeout_degrades_to_plain_and_keeps_the_sentence() {
    let (mut h, tr) = stream_harness(
        vec![StreamPlan::hang_before_first()],
        vec![Step::ok("Hello")],
        cfg(),
    );
    let t0 = tokio::time::Instant::now();
    h.speak(600);
    h.wait_for(|n| matches!(n, Notice::ConfirmRequest { dst, .. } if dst.0 == "Hello"))
        .await;
    assert!(t0.elapsed() >= Duration::from_secs(5));
    assert!(t0.elapsed() < Duration::from_secs(12));
    assert_eq!(deltas(&h), vec![(String::new(), true)]);
    assert_eq!((tr.stream_calls(), tr.plain_calls()), (1, 1));
}

/// E：预算耗尽 → 走既有降级（保留原文 + 错误横幅），状态机不再叠加自己的重试。
#[tokio::test(start_paused = true)]
async fn budget_exhaustion_degrades_once_without_stacking_retries() {
    let (mut h, tr) = stream_harness(
        vec![
            StreamPlan::hang_before_first(),
            StreamPlan::hang_before_first(),
        ],
        vec![
            Step::ok("late").delayed(60_000),
            Step::ok("late").delayed(60_000),
        ],
        cfg(),
    );
    let t0 = tokio::time::Instant::now();
    h.speak(600);
    h.wait_for(is_banner(ErrorCode::TrTimeout)).await;
    assert!(
        t0.elapsed() <= Duration::from_secs(14),
        "总预算封顶 ≈12 s，实际 {:?}",
        t0.elapsed()
    );
    h.settle().await;
    assert_eq!(tr.stream_calls(), 1, "不再有第二轮（状态机重试被抑制）");
    assert_eq!(tr.plain_calls(), 1);
    assert!(!h.saw(|n| matches!(n, Notice::ConfirmRequest { .. })));
}

/// E：取消 → 翻译立即中止，之后不再有任何增量/确认。
#[tokio::test(start_paused = true)]
async fn cancel_stops_streaming_translation_immediately() {
    let (mut h, tr) = stream_harness(
        vec![StreamPlan::stall_after(&[(100, "He")])],
        vec![Step::ok("Hello")],
        cfg(),
    );
    h.speak(600);
    h.wait_for(|n| matches!(n, Notice::SpeakDelta { .. })).await;
    h.h.send(Input::Cancel);
    h.wait_phase(Phase::Idle).await;
    tokio::time::sleep(Duration::from_secs(20)).await;
    h.settle().await;
    assert_eq!(tr.plain_calls(), 0, "取消后不得再降级重试");
    assert!(!h.saw(|n| matches!(n, Notice::ConfirmRequest { .. })));
}

/// E：按下发言键即预热 LLM 连接；10 s 内再按不重复。
#[tokio::test(start_paused = true)]
async fn press_warms_llm_once_within_ten_seconds() {
    let (mut h, tr) = stream_harness(vec![], vec![], cfg());
    h.press();
    h.settle().await;
    assert_eq!(tr.warms(), 1);
    h.release(100);
    h.press();
    h.settle().await;
    assert_eq!(tr.warms(), 1, "10 s 内不重复预热");
}

// ───────────── C：句级合成流水线 ─────────────

/// 慢块合成：第 i 块在 `gap_ms * i` 之后才出（假时钟）。
struct GappedSynth {
    chunks: usize,
    gap_ms: u64,
    per_chunk_ms: u32,
}

impl SpeechSynth for GappedSynth {
    fn synth(
        &self,
        _req: SynthReq,
        _cancel: CancellationToken,
    ) -> ptt_platform::BoxFuture<Result<Vec<TtsChunk>, super::super::ports::SpeakError>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn synth_stream(
        &self,
        _req: SynthReq,
        cancel: CancellationToken,
        tx: mpsc::UnboundedSender<TtsChunk>,
    ) -> ptt_platform::BoxFuture<Result<(), super::super::ports::SpeakError>> {
        let (n, gap, ms) = (self.chunks, self.gap_ms, self.per_chunk_ms);
        Box::pin(async move {
            for i in 0..n {
                if i > 0 {
                    tokio::select! {
                        () = tokio::time::sleep(Duration::from_millis(gap)) => {}
                        () = cancel.cancelled() => return Err(super::super::ports::SpeakError::Tts("cancelled".into())),
                    }
                }
                let len = (24_000 * ms / 1000) as usize;
                let samples: Vec<f32> = (0..len)
                    .map(|k| 0.3 * (2.0 * std::f32::consts::PI * 300.0 * k as f32 / 24_000.0).sin())
                    .collect();
                let _ = tx.send(TtsChunk {
                    samples,
                    sample_rate: 24_000,
                    is_last: i + 1 == n,
                });
            }
            Ok(())
        })
    }
}

fn pipeline_harness(synth: Arc<GappedSynth>) -> Harness {
    let mut c = cfg();
    c.step.confirm = false;
    c.lead_in_ms = 0;
    let tr = Arc::new(FakeTranslator::new(vec![Step::ok("Hello")]));
    Harness::with_translator(
        c,
        vec![Ok("你好")],
        tr as Arc<dyn Translator>,
        FakeSynth::new(24_000, 500),
        Some(synth as Arc<dyn SpeechSynth>),
    )
}

/// C：首块合成好就出声，后续块（间隔 2 s）到达后无缝续播，整句 = 各块之和，不重叠。
#[tokio::test(start_paused = true)]
async fn first_chunk_plays_before_the_rest_is_synthesised_and_rest_follows() {
    let synth = Arc::new(GappedSynth {
        chunks: 3,
        gap_ms: 2_000,
        per_chunk_ms: 500,
    });
    let mut h = pipeline_harness(synth);
    h.speak(600);
    // 自动发出：撤回窗约 1.2 s 后开闸；此时第 2 块（t≈2 s）还没合成出来，首块应已在写麦。
    tokio::time::sleep(Duration::from_millis(1_800)).await;
    h.settle().await;
    let early = h.sink.samples().len();
    assert!(early > 0, "首块已出声");
    assert!(
        early < 3 * 24_000 / 2 * 2,
        "整句还没有写完（只有首块的量级）：{early}"
    );
    h.wait_phase(Phase::Idle).await;
    // 3 块 × 500 ms @24k→48k 双声道（lead_in=0）：1500 ms * 48 * 2 = 144_000 样本（±重采样滞留的几个样本）。
    let total = h.sink.samples().len() as i64;
    assert!((total - 144_000).abs() < 400, "total {total}");
}

/// C：播放中取消 → 立即停写、不再续播后续块（紧急停声）。
#[tokio::test(start_paused = true)]
async fn cancel_interrupts_the_pipeline_immediately() {
    let synth = Arc::new(GappedSynth {
        chunks: 3,
        gap_ms: 2_000,
        per_chunk_ms: 500,
    });
    let mut h = pipeline_harness(synth);
    h.speak(600);
    tokio::time::sleep(Duration::from_millis(1_800)).await;
    h.settle().await;
    h.h.send(Input::Cancel);
    h.wait_phase(Phase::Idle).await;
    let at_cancel = h.sink.samples().len();
    tokio::time::sleep(Duration::from_secs(10)).await;
    h.settle().await;
    // 取消后至多再补一段 20 ms 淡出尾；后续块绝不再写。
    assert!(
        h.sink.samples().len() <= at_cancel + 48 * 2 * 25,
        "取消后仍在写：{} → {}",
        at_cancel,
        h.sink.samples().len()
    );
}

// ───────────── N-745：句首预缓冲与欠载自适应 ─────────────

fn tone_chunk(ms: u32, is_last: bool) -> TtsChunk {
    let len = (24_000 * ms / 1000) as usize;
    TtsChunk {
        samples: (0..len)
            .map(|k| 0.3 * (2.0 * std::f32::consts::PI * 300.0 * k as f32 / 24_000.0).sin())
            .collect(),
        sample_rate: 24_000,
        is_last,
    }
}

/// 流水线句：首块 100ms，后续每 400ms 才来一块（每块 100ms 音频）→ 每块之间都停顿一次；
/// 同一句欠载 >2 次后，本会话的预缓冲目标提到 400ms；整句音频一个样本都不丢（不补静音）。
#[tokio::test(start_paused = true)]
async fn repeated_underruns_boost_the_prebuffer_and_lose_no_audio() {
    let mut c = cfg();
    c.lead_in_ms = 0;
    let (mut a, mut rx, sink) = super::mk_actor_sink(c);
    let fmt = a.deps.sink.format();
    let mut renderer = super::super::audio::ProgressiveRenderer::new(fmt, 0, a.cfg.loudness);
    let first = renderer.push(&tone_chunk(100, false));
    let (tx, chunk_rx) = mpsc::unbounded_channel();
    let tag = a.tag(ptt_core::UtteranceId(1));
    a.start_playback(
        tag,
        first,
        Some(super::super::TailFeed {
            renderer,
            rx: chunk_rx,
            engine: None,
            second_chunk: true,
        }),
    );
    assert!(!a.jitter.lock().unwrap().is_boosted());
    for i in 0..5 {
        tokio::time::sleep(Duration::from_millis(400)).await;
        let _ = tx.send(tone_chunk(100, i == 4));
    }
    drop(tx); // 合成结束 = 发送端关闭（真实 `synth_stream` 同）
              // 播放任务结束会发 PlayDone 给 actor 的队列
    let done = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let Some(Msg::PlayDone { res, .. }) = rx.recv().await {
                return res;
            }
        }
    })
    .await
    .expect("play done");
    assert!(done.is_ok());
    assert!(
        a.jitter.lock().unwrap().is_boosted(),
        "单句欠载 >2 次 → 提高预缓冲"
    );
    // 6 块 × 100ms @48k 双声道 = 6×9600 = 57_600 样本（±重采样滞留）：一个样本都不丢，也没有补出来的静音
    let total = sink.samples().len() as i64;
    assert!((total - 57_600).abs() < 600, "total {total}");
    // 会话结束恢复
    a.on_input(Input::SessionEnd);
    assert!(!a.jitter.lock().unwrap().is_boosted());
}

/// 句首预缓冲：目标 250ms、首块只有 100ms → 要等到累计够了才写第一个样本（第 3 块到达后）。
#[tokio::test(start_paused = true)]
async fn first_write_waits_for_the_prebuffer_target() {
    let mut c = cfg();
    c.lead_in_ms = 0;
    c.jitter_ms = 250;
    let (mut a, _rx, sink) = super::mk_actor_sink(c);
    let fmt = a.deps.sink.format();
    let mut renderer = super::super::audio::ProgressiveRenderer::new(fmt, 0, a.cfg.loudness);
    let first = renderer.push(&tone_chunk(100, false));
    let (tx, chunk_rx) = mpsc::unbounded_channel();
    let tag = a.tag(ptt_core::UtteranceId(1));
    a.start_playback(
        tag,
        first,
        Some(super::super::TailFeed {
            renderer,
            rx: chunk_rx,
            engine: None,
            second_chunk: true,
        }),
    );
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert_eq!(sink.samples().len(), 0, "100ms < 250ms：还在预缓冲");
    tx.send(tone_chunk(100, false)).unwrap();
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert_eq!(sink.samples().len(), 0, "200ms < 250ms");
    tx.send(tone_chunk(100, true)).unwrap();
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert!(!sink.samples().is_empty(), "整句到齐/够 250ms → 开播");
}

/// N-1148：首块音频再长（这里 400ms > 目标 120ms）也不能只凭首块开播——第二块没到前先别出声，
/// 否则第二块合成慢于「首块时长 − 写出领先量」时首块边界会欠载（R2 实测形态）。
#[tokio::test(start_paused = true)]
async fn one_large_chunk_still_waits_for_the_second() {
    let mut c = cfg();
    c.lead_in_ms = 0;
    c.jitter_ms = 120;
    let (mut a, _rx, sink) = super::mk_actor_sink(c);
    let fmt = a.deps.sink.format();
    let mut renderer = super::super::audio::ProgressiveRenderer::new(fmt, 0, a.cfg.loudness);
    let first = renderer.push(&tone_chunk(400, false));
    let (tx, chunk_rx) = mpsc::unbounded_channel();
    let tag = a.tag(ptt_core::UtteranceId(1));
    a.start_playback(
        tag,
        first,
        Some(super::super::TailFeed {
            renderer,
            rx: chunk_rx,
            engine: Some(ptt_tts::engine::EngineId::Kokoro),
            second_chunk: true,
        }),
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        sink.samples().is_empty(),
        "400ms > 120ms 但只有首块：仍不播"
    );
    tx.send(tone_chunk(400, true)).unwrap();
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert!(!sink.samples().is_empty(), "第二块到手 → 开播");
}

/// 票 75：melo/vctk 的 RTF 下第二块必能在首块播完前合成好 → 首块够目标音频就开播，不再空等第二块。
#[tokio::test(start_paused = true)]
async fn low_rtf_engine_opens_on_the_first_chunk() {
    for engine in [
        ptt_tts::engine::EngineId::Melo,
        ptt_tts::engine::EngineId::Vctk,
    ] {
        let mut c = cfg();
        c.lead_in_ms = 0;
        c.jitter_ms = 120;
        let (mut a, _rx, sink) = super::mk_actor_sink(c);
        let fmt = a.deps.sink.format();
        let mut renderer = super::super::audio::ProgressiveRenderer::new(fmt, 0, a.cfg.loudness);
        let first = renderer.push(&tone_chunk(400, false));
        let (_tx, chunk_rx) = mpsc::unbounded_channel();
        let second_chunk = super::super::jitter::needs_second_chunk(engine, 400);
        assert!(!second_chunk, "{} 的第二块赶得上首块", engine.token());
        let tag = a.tag(ptt_core::UtteranceId(1));
        a.start_playback(
            tag,
            first,
            Some(super::super::TailFeed {
                renderer,
                rx: chunk_rx,
                engine: Some(engine),
                second_chunk,
            }),
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert!(
            !sink.samples().is_empty(),
            "{} 首块（400ms > 目标 120ms）即开播，不等第二块",
            engine.token()
        );
    }
}

/// N-1148：第二块迟迟不来时不能用「等第二块」卡死首字——等满 500ms 兜底放行。
#[tokio::test(start_paused = true)]
async fn prebuffer_timeout_releases_with_only_one_chunk() {
    let mut c = cfg();
    c.lead_in_ms = 0;
    c.jitter_ms = 120;
    let (mut a, _rx, sink) = super::mk_actor_sink(c);
    let fmt = a.deps.sink.format();
    let mut renderer = super::super::audio::ProgressiveRenderer::new(fmt, 0, a.cfg.loudness);
    let first = renderer.push(&tone_chunk(400, false));
    let (_tx, chunk_rx) = mpsc::unbounded_channel();
    let tag = a.tag(ptt_core::UtteranceId(1));
    a.start_playback(
        tag,
        first,
        Some(super::super::TailFeed {
            renderer,
            rx: chunk_rx,
            engine: Some(ptt_tts::engine::EngineId::Kokoro),
            second_chunk: true,
        }),
    );
    tokio::time::sleep(Duration::from_millis(450)).await;
    assert!(sink.samples().is_empty(), "未到 500ms：还在等第二块");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!sink.samples().is_empty(), "等满 500ms → 兜底开播");
}

/// 句首预缓冲期间被取消：什么都没播出，不能补淡出尾（否则凭空吐出一小段句首音）。
#[tokio::test(start_paused = true)]
async fn cancel_during_prebuffer_writes_nothing() {
    let mut c = cfg();
    c.lead_in_ms = 0;
    c.jitter_ms = 400;
    let (mut a, _rx, sink) = super::mk_actor_sink(c);
    let fmt = a.deps.sink.format();
    let mut renderer = super::super::audio::ProgressiveRenderer::new(fmt, 0, a.cfg.loudness);
    let first = renderer.push(&tone_chunk(100, false));
    let (_tx, chunk_rx) = mpsc::unbounded_channel();
    let tag = a.tag(ptt_core::UtteranceId(1));
    a.start_playback(
        tag,
        first,
        Some(super::super::TailFeed {
            renderer,
            rx: chunk_rx,
            engine: None,
            second_chunk: true,
        }),
    );
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(sink.samples().is_empty(), "还在预缓冲");
    a.stop_playback();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        sink.samples().is_empty(),
        "取消后没有任何写入（没有淡出尾）"
    );
}

// ───────────── N-863：写出端稳定领先播放头（合成声卡顿的根因） ─────────────

/// 真实 actor + 真实播放任务：整句 3 s 的译音，开播后写入量始终领先“已播放时长” ≈ 一个领先量，
/// 而不是旧实现的“0~1 块”（那样每个块边界都可能让设备缓冲抽干 → 断音）。
#[tokio::test(start_paused = true)]
async fn playback_keeps_the_writer_ahead_of_the_play_head() {
    let mut c = cfg();
    c.step.confirm = false;
    c.lead_in_ms = 0;
    let mut h = Harness::new(
        c,
        vec![Ok("你好")],
        vec![Step::ok("Hello")],
        FakeSynth::new(24_000, 3_000),
    );
    h.speak(600);
    // 等到第一次写入
    let t0 = loop {
        tokio::time::sleep(Duration::from_millis(10)).await;
        h.settle().await;
        if !h.sink.samples().is_empty() {
            break tokio::time::Instant::now();
        }
    };
    // 48kHz 双声道：每毫秒 96 个样本
    let ahead_at = |h: &Harness, t0: tokio::time::Instant| -> i64 {
        let written_ms = h.sink.samples().len() as i64 / 96;
        written_ms - t0.elapsed().as_millis() as i64
    };
    for step in 1..=18 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        h.settle().await;
        let ahead = ahead_at(&h, t0);
        assert!(
            (150..=320).contains(&ahead),
            "第 {step} 个 100ms：写入领先播放头 {ahead}ms（应稳定在领先量附近，旧实现 ≤100）"
        );
    }
    h.wait_phase(Phase::Idle).await;
    // 收句时音频已真正播完（不提前收句让回声门控早放行）：总时长 ≈ 3 s
    assert!(t0.elapsed().as_millis() >= 2_900, "{:?}", t0.elapsed());
}

// ───────────── T-07：打断淡出尾取真实播放头 ─────────────

/// 首块 100ms（小于预缓冲目标 120ms）迫使播放任务等到 `gap_ms` 后的第二块才开播；
/// 之后每 20ms 送一个 100ms 的标记块，每块音高不同 → 淡出尾的主频能反推“从第几毫秒起取样本”。
struct PrebufferSynth {
    gap_ms: u64,
}

/// 第 `i` 个 100ms 块的标记音高（Hz）：块序号可反推，2 块相差 120 Hz 足够区分。
fn chunk_hz(i: u32) -> f32 {
    400.0 + 60.0 * i as f32
}

fn marker_chunk(ms: u32, hz: f32, is_last: bool) -> TtsChunk {
    let len = (24_000 * ms / 1000) as usize;
    TtsChunk {
        samples: (0..len)
            .map(|k| 0.3 * (2.0 * std::f32::consts::PI * hz * k as f32 / 24_000.0).sin())
            .collect(),
        sample_rate: 24_000,
        is_last,
    }
}

impl SpeechSynth for PrebufferSynth {
    fn synth(
        &self,
        _req: SynthReq,
        _cancel: CancellationToken,
    ) -> ptt_platform::BoxFuture<Result<Vec<TtsChunk>, super::super::ports::SpeakError>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn synth_stream(
        &self,
        _req: SynthReq,
        cancel: CancellationToken,
        tx: mpsc::UnboundedSender<TtsChunk>,
    ) -> ptt_platform::BoxFuture<Result<(), super::super::ports::SpeakError>> {
        let gap = self.gap_ms;
        Box::pin(async move {
            let _ = tx.send(marker_chunk(100, chunk_hz(0), false));
            tokio::select! {
                () = tokio::time::sleep(Duration::from_millis(gap)) => {}
                () = cancel.cancelled() => return Err(super::super::ports::SpeakError::Tts("cancelled".into())),
            }
            for i in 1..=13u32 {
                let _ = tx.send(marker_chunk(100, chunk_hz(i), i == 13));
                if i < 13 {
                    tokio::select! {
                        () = tokio::time::sleep(Duration::from_millis(20)) => {}
                        () = cancel.cancelled() => return Err(super::super::ports::SpeakError::Tts("cancelled".into())),
                    }
                }
            }
            Ok(())
        })
    }
}

/// 尾段主频（过零估计）：20ms 淡出尾在 48k 双声道下约 1920 个样本。
fn tail_hz(samples: &[f32], sample_rate: u32) -> f32 {
    let mono: Vec<f32> = samples.iter().step_by(2).copied().collect();
    let crossings = mono
        .windows(2)
        .filter(|p| (p[0] >= 0.0) != (p[1] >= 0.0))
        .count();
    crossings as f32 * sample_rate as f32 / (2.0 * mono.len().max(1) as f32)
}

/// T-07：打断/撤回的淡出尾必须从**真实播放头**取样本。
/// 首块 100ms 不够预缓冲（120ms），播放任务一直等到 1500ms 的第二块才开播；之后每 20ms 到一块，
/// 写端稳定领先 200ms。测试在 1950ms 取消：真实播放头 ≈450ms（第 5 个 100ms 块，640 Hz），
/// 而“已写进度/开播起墙钟”≈700ms（第 8 块，820 Hz）——旧实现会从这里取尾，听感就是“跳字”。
#[tokio::test(start_paused = true)]
async fn interrupt_fade_tail_starts_at_the_real_playhead() {
    let mut c = cfg();
    c.step.confirm = false;
    c.lead_in_ms = 0;
    let synth = Arc::new(PrebufferSynth { gap_ms: 1_500 });
    let tr = Arc::new(FakeTranslator::new(vec![Step::ok("Hello")]));
    let mut h = Harness::with_translator(
        c,
        vec![Ok("你好")],
        tr as Arc<dyn Translator>,
        FakeSynth::new(24_000, 500),
        Some(synth as Arc<dyn SpeechSynth>),
    );
    h.speak(600);
    h.wait_phase(Phase::Outputting).await;
    // 以“已写出口 700ms（48k 双声道 = 96 样本/毫秒）”为取消点：此时写端已领先 200–300ms，
    // 真实播放头 ≈400–500ms（第 5/6 块），而“已写进度”=700ms（第 8 块）。
    while h.sink.samples().len() < 700 * 96 {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    h.h.send(Input::Cancel);
    h.wait_phase(Phase::Idle).await;
    h.settle().await;
    let cleared = h.sink.cleared_at();
    let start = *cleared.last().expect("取消时清空出口");
    let new = h.sink.samples();
    let tail = &new[start.min(new.len())..];
    assert!(
        tail.len() >= 48 * 2 * 15,
        "应补 20ms 淡出尾（实际 {} 样本）",
        tail.len()
    );
    let hz = tail_hz(tail, 48_000);
    let (lo, hi) = (chunk_hz(4) - 40.0, chunk_hz(5) + 40.0);
    assert!(
        (lo..=hi).contains(&hz),
        "淡出尾应从真实播放头≈400–500ms（{}–{} Hz）取；按“已写进度”(700ms, {} Hz)取会超上限，实测 {hz} Hz",
        chunk_hz(4),
        chunk_hz(5),
        chunk_hz(7)
    );
}
