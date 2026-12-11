//! 流式翻译与发言侧超时结构（性能包 A/E；spec/state-machine/01 附“发言链路提速增补”）。
//!
//! - [`StreamSink`]：增量文本的接收端（译文逐段上屏）。`reset` = 之前发的增量作废（重试/降级时前端清空译文行）。
//! - [`translate_speak`]：发言链路的统一入口。先流式；首 token / 流中停滞超时、断流等**可重试**错误 →
//!   重置显示并**改非流式重试一次**；总预算封顶；不可重试错误（鉴权/额度/未配置/熔断）立即返回。
//!   计时基于 `tokio::time`（测试用 `start_paused` 即“假时钟”），不碰真实网络。
//! - 日志只记阶段名与毫秒，不含文本（见 docs/pitfalls.md 第 11 条）：本模块不打日志，由调用方在 sink 回调里打点。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use tokio::time::Instant;

use crate::{TrKind, TranslateError, TranslateRequest, TranslateResponse, Translator};

/// 增量文本接收端。实现必须是廉价的（只入队/转发），不得阻塞。
pub trait StreamSink: Send + Sync {
    /// 一段新增译文（相对上一段的增量，不是累计）。
    fn delta(&self, text: &str);
    /// 之前发出的增量作废（重试/降级前调用一次）。
    fn reset(&self);
}

/// 丢弃一切增量。
pub struct NoSink;

impl StreamSink for NoSink {
    fn delta(&self, _text: &str) {}
    fn reset(&self) {}
}

/// 后端流式调用的超时参数（毫秒）。区分“响应头”和“流中读”两种超时，方便真机定位坏网形态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamOpts {
    /// 发出请求到收到响应头的上限（`detail=phase=header`）。
    pub header_ms: u64,
    /// 流中两个事件之间的上限（`detail=phase=read`）。
    pub read_ms: u64,
}

/// 发言链路的超时与预算（毫秒）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpeakStreamPolicy {
    /// 首个增量上限（`detail=phase=first_token`）。
    pub first_token_ms: u64,
    /// 已出增量后两个增量之间的停滞上限（`detail=phase=stall`）。
    pub stall_ms: u64,
    /// 整次发言翻译的总预算（流式尝试 + 降级重试共享；`detail=budget`）。
    pub budget_ms: u64,
    /// 降级重试至少要剩这么多预算才发（否则直接按超时失败）。
    pub min_retry_ms: u64,
}

impl SpeakStreamPolicy {
    /// 产品默认：首 token 5 s、停滞 5 s、总预算 12 s。
    pub const SPEAK: Self = Self {
        first_token_ms: 5_000,
        stall_ms: 5_000,
        budget_ms: 12_000,
        min_retry_ms: 1_500,
    };

    fn opts(&self) -> StreamOpts {
        StreamOpts {
            header_ms: self.first_token_ms,
            read_ms: self.stall_ms,
        }
    }
}

impl SpeakStreamPolicy {
    /// 旁听译文流式（N-741）：沿用用户配置的单次超时（`llm.tasks.translate.timeout_s`，旧行为）作首 token/停滞上限，
    /// 总预算 = 2 倍（流式一次 + 非流式降级一次），避免把慢网用户的长超时悄悄收紧到发言的 5 s/12 s。
    pub fn from_timeout(timeout: Duration) -> Self {
        let ms = u64::try_from(timeout.as_millis())
            .unwrap_or(u64::MAX)
            .max(1_000);
        Self {
            first_token_ms: ms,
            stall_ms: ms,
            budget_ms: ms.saturating_mul(2),
            min_retry_ms: 1_500,
        }
    }

    /// 总预算（秒，向上取整）：发言超时横幅 `E_TR_TIMEOUT` 的 `{X}` 填它（用户实际等待的上限）。
    pub fn budget_secs(&self) -> u64 {
        self.budget_ms.div_ceil(1_000)
    }
}

impl Default for SpeakStreamPolicy {
    fn default() -> Self {
        Self::SPEAK
    }
}

/// 总预算耗尽的错误标签（`TranslateError.detail`）：调用方据此不再叠加上层重试。
pub const BUDGET_DETAIL: &str = "budget";

