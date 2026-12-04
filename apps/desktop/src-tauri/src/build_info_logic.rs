//! 构建信息的纯函数（`build.rs` 经 `#[path]` 引入同一份文件，保证构建期与运行期口径一致）。
//!
//! 这里只做字符串归一化与时间格式化，不读环境/文件；缺省与兜底由调用方传入。

/// git sha：缺失、空串或只有空白时回落 `"unknown"`；否则去掉首尾空白。
pub fn sha_or_unknown(raw: Option<&str>) -> String {
    let trimmed = raw.map(str::trim).unwrap_or("");
    if trimmed.is_empty() {
        "unknown".to_string()
    } else {
        trimmed.to_string()
    }
}

/// 构建时间：优先 `SOURCE_DATE_EPOCH`（Unix 秒，可复现构建），无效或未设置时用 `now_secs`。
/// 输出 ISO8601 UTC，精确到秒，例如 `2026-11-21T08:30:00Z`。
pub fn built_at(source_date_epoch: Option<&str>, now_secs: i64) -> String {
    let secs = source_date_epoch
        .and_then(|s| s.trim().parse::<i64>().ok())
        .unwrap_or(now_secs);
    // Out-of-range seconds fall back to the Unix epoch, matching the previous chrono default.
    jiff::Timestamp::from_second(secs)
        .unwrap_or(jiff::Timestamp::UNIX_EPOCH)
        .strftime("%Y-%m-%dT%H:%M:%SZ")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_sha_falls_back_to_unknown() {
        assert_eq!(sha_or_unknown(None), "unknown");
        assert_eq!(sha_or_unknown(Some("")), "unknown");
        assert_eq!(sha_or_unknown(Some("   \n")), "unknown");
    }

    #[test]
    fn sha_is_trimmed() {
        assert_eq!(sha_or_unknown(Some(" abc1234\n")), "abc1234");
    }

    #[test]
    fn built_at_uses_source_date_epoch_when_valid() {
        assert_eq!(built_at(Some("0"), 1_700_000_000), "1970-01-01T00:00:00Z");
        assert_eq!(built_at(Some("1700000000"), 0), "2023-11-14T22:13:20Z");
    }

    #[test]
    fn built_at_falls_back_to_now_when_missing_or_invalid() {
        assert_eq!(built_at(None, 0), "1970-01-01T00:00:00Z");
        assert_eq!(built_at(Some("not-a-number"), 0), "1970-01-01T00:00:00Z");
        assert_eq!(built_at(Some(""), 60), "1970-01-01T00:01:00Z");
    }
}
