//! 旁听链路：识别→翻译→字幕、门控、暂停、语言提示、积压。

use super::*;
use crate::listen::ports::{ListenReplay, PatchField, PatchStatus};
use crate::quick::{HudPhase, ListenHealth};

/// 仍保留落盘音频、可“重新识别”的句 id（与 `spill.rs` 同口径）。
fn retryable(rig: &Rig) -> Vec<u64> {
    rig.pipeline
        .shared
        .retryable
        .lock()
        .unwrap()
        .iter()
        .copied()
        .collect()
}

#[tokio::test]
async fn chain_recognizes_translates_and_emits_final_in_order() {
    let rig = Rig::new(RigOpts::new(
        Box::new(script(&["first sentence here", "second sentence here"])),
        ok_steps(2),
    ));
    rig.start_session().await;
    assert_eq!(rig.state.snapshot().state.listen, ptt_app_phase_capturing());
    rig.play(&tone_stream(2, 1000, 1000)).await;
    assert!(
        wait_until(5, || rig.sink.finals().len() == 2).await,
        "两句都应定稿；实际 {:?}",
        rig.sink.finals()
    );
    let finals = rig.sink.finals();
    assert_eq!(finals[0].raw, Secret("first sentence here".into()));
    assert_eq!(finals[0].translated, Some(Secret("译文1".into())));
    assert_eq!(finals[1].translated, Some(Secret("译文2".into())));
    assert!(finals[0].utt_id < finals[1].utt_id);
    // 草稿先于定稿：识别中占位（无原文）→ 带原文的草稿 → 定稿
    let drafts = rig.sink.drafts();
    let first = finals[0].utt_id;
    // （译文流式的增量草稿 `Stable` 不算占位/原文草稿，见 lang_stream.rs）
    let mine: Vec<_> = drafts
        .iter()
        .filter(|d| d.utt_id == first && d.stage != crate::listen::ports::DraftStage::Stable)
        .collect();
    assert_eq!(mine.len(), 2);
    assert!(mine[0].raw.is_none() && mine[1].raw.is_some());
    // 对方文本/语音时长已喂给 speak 侧通道
    assert_eq!(rig.peer_texts.lock().unwrap().len(), 2);
    assert_eq!(rig.peer_speech.lock().unwrap().len(), 2);
    assert!(rig.peer_speech.lock().unwrap().iter().all(|d| *d >= 900));
    // 落库：两句，含译文
    let sid = rig.state.snapshot().session_id.unwrap();
    let rows = rig
        .state
        .services()
        .store
        .lock()
        .unwrap()
        .list_utterances(i64::try_from(sid).unwrap());
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].translated.as_deref(), Some("译文1"));
    // 字幕模式不朗读；没有错误横幅
    assert!(rig.voice.spoken().is_empty());
    assert!(banners(&rig).is_empty());
    rig.state.session_end();
    assert!(wait_until(5, || !rig.caps.capture.is_active()).await);
}

/// ORD-3：识别任务「谁先抢到锁」不得决定定稿顺序。
/// 钩子把 utt 1 的识别任务闸在入口，让 utt 2 的识别先起跑并先出结果；
/// 定稿仍必须按 `utt_id` 严格递增（顺序闸门在识别前放行）。
#[tokio::test]
async fn asr_admission_delay_does_not_reorder_finals() {
    use crate::listen::actor::admission;
    admission::reset();
    let rig = Rig::new(RigOpts::new(
        Box::new(script(&["first sentence here", "second sentence here"])),
        ok_steps(2),
    ));
    rig.start_session().await;
    admission::hold(1);
    rig.play(&tone_stream(2, 1000, 1000)).await;
    assert!(
        wait_until(5, || admission::started(2)).await,
        "第二句的识别任务应先起跑：{:?}",
        rig.sink.finals()
    );
    // 留足时间让第二句在无闸时先定稿（这正是要消除的行为）。
    tokio::time::sleep(Duration::from_millis(150)).await;
    admission::release(1);
    assert!(
        wait_until(5, || rig.sink.finals().len() == 2).await,
        "两句都应定稿：{:?}",
        rig.sink.finals()
    );
    let ids: Vec<u64> = rig.sink.finals().iter().map(|f| f.utt_id).collect();
    assert!(
        ids.windows(2).all(|w| w[0] < w[1]),
        "定稿顺序必须按 utt_id 严格递增（识别起跑顺序不得决定顺序）：{ids:?}"
    );
    assert_eq!(rig.pipeline.stats().asr_drop_total, 0, "识别不丢句");
    admission::reset();
    rig.state.session_end();
}

/// T-ORD-1 续（CodeRabbit Major 1）：翻译完成先后不得决定定稿顺序。
/// 翻译并发 2：utt 1 的翻译一直不返回，utt 2 先译完；utt 2 的 `subtitle_final`
/// 必须等 utt 1 定稿后才发（普通 final 的 `utt_id` 严格递增），`late` final 不进这个序列。
/// 第一句的翻译一直挂起，其余立即返回；`calls` = 已发起的翻译调用数。
struct HoldFirst {
    calls: AtomicUsize,
    release: tokio::sync::Notify,
}

impl HoldFirst {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
            release: tokio::sync::Notify::new(),
        })
    }
}

impl Translator for HoldFirst {
    fn translate<'a>(
        &'a self,
        req: &'a TranslateRequest,
    ) -> BoxFuture<'a, Result<TranslateResponse, TranslateError>> {
        let first = req.id.0 == 1;
        let text = format!("译{}", req.id.0);
        self.calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            if first {
                self.release.notified().await;
            }
            Ok(TranslateResponse {
                text,
                backend: "hold".into(),
                model: String::new(),
                engine: None,
                fixes: Vec::new(),
            })
        })
    }
}

#[tokio::test]
async fn translate_completion_order_does_not_reorder_finals() {
    let hold = HoldFirst::new();
    let mut o = RigOpts::new(
        Box::new(script(&["first sentence here", "second sentence here"])),
        vec![],
    );
    o.translator = Some(hold.clone());
    o.config_patch = Some(serde_json::json!({
        "pipeline": {"translate_concurrency": 2},
        "subtitle": {"trans_stream": false}
    }));
    let rig = Rig::new(o);
    rig.start_session().await;
    rig.play(&tone_stream(2, 1000, 1000)).await;
    assert!(
        wait_until(5, || hold.calls.load(Ordering::SeqCst) == 2).await,
        "并发 2 时两句翻译都应发起：{:?}",
        rig.sink.finals()
    );
    // 不给 utt 1 放行，让 utt 2 先译完；定稿必须保持等待。
    tokio::time::sleep(Duration::from_millis(200)).await;
    let early: Vec<u64> = rig.sink.finals().iter().map(|f| f.utt_id).collect();
    assert!(
        early.is_empty(),
        "utt 1 未定稿前不得先发 utt 2 的 subtitle_final：{early:?}"
    );
    hold.release.notify_one();
    assert!(
        wait_until(5, || rig.sink.finals().len() == 2).await,
        "放行后两句都应定稿：{:?}",
        rig.sink.finals()
    );
    let ids: Vec<u64> = rig.sink.finals().iter().map(|f| f.utt_id).collect();
    assert_eq!(ids, vec![1, 2], "定稿顺序必须按 utt_id 严格递增：{ids:?}");
    assert_eq!(rig.pipeline.stats().asr_drop_total, 0, "识别不丢句");
    rig.state.session_end();
}

