//! 自测自动修复（V2-8c，07 §D1b；D43/D55）：**只有四项**，是新逻辑，不是复用旧 `fix_check`。
//!
//! | id | 触发 | 动作 |
//! |---|---|---|
//! | `listen_resume` | 旁听被**系统/故障**暂停（`paused_by_user=Some(false)`） | 调 `listen_resume`；**用户自己点的暂停（D55）绝不自动恢复**，作为"还差一步"[继续]呈现 |
//! | `models_repair` | 语音模型缺失/损坏 | 重新备齐必需模型（镜像优先，供给服务自带换源）；下载在后台跑，只报"正在重新下载"，**不等下载完成** |
//! | `net_retry` | 翻译联通失败 | 最多 3 次：`translate_route_reset`（切回主后端）→ 翻译往返；成功告知"网络已自动重连" |
//! | `device_fallback_notice` | 所选麦克风被拔掉、应用已回落到别的设备 | 只**通知**（回落是既有行为）；原设备回来后**不自动改回**，给 [改回]（`selftest_device_revert`） |
//!
//! **不会自动做**（各有"不会发生"的断言，见 `tests/e2e_wiring_selftest_fix.rs`）：切麦克风、改系统声音输出、改 BlackHole 采样率、改系统设置、
//! 强开性能功能（克隆等）。所以本 trait **没有**这些能力的方法——想加必须先改 07 §D1b 与 D43。
//! 全停期间不会走到这里（`selftest_start` 闸门已拒绝，调度也不触发）；"一键全停=真停"不被自测绕过。

use ptt_platform::BoxFuture;

/// `selftest_fix.id` 枚举（全部四项）。
pub const FIX_IDS: [&str; 4] = [
    "listen_resume",
    "models_repair",
    "net_retry",
    "device_fallback_notice",
];

/// `models_repair` 的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepairOutcome {
    /// 已在后台开始（或已有任务在跑）重新下载。
    Started,
    /// 校验后其实是好的（误报）。
    AlreadyReady,
    /// 没能开始（磁盘不够、清单读不到…）：自测仍报 `models_broken`。
    Failed,
}

/// 麦克风回落事实（只读）：所选麦克风不在了、应用改用了别的设备。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceFallbackFact {
    /// 现在在用的设备名（设备名可进载荷，见 15 号 spec：只含设备名/采样率/电平…）。
    pub now_using: Option<String>,
    /// 原来所选设备的名字（拔掉前记下的；不知道则空）。
    pub original: Option<String>,
    /// 原设备已经回来了（可给 [改回]）。
    pub original_back: bool,
}

/// 自动修复的执行方（真实实现读写既有服务；测试注入）。**只有四项修复各自需要的能力。**
pub trait SelfTestFixer: Send + Sync {
    /// `listen_resume`：继续旁听；成功 = `true`。
    fn listen_resume(&self) -> bool;
    /// `models_repair`：重新备齐必需模型（后台下载，不等完成）。
    fn models_repair(&self) -> BoxFuture<RepairOutcome>;
    /// `net_retry` 的第一步：`translate_route_reset`（切回主后端、清熔断计数）。
    fn translate_route_reset(&self);
    /// `net_retry` 每次重试前的等待（毫秒）。
    fn net_backoff_ms(&self) -> u64 {
        1_000
    }
    /// `device_fallback_notice`：当前是否处于"所选麦克风被拔掉、已回落"。
    fn device_fallback(&self) -> Option<DeviceFallbackFact>;
    /// [改回] 按钮的执行（**只在用户点按钮时调用，自动修复从不调**）：把麦克风切回所选设备；发生了切换 = `true`。
    fn device_revert(&self) -> bool;
}

/// 白话文案（05 `selftest.fix.*`；占位 `{device}`/`{old}`）。
pub fn message_of(id: &str, done: bool, fb: Option<&DeviceFallbackFact>) -> String {
    use crate::tray::text;
    match (id, done) {
        ("listen_resume", _) => text("selftest.fix.listen_resumed"),
        ("models_repair", true) => text("selftest.fix.model_repaired"),
        ("models_repair", false) => text("selftest.fix.model_repairing"),
        ("net_retry", _) => text("selftest.fix.net_reconnected"),
        ("device_fallback_notice", _) => {
            let now = fb
                .and_then(|f| f.now_using.as_deref())
                .unwrap_or("系统默认麦克风");
            match fb.and_then(|f| f.original.as_deref()) {
                Some(old) => text("selftest.fix.device_notice")
                    .replace("{device}", now)
                    .replace("{old}", old),
                None => text("selftest.fix.device_notice_noname").replace("{device}", now),
            }
        }
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests;