/// 是否为“预算耗尽 / 已做过降级重试”的终局错误（发言侧不再重试）。
pub fn is_final_speak_error(e: &TranslateError) -> bool {
    e.detail.as_deref() == Some(BUDGET_DETAIL)
}

fn timeout(phase: &str) -> TranslateError {
    TranslateError::new(TrKind::Timeout).with_detail(format!("phase={phase}"))
}

/// 观察增量进度的包装：记最近一次增量时刻，供首 token / 停滞计时。
struct Watch<'a> {
    inner: &'a dyn StreamSink,
    got: AtomicBool,
    last: Mutex<Instant>,
}

impl<'a> Watch<'a> {
    fn new(inner: &'a dyn StreamSink) -> Self {
        Self {
            inner,
            got: AtomicBool::new(false),
            last: Mutex::new(Instant::now()),
        }
    }
    fn last(&self) -> Instant {
        *self.last.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl StreamSink for Watch<'_> {
    fn delta(&self, text: &str) {
        *self.last.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
        self.got.store(true, Ordering::SeqCst);
        self.inner.delta(text);
    }
    fn reset(&self) {
        self.got.store(false, Ordering::SeqCst);
        self.inner.reset();
    }
}

/// 一次流式尝试，叠加首 token / 停滞计时。
async fn attempt_stream(
    tr: &dyn Translator,
    req: &TranslateRequest,
    watch: &Watch<'_>,
    pol: &SpeakStreamPolicy,
) -> Result<TranslateResponse, TranslateError> {
    let start = Instant::now();
    let fut = tr.translate_stream(req, watch, pol.opts());
    tokio::pin!(fut);
    loop {
        let (deadline, phase) = if watch.got.load(Ordering::SeqCst) {
            (watch.last() + Duration::from_millis(pol.stall_ms), "stall")
        } else {
            (
                start + Duration::from_millis(pol.first_token_ms),
                "first_token",
            )
        };
        tokio::select! {
            r = &mut fut => return r,
            () = tokio::time::sleep_until(deadline) => {
                // 睡醒后重新判定：期间若来了增量，截止点已后移，继续等。
                let still = if watch.got.load(Ordering::SeqCst) {
                    watch.last() + Duration::from_millis(pol.stall_ms)
                } else {
                    start + Duration::from_millis(pol.first_token_ms)
                };
                if Instant::now() >= still {
                    return Err(timeout(phase));
                }
            }
        }
    }
}

/// 发言链路翻译：流式 → （可重试错误）重置 + 非流式重试一次，总预算封顶。
pub async fn translate_speak(
    tr: &dyn Translator,
    req: &TranslateRequest,
    sink: &dyn StreamSink,
    pol: SpeakStreamPolicy,
) -> Result<TranslateResponse, TranslateError> {
    let deadline = Instant::now() + Duration::from_millis(pol.budget_ms);
    let watch = Watch::new(sink);
    let work = async {
        match attempt_stream(tr, req, &watch, &pol).await {
            Ok(r) => Ok(r),
            Err(e) if !e.is_retryable() => Err(e),
            Err(e) => {
                let left = deadline.saturating_duration_since(Instant::now());
                if left < Duration::from_millis(pol.min_retry_ms) {
                    return Err(budget_error());
                }
                let _ = e; // 首次失败原因只用于决定“能否重试”；终局错误以重试结果为准
                watch.reset();
                tr.translate(req).await
            }
        }
    };
    match tokio::time::timeout_at(deadline, work).await {
        Ok(Ok(r)) => Ok(r),
        // 重试后仍失败：标成终局错误（保留原 kind 以便横幅文案准确），发言侧不再叠加上层重试。
        Ok(Err(e)) if e.is_retryable() => Err(TranslateError {
            detail: Some(BUDGET_DETAIL.into()),
            ..e
        }),
        Ok(Err(e)) => Err(e),
        Err(_) => Err(budget_error()),
    }
}

fn budget_error() -> TranslateError {
    TranslateError::new(TrKind::Timeout).with_detail(BUDGET_DETAIL)
}

#[cfg(test)]
mod tests {
    #[test]
    fn listen_policy_follows_the_configured_timeout_and_speak_budget_is_12s() {
        use super::SpeakStreamPolicy as P;
        use std::time::Duration;
        let p = P::from_timeout(Duration::from_secs(8));
        assert_eq!(
            (p.first_token_ms, p.stall_ms, p.budget_ms),
            (8_000, 8_000, 16_000)
        );
        // 慢网用户配了 30 s：不被收紧
        assert_eq!(P::from_timeout(Duration::from_secs(30)).budget_ms, 60_000);
        assert_eq!(P::SPEAK.budget_secs(), 12, "发言超时横幅 {{X}}");
    }

