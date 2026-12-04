//! 会中体验与热键组的纯逻辑（T-0032）：无 IO、无平台 API、时间一律由调用方以毫秒数注入。
//!
//! 与状态机分工：撤回窗口/输出锁定/强制确认出口等“状态”在 `state.rs` 的 `step` 里；
//! 本模块放状态机之外、需要独立测试的判定：
//! - [`panic`]：一键全停的输出包络（20ms 淡出、150ms 内归零、锁定直至 PTT 再按）；
//! - [`crosstalk`]：外放串音检测（我方麦克风识别文本与最近 5s 对方文本的相似度）；
//! - [`disclosure`]：克隆声预告语的决策（默认“询问”，不自动发）；
//! - [`squelch`]：虚拟麦静噪底与每句前导（舒适噪声 + 首字淡入）；
//! - [`today`]：今日日期字符串（注入翻译 prompt，时钟由调用方注入）；
//! - [`vmic_watch`]：BlackHole 是否被会议软件读取（只说“在被读”，不误断言）；
//! - [`guards`]：§6 误操作保护里没有别处承载的几项（按错语言提示、实时连续+自动发送二次确认、清空上下文可撤销）。
//!
//! 契约：spec/state-machine.md（附录 Holding/PanicStop）、spec/audio-pipeline.md §13、PRODUCT.md §6。
//! 测试名统一含 `ptt_ux`，验收命令 `cargo test -p ptt-core ptt_ux`。

pub mod crosstalk;
pub mod disclosure;
pub mod guards;
pub mod panic;
pub mod squelch;
pub mod today;
pub mod vmic_watch;

#[cfg(test)]
mod tests;
