//! 脚本化 FakeTranslator 与测试用 Sleeper/Clock，供上层 crate 测试。

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use crate::{
    BoxFuture, Clock, Sleeper, TranslateError, TranslateRequest, TranslateResponse, Translator,
};

/// 一步脚本：可选延迟 + 结果。
#[derive(Debug, Clone)]
pub struct Step {
    pub delay_ms: u64,
    pub result: Result<String, TranslateError>,
}

impl Step {
    pub fn ok(text: &str) -> Self {
        Self {
            delay_ms: 0,
            result: Ok(text.to_string()),
        }
    }
    pub fn err(e: TranslateError) -> Self {
        Self {
            delay_ms: 0,
            result: Err(e),
        }
    }
    pub fn delayed(mut self, ms: u64) -> Self {
        self.delay_ms = ms;
        self
    }
}

/// 脚本耗尽后重复 `fallback`。只记调用次数、请求上下文的轮数与语言对，不保存文本。
pub struct FakeTranslator {
    script: Mutex<VecDeque<Step>>,
    /// 按源文本绑定的译文（命中取用一次）：并发请求的到达顺序由调度器决定，
    /// 按调用顺序取脚本会把译文绑到别的句上。
    map: Mutex<Vec<(String, Step)>>,
    fallback: Step,
    calls: AtomicU64,
    sleeper: Option<Box<dyn Sleeper>>,
    /// 每次请求带的上下文轮数（按调用顺序；只记数，不记文本）。
    context_lens: Mutex<Vec<usize>>,
    /// 每次请求的（源语言, 目标语言）（按调用顺序；只记语言代码，不记文本）。
    lang_pairs: Mutex<Vec<(String, String)>>,
}

impl FakeTranslator {
    pub fn new(script: Vec<Step>) -> Self {
        Self {
            script: Mutex::new(script.into()),
            map: Mutex::new(Vec::new()),
            fallback: Step::ok("ok"),
            calls: AtomicU64::new(0),
            sleeper: None,
            context_lens: Mutex::new(Vec::new()),
            lang_pairs: Mutex::new(Vec::new()),
        }
    }
    /// 每次请求的（源语言, 目标语言）（按调用顺序）。
    pub fn lang_pairs(&self) -> Vec<(String, String)> {
        self.lang_pairs
            .lock()
            .map(|v| v.clone())
            .unwrap_or_default()
    }
    /// 每次请求的上下文轮数（按调用顺序）。
    pub fn context_lens(&self) -> Vec<usize> {
        self.context_lens
            .lock()
            .map(|v| v.clone())
            .unwrap_or_default()
    }
    pub fn with_fallback(mut self, s: Step) -> Self {
        self.fallback = s;
        self
    }
    /// 按源文本绑定译文：请求的 `text` 命中时用该步（取用一次），未命中再走调用顺序脚本。
    /// 并发句的调用顺序由调度器决定，按调用顺序取脚本会把译文绑到别的句上。
    pub fn with_map(self, map: Vec<(&str, Step)>) -> Self {
        if let Ok(mut m) = self.map.lock() {
            *m = map.into_iter().map(|(k, v)| (k.to_string(), v)).collect();
        }
        self
    }
    /// 注入 Sleeper 以模拟延迟（默认不延迟）。
    pub fn with_sleeper(mut self, s: Box<dyn Sleeper>) -> Self {
        self.sleeper = Some(s);
        self
    }
    pub fn calls(&self) -> u64 {
        self.calls.load(Ordering::SeqCst)
    }
}

impl Translator for FakeTranslator {
    fn translate<'a>(
        &'a self,
        req: &'a TranslateRequest,
    ) -> BoxFuture<'a, Result<TranslateResponse, TranslateError>> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if let Ok(mut v) = self.context_lens.lock() {
                v.push(req.context.len());
            }
            if let Ok(mut v) = self.lang_pairs.lock() {
                v.push((req.src_lang.0.to_string(), req.dst_lang.0.to_string()));
            }
            let mapped = self.map.lock().ok().and_then(|mut m| {
                let i = m.iter().position(|(src, _)| *src == req.text)?;
                Some(m.remove(i).1)
            });
            let step = mapped.unwrap_or_else(|| {
                self.script
                    .lock()
                    .map(|mut q| q.pop_front())
                    .unwrap_or(None)
                    .unwrap_or_else(|| self.fallback.clone())
            });
            if step.delay_ms > 0 {
                if let Some(s) = &self.sleeper {
                    s.sleep(step.delay_ms).await;
                }
            }
            step.result.map(|text| TranslateResponse {
                text,
                backend: "fake".into(),
                model: "fake".into(),
                engine: None,
                fixes: Vec::new(),
            })
        })
    }
}

