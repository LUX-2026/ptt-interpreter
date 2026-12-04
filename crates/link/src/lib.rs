//! 云端同传客户端（ADR-0020）：Gemini Live 双模式协议、认证、转写装配、重连与限流。
//!
//! 分层：
//! - [`auth`]：ADC / API Key 双认证，token 缓存与刷新；
//! - [`protocol`]：setup（`translate` / `live`）、上行帧、下行事件解析；
//! - [`session`]：`setupComplete` 门 + 事件泵（传输可替换，便于录制帧回放）；
//! - [`ws`]：生产 WebSocket 传输；
//! - [`assembler`]：增量转写 → 草稿/定稿/取消，`origin` 按回合而非到达顺序；
//! - [`reconnect`] / [`gate`] / [`glossary`]：重连阶梯、请求限流闸、词表能力投影；
//! - [`runtime`]：把上面几块编排成可测的云腿运行时内核（控制面 / 会话任务 / 轮换 / 译音裁剪）。
//!
//! 业务 crate：不依赖平台 API（繁转简由 `ptt_platform::ChineseSimplifier` 在应用层注入）。
//! 日志红线：不打印识别/翻译文本、token、API Key、可续接句柄。

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod assembler;
pub mod auth;
pub mod doubao;
pub mod error;
pub mod gate;
pub mod glossary;
pub mod protocol;
pub mod reconnect;
pub mod runtime;
pub mod session;
pub mod ws;

pub use auth::{AdcTokenProvider, ApiKeyProvider, TokenProvider};
pub use error::{AuthReason, DropReason, LinkErrorKind, LinkFailure, OfflineReason};
pub use session::{BoxFuture, NotReady, Session, Transport};
