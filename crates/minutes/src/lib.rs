//! 增量纪要（ADR-0009）：diff-ops、稳定条目 ID、冻结、去重、触发策略、会话 token 上限、
//! 滚动会议背景（ADR-0007）、Markdown 导出。
//!
//! 纯逻辑：LLM 通过本 crate 内的 [`MinutesLlm`] 注入（ADR-0012：ports 在各实现 crate，
//! 实现 crate 之间不互相依赖，故不依赖 `translate`），时间由调用方传入毫秒。
//! 故障只以返回值体现，绝不 panic、不影响翻译链路；本 crate 不写任何日志，`Debug` 不输出文本。

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod background;
pub mod config;
pub mod engine;
pub mod export;
pub mod lang;
pub mod model;
pub mod ops;
pub mod prompt;
pub mod session_summary;
pub mod similarity;
pub mod trigger;

pub use background::{Background, BgSource, BgVersion};
pub use config::MinutesConfig;
pub use engine::{BgOutcome, MinutesEngine, RoundOutcome, RoundStats};
pub use model::{Item, ItemKind, ItemState, Segment, Topic, TopicStatus};
pub use ops::{Op, ParseError};
pub use trigger::{TickCtx, TriggerDecision, TriggerReason, WaitReason};

use std::future::Future;
use std::pin::Pin;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// 注入的 LLM 任务类型（对应 `llm.tasks.minutes` / `llm.tasks.background`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LlmTask {
    Minutes,
    Background,
}

/// 一次 LLM 请求。`Debug` 不输出文本。
#[derive(Clone)]
pub struct LlmRequest {
    pub task: LlmTask,
    pub system: String,
    pub user: String,
    pub max_tokens: u32,
}

impl std::fmt::Debug for LlmRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LlmRequest")
            .field("task", &self.task)
            .field(
                "chars",
                &(self.system.chars().count() + self.user.chars().count()),
            )
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LlmErrorKind {
    Timeout,
    RateLimited,
    Unavailable,
    Auth,
    Quota,
    Other,
}

/// LLM 调用失败（不带任何文本）。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("minutes llm failed: {kind:?}")]
pub struct LlmError {
    pub kind: LlmErrorKind,
}

impl LlmError {
    pub fn new(kind: LlmErrorKind) -> Self {
        Self { kind }
    }
}

/// 纪要/背景用的 LLM 端口（由 app 层适配到 translate 的 router，task=Minutes/Background）。
///
/// 适配方式（W6）：app 层持有 `ptt_translate::completion::RoutedCompleter`，`complete` 里把 `LlmTask` 映射成
/// `router::Task`，失败用 `CompletionFailure::of(&err)` 一一对应到 [`LlmErrorKind`]（示例见该模块文档）。
/// 本 crate 不依赖 translate（ADR-0012）。
pub trait MinutesLlm: Send + Sync {
    fn complete<'a>(&'a self, req: &'a LlmRequest) -> BoxFuture<'a, Result<String, LlmError>>;
}

/// 粗估 token：ASCII 约 4 字符 1 token，非 ASCII（中日韩）按 1 字符 1 token 取保守值。初值，待真实转写标定。
pub fn estimate_tokens(s: &str) -> u64 {
    let (mut ascii, mut other) = (0u64, 0u64);
    for c in s.chars() {
        if c.is_ascii() {
            ascii += 1;
        } else {
            other += 1;
        }
    }
    ascii.div_ceil(4) + other
}

/// 尖括号全角化，防止转写/条目文本伪造标签（与 translate 的口径一致，因不得依赖 translate 而自带）。
pub fn neutralize_angles(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '<' => '＜',
            '>' => '＞',
            c => c,
        })
        .collect()
}
