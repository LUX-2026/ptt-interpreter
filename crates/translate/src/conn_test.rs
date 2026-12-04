//! 设置页“测试连接”（T-0012）：真翻一句固定文本，返回结构化结果。
//! 日志只含 provider id/耗时/错误码，不含测试文本、响应原文与密钥。

use std::future::poll_fn;
use std::sync::Mutex;
use std::task::Poll;

use ptt_core::{Chain, ErrorCode, Lang, UtteranceId};

use crate::{
    Sleeper, StreamOpts, StreamSink, TrKind, TranslateError, TranslateRequest, Translator,
};

pub const TEST_TEXT: &str = "Hello, this is a connection test.";
pub const DEFAULT_TIMEOUT_MS: u64 = 10_000;
pub const MAX_TIMEOUT_MS: u64 = 30_000;

/// 能力报告“翻译接口响应”分档门槛（N-1119，初值待真机实测回填）：
/// `< 800 ms` 快（对齐既有 `perf_warning{kind:"llm_slow"}` 的 800 ms），`800–2000 ms` 一般，`> 2000 ms` 慢。
pub const FAST_MAX_MS: u64 = 800;
pub const NORMAL_MAX_MS: u64 = 2_000;

/// 首 token 毫秒数 → 能力报告档位 `fast` | `normal` | `slow`（含边界：800 归一般，2000 归一般）。
pub fn response_grade(first_token_ms: u64) -> &'static str {
    if first_token_ms < FAST_MAX_MS {
        "fast"
    } else if first_token_ms <= NORMAL_MAX_MS {
        "normal"
    } else {
        "slow"
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnTestResult {
    pub ok: bool,
    pub elapsed_ms: u64,
    pub code: Option<ErrorCode>,
    /// 首段译文增量的实测毫秒数（N-1119）；失败/超时/无增量为 `None`，不填估算值。
    pub first_token_ms: Option<u64>,
    /// 用户友好中文提示。
    pub message: String,
}

/// 日志出口（测试可捕获）。
pub trait LogSink: Send + Sync {
    fn log(&self, line: &str);
}

/// 错误 -> 中文提示。
pub fn friendly_message(kind: TrKind) -> &'static str {
    match kind {
        TrKind::Auth => "鉴权失败：请检查 API 密钥是否正确、是否已启用",
        TrKind::Quota => "额度不足：账户余额或配额已用尽，请充值或更换密钥",
        TrKind::Net => "网络不通：请检查网络连接或端点地址",
        TrKind::RateLimited => "请求被限流：请稍后再试",
        TrKind::Timeout => "连接超时：服务器响应过慢，请稍后再试",
        TrKind::Bad => "模型不存在或返回异常：请检查模型名是否正确",
        TrKind::Server => "服务端错误：供应商服务暂时不可用",
        TrKind::LocalDown => "本地模型服务未启动",
        TrKind::Unconfigured => "尚未配置密钥或模型",
        TrKind::BreakerOpen => "连续失败已暂停请求，请稍后重试",
        TrKind::SystemMtPack => "系统翻译的语言包还没下载",
        TrKind::SystemMtUnsupported => "系统翻译不支持该语言对",
        TrKind::SystemMtUnavailable => "系统翻译暂时不可用",
    }
}

/// 首增量打点：第一次 `delta` 时记下注入时钟的毫秒数（N-1119）。
struct FirstTokenSink<'a> {
    clock: &'a dyn crate::Clock,
    first_ms: Mutex<Option<u64>>,
}

impl<'a> FirstTokenSink<'a> {
    fn new(clock: &'a dyn crate::Clock) -> Self {
        Self {
            clock,
            first_ms: Mutex::new(None),
        }
    }

