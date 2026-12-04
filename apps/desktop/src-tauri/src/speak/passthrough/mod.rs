//! 原声直通（spec/audio-pipeline.md §14，U7）：不翻译时物理麦原声直接进虚拟麦，按发言键/译音时自动切为译音。
//!
//! 分层：
//! - [`logic`]：纯判定（配置取值、状态、原因、`decide`），无 IO、无时间；
//! - [`ctrl`]：[`PassController`]——持有全部输入（配置、相位、风险）、恢复滞后 300ms、事件回调，热路径只读一个原子；
//! - [`engine`]：[`PassEngine`]——麦克风帧 → 重采样 → 10ms 等功率淡入淡出 → 唯一的虚拟麦写入者（`PcmSink`），自带 worker 线程，
//!   不在 tokio 任务里做阻塞的设备打开。
//!
//! - [`levels`]：电平与"检测到你的声音"判定（V2 G09/G49，`audio_levels`/`mic_voiced` 同源），`MeteredSink` 包在虚拟麦写入端外；
//!
//! - [`idle_floor`]：空闲底噪写线程（V2-8a-0，G52）：直通生效且没有真实样本时向写入端补 −80 dBFS 底噪（`vmic_stats` 的判据前提）；
//!
//! 装配（麦克风仲裁、相位/配置/设备输入、事件）在 `composition::pass_wiring`。

pub mod ctrl;
pub mod engine;
pub mod idle_floor;
pub mod levels;
pub mod logic;
#[cfg(test)]
mod tests;

pub use ctrl::PassController;
pub use engine::PassEngine;
pub use idle_floor::IdleFloor;
pub use levels::{LevelMeter, LevelsPump, MeteredSink};
pub use logic::{decide, PassInputs, PassMode, PassReason, PassState};
