//! IPC 契约版本（spec/ipc.md `get_snapshot.api_version`，ADR-0011 §3）。
//!
//! 命令/事件/类型有破坏性变更时 +1。前后端同包发布，不做跨版本兼容：
//! 前端内置期望值，与后端返回值不一致时提示“前后端版本不符，请重新安装”。

/// 当前契约版本（`app` 的 IPC 层与前端 `EXPECTED_API_VERSION` 须同步）。
pub const API_VERSION: u32 = 1;

/// 版本不一致。
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("api_version 不一致：期望 {expected}，实际 {actual}")]
pub struct ApiVersionMismatch {
    pub expected: u32,
    pub actual: u32,
}

/// 比对对端报告的版本与本端期望值；不一致返回 [`ApiVersionMismatch`]，调用方提示重装。
pub fn check_api_version(expected: u32, actual: u32) -> Result<(), ApiVersionMismatch> {
    if expected == actual {
        Ok(())
    } else {
        Err(ApiVersionMismatch { expected, actual })
    }
}

/// 读取 spec/ipc.md（索引页）+ spec/ipc/*.md（全部分册，按文件名排序）拼成全文；
/// spec/ipc.md 已切成分册，测试不得只读索引页。读不到或不含锚点 `get_snapshot` 即 panic（防空串假通过）。
#[cfg(test)]
pub(crate) fn ipc_spec_all() -> String {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../spec");
    let mut all = std::fs::read_to_string(root.join("ipc.md")).expect("读 spec/ipc.md");
    let mut parts: Vec<_> = std::fs::read_dir(root.join("ipc"))
        .expect("读 spec/ipc/ 目录")
        .map(|e| e.expect("目录项").path())
        .filter(|p| p.extension().is_some_and(|x| x == "md"))
        .collect();
    parts.sort();
    for p in parts {
        all.push_str(&std::fs::read_to_string(&p).expect("读分册"));
    }
    assert!(
        all.contains("get_snapshot"),
        "spec/ipc 合集缺锚点 get_snapshot（路径或分册读取有误）"
    );
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_version_equal_ok() {
        assert_eq!(check_api_version(API_VERSION, API_VERSION), Ok(()));
    }

    #[test]
    fn api_version_mismatch_both_directions() {
        // 更新或更旧都不兼容（不做兼容尝试）。
        for actual in [API_VERSION + 1, API_VERSION.saturating_sub(1)] {
            if actual == API_VERSION {
                continue;
            }
            let e = check_api_version(API_VERSION, actual).unwrap_err();
            assert_eq!(e.expected, API_VERSION);
            assert_eq!(e.actual, actual);
        }
    }

    #[test]
    fn api_version_matches_spec_ipc_md() {
        let spec = ipc_spec_all();
        assert!(
            spec.contains(&format!("当前 {API_VERSION}")),
            "spec/ipc.md 的 api_version 当前值须与 ptt_core::API_VERSION 一致"
        );
    }

    #[test]
    fn api_version_matches_frontend_expected() {
        let ts = include_str!("../../../apps/desktop/src/lib/ipc.ts");
        assert!(
            ts.contains(&format!("EXPECTED_API_VERSION = {API_VERSION};")),
            "前端 EXPECTED_API_VERSION 须与 ptt_core::API_VERSION 一致"
        );
    }
}