/// spec/audio-pipeline/01c:21 的 1.5s 逃生口：前句译文一直不返回时，最多等 `ORDER_WAIT_MS`，
/// 前句先以「译文待补」（`translated=null`，仅原文）定稿，后句随后上屏；不得无限期压住后句。
#[tokio::test]
async fn slow_first_translation_escapes_after_order_wait() {
    let hold = HoldFirst::new();
    let mut o = RigOpts::new(
        Box::new(script(&["first sentence here", "second sentence here"])),
        vec![],
    );
    o.translator = Some(hold.clone());
    o.config_patch = Some(serde_json::json!({
        "pipeline": {"translate_concurrency": 2},
        "subtitle": {"trans_stream": false}
    }));
    let rig = Rig::new(o);
    rig.start_session().await;
    rig.play(&tone_stream(2, 1000, 1000)).await;
    assert!(
        wait_until(5, || hold.calls.load(Ordering::SeqCst) == 2).await,
        "并发 2 时两句翻译都应发起：{:?}",
        rig.sink.finals()
    );
    // 不到 1.5s 不得先发后句（有序释放仍生效）。
    tokio::time::sleep(Duration::from_millis(1_200)).await;
    assert!(
        rig.sink.finals().is_empty(),
        "前句译文未返回且未到 1.5s，不得先发后句：{:?}",
        rig.sink.finals()
    );
    // 1.5s 逃生口：前句先行定稿（译文待补），后句上屏。
    assert!(
        wait_until(5, || rig.sink.finals().len() == 2).await,
        "超时后前句应按译文待补定稿、后句上屏：{:?}",
        rig.sink.finals()
    );
    let finals = rig.sink.finals();
    let ids: Vec<u64> = finals.iter().map(|f| f.utt_id).collect();
    assert_eq!(ids, vec![1, 2], "逃生口放行后仍按 utt_id 递增：{ids:?}");
    assert!(
        finals[0].translated.is_none(),
        "前句先以译文待补（仅原文）定稿：{:?}",
        finals[0]
    );
    assert!(
        finals[0].translation_pending,
        "逃生口定稿必须标 translation_pending（前端据此显示「翻译中」而不是「这句没翻成」）：{:?}",
        finals[0]
    );
    assert!(
        !finals[1].translation_pending,
        "正常定稿不得带 translation_pending：{:?}",
        finals[1]
    );
    assert_eq!(finals[1].translated, Some(Secret("译2".into())));
    rig.state.session_end();
}

/// 1.5s 逃生口之后前句译文才返回：必须走已有的 `subtitle_patch` 原位补回，
/// 不得再发第二条 `subtitle_final`（同一句只有一条定稿）。
#[tokio::test]
async fn late_translation_after_escape_patches_without_second_final() {
    let hold = HoldFirst::new();
    let mut o = RigOpts::new(
        Box::new(script(&["first sentence here", "second sentence here"])),
        vec![],
    );
    o.translator = Some(hold.clone());
    o.config_patch = Some(serde_json::json!({
        "pipeline": {"translate_concurrency": 2},
        "subtitle": {"trans_stream": false}
    }));
    let rig = Rig::new(o);
    rig.start_session().await;
    rig.play(&tone_stream(2, 1000, 1000)).await;
    assert!(
        wait_until(5, || hold.calls.load(Ordering::SeqCst) == 2).await,
        "并发 2 时两句翻译都应发起：{:?}",
        rig.sink.finals()
    );
    assert!(
        wait_until(5, || rig.sink.finals().len() == 2).await,
        "1.5s 逃生口应先定稿前句并放行后句：{:?}",
        rig.sink.finals()
    );
    // 译文此时才返回：只补 patch。
    hold.release.notify_one();
    assert!(
        wait_until(5, || !rig.sink.patches().is_empty()).await,
        "前句译文后到必须走 subtitle_patch：{:?}",
        rig.sink.finals()
    );
    let patches = rig.sink.patches();
    assert_eq!(patches.len(), 1, "只补一次：{:?}", patches);
    assert_eq!(patches[0].utt_id, 1);
    assert_eq!(patches[0].field, PatchField::Translated);
    assert_eq!(patches[0].text, Secret("译1".into()));
    // 不再发第二条 final（同一 utt 只有一条 subtitle_final）。
    tokio::time::sleep(Duration::from_millis(200)).await;
    let finals = rig.sink.finals();
    let ids: Vec<u64> = finals.iter().map(|f| f.utt_id).collect();
    assert_eq!(ids, vec![1, 2], "不得再发第二条 subtitle_final：{ids:?}");
    assert!(
        finals[0].translated.is_none(),
        "逃生口定稿保持译文待补，译文靠 patch 补：{:?}",
        finals[0]
    );
    assert!(
        finals[0].translation_pending,
        "逃生口定稿必须标 translation_pending：{:?}",
        finals[0]
    );
    rig.state.session_end();
}

