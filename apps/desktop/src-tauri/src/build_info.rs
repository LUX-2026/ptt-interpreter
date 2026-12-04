//! 构建信息（spec/ipc/04-settings-subpages.md「关于」）：版本、git sha、UTC 构建时间。
//!
//! `PTT_GIT_SHA` / `PTT_BUILT_AT` 由 `build.rs` 在编译期注入；拿不到 git 时为 `"unknown"`。
//! 只含仓库相对信息，不含家目录路径或用户名。

use serde::{Deserialize, Serialize};
use specta::Type;

/// 关于页展示的构建信息。`git_sha` 拿不到时为 `"unknown"`；`built_at` 为 ISO8601 UTC。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct BuildInfo {
    pub version: String,
    pub git_sha: String,
    pub built_at: String,
}

/// 编译期常量组装（测试可直接调用，不必经 Tauri）。
pub fn current() -> BuildInfo {
    BuildInfo {
        version: env!("CARGO_PKG_VERSION").to_string(),
        git_sha: env!("PTT_GIT_SHA").to_string(),
        built_at: env!("PTT_BUILT_AT").to_string(),
    }
}

/// 关于页读取构建信息（只读，无副作用）。
#[tauri::command]
#[specta::specta]
pub fn build_info() -> BuildInfo {
    current()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_matches_package_version() {
        assert_eq!(current().version, env!("CARGO_PKG_VERSION"));
        assert!(!current().version.is_empty());
    }

    #[test]
    fn git_sha_is_never_empty() {
        let sha = current().git_sha;
        assert!(!sha.is_empty());
        assert_eq!(sha, sha.trim());
    }

    #[test]
    fn built_at_is_iso8601_utc() {
        let at = current().built_at;
        assert!(at.ends_with('Z'), "built_at 应为 UTC ISO8601：{at}");
        assert_eq!(at.len(), 20, "built_at 应精确到秒：{at}");
    }
}
