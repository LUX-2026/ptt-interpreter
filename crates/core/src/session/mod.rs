//! 会话可靠性纯逻辑（T-0037）：崩溃恢复判定、音频保留、single-instance、
//! RSS 监控、日志滚动计划。
//!
//! 约束：无 IO、无平台 API；进程/文件/时钟一律经 trait 或参数注入（测试用 mock）；
//! 日志与返回值不含识别/翻译文本，只含 id、计数、路径与数值。
//! 契约：spec/db.sql（sessions.heartbeat_at/status/no_save、minutes_draft）、
//! spec/config.schema.json（privacy.*）、spec/state-machine.md「崩溃恢复」。

pub mod instance;
pub mod logs;
pub mod recovery;
pub mod retention;
pub mod rss;