/// 交叉格（独立评审 major）：逃生口先行定稿的句子最终翻译失败（终局 Auth）——
/// 回填通道必须发 `subtitle_patch{status:"failed"}` 收尾，不能把前端留在「翻译中」；
/// 同一句仍只有逃生口那一条 `subtitle_final`。
#[tokio::test]
async fn escape_then_translation_fails_ends_with_failed_patch() {
    struct EscapeThenAuthFail {
        release: tokio::sync::Notify,
    }
    impl Translator for EscapeThenAuthFail {
        fn translate<'a>(
            &'a self,
            req: &'a TranslateRequest,
        ) -> BoxFuture<'a, Result<TranslateResponse, TranslateError>> {
            let first = req.id.0 == 1;
            let text = format!("译{}", req.id.0);
            Box::pin(async move {
                if first {
                    self.release.notified().await;
                    return Err(TranslateError::new(TrKind::Auth));
                }
                Ok(TranslateResponse {
                    text,
                    backend: "hold".into(),
                    model: String::new(),
                    engine: None,
                    fixes: Vec::new(),
                })
            })
        }
    }
    let fail = Arc::new(EscapeThenAuthFail {
        release: tokio::sync::Notify::new(),
    });
    let mut o = RigOpts::new(
        Box::new(script(&["first sentence here", "second sentence here"])),
        vec![],
    );
    o.translator = Some(fail.clone());
    o.config_patch = Some(serde_json::json!({
        "pipeline": {"translate_concurrency": 2},
        "subtitle": {"trans_stream": false}
    }));
    // #123：走生产同款端口装饰器，端到端断言逃生口失败终态在端口上的形状。
    let port =
        ptt_core::interpreter::LocalInterpreter::new(ptt_core::interpreter::Direction::Listen);
    let port_rx = ptt_core::interpreter::Interpreter::subscribe(&*port);
    o.link = Some(Arc::clone(&port));
    let rig = Rig::new(o);
    rig.start_session().await;
    rig.play(&tone_stream(2, 1000, 1000)).await;
    assert!(
        wait_until(5, || rig.sink.finals().len() == 2).await,
        "1.5s 逃生口应先把前句按译文待补定稿：{:?}",
        rig.sink.finals()
    );
    let finals_before = rig.sink.finals();
    assert_eq!(finals_before[0].utt_id, 1);
    assert!(finals_before[0].translated.is_none());
    assert!(
        finals_before[0].translation_pending,
        "逃生口定稿先标译文待补：{:?}",
        finals_before[0]
    );
    // 2s 后前句翻译以 Auth 终局失败：回填通道必须发 failed patch 收尾。
    tokio::time::sleep(Duration::from_millis(2_000)).await;
    fail.release.notify_one();
    assert!(
        wait_until(5, || !rig.sink.patches().is_empty()).await,
        "逃生口句最终无译文必须发收尾 patch（当前停在「翻译中」）：{:?}",
        rig.sink.finals()
    );
    let patches = rig.sink.patches();
    assert_eq!(patches.len(), 1, "失败收尾只发一条 patch：{:?}", patches);
    assert_eq!(
        patches[0].utt_id, 1,
        "收尾 patch 必须落在前句上：{:?}",
        patches
    );
    assert_eq!(patches[0].field, PatchField::Translated);
    assert_eq!(
        patches[0].status,
        PatchStatus::Failed,
        "逃生口句最终失败走 patch failed：{:?}",
        patches
    );
    assert!(
        patches[0].text.0.is_empty(),
        "失败 patch 不写正文：{:?}",
        patches
    );
    // 同一句仍只有那一条 final，不重发。
    tokio::time::sleep(Duration::from_millis(200)).await;
    let ids: Vec<u64> = rig.sink.finals().iter().map(|f| f.utt_id).collect();
    assert_eq!(ids, vec![1, 2], "不得重发 subtitle_final：{ids:?}");
    assert_eq!(rig.sink.patches().len(), 1, "不得重复发收尾 patch");

    // #123（123-1）：端口对失败句恰好一条补丁，status=failed 且文本为空；
    // 不得出现空文本 done 补丁（端口消费者会把它读成「翻译成功但文本为空」）。
    let port_patches: Vec<_> = std::iter::from_fn(|| port_rx.try_recv().ok())
        .filter_map(|e| match e {
            ptt_core::interpreter::InterpreterEvent::SubtitlePatch(p) => Some(p),
            _ => None,
        })
        .collect();
    let for_first: Vec<_> = port_patches.iter().filter(|p| p.utt_id == 1).collect();
    assert_eq!(
        for_first.len(),
        1,
        "端口对失败句只发一条补丁：{for_first:?}"
    );
    assert_eq!(
        for_first[0].status,
        Some(ptt_core::interpreter::PatchStatus::Failed),
        "失败终态必须以 status=failed 到端口"
    );
    assert_eq!(for_first[0].text.as_str(), "", "失败终态文本为空");
    assert!(
        port_patches.iter().all(|p| !(p.text.as_str().is_empty()
            && p.status != Some(ptt_core::interpreter::PatchStatus::Failed))),
        "不得有空文本 done 补丁：{port_patches:?}"
    );
    rig.state.session_end();
}

/// T-ORD-1 续（CodeRabbit Major 2）：旧句的补录结果不得并入更新的句子。
/// utt 1 识别失败、音频保留；utt 2 是无标点短句，正在 `pending_merge` 等合并；
/// 此时重试 utt 1 成功（`late:true` 补录）——补录必须保留在原 `utt_id` 上，
/// 不得反向并入 utt 2（旧行为会连 `late` 一起摘掉，原 id 上就没有补录了）。
#[tokio::test]
async fn late_backfill_does_not_merge_into_a_newer_pending_sentence() {
    let mut o = RigOpts::new(
        Box::new(OnceAsrFactory::scripted(vec![
            Err("asr"),
            Ok("second short"),
            Ok("first old"),
        ])),
        ok_steps(2),
    );
    // 打开合并窗口：utt 2 无句末标点，识别完先暂缓等下一段（上限 2000ms）。
    o.config_patch = Some(serde_json::json!({"listen": {"merge_gap_ms": 2000}}));
    let rig = Rig::new(o);
    rig.start_session().await;
    rig.play(&tone_stream(2, 1000, 1000)).await;
    // 等 utt 1 失败留下可重试音频，且 utt 2 已识别并进入暂缓（草稿带原文）。
    assert!(
        wait_until(6, || {
            !retryable(&rig).is_empty()
                && rig
                    .sink
                    .drafts()
                    .iter()
                    .any(|d| d.utt_id == 2 && d.raw.is_some())
        })
        .await,
        "应出现 utt 1 可重试、utt 2 暂缓等合并；finals={:?}",
        rig.sink.finals()
    );
    let old = retryable(&rig)[0];
    assert!(rig.pipeline.retry_asr(old), "有保留音频 → 受理");
    assert!(
        wait_until(8, || rig.sink.finals().iter().any(|f| f.utt_id == old)).await,
        "补录必须回到原 utt_id：{:?}",
        rig.sink.finals()
    );
    let back = rig
        .sink
        .finals()
        .into_iter()
        .find(|f| f.utt_id == old)
        .expect("补录 final");
    assert!(back.late, "补识别定稿带 late");
    assert_eq!(
        back.raw,
        Secret("first old".into()),
        "补录不得并入更新的句子"
    );
    assert!(back.translated.is_some(), "补录走完翻译");
    assert!(
        wait_until(10, || rig.sink.finals().iter().any(|f| f.utt_id == 2)).await,
        "新句仍应自己定稿：{:?}",
        rig.sink.finals()
    );
    let newer = rig
        .sink
        .finals()
        .into_iter()
        .find(|f| f.utt_id == 2)
        .expect("新句 final");
    assert!(!newer.late, "新句不是补录");
    assert_eq!(newer.raw, Secret("second short".into()), "新句保持自己一行");
    rig.state.session_end();
}

