//! 硬件检测、首启自测、档位决策、能力报告数据（T-0013 纯逻辑部分）。
//!
//! 业务 crate：仅依赖 ptt-core / ptt-platform，禁止平台 API。契约见 spec/ 与 UI设计 §6。
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod bench;
pub mod env;
pub mod permission;
pub mod report;
pub mod tier;
pub mod wizard_steps;

pub use bench::*;
pub use env::*;
pub use report::*;
pub use tier::*;