    use super::*;
    use crate::fake::{FakeStreamTranslator, StreamPlan};
    use crate::BoxFuture;
    use ptt_core::{Chain, Lang, UtteranceId};
    use std::sync::Mutex;

    #[derive(Default)]
    struct Rec(Mutex<Vec<String>>);
    impl StreamSink for Rec {
        fn delta(&self, t: &str) {
            self.0.lock().unwrap().push(format!("+{t}"));
        }
        fn reset(&self) {
            self.0.lock().unwrap().push("RESET".into());
        }
    }
    impl Rec {
        fn log(&self) -> Vec<String> {
            self.0.lock().unwrap().clone()
        }
    }

    fn req() -> TranslateRequest {
        TranslateRequest {
            id: UtteranceId(1),
            chain: Chain::Speak,
            src_lang: Lang::new("zh"),
            dst_lang: Lang::new("en"),
            text: "你好".into(),
            speaker: None,
            context: vec![],
            system: "S".into(),
            max_tokens: 64,
            fixes: false,
        }
    }

    const P: SpeakStreamPolicy = SpeakStreamPolicy::SPEAK;

    #[tokio::test(start_paused = true)]
    async fn streams_deltas_in_order_and_returns_full_text() {
        let tr = FakeStreamTranslator::new(
            vec![StreamPlan::ok(&[(100, "Hel"), (100, "lo")], "Hello")],
            vec![],
        );
        let rec = Rec::default();
        let r = translate_speak(&tr, &req(), &rec, P).await.unwrap();
        assert_eq!(r.text, "Hello");
        assert_eq!(rec.log(), vec!["+Hel", "+lo"]);
        assert_eq!(tr.stream_calls(), 1);
        assert_eq!(tr.plain_calls(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn first_token_timeout_resets_and_retries_non_streaming_once() {
        // 首次流永远没有首 token → 5 s 后降级；非流式重试成功。
        let tr = FakeStreamTranslator::new(
            vec![StreamPlan::hang_before_first()],
            vec![crate::fake::Step::ok("Hello")],
        );
        let rec = Rec::default();
        let t0 = Instant::now();
        let r = translate_speak(&tr, &req(), &rec, P).await.unwrap();
        assert_eq!(r.text, "Hello");
        assert_eq!(t0.elapsed(), Duration::from_millis(5_000));
        assert_eq!(rec.log(), vec!["RESET"]);
        assert_eq!((tr.stream_calls(), tr.plain_calls()), (1, 1));
    }

    #[tokio::test(start_paused = true)]
    async fn mid_stream_stall_degrades_and_never_loses_the_sentence() {
        // 出了一个增量后停滞 5 s → 重置 + 非流式重试。
        let tr = FakeStreamTranslator::new(
            vec![StreamPlan::stall_after(&[(200, "He")])],
            vec![crate::fake::Step::ok("Hello")],
        );
        let rec = Rec::default();
        let t0 = Instant::now();
        let r = translate_speak(&tr, &req(), &rec, P).await.unwrap();
        assert_eq!(r.text, "Hello");
        assert_eq!(t0.elapsed(), Duration::from_millis(200 + 5_000));
        assert_eq!(rec.log(), vec!["+He", "RESET"]);
    }

    #[tokio::test(start_paused = true)]
    async fn stream_error_degrades_to_non_streaming() {
        let tr = FakeStreamTranslator::new(
            vec![StreamPlan::fail_after(
                &[(50, "x")],
                TranslateError::new(TrKind::Net),
            )],
            vec![crate::fake::Step::ok("Hello")],
        );
        let rec = Rec::default();
        let r = translate_speak(&tr, &req(), &rec, P).await.unwrap();
        assert_eq!(r.text, "Hello");
        assert_eq!(rec.log(), vec!["+x", "RESET"]);
    }

    #[tokio::test(start_paused = true)]
    async fn auth_error_is_not_retried() {
        let tr = FakeStreamTranslator::new(
            vec![StreamPlan::fail_after(
                &[],
                TranslateError::new(TrKind::Auth),
            )],
            vec![crate::fake::Step::ok("never")],
        );
        let rec = Rec::default();
        let e = translate_speak(&tr, &req(), &rec, P).await.unwrap_err();
        assert_eq!(e.kind, TrKind::Auth);
        assert_eq!(tr.plain_calls(), 0);
        assert!(!is_final_speak_error(&e));
    }

    #[tokio::test(start_paused = true)]
    async fn total_budget_caps_a_hanging_retry_at_12s() {
        // 流式首 token 超时（5 s）→ 非流式重试又挂住 → 在 12 s 总预算处掐断。
        let tr = FakeStreamTranslator::new(
            vec![StreamPlan::hang_before_first()],
            vec![crate::fake::Step::ok("late").delayed(60_000)],
        );
        let rec = Rec::default();
        let t0 = Instant::now();
        let e = translate_speak(&tr, &req(), &rec, P).await.unwrap_err();
        assert_eq!(e.kind, TrKind::Timeout);
        assert!(is_final_speak_error(&e));
        assert_eq!(t0.elapsed(), Duration::from_millis(12_000));
    }

    #[tokio::test(start_paused = true)]
    async fn retry_failure_is_marked_final_so_upper_layer_does_not_retry_again() {
        let tr = FakeStreamTranslator::new(
            vec![StreamPlan::fail_after(
                &[],
                TranslateError::new(TrKind::Server),
            )],
            vec![crate::fake::Step::err(TranslateError::new(TrKind::Server))],
        );
        let rec = Rec::default();
        let e = translate_speak(&tr, &req(), &rec, P).await.unwrap_err();
        assert_eq!(e.kind, TrKind::Server);
        assert!(is_final_speak_error(&e));
    }

    #[tokio::test(start_paused = true)]
    async fn not_enough_budget_left_skips_the_retry() {
        let pol = SpeakStreamPolicy {
            first_token_ms: 5_000,
            stall_ms: 5_000,
            budget_ms: 6_000,
            min_retry_ms: 1_500,
        };
        let tr = FakeStreamTranslator::new(
            vec![StreamPlan::hang_before_first()],
            vec![crate::fake::Step::ok("x")],
        );
        let rec = Rec::default();
        let e = translate_speak(&tr, &req(), &rec, pol).await.unwrap_err();
        assert!(is_final_speak_error(&e));
        assert_eq!(tr.plain_calls(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn cancelling_the_future_stops_everything_immediately() {
        let tr = FakeStreamTranslator::new(
            vec![StreamPlan::stall_after(&[(100, "a")])],
            vec![crate::fake::Step::ok("x")],
        );
        let rec = Rec::default();
        let rq = req();
        let fut = translate_speak(&tr, &rq, &rec, P);
        let r = tokio::time::timeout(Duration::from_millis(300), fut).await;
        assert!(r.is_err()); // 外层取消 = drop future，不再有后续增量/重试
        assert_eq!(rec.log(), vec!["+a"]);
        assert_eq!(tr.plain_calls(), 0);
    }

    // 默认实现：不支持流的后端整句当一个增量。
    struct Plain;
    impl Translator for Plain {
        fn translate<'a>(
            &'a self,
            _: &'a TranslateRequest,
        ) -> BoxFuture<'a, Result<TranslateResponse, TranslateError>> {
            Box::pin(async {
                Ok(TranslateResponse {
                    text: "Hi".into(),
                    backend: "p".into(),
                    model: "m".into(),
                    engine: None,
                    fixes: Vec::new(),
                })
            })
        }
    }

    #[tokio::test(start_paused = true)]
    async fn default_translate_stream_emits_one_delta() {
        let rec = Rec::default();
        let r = translate_speak(&Plain, &req(), &rec, P).await.unwrap();
        assert_eq!(r.text, "Hi");
        assert_eq!(rec.log(), vec!["+Hi"]);
    }
}
