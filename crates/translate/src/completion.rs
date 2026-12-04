//! 路由器的“原始补全”视图，供纪要/背景等非翻译任务使用（W6）。
//!
//! `ptt-minutes` 不得依赖本 crate（ADR-0012：实现 crate 互不依赖），所以这里只提供与 minutes 端口同形的
//! 调用与错误分类；app 层的适配器只是几行胶水：
//!
//! ```ignore
//! impl MinutesLlm for Adapter {
//!     fn complete<'a>(&'a self, req: &'a LlmRequest) -> BoxFuture<'a, Result<String, LlmError>> {
//!         let task = match req.task { LlmTask::Minutes => Task::Minutes, LlmTask::Background => Task::Background };
//!         Box::pin(async move {
//!             self.0.complete(task, req.system.clone(), req.user.clone(), req.max_tokens).await
//!                 .map_err(|e| LlmError::new(match CompletionFailure::of(&e) {
//!                     CompletionFailure::Timeout => LlmErrorKind::Timeout,
//!                     CompletionFailure::RateLimited => LlmErrorKind::RateLimited,
//!                     CompletionFailure::Unavailable => LlmErrorKind::Unavailable,
//!                     CompletionFailure::Auth => LlmErrorKind::Auth,
//!                     CompletionFailure::Quota => LlmErrorKind::Quota,
//!                     CompletionFailure::Other => LlmErrorKind::Other,
//!                 }))
//!         })
//!     }
//! }
//! ```
//!
//! 请求走同一个 [`LlmRouter`]（任务级路由、主备、重试、熔断、预算拦截与 usage 记账全部生效），
//! 以 [`TranslateRequest::raw_completion`] 标记，真实后端不套翻译包装、不做译文清洗。

use std::sync::Arc;

use crate::router::{LlmRouter, Task};
use crate::{TrKind, TranslateError, TranslateRequest};

/// 与 `ptt_minutes::LlmErrorKind` 一一对应的失败分类（不带任何文本）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompletionFailure {
    Timeout,
    RateLimited,
    /// 网络不通/服务端错误/本地后端未运行/熔断中：稍后可再试。
    Unavailable,
    /// 密钥无效或接口未配置：需要用户去设置。
    Auth,
    Quota,
    /// 返回内容异常等。
    Other,
}

impl CompletionFailure {
    pub fn of(e: &TranslateError) -> Self {
        match e.kind {
            TrKind::Timeout => Self::Timeout,
            TrKind::RateLimited => Self::RateLimited,
            TrKind::Server | TrKind::Net | TrKind::LocalDown | TrKind::BreakerOpen => {
                Self::Unavailable
            }
            TrKind::SystemMtUnavailable => Self::Unavailable,
            TrKind::Auth | TrKind::Unconfigured => Self::Auth,
            // 语言包未装/语言对不支持需要用户处理，归为 Auth（去设置），不重试。
            TrKind::SystemMtPack | TrKind::SystemMtUnsupported => Self::Auth,
            TrKind::Quota => Self::Quota,
            TrKind::Bad => Self::Other,
        }
    }
}

/// 绑定路由器的原始补全入口。
#[derive(Clone)]
pub struct RoutedCompleter {
    router: Arc<LlmRouter>,
}

impl RoutedCompleter {
    pub fn new(router: Arc<LlmRouter>) -> Self {
        Self { router }
    }

    pub fn router(&self) -> &Arc<LlmRouter> {
        &self.router
    }

    /// 单次补全：`system`/`user` 原样发给模型，返回 trim 后的原始输出。
    pub async fn complete(
        &self,
        task: Task,
        system: String,
        user: String,
        max_tokens: u32,
    ) -> Result<String, TranslateError> {
        let req = TranslateRequest::raw_completion(system, user, max_tokens);
        self.router.route(task, &req).await.map(|r| r.text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block_on;
    use crate::fake::{FakeTranslator, ManualClock, RecordingSleeper, Step};
    use crate::router::{BackendSpec, Mode, RouterConfig, TaskRoute};
    use crate::Translator;
    use std::collections::HashMap;

    fn completer(f: FakeTranslator) -> (RoutedCompleter, Arc<FakeTranslator>) {
        let f = Arc::new(f);
        let mut backends: HashMap<String, Arc<dyn Translator>> = HashMap::new();
        backends.insert("deepseek".into(), f.clone());
        let r = LlmRouter::new(
            RouterConfig {
                tasks: vec![(
                    Task::Minutes,
                    TaskRoute {
                        mode: Mode::Cloud,
                        primary: "deepseek".into(),
                        fallback: None,
                    },
                )],
                ..RouterConfig::default()
            },
            vec![BackendSpec {
                name: "deepseek".into(),
                kind: "deepseek".into(),
                base_url: "https://api.deepseek.com/v1/".into(),
                model: "deepseek-chat".into(),
            }],
            backends,
            Arc::new(ManualClock::new(1)),
            Arc::new(RecordingSleeper::default()),
            Arc::new(|| 0.5),
        )
        .unwrap();
        (RoutedCompleter::new(Arc::new(r)), f)
    }

    #[test]
    fn complete_goes_through_router_and_returns_text() {
        let (c, f) = completer(FakeTranslator::new(vec![Step::ok("{\"ops\":[]}")]));
        let out = block_on(c.complete(Task::Minutes, "s".into(), "u".into(), 64)).unwrap();
        assert_eq!(out, "{\"ops\":[]}");
        assert_eq!(f.calls(), 1);
    }

    #[test]
    fn unrouted_task_is_unconfigured_and_maps_to_auth() {
        let (c, _) = completer(FakeTranslator::new(vec![]));
        let e = block_on(c.complete(Task::Background, "s".into(), "u".into(), 64)).unwrap_err();
        assert_eq!(e.kind, TrKind::Unconfigured);
        assert_eq!(CompletionFailure::of(&e), CompletionFailure::Auth);
    }

    #[test]
    fn failure_mapping_is_total_and_stable() {
        use CompletionFailure as C;
        use TrKind::*;
        let cases = [
            (Timeout, C::Timeout),
            (RateLimited, C::RateLimited),
            (Server, C::Unavailable),
            (Net, C::Unavailable),
            (LocalDown, C::Unavailable),
            (BreakerOpen, C::Unavailable),
            (Auth, C::Auth),
            (Unconfigured, C::Auth),
            (Quota, C::Quota),
            (Bad, C::Other),
        ];
        for (k, want) in cases {
            assert_eq!(C::of(&TranslateError::new(k)), want, "{k:?}");
        }
    }

    #[test]
    fn raw_request_marker_and_debug_hides_text() {
        let r = TranslateRequest::raw_completion("SYS-SECRET".into(), "USER-SECRET".into(), 8);
        assert!(r.is_raw());
        let d = format!("{r:?}");
        assert!(!d.contains("SECRET"));
    }
}
