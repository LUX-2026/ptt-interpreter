//! 翻译调度三件事：队列上限（N-1211）、积压降级切快速模型（N-1212）、旁听定稿数字校验（N-1213）。
//! 真实 actor + 真实状态机；翻译用可闸住的 `Gated`（计数、放行、记录降级开关）。

use super::*;
use crate::listen::ports::ListenReplay;

/// 并发历 4、队列上限 2：最多 2 句真正发起，其余先按原文上屏、FIFO 等名额；放行后一句不丢。
#[tokio::test]
async fn translate_queue_max_defers_excess_without_dropping() {
    let gated = Gated::new();
    let mut o = RigOpts::new(
        Box::new(script(&["a a a a", "b b b b", "c c c c", "d d d d"])),
        vec![],
    );
    o.tick = Duration::from_millis(20);
    o.translator = Some(gated.clone());
    o.config_patch = Some(serde_json::json!({
        "pipeline": {"translate_concurrency": 4, "translate_queue_max": 2},
        "subtitle": {"trans_stream": false}
    }));
    let rig = Rig::new(o);
    rig.start_session().await;
    rig.play(&tone_stream(4, 600, 1_000)).await;

    assert!(wait_until(5, || gated.calls() >= 2).await, "至少两句应发起");
    // 闸住不放：多等一会，第 3、4 句也不得越过队列上限发起。
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(gated.calls(), 2, "在途翻译数受 translate_queue_max 约束");
    assert!(
        rig.sink.finals().is_empty(),
        "闸住期间不应有定稿译文（原文先上屏，等名额）"
    );

    gated.release_all();
    assert!(
        wait_until(8, || rig.sink.finals().len() == 4).await,
        "放行后 4 句全部译出，超限的句子不丢"
    );
    assert_eq!(gated.calls(), 4, "暂缓句按 FIFO 补发起");
}

/// L4 切快速模型、回落解除：只在进入/解除时各切一次。
#[tokio::test]
async fn backlog_l4_switches_fast_model_and_recovers() {
    let gated = Gated::new();
    let mut o = RigOpts::new(
        Box::new(script(&[
            "a a a a", "b b b b", "c c c c", "d d d d", "e e e e",
        ])),
        vec![],
    );
    o.tick = Duration::from_millis(20);
    o.translator = Some(gated.clone());
    o.config_patch = Some(serde_json::json!({"subtitle": {"trans_stream": false}}));
    let rig = Rig::new(o);
    rig.start_session().await;
    rig.play(&tone_stream(5, 600, 1_000)).await;

    // q_t ≥5 持续 2s（升档防抖）→ L4。
    assert!(
        wait_until(8, || gated.fast_flags().first() == Some(&true)).await,
        "积压 L4 应切快速模型"
    );
    gated.release_all();
    assert!(
        wait_until(10, || rig.sink.finals().len() == 5).await,
        "放行后全部译出"
    );
    // q_t 归零后降档防抖 5s → 回主模型。
    assert!(
        wait_until(10, || gated.fast_flags().last() == Some(&false)).await,
        "积压解除应回主模型"
    );
    assert_eq!(
        gated.fast_flags(),
        vec![true, false],
        "只在进入/解除时各切一次"
    );
}

/// 永远报「系统翻译不可用」并计数的翻译器（评审 P2-7）。
struct AlwaysUnavailable(AtomicUsize);

impl Translator for AlwaysUnavailable {
    fn translate<'a>(
        &'a self,
        _: &'a TranslateRequest,
    ) -> BoxFuture<'a, Result<TranslateResponse, TranslateError>> {
        Box::pin(async move {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(TranslateError::new(TrKind::SystemMtUnavailable))
        })
    }
}

/// 评审 P2-7：实时翻译的自动重试只由一层负责。默认流式下 `translate_speak` 已经重试一次并把
/// 终局错误标成 budget；旁听 actor 不得再按自己的 `max_retries` 叠加。系统翻译不可用全链路
/// 只允许 1 次重试（spec/errors.md），即翻译器最多被调用 2 次就出横幅。
#[tokio::test]
async fn realtime_system_mt_unavailable_retries_once_then_banner() {
    let tr = Arc::new(AlwaysUnavailable(AtomicUsize::new(0)));
    let mut o = RigOpts::new(Box::new(script(&["a a a a"])), vec![]);
    o.translator = Some(tr.clone());
    let rig = Rig::new(o);
    rig.start_session().await;
    rig.play(&tone_stream(1, 600, 1_000)).await;

    assert!(
        wait_until(8, || banners(&rig)
            .iter()
            .any(|c| c == "E_TR_SYSMT_UNAVAILABLE"))
        .await,
        "系统翻译不可用应出横幅"
    );
    assert_eq!(
        tr.0.load(Ordering::SeqCst),
        2,
        "流式尝试 1 次 + 终局重试 1 次；actor 不得再叠加重试"
    );
}

