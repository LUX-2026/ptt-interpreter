//! 翻译接口首 token 实测（N-1119）：本进程最近一次**成功**“测试连接”的首 token 毫秒数。
//!
//! 只存一个实测值（不做统计、不落盘）：`capability_report` 读它给出“翻译接口响应”档位；
//! 测试失败/超时由调用方 `clear`，报告不得沿用旧值冒充新结果。重启后为空，需重新测试。

use std::sync::Mutex;

#[derive(Debug, Default)]
pub struct TranslateProbe {
    last_ms: Mutex<Option<u32>>,
}

impl TranslateProbe {
    /// 记一次成功实测（毫秒，超出 u32 按 `u32::MAX`）。
    pub fn record(&self, ms: u64) {
        *self.last_ms.lock().unwrap_or_else(|e| e.into_inner()) =
            Some(u32::try_from(ms).unwrap_or(u32::MAX));
    }

    /// 测试失败/超时：清掉旧值，报告不再显示上一次的结果。
    pub fn clear(&self) {
        *self.last_ms.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    pub fn last_ms(&self) -> Option<u32> {
        *self.last_ms.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_latest_success_and_clears_on_failure() {
        let p = TranslateProbe::default();
        assert_eq!(p.last_ms(), None);
        p.record(650);
        assert_eq!(p.last_ms(), Some(650));
        p.record(2_300);
        assert_eq!(p.last_ms(), Some(2_300), "只保留最近一次");
        p.clear();
        assert_eq!(p.last_ms(), None);
    }

    #[test]
    fn clamps_overflow_to_u32_max() {
        let p = TranslateProbe::default();
        p.record(u64::MAX);
        assert_eq!(p.last_ms(), Some(u32::MAX));
    }
}
