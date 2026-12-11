//! 会话库（Store trait + 内存实现）、保留期、纪要游标、配置读写与迁移表。
//!
//! 契约：spec/db.sql、spec/migrations.md、spec/config.schema.json（privacy.*）。
//! 约束：错误与日志不得包含识别/翻译文本；本 crate 无平台 API。
//! 真实 SQLite 后端见 `sqlite`（`SqliteStore`，app 层默认使用）。

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod config_io;
#[cfg(test)]
mod contract;
pub mod memory;
pub mod migrations;
pub mod minutes;
pub mod model;
pub mod quarantine;
pub mod recovery;
pub mod retention;
mod search;
pub mod sqlite;
pub mod storage;
pub mod store;
pub mod usage;

pub use memory::MemoryStore;
pub use model::*;
pub use sqlite::SqliteStore;
pub use store::{ReadOnlyReason, Store, StoreError, BACKFILL_MAX_OPS};
