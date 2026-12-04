//! 用量汇总（T-0040）：按 任务/后端 分项、按 会话/本地日/本地月 取范围。
//!
//! 只处理 token 数与时间，不含任何文本。金额由调用方用 `ptt_translate::budget::Pricing` 换算
//! （实现 crate 之间不得互相依赖）。日/月按调用方给的时区偏移（分钟）分界。

use std::collections::BTreeMap;

use crate::model::{Usage, UsageTask};
use crate::store::Store;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageRange {
    Session(i64),
    /// 含 `now_ms` 的本地日。
    Day,
    /// 含 `now_ms` 的本地月。
    Month,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageRow {
    pub task: UsageTask,
    pub backend: String,
    pub calls: i64,
    pub in_tokens: i64,
    pub out_tokens: i64,
}

fn day_index(ts_ms: i64, tz_min: i32) -> i64 {
    (ts_ms + i64::from(tz_min) * 60_000).div_euclid(86_400_000)
}

/// 本地年月键 `year*12 + (month-1)`（civil_from_days）。
fn month_index(ts_ms: i64, tz_min: i32) -> i64 {
    let z = day_index(ts_ms, tz_min) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2)) * 12 + (m - 1)
}

fn in_range_ts(
    session_id: Option<i64>,
    ts: i64,
    range: UsageRange,
    now_ms: i64,
    tz_min: i32,
) -> bool {
    match range {
        UsageRange::Session(id) => session_id == Some(id),
        UsageRange::Day => day_index(ts, tz_min) == day_index(now_ms, tz_min),
        UsageRange::Month => month_index(ts, tz_min) == month_index(now_ms, tz_min),
    }
}

fn in_range(u: &Usage, range: UsageRange, now_ms: i64, tz_min: i32) -> bool {
    in_range_ts(u.session_id, u.ts, range, now_ms, tz_min)
}

/// 汇总范围内的用量，按 (task, backend) 排序。
pub fn summarize(store: &dyn Store, range: UsageRange, now_ms: i64, tz_min: i32) -> Vec<UsageRow> {
    let mut acc: BTreeMap<(String, String), UsageRow> = BTreeMap::new();
    for u in store
        .list_usage()
        .into_iter()
        .filter(|u| in_range(u, range, now_ms, tz_min))
    {
        let row = acc
            .entry((u.task.as_str().to_string(), u.backend.clone()))
            .or_insert_with(|| UsageRow {
                task: u.task,
                backend: u.backend.clone(),
                calls: 0,
                in_tokens: 0,
                out_tokens: 0,
            });
        row.calls += 1;
        row.in_tokens = row.in_tokens.saturating_add(u.in_tokens);
        row.out_tokens = row.out_tokens.saturating_add(u.out_tokens);
    }
    acc.into_values().collect()
}

/// 云端方案用量的一行（票 17）：按供应商 + 模式分项，计数为真实值精确求和（不估算）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudUsageRow {
    pub provider: String,
    pub mode: Option<String>,
    pub calls: i64,
    pub audio_ms: i64,
    pub in_tokens: i64,
    pub out_tokens: i64,
}

