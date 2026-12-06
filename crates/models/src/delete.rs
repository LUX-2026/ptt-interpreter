//! 删除前的文件组合决策（纯函数）：随包副本 + 用户副本 / 只有随包 / 有用户副本 / 只有 `.part`。
//!
//! 判定与文件操作顺序无关；命令层用它决定 `Duplicate`（计划不变）与「随包无删除入口」。

/// 删除一个模型时，磁盘上实际存在哪些副本。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteDecision {
    /// 随包副本与用户副本同时存在：用户根那份是旧副本，允许删，计划不变。
    Duplicate,
    /// 只有随包副本、没有用户副本也没有 `.part`：没有可删文件，拒绝。
    BundledOnly,
    /// 有用户副本：走 `prepare_delete`（组合内成员先写新计划）。
    UserCopy,
    /// 没有用户副本，只有 `.part`：只释放暂存字节，不改计划。
    PartialOnly,
}

/// 依据副本组合给出删除决策。
pub fn delete_decision(bundled: bool, user_copy: bool, partial_bytes: u64) -> DeleteDecision {
    match (bundled, user_copy) {
        (true, true) => DeleteDecision::Duplicate,
        (true, false) if partial_bytes == 0 => DeleteDecision::BundledOnly,
        (_, true) => DeleteDecision::UserCopy,
        _ => DeleteDecision::PartialOnly,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    /// 删除决策：随包 + 用户副本 = 旧副本可删（duplicate，计划不变），即使它是核心模型。
    #[test]
    fn bundled_plus_user_copy_is_a_removable_duplicate() {
        assert_eq!(delete_decision(true, true, 0), DeleteDecision::Duplicate);
        assert_eq!(delete_decision(true, true, 4096), DeleteDecision::Duplicate);
        // 用户副本存在、随包副本不在：按普通删除走计划修复。
        assert_eq!(delete_decision(false, true, 0), DeleteDecision::UserCopy);
        // 只剩随包副本且没有暂存：没有可删文件。
        assert_eq!(delete_decision(true, false, 0), DeleteDecision::BundledOnly);
        // 只剩随包副本但有 `.part`：只清暂存。
        assert_eq!(delete_decision(true, false, 7), DeleteDecision::PartialOnly);
        assert_eq!(
            delete_decision(false, false, 7),
            DeleteDecision::PartialOnly
        );
    }

    /// 随包无删除入口：决策不得把它当成 duplicate 或可走计划修复的用户副本。
    #[test]
    fn bundled_only_is_refused() {
        let d = delete_decision(true, false, 0);
        assert_ne!(d, DeleteDecision::Duplicate);
        assert_ne!(d, DeleteDecision::UserCopy);
        assert_eq!(d, DeleteDecision::BundledOnly);
    }
}