/// ORD-4（积压）：慢识别占满深度 1 的队列 → 后续句子落盘补识别；
/// 每句都有定稿（补识别的带 `late:true`）、`asr_drop_total` 恒 0、同一积压期只发一次
/// `perf_warning{kind:"asr_backlog"}`。
#[tokio::test]
async fn slow_asr_spills_then_backfills_every_sentence_with_one_warning() {
    use crate::listen::actor::admission;
    admission::reset();
    let mut o = RigOpts::new(
        Box::new(script(&[
            "first sentence here",
            "second sentence here",
            "third sentence here",
        ])),
        ok_steps(3),
    );
    o.tick = Duration::from_millis(100);
    let rig = Rig::new(o);
    rig.state
        .services()
        .config
        .set_patch(&serde_json::json!({"pipeline": {"asr_queue_max": 1}}))
        .unwrap();
    rig.state
        .config_changed(vec!["pipeline.asr_queue_max".into()]);
    rig.start_session().await;
    admission::hold(1);
    rig.play(&tone_stream(3, 700, 900)).await;
    assert!(
        wait_until(5, || rig.sink.asr_backlogs().len() == 1).await,
        "进入落盘补识别应提示一次：{:?}",
        rig.sink.asr_backlogs()
    );
    assert_eq!(rig.sink.asr_backlogs(), vec![1], "value = 当时队列深度");
    admission::release(1);
    assert!(
        wait_until(10, || rig.sink.finals().len() == 3).await,
        "三句都必须有定稿（补识别不丢句）：{:?}",
        rig.sink.finals()
    );
    let finals = rig.sink.finals();
    let ids: Vec<u64> = finals.iter().map(|f| f.utt_id).collect();
    assert_eq!(ids, vec![1, 2, 3], "补识别按序回填");
    assert!(!finals[0].late, "正常定稿不是补录");
    assert!(finals[1].late && finals[2].late, "落盘补识别的句子带 late");
    assert_eq!(rig.pipeline.stats().asr_drop_total, 0, "识别不丢句");
    assert_eq!(rig.pipeline.stats().asr_live_depth, 0, "补完队列清空");
    let warns: Vec<_> = rig
        .emitted()
        .into_iter()
        .filter_map(|o| match o {
            Outbound::Ui(UiOut::PerfWarning(e)) if e.data.kind == "asr_backlog" => Some(e),
            _ => None,
        })
        .collect();
    assert_eq!(warns.len(), 1, "同一积压期只提示一次");
    assert_eq!(warns[0].data.value, Some(1.0));
    assert!(warns[0]
        .data
        .hint
        .as_deref()
        .is_some_and(|h| h.contains("识别积压")));
    admission::reset();
    rig.state.session_end();
}

/// ORD-4（取消一半）：epoch 失效后等闸门的任务退出、闸门回到**空**（不是前进一格），
/// 之后的新句子仍能正常定稿。
#[tokio::test]
async fn cancel_epoch_empties_the_gate_and_later_speech_still_finalizes() {
    use crate::listen::actor::admission;
    admission::reset();
    let rig = Rig::new(RigOpts::new(
        Box::new(script(&["after resume line"])),
        ok_steps(1),
    ));
    rig.start_session().await;
    admission::hold(1);
    rig.play(&tone_stream(1, 1000, 1000)).await;
    assert!(
        wait_until(5, || rig.pipeline.gate_head() == Some(1)).await,
        "第一句应已受理并占住闸门"
    );
    rig.state.listen_pause().unwrap();
    assert!(
        wait_until(5, || rig.pipeline.gate_head().is_none()).await,
        "取消后闸门必须回到空，而不是前进一格"
    );
    // 放掉还卡在入口的旧任务；它看到 epoch 变化后自行退出，不发 AsrDone。
    admission::reset();
    rig.state.listen_resume().unwrap();
    assert!(wait_until(5, || rig.caps.capture.is_active()).await);
    rig.play(&tone_stream(1, 1000, 1000)).await;
    assert!(
        wait_until(5, || rig.sink.finals().len() == 1).await,
        "恢复后新句子仍要定稿：{:?}",
        rig.sink.finals()
    );
    assert_eq!(rig.sink.finals()[0].utt_id, 2, "被取消的句子不得出定稿");
    assert!(!rig.sink.finals()[0].late);
    assert_eq!(rig.pipeline.stats().asr_drop_total, 0);
    admission::reset();
    rig.state.session_end();
}

/// ORD-5：草稿帧被有界队列丢弃时 `draft_drop_total` 增长，识别丢句计数仍是 0。
#[tokio::test]
async fn draft_frame_drops_are_counted_without_asr_drops() {
    struct SlowDraft;
    impl crate::listen::ports::DraftFactory for SlowDraft {
        fn enabled(&self) -> bool {
            true
        }
        fn create(&self) -> Result<Box<dyn ptt_asr::StreamingAsr + Send>, ptt_asr::AsrError> {
            Ok(Box::new(SlowStreaming))
        }
    }
    struct SlowStreaming;
    impl ptt_asr::StreamingAsr for SlowStreaming {
        fn accept(&mut self, _: &[f32], _: u32) -> Result<(), ptt_asr::AsrError> {
            // 远慢于实时（100ms/块 > 2s/块）：草稿队列 64 块很快被填满，后续块按设计丢弃。
            std::thread::sleep(Duration::from_secs(2));
            Ok(())
        }
        fn partial(&mut self) -> Result<String, ptt_asr::AsrError> {
            Ok("慢草稿".into())
        }
        fn reset(&mut self) {}
    }
    let mut o = RigOpts::new(Box::new(script(&["one long sentence here"])), ok_steps(1));
    o.draft = Some(Arc::new(SlowDraft));
    let rig = Rig::new(o);
    rig.start_session().await;
    // 8s 连续语音：远超草稿队列 64 块（6.4s）的容量。
    rig.play(&tone_stream(1, 8000, 1000)).await;
    assert!(
        wait_until(5, || rig.pipeline.stats().draft_drop_total > 0).await,
        "草稿队列满应丢帧并计数：{:?}",
        rig.pipeline.stats()
    );
    assert_eq!(rig.pipeline.stats().asr_drop_total, 0, "识别不得丢句");
    assert!(
        wait_until(5, || rig.sink.finals().len() == 1).await,
        "草稿丢帧不影响定稿：{:?}",
        rig.sink.finals()
    );
    rig.state.session_end();
}

fn ptt_app_phase_capturing() -> crate::ipc::PhaseDto {
    Phase::Capturing.into()
}

