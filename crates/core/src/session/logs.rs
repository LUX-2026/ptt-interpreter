//! 日志滚动与总量上限的纯计算（privacy.log_max_mb / privacy.log_keep_days）。
//! 不做文件 IO：调用方列出日志文件，本模块给出“该删哪些、是否该换新文件”。
//! 日志内容本身永不含识别/翻译文本与密钥（由写日志处保证，不在此处）。

const MB: u64 = 1024 * 1024;
const MS_PER_DAY: i64 = 86_400_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogPolicy {
    /// 日志目录总量上限（MB），默认 50，范围 5–500。
    pub max_mb: u32,
    /// 保留天数，默认 7，范围 1–60。
    pub keep_days: u32,
}

impl Default for LogPolicy {
    fn default() -> Self {
        Self {
            max_mb: 50,
            keep_days: 7,
        }
    }
}

impl LogPolicy {
    pub fn from_config(cfg: &crate::Config) -> Self {
        let d = Self::default();
        let pick = |key: &str, lo: i64, hi: i64, dv: u32| {
            cfg.get_i64(key)
                .filter(|n| (lo..=hi).contains(n))
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(dv)
        };
        Self {
            max_mb: pick("privacy.log_max_mb", 5, 500, d.max_mb),
            keep_days: pick("privacy.log_keep_days", 1, 60, d.keep_days),
        }
    }

    pub fn max_bytes(&self) -> u64 {
        u64::from(self.max_mb) * MB
    }

    /// 单个日志文件的滚动阈值：总量的 1/5，且不超过 10MB（自拟初值，保证至少能留约 5 个文件）。
    pub fn roll_bytes(&self) -> u64 {
        (self.max_bytes() / 5).min(10 * MB)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogFile {
    pub name: String,
    pub bytes: u64,
    pub modified_ms: i64,
}

/// 当前活动文件是否该滚动（>= 阈值）。
pub fn should_roll(active_bytes: u64, policy: &LogPolicy) -> bool {
    active_bytes >= policy.roll_bytes()
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LogPrunePlan {
    pub delete: Vec<String>,
    pub too_old: usize,
    pub over_total: usize,
}

/// 清理计划：先删超过保留天数的，再从最旧起删到总量 <= 上限。活动文件（`active`）永不删除。
pub fn plan_log_prune(
    files: &[LogFile],
    active: Option<&str>,
    now_ms: i64,
    policy: &LogPolicy,
) -> LogPrunePlan {
    let mut plan = LogPrunePlan::default();
    let ttl = i64::from(policy.keep_days) * MS_PER_DAY;
    let is_active = |f: &LogFile| Some(f.name.as_str()) == active;
    let mut left: Vec<&LogFile> = Vec::new();
    for f in files {
        if !is_active(f) && now_ms.saturating_sub(f.modified_ms) >= ttl {
            plan.delete.push(f.name.clone());
            plan.too_old += 1;
        } else {
            left.push(f);
        }
    }
    let mut total: u64 = left.iter().map(|f| f.bytes).sum();
    if total > policy.max_bytes() {
        let mut victims: Vec<&&LogFile> = left.iter().filter(|f| !is_active(f)).collect();
        victims.sort_by(|a, b| {
            a.modified_ms
                .cmp(&b.modified_ms)
                .then_with(|| a.name.cmp(&b.name))
        });
        for f in victims {
            if total <= policy.max_bytes() {
                break;
            }
            total = total.saturating_sub(f.bytes);
            plan.delete.push(f.name.clone());
            plan.over_total += 1;
        }
    }
    plan
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lf(name: &str, mb: u64, modified: i64) -> LogFile {
        LogFile {
            name: name.into(),
            bytes: mb * MB,
            modified_ms: modified,
        }
    }

    #[test]
    fn defaults_and_roll_threshold() {
        let p = LogPolicy::from_config(&crate::Config::default());
        assert_eq!(p, LogPolicy::default());
        assert_eq!(p.roll_bytes(), 10 * MB); // 50/5=10
        let small = LogPolicy {
            max_mb: 5,
            keep_days: 7,
        };
        assert_eq!(small.roll_bytes(), MB);
        assert!(should_roll(MB, &small));
        assert!(!should_roll(MB - 1, &small));
        let big = LogPolicy {
            max_mb: 500,
            keep_days: 7,
        };
        assert_eq!(big.roll_bytes(), 10 * MB); // 封顶
    }

    #[test]
    fn prune_by_age_boundary_and_active_exempt() {
        let now = 100 * MS_PER_DAY;
        let p = LogPolicy::default();
        let files = [
            lf("edge", 1, now - 7 * MS_PER_DAY),
            lf("fresh", 1, now - 7 * MS_PER_DAY + 1),
            lf("active", 1, 0), // 很旧但是活动文件
        ];
        let plan = plan_log_prune(&files, Some("active"), now, &p);
        assert_eq!(plan.delete, vec!["edge".to_string()]);
        assert_eq!(plan.too_old, 1);
    }

    #[test]
    fn prune_total_cap_deletes_oldest_until_under_and_keeps_active() {
        let now = 10 * MS_PER_DAY;
        let p = LogPolicy {
            max_mb: 5,
            keep_days: 60,
        };
        let files = [
            lf("c", 2, now - 1),
            lf("a", 2, now - 3),
            lf("b", 2, now - 2),
            lf("act", 2, now),
        ];
        // 总 8MB > 5MB：删 a(6) 仍 >5，再删 b(4) 停止
        let plan = plan_log_prune(&files, Some("act"), now, &p);
        assert_eq!(plan.delete, vec!["a".to_string(), "b".to_string()]);
        assert_eq!(plan.over_total, 2);
    }

    #[test]
    fn prune_only_active_over_cap_deletes_nothing() {
        let p = LogPolicy {
            max_mb: 5,
            keep_days: 7,
        };
        let plan = plan_log_prune(&[lf("act", 9, 0)], Some("act"), 0, &p);
        assert!(plan.delete.is_empty());
    }
}
