//! LLM 客户端抽象、重试与熔断、prompt 组装、输出清洗、数字一致性校验。
//!
//! 全部为可注入/可 mock 的纯逻辑；真实后端（genai）见 `genai_backend`（feature 门控，默认关）。
//! 日志只记元数据（`meta`），不记识别/翻译文本与密钥（见 docs/pitfalls.md 第 11 条）。

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod breaker;
pub mod budget;
pub mod clean;
pub mod completion;
pub mod conn_test;
pub mod error;
pub mod fake;
pub mod fixes;
#[cfg(feature = "genai")]
pub mod genai_backend;
pub mod http;
pub mod local;
pub mod meta;
pub mod model_list;
pub mod numcheck;
pub mod prompt;
pub mod providers;
pub mod resilience;
pub mod retry;
pub mod router;
pub mod secret;
pub mod stream;
pub mod system_mt;
pub mod tuning;

use std::future::Future;
use std::pin::Pin;

use ptt_core::{Chain, Lang, UtteranceId};

pub use error::{TrKind, TranslateError};
pub use fixes::{FixAction, SourceFix};
pub use stream::{NoSink, SpeakStreamPolicy, StreamOpts, StreamSink};

/// 一条历史上下文（原文→译文）。
#[derive(Clone, PartialEq, Eq)]
pub struct ContextTurn {
    pub speaker: Option<String>,
    pub src: String,
    pub dst: String,
}

impl std::fmt::Debug for ContextTurn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ContextTurn")
            .field("speaker", &self.speaker)
            .field("src_chars", &self.src.chars().count())
            .field("dst_chars", &self.dst.chars().count())
            .finish()
    }
}

/// 翻译请求。`Debug` 不输出任何文本。
#[derive(Clone)]
pub struct TranslateRequest {
    pub id: UtteranceId,
    pub chain: Chain,
    pub src_lang: Lang,
    pub dst_lang: Lang,
    pub text: String,
    pub speaker: Option<String>,
    pub context: Vec<ContextTurn>,
    /// 组装好的 system prompt（见 `prompt`）。
    pub system: String,
    pub max_tokens: u32,
    /// 是否要求同一次调用返回 `{translation, fixes}`（译中纠错，票 10）。
    /// 为真时真实后端不流式上屏、按 JSON 解析；草稿/续译路径恒为假。
    pub fixes: bool,
}

/// 原始补全请求的约定语言码：纪要/背景等非翻译任务借用 [`TranslateRequest`] 走同一套路由/重试/熔断/记账，
/// 以 `src_lang == RAW_LANG` 标记（真实后端据此不套 `<src>` 包装、不做译文清洗）。折衷见后续评估。
pub const RAW_LANG: &str = "x-raw";

impl TranslateRequest {
    /// 构造原始补全请求：`system` 原样作系统提示，`user` 原样作用户消息。
    pub fn raw_completion(system: String, user: String, max_tokens: u32) -> Self {
        Self {
            id: UtteranceId(0),
            chain: Chain::Listen,
            src_lang: Lang::new(RAW_LANG),
            dst_lang: Lang::new(RAW_LANG),
            text: user,
            speaker: None,
            context: Vec::new(),
            system,
            max_tokens,
            fixes: false,
        }
    }

    /// 是否为原始补全请求（见 [`RAW_LANG`]）。
    pub fn is_raw(&self) -> bool {
        &*self.src_lang.0 == RAW_LANG
    }
}

impl std::fmt::Debug for TranslateRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TranslateRequest")
            .field("id", &self.id)
            .field("chain", &self.chain)
            .field("text_chars", &self.text.chars().count())
            .field("context_turns", &self.context.len())
            .field("fixes", &self.fixes)
            .finish()
    }
}

/// 翻译响应。
#[derive(Clone, PartialEq)]
pub struct TranslateResponse {
    pub text: String,
    pub backend: String,
    pub model: String,
    /// 翻译引擎标记；仅系统翻译兜底时 `Some("system_mt")`，LLM 译文为 `None`（spec/translation-system-mt.md §5）。
    pub engine: Option<String>,
    /// 服务提议并经本地裁决的错词修复（apply/ask）；无纠错时为空（票 10）。
    pub fixes: Vec<SourceFix>,
}

impl std::fmt::Debug for TranslateResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TranslateResponse")
            .field("text_chars", &self.text.chars().count())
            .field("backend", &self.backend)
            .field("model", &self.model)
            .field("engine", &self.engine)
            .field("fixes", &self.fixes.len())
            .finish()
    }
}

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// 翻译后端抽象（dyn 兼容，便于 mock 与任务级路由）。
pub trait Translator: Send + Sync {
    fn translate<'a>(
        &'a self,
        req: &'a TranslateRequest,
    ) -> BoxFuture<'a, Result<TranslateResponse, TranslateError>>;

    /// 流式翻译：译文增量经 `sink.delta` 逐段送出，返回整句（已清洗）译文。
    /// 默认实现不支持流：整句一次当作一个增量（真实后端 `GenaiTranslator`/路由器覆盖）。
    /// 超时参数 `opts` 只对真实流有意义；首 token/停滞/总预算的统一计时在 [`stream::translate_speak`]。
    fn translate_stream<'a>(
        &'a self,
        req: &'a TranslateRequest,
        sink: &'a dyn StreamSink,
        _opts: StreamOpts,
    ) -> BoxFuture<'a, Result<TranslateResponse, TranslateError>> {
        Box::pin(async move {
            let r = self.translate(req).await?;
            sink.delta(&r.text);
            Ok(r)
        })
    }

    /// 预热连接（DNS/TLS/连接池）。不发送任何用户文本；失败静默。默认无操作。
    fn warm(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }

    /// 积压降级（`translate.backlog.fast_model`）：L4 时切快速模型，解除时回主模型。
    /// 只影响**后续**调用，在途请求照旧完成。默认无操作；真实路由（`RoutedHub`）覆盖。
    fn set_fast_model(&self, _active: bool) {}
}

/// 睡眠注入（测试里记录而不真睡）。
pub trait Sleeper: Send + Sync {
    fn sleep(&self, ms: u64) -> BoxFuture<'_, ()>;
}

/// 时钟注入（单调毫秒）。
pub trait Clock: Send + Sync {
    fn now_ms(&self) -> u64;
}

#[cfg(test)]
pub(crate) fn block_on<F: Future>(fut: F) -> F::Output {
    use std::task::{Context, Poll, Waker};
    let mut cx = Context::from_waker(Waker::noop());
    let mut fut = Box::pin(fut);
    // 防挂：测试 future 不应长期 Pending。
    for _ in 0..100_000 {
        if let Poll::Ready(v) = fut.as_mut().poll(&mut cx) {
            return v;
        }
    }
    panic!("future 长期 Pending（测试防挂）");
}