    fn first_ms(&self) -> Option<u64> {
        *self.first_ms.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl StreamSink for FirstTokenSink<'_> {
    fn delta(&self, _text: &str) {
        let mut g = self.first_ms.lock().unwrap_or_else(|e| e.into_inner());
        if g.is_none() {
            *g = Some(self.clock.now_ms());
        }
    }
    fn reset(&self) {
        *self.first_ms.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

/// 以 provider id 记日志，真翻一句；`timeout_ms`：0 取 DEFAULT_TIMEOUT_MS，其余夹到 [1, MAX_TIMEOUT_MS]。
///
/// 走流式接口量首 token（首个 `StreamSink::delta`）；不支持流式的后端由 trait 默认实现整句一次回调。
pub async fn connection_test(
    provider_id: &str,
    translator: &dyn Translator,
    sleeper: &dyn Sleeper,
    clock: &dyn crate::Clock,
    timeout_ms: u64,
    sink: &dyn LogSink,
) -> ConnTestResult {
    let timeout_ms = if timeout_ms == 0 {
        DEFAULT_TIMEOUT_MS
    } else {
        timeout_ms.clamp(1, MAX_TIMEOUT_MS)
    };
    let req = TranslateRequest {
        id: UtteranceId(0),
        chain: Chain::Speak,
        src_lang: Lang("en".into()),
        dst_lang: Lang("zh".into()),
        text: TEST_TEXT.to_string(),
        speaker: None,
        context: Vec::new(),
        system: "Translate the user text. Output only the translation.".to_string(),
        max_tokens: 64,
        fixes: false,
    };
    let start = clock.now_ms();
    let first = FirstTokenSink::new(clock);
    let outcome = {
        let opts = StreamOpts {
            header_ms: timeout_ms,
            read_ms: timeout_ms,
        };
        let mut call = translator.translate_stream(&req, &first, opts);
        let mut timer = sleeper.sleep(timeout_ms);
        poll_fn(move |cx| {
            if let Poll::Ready(r) = call.as_mut().poll(cx) {
                return Poll::Ready(Some(r));
            }
            if timer.as_mut().poll(cx).is_ready() {
                return Poll::Ready(None);
            }
            Poll::Pending
        })
        .await
    };
    let elapsed_ms = clock.now_ms().saturating_sub(start);
    let result = match outcome {
        Some(Ok(resp)) if !resp.text.trim().is_empty() => ConnTestResult {
            ok: true,
            elapsed_ms,
            code: None,
            first_token_ms: first.first_ms().map(|t| t.saturating_sub(start)),
            message: "连接成功".into(),
        },
        Some(Ok(_)) => fail(TranslateError::new(TrKind::Bad), elapsed_ms),
        Some(Err(e)) => fail(e, elapsed_ms),
        None => fail(TranslateError::new(TrKind::Timeout), elapsed_ms),
    };
    sink.log(&format!(
        "conn_test provider={provider_id} ok={} elapsed_ms={} first_ms={:?} code={:?}",
        result.ok, result.elapsed_ms, result.first_token_ms, result.code
    ));
    result
}

fn fail(e: TranslateError, elapsed_ms: u64) -> ConnTestResult {
    ConnTestResult {
        ok: false,
        elapsed_ms,
        code: Some(e.code()),
        first_token_ms: None,
        message: friendly_message(e.kind).into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block_on;
    use crate::fake::{FakeTranslator, ManualClock, Step};
    use crate::secret::Secret;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Capture(Mutex<Vec<String>>);
    impl LogSink for Capture {
        fn log(&self, l: &str) {
            self.0.lock().unwrap().push(l.to_string());
        }
    }
    /// 立即完成的 sleeper 会让超时抢先；这里用永不完成的（仅供非超时用例）。
    struct Never;
    impl Sleeper for Never {
        fn sleep(&self, _ms: u64) -> crate::BoxFuture<'_, ()> {
            Box::pin(std::future::pending())
        }
    }
    struct Instant;
    impl Sleeper for Instant {
        fn sleep(&self, _ms: u64) -> crate::BoxFuture<'_, ()> {
            Box::pin(async {})
        }
    }

    fn run(step: Step, sleeper: &dyn Sleeper, sink: &Capture) -> ConnTestResult {
        let t = FakeTranslator::new(vec![step]);
        let clock = ManualClock::new(0);
        block_on(connection_test("deepseek", &t, sleeper, &clock, 5000, sink))
    }

    #[test]
    fn success() {
        let c = Capture::default();
        let r = run(Step::ok("你好，这是连接测试。"), &Never, &c);
        assert!(r.ok && r.code.is_none());
    }

    #[test]
    fn error_branches() {
        let cases = [
            (TrKind::Auth, ErrorCode::TrAuth, "鉴权失败"),
            (TrKind::Quota, ErrorCode::TrQuota, "额度不足"),
            (TrKind::Net, ErrorCode::TrNet, "网络不通"),
            (TrKind::Bad, ErrorCode::TrBad, "模型不存在"),
            (TrKind::RateLimited, ErrorCode::TrRate, "限流"),
            (TrKind::Server, ErrorCode::TrServer, "服务端"),
            (TrKind::Unconfigured, ErrorCode::TrUnconfigured, "尚未配置"),
            (TrKind::Timeout, ErrorCode::TrTimeout, "超时"),
            (
                TrKind::LocalDown,
                ErrorCode::TrLocalDown,
                "本地模型服务未启动",
            ),
            (TrKind::BreakerOpen, ErrorCode::TrBreaker, "暂停请求"),
        ];
        for (k, code, word) in cases {
            let c = Capture::default();
            let r = run(Step::err(TranslateError::new(k)), &Never, &c);
            assert!(!r.ok);
            assert_eq!(r.code, Some(code));
            assert!(r.message.contains(word), "{k:?}");
            assert_eq!(r.elapsed_ms, 0, "{k:?}");
        }
    }

    /// 睡眠即把共享时钟拨快 ms 并立即完成。
    struct AdvanceSleeper(std::sync::Arc<ManualClock>);
    impl Sleeper for AdvanceSleeper {
        fn sleep(&self, ms: u64) -> crate::BoxFuture<'_, ()> {
            let c = self.0.clone();
            Box::pin(async move { c.advance(ms) })
        }
    }
    struct Hang;
    impl Translator for Hang {
        fn translate<'a>(
            &'a self,
            _r: &'a TranslateRequest,
        ) -> crate::BoxFuture<'a, Result<crate::TranslateResponse, TranslateError>> {
            Box::pin(std::future::pending())
        }
    }

    #[test]
    fn elapsed_ms_reflects_backend_delay_for_ok_and_err() {
        let clock = std::sync::Arc::new(ManualClock::new(1000));
        for step in [
            Step::ok("你好").delayed(120),
            Step::err(TranslateError::new(TrKind::Server)).delayed(120),
        ] {
            let t = FakeTranslator::new(vec![step])
                .with_sleeper(Box::new(AdvanceSleeper(clock.clone())));
            let c = Capture::default();
            let r = block_on(connection_test("p", &t, &Never, &clock, 5000, &c));
            assert_eq!(r.elapsed_ms, 120);
            assert!(c.0.lock().unwrap()[0].contains("elapsed_ms=120"));
        }
    }

    #[test]
    fn timeout_elapsed_and_zero_means_default_and_clamp() {
        for (given, expect) in [
            (5000, 5000),
            (0, DEFAULT_TIMEOUT_MS),
            (999_999, MAX_TIMEOUT_MS),
        ] {
            let clock = std::sync::Arc::new(ManualClock::new(0));
            let c = Capture::default();
            let r = block_on(connection_test(
                "p",
                &Hang,
                &AdvanceSleeper(clock.clone()),
                &clock,
                given,
                &c,
            ));
            assert_eq!(r.code, Some(ErrorCode::TrTimeout));
            assert_eq!(r.elapsed_ms, expect, "given={given}");
        }
    }

    #[test]
    fn backend_wins_race_when_both_ready_is_decided_by_priority() {
        // 后端与计时器同一次 poll 都就绪：后端结果优先（先 poll 后端），不得误报超时。
        let clock = std::sync::Arc::new(ManualClock::new(0));
        let c = Capture::default();
        let t = FakeTranslator::new(vec![Step::ok("你好")]);
        let r = block_on(connection_test(
            "p",
            &t,
            &AdvanceSleeper(clock.clone()),
            &clock,
            5000,
            &c,
        ));
        assert!(r.ok, "{r:?}");
        assert_eq!(r.code, None);
        // 同理失败结果优先于超时
        let t = FakeTranslator::new(vec![Step::err(TranslateError::new(TrKind::Auth))]);
        let r = block_on(connection_test("p", &t, &Instant, &clock, 5000, &c));
        assert_eq!(r.code, Some(ErrorCode::TrAuth));
    }

    #[test]
    fn empty_response_is_bad() {
        let c = Capture::default();
        let r = run(Step::ok("  "), &Never, &c);
        assert_eq!(r.code, Some(ErrorCode::TrBad));
    }

    #[test]
    fn timeout_wins_over_slow_backend() {
        // 后端永不返回（pending 的 translator）。
        let c = Capture::default();
        let clock = ManualClock::new(0);
        let r = block_on(connection_test("p", &Hang, &Instant, &clock, 999_999, &c));
        assert_eq!(r.code, Some(ErrorCode::TrTimeout));
    }

    #[test]
    fn logs_contain_no_secret_or_text() {
        let secret = Secret::new("sk-SECRET-abc123");
        let resp_text = "RESPONSE-BODY-XYZ";
        let c = Capture::default();
        let mut all = Vec::new();
        for step in [
            Step::ok(resp_text),
            Step::err(
                TranslateError::new(TrKind::Auth).with_detail("http 401 key=sk-SECRET-abc123"),
            ),
        ] {
            let r = run(step, &Never, &c);
            all.push(format!("{r:?}"));
        }
        all.push(format!("{secret:?}"));
        all.extend(c.0.lock().unwrap().iter().cloned());
        assert!(!c.0.lock().unwrap().is_empty());
        for s in all {
            assert!(!s.contains("SECRET") && !s.contains("abc123"), "{s}");
            assert!(!s.contains(resp_text), "{s}");
            assert!(!s.contains("connection test"), "{s}");
        }
    }

    // ── N-1119：首 token 打点与分档 ──

    /// 首段增量前把时钟拨 `first_ms`；`fail_after_delta` 时先给增量再失败。
    struct StreamOnce {
        clock: std::sync::Arc<ManualClock>,
        first_ms: u64,
        fail_after_delta: bool,
    }

    impl Translator for StreamOnce {
        fn translate<'a>(
            &'a self,
            _r: &'a TranslateRequest,
        ) -> crate::BoxFuture<'a, Result<crate::TranslateResponse, TranslateError>> {
            Box::pin(async { Err(TranslateError::new(TrKind::Unconfigured)) })
        }

        fn translate_stream<'a>(
            &'a self,
            _r: &'a TranslateRequest,
            sink: &'a dyn crate::StreamSink,
            _opts: crate::StreamOpts,
        ) -> crate::BoxFuture<'a, Result<crate::TranslateResponse, TranslateError>> {
            Box::pin(async move {
                self.clock.advance(self.first_ms);
                sink.delta("你好");
                if self.fail_after_delta {
                    return Err(TranslateError::new(TrKind::Server));
                }
                Ok(crate::TranslateResponse {
                    text: "你好".into(),
                    backend: "fake".into(),
                    model: "fake".into(),
                    engine: None,
                    fixes: Vec::new(),
                })
            })
        }
    }

    fn stream_result(first_ms: u64, fail_after_delta: bool) -> ConnTestResult {
        let clock = std::sync::Arc::new(ManualClock::new(1000));
        let t = StreamOnce {
            clock: clock.clone(),
            first_ms,
            fail_after_delta,
        };
        let c = Capture::default();
        block_on(connection_test("p", &t, &Never, &clock, 5000, &c))
    }

    #[test]
    fn first_token_ms_measures_the_first_delta() {
        let r = stream_result(250, false);
        assert!(r.ok, "{r:?}");
        assert_eq!(r.first_token_ms, Some(250));
    }

    #[test]
    fn first_token_ms_is_absent_when_the_test_fails() {
        // 即使失败前已收到增量，也不能把半截值当“快”报出来。
        assert_eq!(stream_result(250, true).first_token_ms, None);
        // 超时/无增量同样没有值。
        let clock = std::sync::Arc::new(ManualClock::new(0));
        let c = Capture::default();
        let r = block_on(connection_test(
            "p",
            &Hang,
            &AdvanceSleeper(clock.clone()),
            &clock,
            5000,
            &c,
        ));
        assert_eq!(r.code, Some(ErrorCode::TrTimeout));
        assert_eq!(r.first_token_ms, None);
    }

    #[test]
    fn response_grade_boundaries() {
        assert_eq!(response_grade(0), "fast");
        assert_eq!(response_grade(799), "fast");
        assert_eq!(response_grade(800), "normal");
        assert_eq!(response_grade(2000), "normal");
        assert_eq!(response_grade(2001), "slow");
        assert_eq!(response_grade(u64::MAX), "slow");
    }
}
