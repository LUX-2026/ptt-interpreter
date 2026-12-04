//! TtsProvider trait，Kokoro 固定音色与系统 TTS 适配。
//!
//! 骨架：契约见 spec/，规范见 spec/engineering.md。业务 crate 禁止平台 API。
//!
//! 已落地：[`numeric_norm`]（T-0032：合成前数字/日期/金额读法归一化，纯函数、零依赖）；[`engine`]、[`playback`]（T-0024：固定音色引擎与降级链、分块、播放队列与堆积追赶，纯逻辑 + mock）。

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod engine;
pub mod numeric_norm;
pub mod playback;
pub mod stretch;