#[tokio::test]
async fn echo_gate_zeroes_system_audio_before_vad() {
    let rig = Rig::new(RigOpts::new(
        Box::new(script(&["hello there world"])),
        ok_steps(1),
    ));
    rig.start_session().await;
    let gate = Arc::clone(&rig.state.services().echo_gate);
    gate.begin_playback();
    rig.play(&tone_stream(1, 1000, 1000)).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        rig.sink.drafts().is_empty(),
        "播放期间系统声音被置零，VAD 不应切出语音段"
    );
    assert!(gate.muted_counts().1 > 0);
    gate.end_playback(0, false);
    rig.play(&tone_stream(1, 1000, 1000)).await;
    assert!(wait_until(5, || rig.sink.finals().len() == 1).await);
    let _ = GatePath::System;
}

#[tokio::test]
async fn translate_failure_keeps_source_only_then_backfills_when_online() {
    let rig = Rig::new(RigOpts::new(
        Box::new(script(&["an untranslatable line"])),
        vec![
            Step::err(TranslateError::new(TrKind::Auth)),
            Step::ok("译文补"),
        ],
    ));
    rig.start_session().await;
    rig.play(&tone_stream(1, 1000, 1000)).await;
    assert!(wait_until(5, || rig.sink.finals().len() == 1).await);
    let f = &rig.sink.finals()[0];
    assert!(f.translated.is_none(), "译文待补：只出原文");
    assert!(
        !f.translation_pending,
        "明确失败（重试耗尽）不得标 translation_pending：{:?}",
        f
    );
    assert!(banners(&rig).contains(&"E_TR_AUTH".to_string()));
    // 已落库、译文待补
    let sid = i64::try_from(rig.state.snapshot().session_id.unwrap()).unwrap();
    let row = rig
        .state
        .services()
        .store
        .lock()
        .unwrap()
        .list_utterances(sid)[0]
        .clone();
    assert!(row.translated.is_none());
    // 联网事件：先离线（不补）再恢复 → 后台补译成功，发 subtitle_patch 并回写库
    rig.dispatch_listen(Event::NetworkPath {
        online: false,
        kind: NetKind::Wifi,
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(rig.sink.patches().is_empty());
    rig.dispatch_listen(Event::NetworkPath {
        online: true,
        kind: NetKind::Wifi,
    });
    assert!(wait_until(5, || rig.sink.patches().len() == 1).await);
    assert_eq!(rig.sink.patches()[0].text, Secret("译文补".into()));
    assert_eq!(rig.sink.patches()[0].utt_id, f.utt_id);
    let row = rig
        .state
        .services()
        .store
        .lock()
        .unwrap()
        .list_utterances(sid)[0]
        .clone();
    assert_eq!(row.translated.as_deref(), Some("译文补"));
}

#[tokio::test]
async fn retryable_failure_is_retried_then_succeeds() {
    let rig = Rig::new(RigOpts::new(
        Box::new(script(&["retry me please"])),
        vec![
            Step::err(TranslateError::new(TrKind::Server)),
            Step::ok("好了"),
        ],
    ));
    rig.start_session().await;
    rig.play(&tone_stream(1, 1000, 1000)).await;
    assert!(wait_until(5, || rig.sink.finals().len() == 1).await);
    assert_eq!(rig.sink.finals()[0].translated, Some(Secret("好了".into())));
    assert!(banners(&rig).is_empty());
}

#[tokio::test]
async fn pause_drops_late_results_then_resume_translates_new_speech() {
    struct Slow;
    impl Translator for Slow {
        fn translate<'a>(
            &'a self,
            _: &'a TranslateRequest,
        ) -> BoxFuture<'a, Result<TranslateResponse, TranslateError>> {
            Box::pin(async {
                tokio::time::sleep(Duration::from_millis(400)).await;
                Ok(TranslateResponse {
                    text: "慢译文".into(),
                    backend: "slow".into(),
                    model: "slow".into(),
                    engine: None,
                    fixes: Vec::new(),
                })
            })
        }
    }
    let mut o = RigOpts::new(
        Box::new(script(&["first one is slow", "second after resume"])),
        vec![],
    );
    o.translator = Some(Arc::new(Slow));
    let rig = Rig::new(o);
    rig.start_session().await;
    rig.play(&tone_stream(1, 1000, 1000)).await;
    assert!(wait_until(5, || rig.sink.drafts().iter().any(|d| d.raw.is_some())).await);
    // 翻译进行中暂停：迟到的译文必须被丢弃
    rig.state.listen_pause().unwrap();
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert!(rig.sink.finals().is_empty(), "暂停后迟到的翻译不得出字幕");
    assert!(!rig
        .state
        .services()
        .store
        .lock()
        .unwrap()
        .list_utterances(i64::try_from(rig.state.snapshot().session_id.unwrap()).unwrap())
        .iter()
        .any(|u| u.translated.is_some()));
    // 恢复后新一句正常处理
    rig.state.listen_resume().unwrap();
    assert!(wait_until(5, || rig.caps.capture.is_active()).await);
    rig.play(&tone_stream(1, 1000, 1000)).await;
    assert!(wait_until(5, || rig.sink.finals().len() == 1).await);
    assert_eq!(
        rig.sink.finals()[0].raw,
        Secret("second after resume".into())
    );
}

#[tokio::test]
async fn panic_stop_cancels_voice_locks_output_and_speak_unlock_releases_listen() {
    let mut o = RigOpts::new(
        Box::new(script(&["one one one", "two two two", "three three three"])),
        ok_steps(3),
    );
    o.output = "both";
    o.voice_hold = true;
    let rig = Rig::new(o);
    rig.start_session().await;
    rig.play(&tone_stream(1, 1000, 1000)).await;
    assert!(
        wait_until(5, || rig.voice.spoken().len() == 1).await,
        "旁听朗读应开始"
    );
    // 本测试台没有发言运行时：旁听被锁定后 `speak_present=false` 的规则会立即解锁——这里要验证“锁定期间不朗读”，
    // 所以模拟一个存在的发言运行时（它的锁定/解锁宣告经 `speak_observe` 回来）。
    rig.state.panic_stop_with(true);
    assert!(
        wait_until(5, || rig.voice.cancelled.load(Ordering::SeqCst) == 1).await,
        "一键全停必须立即取消朗读"
    );
    let a = rig
        .state
        .speak_observe(crate::composition::session::SpeakObs::Ui(
            ptt_core::UiEvent::OutputLocked,
        ));
    assert!(a
        .events
        .iter()
        .any(|o| matches!(o, Outbound::OutputLock(e) if e.data.locked)));
    // 2026-11-29 裁定：全停停采集与识别；锁定期间说话不出字幕、不朗读
    rig.play(&tone_stream(1, 1000, 1000)).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(rig.sink.finals().len(), 1, "全停后不得再出字幕");
    assert_eq!(rig.voice.spoken().len(), 1, "输出锁定期间不得朗读");
    // PTT 再按：发言 actor 解锁并宣告，旁听补发 OutputUnlock，朗读恢复
    let a = rig
        .state
        .speak_observe(crate::composition::session::SpeakObs::Ui(
            ptt_core::UiEvent::OutputUnlocked,
        ));
    assert!(a
        .events
        .iter()
        .any(|o| matches!(o, Outbound::OutputLock(e) if !e.data.locked)));
    rig.dispatch_listen(Event::ListenResume);
    rig.play(&tone_stream(1, 1000, 1000)).await;
    assert!(
        wait_until(5, || rig.sink.finals().len() == 2).await,
        "恢复后旁听重新出字幕"
    );
    assert!(
        wait_until(5, || rig.voice.spoken().len() == 2).await,
        "解锁后旁听朗读恢复"
    );
}