/// 首句永远「语言包缺失」、次句首次断网后补译可成功（评审 P2-8）。
struct PackThenGood {
    bad_calls: AtomicUsize,
    good_calls: AtomicUsize,
}

impl Translator for PackThenGood {
    fn translate<'a>(
        &'a self,
        req: &'a TranslateRequest,
    ) -> BoxFuture<'a, Result<TranslateResponse, TranslateError>> {
        Box::pin(async move {
            if req.text.starts_with("bad") {
                self.bad_calls.fetch_add(1, Ordering::SeqCst);
                return Err(TranslateError::new(TrKind::SystemMtPack));
            }
            let n = self.good_calls.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                return Err(TranslateError::new(TrKind::Net));
            }
            Ok(TranslateResponse {
                text: "补译".into(),
                backend: "fake".into(),
                model: String::new(),
                engine: None,
                fixes: Vec::new(),
            })
        })
    }
}

/// 评审 P2-8：句级错误（语言包缺失）不得永远占着补译队头每轮重试。
/// 首句入队后应被摘除（保留失败标记），后面的可译句必须能继续补译。
#[tokio::test]
async fn backfill_drops_pack_sentence_and_unblocks_later_sentences() {
    let tr = Arc::new(PackThenGood {
        bad_calls: AtomicUsize::new(0),
        good_calls: AtomicUsize::new(0),
    });
    let mut o = RigOpts::new(Box::new(script(&["bad bad", "good good"])), vec![]);
    o.tick = Duration::from_millis(20);
    o.translator = Some(tr.clone());
    o.config_patch = Some(serde_json::json!({
        "subtitle": {"trans_stream": false},
        "translate": {"max_retries": 0},
        "pipeline": {"translate_concurrency": 1}
    }));
    let rig = Rig::new(o);
    rig.start_session().await;
    rig.play(&tone_stream(2, 600, 1_000)).await;

    assert!(
        wait_until(8, || rig.sink.patches().iter().any(|p| p.text.0 == "补译")).await,
        "队头 PACK 句被摘除后，后面的可译句应继续补译"
    );
    assert_eq!(
        tr.bad_calls.load(Ordering::SeqCst),
        1,
        "语言包缺失是句级错误：不得每轮自动重试（失败标记已在首次失败时保留）"
    );
}

/// 票 19 遗留②：`retry_system_mt` 的回执必须明确（不在会话 / 没有失败句），且幂等。
#[tokio::test]
async fn retry_system_mt_reply_is_explicit_and_idempotent() {
    use crate::listen::RetrySystemMtReply as Reply;
    let tr = Arc::new(AlwaysUnavailable(AtomicUsize::new(0)));
    let mut o = RigOpts::new(Box::new(script(&["a a a a"])), vec![]);
    o.translator = Some(tr);
    let rig = Rig::new(o);
    // 还没开始记录：补译只在记录会话内运行。
    assert_eq!(
        rig.pipeline.retry_system_mt(None).await,
        Reply::NotInSession
    );

    rig.start_session().await;
    assert_eq!(
        rig.pipeline.retry_system_mt(None).await,
        Reply::NoFailedSentence,
        "没有失败句时不得假装受理"
    );
    assert_eq!(
        rig.pipeline.retry_system_mt(Some(12_345)).await,
        Reply::NoFailedSentence,
        "未知句 id 明确拒绝"
    );

    rig.play(&tone_stream(1, 600, 1_000)).await;
    assert!(
        wait_until(8, || banners(&rig)
            .iter()
            .any(|c| c == "E_TR_SYSMT_UNAVAILABLE"))
        .await,
        "先制造一个失败句进入补译队列"
    );
    assert_eq!(rig.pipeline.retry_system_mt(None).await, Reply::Accepted);
    assert_eq!(
        rig.pipeline.retry_system_mt(None).await,
        Reply::Accepted,
        "重复点击幂等（已在队列/正在补译）"
    );
}