/// 记录请求的睡眠时长，立即返回。
#[derive(Default)]
pub struct RecordingSleeper {
    pub slept: Mutex<Vec<u64>>,
}

impl Sleeper for RecordingSleeper {
    fn sleep(&self, ms: u64) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            if let Ok(mut v) = self.slept.lock() {
                v.push(ms);
            }
        })
    }
}

impl Sleeper for std::sync::Arc<RecordingSleeper> {
    fn sleep(&self, ms: u64) -> BoxFuture<'_, ()> {
        (**self).sleep(ms)
    }
}

/// 手动推进的时钟。
#[derive(Default)]
pub struct ManualClock(AtomicU64);

impl ManualClock {
    pub fn new(ms: u64) -> Self {
        Self(AtomicU64::new(ms))
    }
    pub fn advance(&self, ms: u64) {
        self.0.fetch_add(ms, Ordering::SeqCst);
    }
    pub fn set(&self, ms: u64) {
        self.0.store(ms, Ordering::SeqCst);
    }
}
impl Clock for ManualClock {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}
impl Clock for std::sync::Arc<ManualClock> {
    fn now_ms(&self) -> u64 {
        (**self).now_ms()
    }
}

/// 流式脚本的结尾方式。
#[derive(Debug, Clone)]
enum StreamEnd {
    Ok(String),
    Fail(TranslateError),
    /// 不再有任何事件（模拟停滞/首 token 迟迟不来）。
    Hang,
}

/// 一次流式调用的脚本：若干 `(出现前的等待毫秒, 增量文本)` + 结尾。
#[derive(Debug, Clone)]
pub struct StreamPlan {
    chunks: Vec<(u64, String)>,
    end: StreamEnd,
}

impl StreamPlan {
    fn owned(c: &[(u64, &str)]) -> Vec<(u64, String)> {
        c.iter().map(|(d, t)| (*d, (*t).to_string())).collect()
    }
    /// 正常结束，整句 `full`。
    pub fn ok(chunks: &[(u64, &str)], full: &str) -> Self {
        Self {
            chunks: Self::owned(chunks),
            end: StreamEnd::Ok(full.to_string()),
        }
    }
    /// 一个增量都不出，也不结束（首 token 超时场景）。
    pub fn hang_before_first() -> Self {
        Self {
            chunks: Vec::new(),
            end: StreamEnd::Hang,
        }
    }
    /// 出完 `chunks` 后停滞（流中停滞场景）。
    pub fn stall_after(chunks: &[(u64, &str)]) -> Self {
        Self {
            chunks: Self::owned(chunks),
            end: StreamEnd::Hang,
        }
    }
    /// 出完 `chunks` 后报错（断流场景）。
    pub fn fail_after(chunks: &[(u64, &str)], e: TranslateError) -> Self {
        Self {
            chunks: Self::owned(chunks),
            end: StreamEnd::Fail(e),
        }
    }
}

/// 脚本化的流式 `Translator`：`translate_stream` 按 [`StreamPlan`]，`translate`（非流式）按 [`Step`]。
/// 延迟一律用 `tokio::time::sleep`（测试用 `start_paused` 作假时钟）。只记调用次数，不保存文本。
pub struct FakeStreamTranslator {
    plans: Mutex<VecDeque<StreamPlan>>,
    plain: Mutex<VecDeque<Step>>,
    stream_calls: AtomicU64,
    plain_calls: AtomicU64,
    warms: AtomicU64,
}