/// 票 11（NEW-B4）：发言运行时没装配时，全停必须当场解除旁听锁定——旁听朗读与字幕都要恢复，
/// 不能等一个永远不会到来的 PTT 解锁。真实 AppState + 真实 actor（本测试台天然没有发言运行时）。
#[tokio::test]
async fn panic_stop_without_speak_runtime_clears_gate_and_resumes_voice() {
    let mut o = RigOpts::new(
        Box::new(script(&["one one one", "two two two"])),
        ok_steps(2),
    );
    o.output = "both";
    o.voice_hold = true;
    let rig = Rig::new(o);
    rig.start_session().await;
    rig.play(&tone_stream(1, 1000, 1000)).await;
    assert!(
        wait_until(5, || rig.voice.spoken().len() == 1).await,
        "旁听朗读应开始"
    );
    rig.state.panic_stop();
    assert!(
        wait_until(5, || rig.voice.cancelled.load(Ordering::SeqCst) == 1).await,
        "一键全停必须立即取消朗读"
    );
    assert!(
        wait_until(5, || rig.caps.capture.is_active()).await,
        "无发言运行时的全停应当场恢复旁听采集"
    );
    rig.play(&tone_stream(1, 1000, 1000)).await;
    assert!(
        wait_until(5, || rig.sink.finals().len() == 2).await,
        "全停恢复后字幕继续"
    );
    assert!(
        wait_until(5, || rig.voice.spoken().len() == 2).await,
        "无发言运行时全停后旁听朗读必须恢复（gate_closed 已清）"
    );
}

#[tokio::test]
async fn lang_hint_only_when_script_differs_and_respects_cooldown() {
    let o = RigOpts::new(
        Box::new(OnceAsrFactory::new(Box::new(LangAsr {
            text: "大家好今天我们开会".into(),
            lang: "zh",
        }))),
        ok_steps(2),
    );
    let rig = Rig::new(o); // lang.peer 默认 en
    rig.start_session().await;
    rig.play(&tone_stream(2, 1000, 1000)).await;
    assert!(wait_until(5, || rig.sink.finals().len() == 2).await);
    let hints = rig.sink.hints();
    assert_eq!(hints.len(), 1, "30s 冷却内只提示一次");
    assert_eq!(
        (hints[0].expected.as_str(), hints[0].detected.as_str()),
        ("en", "zh")
    );
}

#[tokio::test]
async fn lang_pair_change_clears_translation_context_but_subtitle_style_change_does_not() {
    // T-0048：语言对变了（场景套用/语言互换）上文属于另一个方向，必须清空；只改字幕外观不清。
    let rig = Rig::new(RigOpts::new(
        Box::new(script(&[
            "aaa one",
            "bbb two",
            "ccc three",
            "ddd four",
            "eee five",
        ])),
        ok_steps(5),
    ));
    rig.start_session().await;
    for n in 1..=3usize {
        rig.play(&tone_stream(1, 1000, 1000)).await;
        assert!(wait_until(5, || rig.sink.finals().len() == n).await);
    }
    assert_eq!(rig.tr.context_lens(), vec![0, 1, 2], "上文逐句累积");
    // 只改字幕外观：配置通知照常发出，但上文保留
    rig.state
        .services()
        .config
        .set_patch(&serde_json::json!({"subtitle": {"font_size": 30}}))
        .unwrap();
    rig.state.config_changed(vec!["subtitle.font_size".into()]);
    rig.play(&tone_stream(1, 1000, 1000)).await;
    assert!(wait_until(5, || rig.sink.finals().len() == 4).await);
    assert_eq!(rig.tr.context_lens()[3], 3, "改字幕外观不清上文");
    // 换语言对：上文清空
    rig.state
        .services()
        .config
        .set_patch(&serde_json::json!({"lang": {"peer": "ja"}}))
        .unwrap();
    rig.state.config_changed(vec!["lang.peer".into()]);
    rig.play(&tone_stream(1, 1000, 1000)).await;
    assert!(wait_until(5, || rig.sink.finals().len() == 5).await);
    assert_eq!(rig.tr.context_lens()[4], 0, "换语言对后上文被清空");
}

#[tokio::test]
async fn matching_language_gives_no_hint() {
    let rig = Rig::new(RigOpts::new(
        Box::new(script(&["plain english text"])),
        ok_steps(1),
    ));
    rig.start_session().await;
    rig.play(&tone_stream(1, 1000, 1000)).await;
    assert!(wait_until(5, || rig.sink.finals().len() == 1).await);
    assert!(rig.sink.hints().is_empty());
}

#[tokio::test]
async fn missing_asr_model_stops_capture_with_model_banner() {
    let rig = Rig::new(RigOpts::new(Box::new(MissingAsrFactory), vec![]));
    rig.state.session_start().unwrap();
    assert!(wait_until(5, || banners(&rig).contains(&"E_MODEL_MISSING".to_string())).await);
    assert!(!rig.caps.capture.is_active(), "模型加载失败不得启动采集");
    assert_eq!(rig.state.snapshot().state.listen, Phase::Idle.into());
}

#[tokio::test]
async fn capture_without_self_exclusion_does_not_block_tts_or_show_error_banner() {
    // GA-3：不能进程级排除时不再强制耳机/横幅；改为播报期间暂停采集（见下一条用例）。
    let mut o = RigOpts::new(Box::new(script(&[])), vec![]);
    o.output = "voice";
    let rig = Rig::new(o);
    rig.caps.capture.set_exclude_supported(false);
    rig.state.session_start().unwrap();
    assert!(wait_until(5, || rig.caps.capture.is_active()).await);
    assert!(
        !banners(&rig).contains(&"E_SELF_EXCLUDE_UNAVAILABLE".to_string()),
        "退化路径不再是“已改为耳机模式”横幅"
    );
    assert!(
        !rig.sink
            .healths()
            .iter()
            .any(|h| h.kind == ListenHealth::PlaybackPaused),
        "没在播报时不报“已暂停收听”"
    );
}

