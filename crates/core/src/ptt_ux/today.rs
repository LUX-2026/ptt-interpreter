//! “今日日期”字符串（注入翻译 prompt，T-0032 ④）：纯函数，时间与时区偏移由调用方注入（core 不读时钟）。
//! 日期换算交给 `time` crate（只用其日历算法，不读系统时钟）。

use time::OffsetDateTime;

/// Unix 秒 + 本地时区偏移（分钟，东为正）→ `YYYY-MM-DD`。
/// 超出 `time` 可表示范围（约 ±9999 年）时退回 `1970-01-01`（调用方传入的是真实时钟，不会发生）。
pub fn civil_date(unix_secs: i64, utc_offset_min: i32) -> String {
    let local = unix_secs.saturating_add(i64::from(utc_offset_min) * 60);
    let date = OffsetDateTime::from_unix_timestamp(local)
        .map(OffsetDateTime::date)
        .unwrap_or_else(|_| OffsetDateTime::UNIX_EPOCH.date());
    format!(
        "{:04}-{:02}-{:02}",
        date.year(),
        u8::from(date.month()),
        date.day()
    )
}
