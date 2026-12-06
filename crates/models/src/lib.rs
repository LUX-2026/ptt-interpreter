//! 模型清单、sha256 校验、镜像下载与修复（T-0004）。
//!
//! - [`manifest`]：解析 `spec/models-manifest.json`，按镜像顺序给出候选源。
//! - [`download`]：可续传 HTTP 下载（移植自 Handy download.rs，已去 Tauri/hf-hub）。
//! - [`store`]：安装目录管理——状态、确保安装（多镜像回退+重试）、修复。
//! - [`roots`]：模型根（组合根构造并注入，解析只读这一份）。
//! - [`voice`]：声音槽候选与在用判定（命令层只做 DTO 投影）。
//! - [`delete`]：删除前的副本组合决策。

pub mod delete;
pub mod download;
pub mod error;
pub mod extract;
pub mod manifest;
pub mod plan;
pub mod roots;
pub mod store;
pub mod verify;
pub mod voice;

// 测试共用 fixture 与本地 HTTP 服务器只有一份（tests/common），lib 内单元测试与 tests/ 集成测试共用。
#[cfg(test)]
extern crate self as ptt_models;
#[cfg(test)]
#[path = "../tests/common/mod.rs"]
mod common;

pub use delete::{delete_decision, DeleteDecision};
pub use download::{DownloadConfig, DownloadOutcome, DownloadProgress};
pub use error::ModelError;
pub use manifest::{
    Capabilities, Capability, License, LicenseField, Manifest, ModelEntry, ModelStatus, Profile,
    Profiles, Purpose, Slot, Slots,
};
pub use plan::{
    build_plan, member_ids, resolve_slot_preference, runnable_ids, slot_candidates, Origin, Plan,
    PlanError, PlanName, PlanRow, PlanSelection, SlotResolution,
};
pub use roots::{ModelRoots, Pack};
pub use store::{DiskSpace, EnsureOpts, ModelState, ModelStore, StoreConfig};
pub use voice::{voice_model_info, VoiceModelInfo};