/// GA-3 退化分支（真实 actor→状态机→采集 mock→健康事件）：
/// 平台不能排除本进程输出时，朗读播报期间暂停送帧（不识别/不上屏），播完 + 冷却后自动恢复。
#[tokio::test]
async fn playback_without_self_exclusion_pauses_capture_and_resumes_after_it_ends() {
    let mut o = RigOpts::new(
        Box::new(script(&["first line here", "second line here"])),
        ok_steps(2),
    );
    o.output = "voice";
    o.voice_hold = true;
    let rig = Rig::new(o);
    rig.caps.capture.set_exclude_supported(false);
    rig.start_session().await;

    rig.play(&tone_stream(1, 1_500, 1_000)).await;
    assert!(
        wait_until(5, || !rig.voice.spoken().is_empty()).await,
        "应开始播报"
    );
    assert!(
        wait_until(5, || rig
            .sink
            .healths()
            .iter()
            .any(|h| h.kind == ListenHealth::PlaybackPaused))
        .await,
        "播报期间字幕窗应收到「播报中 · 已暂停收听」"
    );

    // 暂停期间再喂一整句：帧不进 VAD，不得产生识别/字幕/云请求。
    let finals_before = rig.sink.finals().len();
    rig.play(&tone_stream(1, 1_500, 1_000)).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        rig.sink.finals().len(),
        finals_before,
        "暂停期间不得识别/上屏"
    );

    // 播完最后一句 + audio.cooldown_ms(400ms) → 自动恢复（回 ok）。
    rig.voice.release.notify_one();
    assert!(
        wait_until(3, || rig
            .sink
            .healths()
            .iter()
            .any(|h| h.kind == ListenHealth::Ok))
        .await,
        "播完应自动恢复收听"
    );

    // 恢复后从下一句开始正常识别。
    rig.play(&tone_stream(1, 1_500, 1_000)).await;
    assert!(
        wait_until(5, || rig.sink.finals().len() > finals_before).await,
        "恢复后应恢复识别"
    );
}

#[tokio::test]
async fn speaker_tag_reaches_subtitle_and_store() {
    let mut o = RigOpts::new(Box::new(script(&["tagged speech here"])), ok_steps(1));
    o.tagger = Some(Arc::new(crate::listen::fakes::FixedTagger("spk1")));
    let rig = Rig::new(o);
    rig.start_session().await;
    rig.play(&tone_stream(1, 1000, 1000)).await;
    assert!(wait_until(5, || rig.sink.finals().len() == 1).await);
    assert_eq!(rig.sink.finals()[0].speaker, "spk1");
    let sid = i64::try_from(rig.state.snapshot().session_id.unwrap()).unwrap();
    let store = rig.state.services().store.lock().unwrap();
    let u = store.list_utterances(sid)[0].clone();
    assert_eq!(store.list_speakers(sid)[0].label, "spk1");
    assert!(u.speaker_id.is_some());
}

/// V2-04 + V2-07 经真实 actor→sink→`AppSink` 整条链：不确定标志进草稿/定稿事件，
/// 运行期降级只发一次 `perf_warning{kind:"diar_degraded"}`，且 label 仍写库（不被 `?` 污染）。
#[tokio::test]
async fn uncertain_speaker_and_diar_degrade_reach_events() {
    let mut o = RigOpts::new(
        Box::new(script(&["first speech here", "second speech here"])),
        ok_steps(2),
    );
    o.tagger = Some(Arc::new(crate::listen::fakes::UncertainTagger(
        "spk2",
        std::sync::atomic::AtomicBool::new(false),
    )));
    let rig = Rig::new(o);
    rig.start_session().await;
    rig.play(&tone_stream(2, 1000, 1000)).await;
    assert!(wait_until(5, || rig.sink.finals().len() == 2).await);
    assert!(rig
        .sink
        .finals()
        .iter()
        .all(|f| f.speaker_uncertain && f.speaker == "spk2"));
    assert_eq!(
        rig.sink.diar_degrades.lock().unwrap().len(),
        1,
        "降级只提示一次"
    );
    let warns: Vec<_> = rig
        .emitted()
        .into_iter()
        .filter_map(|o| match o {
            Outbound::Ui(UiOut::PerfWarning(e)) if e.data.kind == "diar_degraded" => Some(e),
            _ => None,
        })
        .collect();
    assert_eq!(warns.len(), 1);
    assert!(warns[0]
        .data
        .hint
        .as_deref()
        .is_some_and(|h| h.contains("说话人")));
    let final_ev = rig.emitted().into_iter().find_map(|o| match o {
        Outbound::Ui(UiOut::SubtitleFinal(e)) => Some(e),
        _ => None,
    });
    assert!(final_ev.unwrap().data.speaker_uncertain);
    let sid = i64::try_from(rig.state.snapshot().session_id.unwrap()).unwrap();
    let store = rig.state.services().store.lock().unwrap();
    assert_eq!(store.list_speakers(sid)[0].label, "spk2");
}

#[tokio::test]
async fn stuck_translation_raises_backlog_level_event() {
    let mut o = RigOpts::new(
        Box::new(script(&[
            "a a a a", "b b b b", "c c c c", "d d d d", "e e e e",
        ])),
        vec![],
    );
    o.tick = Duration::from_millis(20);
    o.translator = Some(Arc::new(Stuck));
    let rig = Rig::new(o);
    rig.start_session().await;
    rig.play(&tone_stream(5, 600, 1_000)).await;
    // q_t ≥ 5 持续 2s 后升到 L4（防抖按单调时钟，真实时间约 2s）
    assert!(
        wait_until(8, || !rig.sink.backlogs().is_empty()).await,
        "在途翻译积压应触发 backlog_level"
    );
    let b = rig.sink.backlogs()[0].clone();
    assert!(b.level >= BacklogLevel::L3 && b.prev == BacklogLevel::L0);
    assert_eq!(b.reason, "q_t");
    assert!(b.q_t >= 3);
    assert!(rig
        .emitted()
        .iter()
        .any(|o| matches!(o, Outbound::Ui(UiOut::BacklogLevel(e)) if e.data.reason == "q_t")));
}