/// 汇总范围内的云端用量，按 (provider, mode) 排序（`None` 模式排在同供应商最前）。
pub fn summarize_cloud(
    store: &dyn Store,
    range: UsageRange,
    now_ms: i64,
    tz_min: i32,
) -> Vec<CloudUsageRow> {
    let mut acc: BTreeMap<(String, Option<String>), CloudUsageRow> = BTreeMap::new();
    for u in store
        .list_cloud_usage()
        .into_iter()
        .filter(|u| in_range_ts(u.session_id, u.ts, range, now_ms, tz_min))
    {
        let row = acc
            .entry((u.provider.clone(), u.mode.clone()))
            .or_insert_with(|| CloudUsageRow {
                provider: u.provider.clone(),
                mode: u.mode.clone(),
                calls: 0,
                audio_ms: 0,
                in_tokens: 0,
                out_tokens: 0,
            });
        row.calls += 1;
        row.audio_ms = row.audio_ms.saturating_add(u.audio_ms);
        row.in_tokens = row.in_tokens.saturating_add(u.in_tokens);
        row.out_tokens = row.out_tokens.saturating_add(u.out_tokens);
    }
    acc.into_values().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::MemoryStore;
    use crate::store::StoreError;

    const DAY: i64 = 86_400_000;

    fn add(s: &mut MemoryStore, ts: i64, t: UsageTask, b: &str, i: i64, o: i64) {
        s.add_usage(None, ts, t, b, i, o).unwrap();
    }

    #[test]
    fn usage_summarize_groups_by_task_and_backend() {
        let mut s = MemoryStore::new();
        add(&mut s, 100, UsageTask::Translate, "a", 10, 5);
        add(&mut s, 200, UsageTask::Translate, "a", 20, 5);
        add(&mut s, 300, UsageTask::Translate, "b", 1, 1);
        add(&mut s, 400, UsageTask::Minutes, "a", 7, 3);
        let rows = summarize(&s, UsageRange::Day, 500, 0);
        assert_eq!(rows.len(), 3);
        let r = rows
            .iter()
            .find(|r| r.task == UsageTask::Translate && r.backend == "a")
            .unwrap();
        assert_eq!((r.calls, r.in_tokens, r.out_tokens), (2, 30, 10));
    }

    #[test]
    fn cloud_usage_sums_exact_counts_per_provider_and_mode() {
        let mut s = MemoryStore::new();
        let sess = s.create_session(crate::model::NewSession {
            started_at: 1,
            preset: "careful".into(),
            tier: crate::model::Tier::B,
            peer_lang: "en".into(),
            my_lang: "zh".into(),
            title: None,
            no_save: false,
        });
        let sess = sess.unwrap();
        let add = |s: &mut MemoryStore,
                   sid: Option<i64>,
                   ts: i64,
                   p: &str,
                   m: Option<&str>,
                   a: i64,
                   i: i64,
                   o: i64| {
            s.add_cloud_usage(crate::model::NewCloudUsage {
                session_id: sid,
                ts,
                provider: p.into(),
                mode: m.map(str::to_string),
                audio_ms: a,
                in_tokens: i,
                out_tokens: o,
            })
            .unwrap();
        };
        add(&mut s, Some(sess), 100, "doubao", Some("s2s"), 1200, 0, 0);
        add(&mut s, Some(sess), 200, "doubao", Some("s2s"), 800, 0, 0);
        add(
            &mut s,
            Some(sess),
            300,
            "gemini",
            Some("translate"),
            0,
            100,
            40,
        );
        add(&mut s, None, 400, "gemini", None, 0, 10, 5);
        // 不在当天（前一天）；会话范围也不应把它算进来（换无会话行）。
        add(&mut s, None, 100 + 2 * DAY, "gemini", None, 0, 999, 999);
        let rows = summarize_cloud(&s, UsageRange::Session(sess), 500, 0);
        assert_eq!(rows.len(), 2, "按供应商+模式分项");
        let doubao = rows.iter().find(|r| r.provider == "doubao").unwrap();
        assert_eq!(
            (doubao.calls, doubao.audio_ms, doubao.in_tokens),
            (2, 2000, 0),
            "音频时长精确求和，不估算"
        );
        let gem = rows.iter().find(|r| r.provider == "gemini").unwrap();
        assert_eq!((gem.calls, gem.in_tokens, gem.out_tokens), (1, 100, 40));
        // 日范围只算当天（tz=0：ts=100..400 与 now=500 同日）
        let day = summarize_cloud(&s, UsageRange::Day, 500, 0);
        assert_eq!(day.iter().map(|r| r.calls).sum::<i64>(), 4);
    }

    #[test]
    fn usage_day_and_month_ranges_with_tz_boundaries() {
        let mut s = MemoryStore::new();
        let d20 = 20_484 * DAY; // 2026-01-31 00:00 UTC
        add(
            &mut s,
            d20 + 23 * 3_600_000,
            UsageTask::Translate,
            "a",
            1,
            0,
        ); // 1/31 23:00 UTC
        add(
            &mut s,
            d20 + DAY + 3_600_000,
            UsageTask::Translate,
            "a",
            10,
            0,
        ); // 2/1 01:00 UTC
        let now = d20 + DAY + 2 * 3_600_000; // 2/1 02:00 UTC
        let sum = |r, tz| -> i64 { summarize(&s, r, now, tz).iter().map(|x| x.in_tokens).sum() };
        assert_eq!(sum(UsageRange::Day, 0), 10, "跨天不混入");
        assert_eq!(sum(UsageRange::Month, 0), 10, "跨月不混入");
        // 东八区：1/31 23:00 UTC = 2/1 07:00 本地，同日同月
        assert_eq!(sum(UsageRange::Day, 480), 11);
        assert_eq!(sum(UsageRange::Month, 480), 11);
        // 西二区：now 本地已是 2/1 00:00，而 2/1 01:00 UTC 的记录本地仍是 1/31 → 不同月
        assert_eq!(sum(UsageRange::Month, -120), 0);
    }

    #[test]
    fn usage_session_range_and_foreign_key() {
        let mut s = MemoryStore::new();
        let a = s.create_session(crate::memory::tests::sess(false)).unwrap();
        s.add_usage(Some(a), 1, UsageTask::Translate, "a", 4, 4)
            .unwrap();
        add(&mut s, 1, UsageTask::Translate, "a", 100, 0);
        let rows = summarize(&s, UsageRange::Session(a), 1, 0);
        assert_eq!((rows.len(), rows[0].in_tokens), (1, 4));
        assert_eq!(
            s.add_usage(Some(999), 1, UsageTask::Translate, "a", 1, 1),
            Err(StoreError::NotFound("session"))
        );
    }

    #[test]
    fn usage_rejects_negative_tokens_and_stores_no_text() {
        let mut s = MemoryStore::new();
        assert!(matches!(
            s.add_usage(None, 1, UsageTask::Translate, "a", -1, 0),
            Err(StoreError::Constraint(_))
        ));
        assert!(matches!(
            s.add_usage(None, 1, UsageTask::Translate, "a", 0, -1),
            Err(StoreError::Constraint(_))
        ));
        add(&mut s, 1, UsageTask::Backtranslate, "a", 0, 0);
        assert_eq!(s.list_usage().len(), 1);
    }

    #[test]
    fn usage_empty_range_is_empty() {
        let s = MemoryStore::new();
        assert!(summarize(&s, UsageRange::Month, 0, 0).is_empty());
    }
}