impl FakeStreamTranslator {
    pub fn new(plans: Vec<StreamPlan>, plain: Vec<Step>) -> Self {
        Self {
            plans: Mutex::new(plans.into()),
            plain: Mutex::new(plain.into()),
            stream_calls: AtomicU64::new(0),
            plain_calls: AtomicU64::new(0),
            warms: AtomicU64::new(0),
        }
    }
    pub fn stream_calls(&self) -> u64 {
        self.stream_calls.load(Ordering::SeqCst)
    }
    pub fn plain_calls(&self) -> u64 {
        self.plain_calls.load(Ordering::SeqCst)
    }
    pub fn warms(&self) -> u64 {
        self.warms.load(Ordering::SeqCst)
    }
}

impl Translator for FakeStreamTranslator {
    fn translate<'a>(
        &'a self,
        _req: &'a TranslateRequest,
    ) -> BoxFuture<'a, Result<TranslateResponse, TranslateError>> {
        Box::pin(async move {
            self.plain_calls.fetch_add(1, Ordering::SeqCst);
            let step = self
                .plain
                .lock()
                .map(|mut q| q.pop_front())
                .unwrap_or(None)
                .unwrap_or_else(|| Step::ok("ok"));
            if step.delay_ms > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(step.delay_ms)).await;
            }
            step.result.map(|text| TranslateResponse {
                text,
                backend: "fake".into(),
                model: "fake".into(),
                engine: None,
                fixes: Vec::new(),
            })
        })
    }

    fn translate_stream<'a>(
        &'a self,
        _req: &'a TranslateRequest,
        sink: &'a dyn crate::StreamSink,
        _opts: crate::StreamOpts,
    ) -> BoxFuture<'a, Result<TranslateResponse, TranslateError>> {
        Box::pin(async move {
            self.stream_calls.fetch_add(1, Ordering::SeqCst);
            let plan = self
                .plans
                .lock()
                .map(|mut q| q.pop_front())
                .unwrap_or(None)
                .unwrap_or(StreamPlan {
                    chunks: Vec::new(),
                    end: StreamEnd::Ok("ok".into()),
                });
            for (d, t) in &plan.chunks {
                if *d > 0 {
                    tokio::time::sleep(std::time::Duration::from_millis(*d)).await;
                }
                sink.delta(t);
            }
            match plan.end {
                StreamEnd::Ok(full) => Ok(TranslateResponse {
                    text: full,
                    backend: "fake".into(),
                    model: "fake".into(),
                    engine: None,
                    fixes: Vec::new(),
                }),
                StreamEnd::Fail(e) => Err(e),
                StreamEnd::Hang => std::future::pending().await,
            }
        })
    }

    fn warm(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            self.warms.fetch_add(1, Ordering::SeqCst);
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{block_on, TrKind};
    use ptt_core::{Chain, Lang, UtteranceId};

    pub(crate) fn req() -> TranslateRequest {
        TranslateRequest {
            id: UtteranceId(1),
            chain: Chain::Listen,
            src_lang: Lang::new("en"),
            dst_lang: Lang::new("zh"),
            text: "hello".into(),
            speaker: None,
            context: vec![],
            system: String::new(),
            max_tokens: 64,
            fixes: false,
        }
    }

    #[test]
    fn scripted_then_fallback() {
        let f = FakeTranslator::new(vec![
            Step::err(TranslateError::new(TrKind::Timeout)),
            Step::ok("你好"),
        ]);
        let r = req();
        assert_eq!(block_on(f.translate(&r)).unwrap_err().kind, TrKind::Timeout);
        assert_eq!(block_on(f.translate(&r)).unwrap().text, "你好");
        assert_eq!(block_on(f.translate(&r)).unwrap().text, "ok");
        assert_eq!(f.calls(), 3);
    }

    #[test]
    fn delay_goes_through_sleeper() {
        let s = std::sync::Arc::new(RecordingSleeper::default());
        let f =
            FakeTranslator::new(vec![Step::ok("x").delayed(300)]).with_sleeper(Box::new(s.clone()));
        block_on(f.translate(&req())).unwrap();
        assert_eq!(*s.slept.lock().unwrap(), vec![300]);
    }
}