/// HUD-1：旁听句已送翻译但译文未回（真实 actor）→ `tray_state.phase` 必须是「翻译中」，
/// 不能因为旁听状态机整场停在 Capturing 就报「旁听中」。
#[tokio::test]
async fn pending_translation_reports_translating_phase() {
    let mut o = RigOpts::new(Box::new(script(&["a pending translation"])), vec![]);
    o.tick = Duration::from_millis(20);
    o.translator = Some(Arc::new(Stuck));
    let rig = Rig::new(o);
    rig.start_session().await;
    // 还没有在途句：在听但没内容。
    assert_eq!(rig.state.tray_state().phase, HudPhase::Listening);
    rig.play(&tone_stream(1, 600, 1_000)).await;
    assert!(
        wait_until(8, || rig.state.tray_state().phase == HudPhase::Translating).await,
        "在途翻译期间应报「翻译中」，实际 {:?}",
        rig.state.tray_state().phase
    );
}

#[tokio::test]
async fn subtitle_events_carry_listen_chain_envelope_with_current_gen() {
    let rig = Rig::new(RigOpts::new(
        Box::new(script(&["envelope check ok"])),
        ok_steps(1),
    ));
    rig.start_session().await;
    let gen = rig.state.snapshot().gen.listen;
    assert_eq!(gen, 1, "会话开始 gen+1，快照带出基线");
    rig.play(&tone_stream(1, 1000, 1000)).await;
    assert!(wait_until(5, || rig.sink.finals().len() == 1).await);
    let ev = rig
        .emitted()
        .into_iter()
        .find_map(|o| match o {
            Outbound::Ui(UiOut::SubtitleFinal(e)) => Some(e),
            _ => None,
        })
        .unwrap();
    assert_eq!(ev.gen, gen);
    assert_eq!(ev.kind, "subtitle_final");
    assert!(ev.data.ended_ago_ms < 10_000);
    assert_eq!(ev.data.raw, "envelope check ok");
}

#[test]
fn backlog_reason_names_the_triggering_condition() {
    let i = |q_s, q_t, lag_sub_s, lag_tts_s| BacklogInput {
        q_s,
        q_t,
        lag_sub_s,
        lag_tts_s,
    };
    let (l0, l1, l2, l3, l4) = (
        BacklogLevel::L0,
        BacklogLevel::L1,
        BacklogLevel::L2,
        BacklogLevel::L3,
        BacklogLevel::L4,
    );
    assert_eq!(backlog_reason(&i(2, 0, 0.0, 0.0), l1, l0), "q_s");
    assert_eq!(backlog_reason(&i(0, 0, 0.0, 9.0), l2, l1), "lag_tts");
    assert_eq!(backlog_reason(&i(0, 3, 0.0, 0.0), l3, l2), "q_t");
    assert_eq!(backlog_reason(&i(0, 1, 7.0, 0.0), l3, l2), "lag_sub");
    assert_eq!(backlog_reason(&i(0, 5, 0.0, 0.0), l4, l3), "q_t");
    assert_eq!(backlog_reason(&i(0, 0, 0.0, 0.0), l0, l3), "recovered");
}

/// 卡 20：静音只到「候选停」（≥min_silence 但 <有效端点）时不得定稿；补足静音到端点才出 final。
#[tokio::test]
async fn silence_that_reaches_min_silence_but_not_endpoint_does_not_finalize() {
    let rig = Rig::new(RigOpts::new(
        Box::new(script(&["first sentence here"])),
        ok_steps(1),
    ));
    rig.start_session().await;
    // 1s 语音 + 550ms 静音：> min_silence(0.4s)、< 有效端点(0.8s) → 只有候选停。
    rig.play(&tone_stream(1, 1000, 550)).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(
        rig.sink.finals().is_empty(),
        "候选停不得出 subtitle_final：{:?}",
        rig.sink.finals()
    );
    // 再补 700ms 静音 → 明确越过有效端点，才切句定稿。
    rig.play(&vec![0.0_f32; 16_000 * 700 / 1000]).await;
    assert!(
        wait_until(5, || rig.sink.finals().len() == 1).await,
        "达到有效端点后应定稿：{:?}",
        rig.sink.finals()
    );
    rig.state.session_end();
}

/// 卡 20：新语声起点到来时，上一句若仍在识别（在途），按「收尾」标记 interrupted 并照常定稿，不丢句。
#[tokio::test]
async fn new_speech_onset_marks_in_flight_sentence_interrupted_and_still_finalizes_it() {
    use crate::listen::fakes::FakeDraftFactory;
    use crate::speak::fakes::FakeAsr;
    let (asr, release) =
        FakeAsr::new(vec![Ok("first sentence here"), Ok("second sentence here")]).with_block();
    let mut opts = RigOpts::new(
        Box::new(OnceAsrFactory::new(Box::new(AsrAdapter(asr)))),
        ok_steps(2),
    );
    // 草稿通道只用作确定性同步信号（见下方 wait_until）：第二句（utt 1）的草稿只可能
    // 在 actor 处理完第二句语声上升沿之后才发出——上升沿帧先 `mark_overtaken()`
    // （actor.rs:2832-2834）再 `draft_feed()`（actor.rs:2843），而草稿文本由此刻起才开喂。
    opts.draft = Some(Arc::new(FakeDraftFactory::new("second sentence draft")));
    let rig = Rig::new(opts);
    rig.start_session().await;
    rig.play(&tone_stream(1, 1000, 1000)).await;
    assert!(
        wait_until(5, || release.entered()).await,
        "第一句应进入识别（被闸住）"
    );
    // 第一句还在识别中，新一句就开始说 → 上升沿把在途句标 interrupted。
    rig.play(&tone_stream(1, 1000, 1000)).await;
    // 不能只靠 play()：它只把帧塞进 mock 采集队列，不保证 actor 已消费完。若第一句的识别
    // 结果先回到 actor，上一句已离开 `UttPhase::Asr`，`mark_overtaken()` 就不会标 interrupted。
    // 草稿 utt 1 是严格晚于上升沿处理的信号，等它出现再放行识别。
    assert!(
        wait_until(5, || rig.sink.drafts().iter().any(|d| d.utt_id == 1)).await,
        "第二句草稿应出现（说明上升沿已被 actor 处理）：{:?}",
        rig.sink.drafts()
    );
    release.release();
    release.release();
    assert!(
        wait_until(5, || rig.sink.finals().len() == 2).await,
        "打断不得丢句，两句都要定稿：{:?}",
        rig.sink.finals()
    );
    // 定稿按完成顺序到达，不保证按句序；按 utt_id 排序后再按下标取，避免第二句先定稿时错配。
    let mut finals = rig.sink.finals();
    finals.sort_by_key(|f| f.utt_id);
    assert!(
        finals[0].interrupted,
        "被新句越过的在途句应带 interrupted 标记"
    );
    assert!(!finals[1].interrupted, "新句自身不是被打断");
    rig.state.session_end();
}
