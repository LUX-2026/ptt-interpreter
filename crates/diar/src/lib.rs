//! SpeakerEmbedder 与增量聚类（T-0023）。
//!
//! 契约见 spec/prompts-and-clustering.md §3；规范见 spec/engineering.md。业务 crate 禁止平台 API。
//! - `EmbeddingExtractor`（`extractor`）：16kHz PCM → 嵌入；真实 sherpa CAM++ 适配在 feature `sherpa`（默认关；T-0027 已
//!   编译并真实运行核实），测试用 `MockExtractor`。
//! - `IncrementalClusterer`（`clusterer`）：在线增量聚类，阈值全在 `DiarConfig`（T-0027 已用 CAM++ 标定）。
//! - `SpeakerBook`（`book`）：改名/合并/改归属/撤销，语义镜像前端 `lib/speakers/reducer.ts`。
//! - `match_names`（`naming`）：命名回填的双向唯一匹配。
//! - `average_linkage`（`offline`）：会后离线回填的纯 Rust 平均链接层次聚类（折衷占位）。
//! - `Diarizer`（`diarizer`）：门面 + 降级（low/off/提取失败 → 仅我/对方）。
//!
//! 本 crate 不依赖 store/asr 等实现 crate；与 store 的对接只通过账本数据结构（SpeakerRow/Moved）由 app 层转换。

mod book;
mod clusterer;
mod config;
mod diarizer;
mod error;
mod extractor;
mod naming;
mod offline;
#[cfg(feature = "sherpa")]
mod sherpa;
mod vecops;

pub use book::{
    default_name, Action, BookError, LogEntry, Moved, Scope, SpeakerBook, SpeakerKey, SpeakerRow,
    UttId, MAX_NAME_CHARS,
};
pub use clusterer::{
    AssignKind, Assignment, Cluster, IncrementalClusterer, MergeSnapshot, Speaker, SpeakerId,
};
pub use config::{backfill_due, DiarConfig, DiarLevel, SAMPLE_RATE};
pub use diarizer::{DegradeReason, DiarMode, DiarOutput, Diarizer};
pub use error::{DiarError, ExtractError};
pub use extractor::{EmbeddingExtractor, MockExtractor};
pub use naming::{
    match_names, resolve_name, NameMatch, NameSource, NamedProfile, CROSS_MEETING_AUTO,
    CROSS_MEETING_MARGIN, CROSS_MEETING_SUGGESTED,
};
pub use offline::{average_linkage, MAX_OFFLINE_POINTS};
#[cfg(feature = "sherpa")]
pub use sherpa::SherpaCamPlus;
pub use vecops::{cosine_distance, EmbedRing};

#[cfg(test)]
mod tests;
