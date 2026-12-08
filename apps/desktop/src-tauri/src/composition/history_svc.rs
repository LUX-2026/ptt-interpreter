//! 历史页 / 纪要页 / 说话人页的后端逻辑（T-0058）：全部是对 `Store` 的纯函数，命令层（`ipc_history.rs`）只做薄转发。
//!
//! 隐私：这里的返回值含识别/翻译文本，只经 IPC 交给界面；本文件不写任何日志，错误不带文本。

use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, PoisonError};

use ptt_store::{
    BackfillOp, ChainKind, EditField, EndReason, ItemKind, ItemState, MinutesItem, SearchHit,
    Session, SessionStatus, SessionSummaryText, Speaker, Stage, Store, StoreError,
};
use serde::{Deserialize, Serialize};

use crate::dto::{
    AbnormalIntervalDto, BackfillMovedUtt, BackfillReceipt, BackfillRecentOp, HistoryLineDto,
    InterruptionDto, MinuteTopicDto, MinutesCopyReceipt, MinutesDto, MinutesFormat, MinutesItemDto,
    ReassignScope, ReplaceReceipt, SearchHitDto, SessionDetail, SessionSummary, SessionSummaryDto,
    SpeakerDto, SpeakerUtt, SpeakersView, SummaryEntryDto, TranslationEditReceipt,
};

/// 说话人名字最长字数（与前端 `MAX_NAME_CHARS` 一致）。
pub const MAX_NAME_CHARS: usize = 20;
/// 检索词最长字数（超出截断，防把整段文字当查询）。
pub const MAX_QUERY_CHARS: usize = 100;
/// 单次检索最多返回的句数。
pub const MAX_SEARCH_HITS: usize = 200;
/// 历史译文编辑撤销日志最多保留的操作数（回填日志的上限由 store 的 `BACKFILL_MAX_OPS` 管）。
const MAX_OPS: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HistoryError {
    /// 参数不合法（`&'static str` 只是原因代号，不含文本）。
    #[error("invalid: {0}")]
    Invalid(&'static str),
    #[error("not found: {0}")]
    NotFound(&'static str),
    #[error("store error")]
    Store(StoreError),
    /// 剪贴板三个表示一个都没写进去（票 15）；IPC 映射 `copy_failed`，不带任何文本。
    #[error("clipboard error")]
    Clipboard,
}

impl From<StoreError> for HistoryError {
    fn from(e: StoreError) -> Self {
        match e {
            StoreError::NotFound(w) => Self::NotFound(w),
            other => Self::Store(other),
        }
    }
}

type Res<T> = Result<T, HistoryError>;

/// 异常中断区间（N-701）：`abnormal_from` 有值才算；旧非中断会话没有。
fn abnormal_dto(s: &Session) -> Option<AbnormalIntervalDto> {
    s.abnormal_from.map(|from| AbnormalIntervalDto {
        from,
        to: s.abnormal_to,
    })
}

pub(crate) fn session_summary(store: &dyn Store, s: &Session) -> SessionSummary {
    let schemes = store
        .utterance_scheme_counts()
        .get(&s.id)
        .copied()
        .unwrap_or_default();
    SessionSummary {
        id: s.id,
        started_at: s.started_at,
        ended_at: s.ended_at,
        title: s.title.clone(),
        utt_count: u32::try_from(store.list_utterances(s.id).len()).unwrap_or(u32::MAX),
        local_count: schemes.local,
        cloud_count: schemes.cloud,
        source: s.source.as_str().to_string(),
        has_summary: store.session_summary(s.id).is_some(),
        status: s.status.as_str().to_string(),
        ended_reason: s.end_reason.map(|r| r.as_str().to_string()),
        last_alive_at: s.heartbeat_at,
        abnormal: abnormal_dto(s),
    }
}

/// 历史列表（票 28）：按开始时间过滤；自动建的「总结」记录在产生第一条内容前不显示（WB-2），
/// 有内容后与显式记录同源呈现（`source` 告知前端展示来源标记）。
pub fn session_summaries(
    store: &dyn Store,
    from: Option<i64>,
    to: Option<i64>,
) -> Vec<SessionSummary> {
    let counts = store.utterance_counts();
    let schemes = store.utterance_scheme_counts();
    store
        .list_sessions()
        .into_iter()
        .filter(|s| from.is_none_or(|f| s.started_at >= f) && to.is_none_or(|t| s.started_at <= t))
        .filter(|s| {
            s.source != ptt_store::SessionSource::Summary
                || counts.get(&s.id).copied().unwrap_or(0) > 0
        })
        .map(|s| {
            let sc = schemes.get(&s.id).copied().unwrap_or_default();
            SessionSummary {
                id: s.id,
                started_at: s.started_at,
                ended_at: s.ended_at,
                title: s.title.clone(),
                utt_count: counts.get(&s.id).copied().unwrap_or(0),
                local_count: sc.local,
                cloud_count: sc.cloud,
                source: s.source.as_str().to_string(),
                has_summary: store.session_summary(s.id).is_some(),
                status: s.status.as_str().to_string(),
                ended_reason: s.end_reason.map(|r| r.as_str().to_string()),
                last_alive_at: s.heartbeat_at,
                abnormal: abnormal_dto(&s),
            }
        })
        .collect()
}

/// 列出中断片段（N-701）：休眠中断、发言发送失败、异常中断区间三类，按发生时刻升序。
/// `session_id` 为 `Some` 时只看这一场。返回值含文本（`send_failed` 的句子），调用方不得写日志。
pub fn list_interruptions(store: &dyn Store, session_id: Option<i64>) -> Vec<InterruptionDto> {
    let mut out = Vec::new();
    for s in store.list_sessions() {
        if session_id.is_some_and(|id| id != s.id) {
            continue;
        }
        if s.end_reason == Some(EndReason::Sleep) {
            out.push(InterruptionDto {
                kind: "sleep".to_string(),
                session_id: s.id,
                session_title: s.title.clone(),
                // 休眠中断没有单独的“发生”时刻；结束时刻最接近，缺则回退心跳/开始。
                at: s.ended_at.or(s.heartbeat_at).unwrap_or(s.started_at),
                utterance_id: None,
                text: None,
                from: None,
                to: None,
            });
        }
        if let Some(from) = s.abnormal_from {
            out.push(InterruptionDto {
                kind: "abnormal".to_string(),
                session_id: s.id,
                session_title: s.title.clone(),
                at: s.abnormal_to.unwrap_or(from),
                utterance_id: None,
                text: None,
                from: Some(from),
                to: s.abnormal_to,
            });
        }
        for u in store.list_utterances(s.id) {
            if u.send_failed {
                out.push(InterruptionDto {
                    kind: "send_failed".to_string(),
                    session_id: s.id,
                    session_title: s.title.clone(),
                    at: u.ts,
                    utterance_id: Some(u.id),
                    text: Some(u.raw),
                    from: None,
                    to: None,
                });
            }
        }
    }
    out.sort_by_key(|i| (i.at, i.kind.clone()));
    out
}

fn speaker_dto(s: &Speaker) -> SpeakerDto {
    SpeakerDto {
        id: s.id,
        label: s.label.clone(),
        display_name: s.display_name.clone(),
        name_source: s.name_source.clone(),
        merged_into: s.merged_into,
    }
}

/// 一场会话的逐句与说话人。
pub fn session_detail(store: &dyn Store, id: i64) -> Res<SessionDetail> {
    let s = store.get_session(id)?;
    // 译文编辑留痕（ADR-0021）：原译文取首条旧值，编辑时间取末条；一次查全，避免逐句 N+1。
    let mut originals: HashMap<i64, String> = HashMap::new();
    let mut edited_at: HashMap<i64, i64> = HashMap::new();
    for e in store.list_translation_edits(id) {
        originals.entry(e.utterance_id).or_insert(e.old_value);
        edited_at.insert(e.utterance_id, e.ts);
    }
    let lines = store
        .list_utterances(id)
        .into_iter()
        .map(|u| HistoryLineDto {
            id: u.id,
            ts: u.ts,
            chain: u.chain.as_str().to_string(),
            speaker_id: u.speaker_id,
            raw: u.raw,
            translated: u.translated,
            edited: u.edited,
            cancelled: u.cancelled,
            undone: u.undone,
            scheme: u.scheme.as_str().to_string(),
            via: u.scheme.as_str().to_string(),
            provider: u.provider,
            mode: u.mode,
            send_failed: u.send_failed,
            original_translated: originals.get(&u.id).filter(|t| !t.is_empty()).cloned(),
            edited_at: edited_at.get(&u.id).copied(),
        })
        .collect();
    Ok(SessionDetail {
        session: session_summary(store, &s),
        lines,
        speakers: store.list_speakers(id).iter().map(speaker_dto).collect(),
        summary: store.session_summary(id).map(summary_dto),
    })
}

fn summary_dto(t: SessionSummaryText) -> SessionSummaryDto {
    SessionSummaryDto {
        text: t.text,
        provider: t.provider,
        prompt: t.prompt,
        updated_at: t.updated_at,
        entries: t
            .entries
            .into_iter()
            .map(|e| SummaryEntryDto {
                text: e.text,
                src_utt_ids: e.src_utt_ids,
            })
            .collect(),
    }
}

/// D12：旁听说话人展示名 —— 用户改过名优先，否则「发言人 N」（`spk` 编号 + 1，沿合并链取较小号）。
fn speaker_name(map: &HashMap<i64, Speaker>, id: Option<i64>) -> String {
    let eff = effective(map, id);
    let s = eff.and_then(|i| map.get(&i));
    let name = s.and_then(|x| x.display_name.as_deref());
    let (user, profile) = match s.and_then(|x| x.name_source.as_deref()) {
        Some("profile") => (None, name),
        // `user` 与迁移前只有名字的旧行都按用户命名解释。
        _ => (name, None),
    };
    // 只有 `spkN` 才给「发言人 N」；云端供应商标识/空标签一律「发言人 ?」，不伪造编号。
    let guess = s
        .and_then(|x| x.label.strip_prefix("spk"))
        .and_then(|d| d.parse::<usize>().ok())
        .map(|i| format!("发言人 {}", i + 1))
        .unwrap_or_else(|| "发言人 ?".to_string());
    ptt_diar::resolve_name(user, profile, Some(&guess))
        .map(|(n, _)| n)
        .unwrap_or(guess)
}

/// 总结素材：非取消的句子按时间顺序；优先译文，翻译失败的句子用原文。运行中的场次与空场次拒绝。
pub fn summary_input(
    store: &dyn Store,
    session_id: i64,
) -> Res<Vec<ptt_minutes::session_summary::SummaryLine>> {
    let s = store.get_session(session_id)?;
    if s.status == SessionStatus::Running {
        return Err(HistoryError::Invalid("running"));
    }
    let speakers = session_speakers(store, session_id);
    let mut lines = Vec::new();
    for u in store.list_utterances(session_id) {
        if u.cancelled {
            continue;
        }
        // 空译文（NULL 或撤销后恢复的空值）与“没翻成”同义：总结/纪要退回原文，不能把整句吞掉。
        let text = u
            .translated
            .as_deref()
            .filter(|t| !t.trim().is_empty())
            .unwrap_or(u.raw.as_str())
            .trim();
        if text.is_empty() {
            continue;
        }
        let speaker = match u.chain {
            ChainKind::Speak => "我".to_string(),
            ChainKind::Listen => speaker_name(&speakers, u.speaker_id),
        };
        lines.push(ptt_minutes::session_summary::SummaryLine {
            id: u.id,
            ts: u.ts,
            speaker,
            text: text.to_string(),
        });
    }
    if lines.is_empty() {
        return Err(HistoryError::Invalid("empty"));
    }
    Ok(lines)
}

/// 落库一篇会后总结（段落 + 出处 + 整篇正文）并回传界面用的 DTO。
pub fn save_summary(
    store: &mut dyn Store,
    session_id: i64,
    provider: &str,
    prompt: &str,
    entries: &[ptt_minutes::session_summary::Entry],
    now: i64,
) -> Res<SessionSummaryDto> {
    let text = ptt_minutes::session_summary::join_text(entries);
    if text.is_empty() {
        return Err(HistoryError::Invalid("empty"));
    }
    let stored: Vec<ptt_store::SessionSummaryEntry> = entries
        .iter()
        .map(|e| ptt_store::SessionSummaryEntry {
            text: e.text.clone(),
            src_utt_ids: e.src_utt_ids.clone(),
        })
        .collect();
    store.set_session_summary(session_id, &text, provider, prompt, now, &stored)?;
    Ok(SessionSummaryDto {
        text,
        provider: provider.to_string(),
        prompt: prompt.to_string(),
        updated_at: now,
        entries: entries
            .iter()
            .map(|e| SummaryEntryDto {
                text: e.text.clone(),
                src_utt_ids: e.src_utt_ids.clone(),
            })
            .collect(),
    })
}

/// 总结命中片段：围绕第一个命中词取一窗，句首/句尾加省略号；不含命中也返回前 120 字。
fn summary_snippet(text: &str, query: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let lower = flat.to_lowercase();
    let at = query
        .split_whitespace()
        .filter_map(|t| lower.find(&t.to_lowercase()))
        .min()
        .unwrap_or(0);
    if flat.chars().count() <= 220 {
        return flat;
    }
    let start = flat[..at]
        .char_indices()
        .rev()
        .nth(60)
        .map_or(0, |(i, _)| i);
    let end = flat[at..]
        .char_indices()
        .nth(160)
        .map_or(flat.len(), |(i, _)| at + i);
    let mut out = String::new();
    if start > 0 {
        out.push('…');
    }
    out.push_str(flat[start..end].trim());
    if end < flat.len() {
        out.push('…');
    }
    out
}

/// 全文检索（原文+译文 ∪ 会后总结，空格分词全部命中）。空查询返回空；查询与结果都含文本，调用方不得记日志。
pub fn search(store: &dyn Store, query: &str, limit: usize) -> Vec<SearchHitDto> {
    let q: String = query.chars().take(MAX_QUERY_CHARS).collect();
    let limit = limit.clamp(1, MAX_SEARCH_HITS);
    let mut titles: HashMap<i64, (Option<String>, i64)> = HashMap::new();
    let mut meta = |store: &dyn Store, id: i64| -> (Option<String>, i64) {
        titles
            .entry(id)
            .or_insert_with(|| match store.get_session(id) {
                Ok(s) => (s.title, s.started_at),
                Err(_) => (None, 0),
            })
            .clone()
    };
    let mut out: Vec<SearchHitDto> = store
        .search_utterances(&q, limit)
        .into_iter()
        .map(|h: SearchHit| {
            let (title, started) = meta(store, h.session_id);
            SearchHitDto {
                session_id: h.session_id,
                kind: "utterance".into(),
                utterance_id: Some(h.utterance_id),
                ts: h.ts,
                raw: h.raw,
                translated: h.translated,
                text: None,
                session_title: title,
                session_started_at: started,
            }
        })
        .collect();
    out.extend(store.search_summaries(&q, limit).into_iter().map(|h| {
        let (title, started) = meta(store, h.session_id);
        SearchHitDto {
            session_id: h.session_id,
            kind: "summary".into(),
            utterance_id: None,
            ts: h.updated_at,
            raw: String::new(),
            translated: None,
            text: Some(summary_snippet(&h.text, &q)),
            session_title: title,
            session_started_at: started,
        }
    }));
    out.sort_by(|a, b| b.ts.cmp(&a.ts).then(b.session_id.cmp(&a.session_id)));
    out.truncate(limit);
    out
}

// ───────────── 纪要 ─────────────

/// 来源句的 `(ts, speaker_id)`；取条目 `src_utt_ids` 中时间最早的一句（F-P2-09）。
fn earliest_source(
    src_ids: &[i64],
    by_id: &HashMap<i64, (i64, Option<i64>)>,
) -> (Option<i64>, Option<i64>) {
    src_ids
        .iter()
        .filter_map(|id| by_id.get(id).map(|(ts, sp)| (*ts, *sp)))
        .min_by_key(|(ts, _)| *ts)
        .map_or((None, None), |(ts, sp)| (Some(ts), sp))
}

fn item_dto(i: &MinutesItem, by_id: &HashMap<i64, (i64, Option<i64>)>) -> MinutesItemDto {
    let (at_ms, speaker_id) = earliest_source(&i.src_utt_ids, by_id);
    MinutesItemDto {
        id: i.id,
        kind: i.kind.as_str().to_string(),
        text: i.text.clone(),
        state: i.state.as_str().to_string(),
        src_seg_ids: i.src_utt_ids.clone(),
        at_ms,
        speaker_id,
        pinned: i.pinned,
        user_edited: i.user_edited,
    }
}

/// 置顶的排前面，其余保持条目 id 顺序（稳定排序）。
fn ordered_items(store: &dyn Store, session_id: i64) -> (i64, Vec<MinutesItem>) {
    let Some(m) = store.minutes_for_session(session_id) else {
        return (0, Vec::new());
    };
    let mut items = store.list_items(m.id);
    items.sort_by_key(|i| !i.pinned);
    (m.updated_at, items)
}

/// 库里的 `minutes.topics` JSON → 话题 DTO（SPEC-MT-01）。解析只有一份：
/// [`ptt_minutes::Topic::list_from_json`]（与重启装回引擎走同一套容错口径，避免两处容忍度漂移）。
/// 整体不是数组、或单个元素不合法就当作没有该话题（旧数据 `[]` 同样为空），绝不让 `minutes_get` 因此失败。
fn topic_dtos(raw: &str) -> Vec<MinuteTopicDto> {
    ptt_minutes::Topic::list_from_json(raw)
        .into_iter()
        .map(|t| MinuteTopicDto {
            id: i64::try_from(t.id).unwrap_or(0),
            title: t.title,
            status: t.status.as_str().to_string(),
            summary: t.summary,
            item_ids: t
                .item_ids
                .iter()
                .filter_map(|x| i64::try_from(*x).ok())
                .collect(),
            started_at: i64::try_from(t.started_at).unwrap_or(0),
            user_edited: t.user_edited,
        })
        .collect()
}

/// 纪要页数据。`enabled/live/fail_streak` 由调用方（纪要运行时）补。
pub fn minutes_view(
    store: &dyn Store,
    session_id: i64,
    enabled: bool,
    live: bool,
    fail_streak: u32,
) -> Res<MinutesDto> {
    store.get_session(session_id)?;
    let (round, items) = ordered_items(store, session_id);
    let topics = store
        .minutes_for_session(session_id)
        .map_or_else(Vec::new, |m| topic_dtos(&m.topics));
    // 出处行（F-P2-09）：条目 → 最早来源句的时间与说话人；一次建表，避免每条都扫全量句子。
    let by_id: HashMap<i64, (i64, Option<i64>)> = store
        .list_utterances(session_id)
        .into_iter()
        .map(|u| (u.id, (u.ts, u.speaker_id)))
        .collect();
    Ok(MinutesDto {
        session_id,
        round,
        items: items.iter().map(|i| item_dto(i, &by_id)).collect(),
        topics,
        enabled,
        live,
        fail_streak,
    })
}

fn to_engine_item(i: &MinutesItem) -> ptt_minutes::Item {
    ptt_minutes::Item {
        id: u64::try_from(i.id).unwrap_or(0),
        kind: match i.kind {
            ItemKind::Decision => ptt_minutes::ItemKind::Decision,
            ItemKind::Todo => ptt_minutes::ItemKind::Todo,
            ItemKind::Point => ptt_minutes::ItemKind::Point,
            ItemKind::Question => ptt_minutes::ItemKind::Question,
        },
        text: i.text.clone(),
        state: match i.state {
            ItemState::Open => ptt_minutes::ItemState::Open,
            ItemState::Closed => ptt_minutes::ItemState::Closed,
            ItemState::Frozen => ptt_minutes::ItemState::Frozen,
        },
        last_ref_round: u32::try_from(i.last_ref_round).unwrap_or(0),
        src_seg_ids: i
            .src_utt_ids
            .iter()
            .filter_map(|x| u64::try_from(*x).ok())
            .collect(),
    }
}

/// 导出纪要文本（与 `ptt_minutes::export` 逐字一致；置顶条目在各分组内排前面）。
/// P0b：带上会议标题与会中话题，按「标题 → 话题 → 类型」分组；没有话题时保持原扁平布局。
pub fn export_minutes(store: &dyn Store, session_id: i64, format: MinutesFormat) -> Res<String> {
    let session = store.get_session(session_id)?;
    let (_, items) = ordered_items(store, session_id);
    let items: Vec<ptt_minutes::Item> = items.iter().map(to_engine_item).collect();
    let topics = session_topics(store, session_id);
    let title = session.title.as_deref();
    Ok(match format {
        MinutesFormat::Md => ptt_minutes::export::to_markdown_topics(&items, title, &topics),
        MinutesFormat::Txt => ptt_minutes::export::to_plain_text_topics(&items, title, &topics),
    })
}

/// 复制及时总结（票 15 / C5）：与 `export_minutes(Md)` 同一批条目、同一 Markdown；
/// HTML 由同一 `ptt_minutes::export::to_html` 生成；平台层一次写入 HTML / RTFD / 纯文本。
///
/// 空纪要 → `invalid:no_minutes`（不碰剪贴板）；剪贴板三个表示全失败 → [`HistoryError::Clipboard`]。
/// 只读：不改数据、不写文件、不联网；返回值只含布尔位，不含条目文本。
pub fn copy_minutes(
    store: &dyn Store,
    clipboard: &dyn ptt_platform::Clipboard,
    session_id: i64,
) -> Res<MinutesCopyReceipt> {
    let session = store.get_session(session_id)?;
    let (_, items) = ordered_items(store, session_id);
    if items.is_empty() {
        return Err(HistoryError::Invalid("no_minutes"));
    }
    let items: Vec<ptt_minutes::Item> = items.iter().map(to_engine_item).collect();
    let topics = session_topics(store, session_id);
    let title = session.title.as_deref();
    let payload = ptt_platform::RichClipboard {
        html: ptt_minutes::export::to_html_topics(&items, title, &topics),
        text: ptt_minutes::export::to_markdown_topics(&items, title, &topics),
    };
    let formats = clipboard
        .write_rich(&payload)
        .map_err(|_| HistoryError::Clipboard)?;
    Ok(MinutesCopyReceipt {
        html: formats.html,
        rtfd: formats.rtfd,
        text: formats.text,
    })
}

pub(crate) fn item_session(store: &dyn Store, item_id: i64) -> Res<i64> {
    let it = store.get_item(item_id)?;
    Ok(store.get_minutes(it.minutes_id)?.session_id)
}

/// 条目最长字数（与引擎 `ITEM_MAX_CHARS` 一致）。
const ITEM_MAX_CHARS: usize = 200;

/// 编辑条目文本。清洗规则：控制字符（含换行）→ 空格，trim，最多 [`ITEM_MAX_CHARS`] 字；**不折叠连续空格**（保存用户原样）。
/// 前端导出（`export/minutes.ts` 的 `oneLine`）才把所有空白折叠成单个空格，两处规则故意不同（P3-v1-07-6）。
pub fn edit_item(store: &mut dyn Store, item_id: i64, text: &str) -> Res<()> {
    let clean: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .trim()
        .chars()
        .take(ITEM_MAX_CHARS)
        .collect();
    if clean.is_empty() {
        return Err(HistoryError::Invalid("empty_text"));
    }
    item_session(store, item_id)?;
    Ok(store.edit_item_text(item_id, &clean)?)
}

pub fn pin_item(store: &mut dyn Store, item_id: i64, pinned: bool) -> Res<()> {
    item_session(store, item_id)?;
    Ok(store.set_item_pinned(item_id, pinned)?)
}

pub fn delete_item(store: &mut dyn Store, item_id: i64) -> Res<()> {
    let session_id = item_session(store, item_id)?;
    // SPEC-MT-02 数据规则：条目删除与从每个话题的 `item_ids` 摘掉必须是同一次提交
    // （否则第二步失败会留下“条目已删、话题仍引用它”的悬空 id）。
    let Some(m) = store.minutes_for_session(session_id) else {
        return Err(HistoryError::NotFound("minutes"));
    };
    let target = u64::try_from(item_id).ok();
    let mut topics = session_topics(store, session_id);
    let mut changed = false;
    for t in &mut topics {
        let before = t.item_ids.len();
        t.item_ids.retain(|id| Some(*id) != target);
        changed |= t.item_ids.len() != before;
    }
    let raw = if changed {
        Some(topics_to_json(&topics)?)
    } else {
        None
    };
    store.commit_minutes_round(ptt_store::store::MinutesCommit {
        minutes_id: m.id,
        new_cursor: m.cursor_utt_id,
        topics: raw,
        items: Vec::new(),
        round: 0,
        now: crate::composition::minutes_svc::now_ms(),
        delete_item_ids: vec![item_id],
    })?;
    Ok(())
}

// ───────────── 话题（SPEC-MT-02） ─────────────

/// 话题标题上限（SPEC-MT-02）：trim 后 1–20 字。
pub const TOPIC_TITLE_MAX_CHARS: usize = 20;

/// 本场话题（从 `minutes.topics` JSON 还原；没有纪要行或坏数据即空）。
pub(crate) fn session_topics(store: &dyn Store, session_id: i64) -> Vec<ptt_minutes::Topic> {
    store
        .minutes_for_session(session_id)
        .map_or_else(Vec::new, |m| ptt_minutes::Topic::list_from_json(&m.topics))
}

/// 整表写回 `minutes.topics`（游标不变；`updated_at` 前进，前端据此刷新快照）。
fn store_topics(store: &mut dyn Store, session_id: i64, topics: &[ptt_minutes::Topic]) -> Res<()> {
    let Some(m) = store.minutes_for_session(session_id) else {
        return Err(HistoryError::NotFound("minutes"));
    };
    let raw = topics_to_json(topics)?;
    store.commit_minutes_round(ptt_store::store::MinutesCommit {
        minutes_id: m.id,
        new_cursor: m.cursor_utt_id,
        topics: Some(raw),
        items: Vec::new(),
        round: 0,
        now: crate::composition::minutes_svc::now_ms(),
        delete_item_ids: Vec::new(),
    })?;
    Ok(())
}

/// 话题表 → `minutes.topics` 的 JSON 文本。
fn topics_to_json(topics: &[ptt_minutes::Topic]) -> Res<String> {
    serde_json::to_string(
        &topics
            .iter()
            .map(ptt_minutes::Topic::to_json)
            .collect::<Vec<_>>(),
    )
    .map_err(|_| HistoryError::Invalid("topics"))
}

/// 话题改名（MT-8）：trim 后按 20 字截断，空标题拒绝；存在才写，找不到返回 `NotFound("topic")`。
/// 改名一律置 `user_edited=true`，之后模型只可更新摘要、不再覆盖标题。
pub fn rename_topic(store: &mut dyn Store, session_id: i64, topic_id: i64, title: &str) -> Res<()> {
    store.get_session(session_id)?;
    let clean: String = title.trim().chars().take(TOPIC_TITLE_MAX_CHARS).collect();
    if clean.is_empty() {
        return Err(HistoryError::Invalid("empty_title"));
    }
    let mut topics = session_topics(store, session_id);
    let Some(t) = topics
        .iter_mut()
        .find(|t| i64::try_from(t.id).ok() == Some(topic_id))
    else {
        return Err(HistoryError::NotFound("topic"));
    };
    t.title = clean;
    t.user_edited = true;
    store_topics(store, session_id, &topics)
}

/// 删除话题（MT-9）：条目留在库里，只是不再归属该话题（变未归类）。
pub fn delete_topic(store: &mut dyn Store, session_id: i64, topic_id: i64) -> Res<()> {
    store.get_session(session_id)?;
    let mut topics = session_topics(store, session_id);
    let before = topics.len();
    topics.retain(|t| i64::try_from(t.id).ok() != Some(topic_id));
    if topics.len() == before {
        return Err(HistoryError::NotFound("topic"));
    }
    store_topics(store, session_id, &topics)
}

// ───────────── 说话人回填 ─────────────

pub fn speakers_view(store: &dyn Store, session_id: i64) -> Res<SpeakersView> {
    store.get_session(session_id)?;
    let utts = store.list_utterances(session_id);
    let speakers = store.list_speakers(session_id);
    Ok(SpeakersView {
        speakers: speakers
            .iter()
            .filter(|s| !is_ghost(&speakers, &utts, s))
            .map(speaker_dto)
            .collect(),
        utterances: utts
            .into_iter()
            .filter(|u| u.chain == ChainKind::Listen)
            .map(|u| SpeakerUtt {
                id: u.id,
                speaker_id: u.speaker_id,
                raw: u.raw,
            })
            .collect(),
    })
}

/// 一次回填的反操作。v14（bl-09）起序列化进库（`backfill_ops.payload`），跨重启可按 `op_id` 撤销；
/// `#[serde(tag = "kind")]` 让库里能读出是哪一类，字段名固定为 snake_case。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Inverse {
    Rename {
        id: i64,
        prev: Option<String>,
    },
    Merge {
        from: i64,
    },
    Reassign {
        moved: Vec<(i64, Option<i64>)>,
    },
    /// 拆分：撤销 = 句子还原归属，并清掉新说话人的名字（它成了没有句子的空行，`speakers_view` 不再列出；重做靠 `reassign` 回到它身上）。
    Split {
        new_id: i64,
        moved: Vec<(i64, Option<i64>)>,
    },
}

/// 说话人回填操作日志（`backfill_undo{op_id}` 按它逐条回退）。v14（bl-09）起落库、跨重启保留：
/// 日志本体在 `ptt_store` 的 `backfill_ops`（最多 100 条、随会话删除级联清理，见 `spec/db.sql`），
/// 本类型只负责把一个 [`Inverse`] 序列化进出，自身不存状态。`op_id` 由 store 分配并随回执交给前端，
/// 前端撤销栈的本地序号与它**不是**同一个东西，前端须保存回执里的 `op_id`（见 `lib/speakers/ops.ts`）。
#[derive(Debug, Default)]
pub struct BackfillLog;

impl BackfillLog {
    fn encode(inv: &Inverse) -> Res<String> {
        serde_json::to_string(inv)
            .map_err(|_| HistoryError::Store(StoreError::Io("backfill_log_encode".into())))
    }

    fn push(&self, store: &mut dyn Store, session_id: i64, inv: Inverse) -> Res<u32> {
        let payload = Self::encode(&inv)?;
        let id = store.backfill_push(session_id, &payload)?;
        Ok(u32::try_from(id).unwrap_or(u32::MAX))
    }

    /// 取出并删除一条。库里没有 → `Ok(None)`；载入的反操作坏掉（旧版本写下的格式无法解析）→ 视为没有。
    fn take(&self, store: &mut dyn Store, op_id: u32) -> Res<Option<(i64, Inverse)>> {
        let Some(op) = store.backfill_take(i64::from(op_id))? else {
            return Ok(None);
        };
        match serde_json::from_str::<Inverse>(&op.payload) {
            Ok(inv) => Ok(Some((op.session_id, inv))),
            // 行已被 take 删除；反操作坏掉就当作这条操作不存在，不让坏数据卡住后续撤销。
            Err(_) => Ok(None),
        }
    }

    /// 撤销失败时把操作原样放回（沿用同一 `op_id`），用户可处理后再试。
    fn put_back(
        &self,
        store: &mut dyn Store,
        op_id: u32,
        session_id: i64,
        inv: Inverse,
    ) -> Res<()> {
        let payload = Self::encode(&inv)?;
        store.backfill_put_back(BackfillOp {
            id: i64::from(op_id),
            session_id,
            payload,
        })?;
        Ok(())
    }

    /// 会话删除/清除后，丢掉该会话的回填日志（store 的删除路径也会级联清理，这里显式兜底）。
    pub fn forget_session(&self, store: &mut dyn Store, session_id: i64) -> Res<()> {
        store.backfill_forget_session(session_id)?;
        Ok(())
    }

    pub fn clear(&self, store: &mut dyn Store) -> Res<()> {
        store.backfill_clear()?;
        Ok(())
    }
}

/// 历史译文编辑的撤销日志（内存，ADR-0021，票 12；`history_undo{op_id}` 按它回退）。
/// 一条操作 = 一次单句编辑或一次整批替换影响的句子与它们的**操作前**译文；日志本次运行内有效、重启即失效，
/// 最多 [`MAX_OPS`] 条。与 [`BackfillLog`] 分开：两者回退的对象不同，互不消耗。
#[derive(Debug, Default)]
pub struct HistoryEditLog {
    inner: Mutex<EditLogInner>,
}

#[derive(Debug, Default)]
struct EditLogInner {
    next: u32,
    ops: VecDeque<EditOp>,
}

/// 一次编辑操作影响的一句：`(句 id, 操作前译文)`。
type EditChange = (i64, String);
/// 撤销日志里的一条操作：`(撤销号, 场次 id, 受影响句)`。
type EditOp = (u32, i64, Vec<EditChange>);

impl HistoryEditLog {
    /// 记一次已写库的编辑：`changes` = 每句的 `(句 id, 操作前译文)`。返回撤销号（从 1 起）。
    fn push(&self, session_id: i64, changes: Vec<EditChange>) -> u32 {
        let mut g = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        g.next = g.next.saturating_add(1);
        let id = g.next;
        g.ops.push_back((id, session_id, changes));
        while g.ops.len() > MAX_OPS {
            g.ops.pop_front();
        }
        id
    }

    fn take(&self, op_id: u32) -> Option<(i64, Vec<EditChange>)> {
        let mut g = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let pos = g.ops.iter().position(|(id, _, _)| *id == op_id)?;
        g.ops.remove(pos).map(|(_, s, c)| (s, c))
    }

    /// 撤销失败（句子暂不可编辑 / 库故障）时把操作放回，用户可处理后重试。
    fn put_back(&self, op_id: u32, session_id: i64, changes: Vec<EditChange>) {
        let mut g = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        g.ops.push_back((op_id, session_id, changes));
    }

    /// 会话删除/清除后，丢掉该会话的编辑日志。
    pub fn forget_session(&self, session_id: i64) {
        let mut g = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        g.ops.retain(|(_, s, _)| *s != session_id);
    }

    pub fn clear(&self) {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .ops
            .clear();
    }
}

/// 沿合并链解析当前有效说话人（防环，最多 32 跳）。
fn effective(map: &HashMap<i64, Speaker>, id: Option<i64>) -> Option<i64> {
    let mut cur = id;
    for _ in 0..32 {
        let c = cur?;
        match map.get(&c).and_then(|s| s.merged_into) {
            Some(next) => cur = Some(next),
            None => return Some(c),
        }
    }
    cur
}

fn session_speakers(store: &dyn Store, session_id: i64) -> HashMap<i64, Speaker> {
    store
        .list_speakers(session_id)
        .into_iter()
        .map(|s| (s.id, s))
        .collect()
}

fn count_of(store: &dyn Store, session_id: i64, speaker_id: i64) -> u32 {
    let map = session_speakers(store, session_id);
    let n = store
        .list_utterances(session_id)
        .iter()
        .filter(|u| effective(&map, u.speaker_id) == Some(speaker_id))
        .count();
    u32::try_from(n).unwrap_or(u32::MAX)
}

fn receipt(op: &str, op_id: u32, count: u32, session_id: i64) -> BackfillReceipt {
    BackfillReceipt {
        op: op.to_string(),
        op_id,
        updated_count: count,
        session_id,
        new_speaker_id: None,
        new_label: None,
    }
}

/// 拆分被撤销后留下的空行：没有任何句子、没名字、没被合并进来。`speakers_view` 不列它（免得多出“对方 C · 0 句”），
/// 再次拆分时直接复用它的标签。
fn is_ghost(speakers: &[Speaker], utts: &[ptt_store::Utterance], s: &Speaker) -> bool {
    s.display_name.is_none()
        && s.merged_into.is_none()
        && s.label.starts_with("spk")
        && !utts.iter().any(|u| u.speaker_id == Some(s.id))
        && !speakers.iter().any(|o| o.merged_into == Some(s.id))
}

/// 拆分给新说话人用的标签：优先复用空行的，否则 `spkN`（N = 现有最大序号 + 1）。
fn split_label(speakers: &[Speaker], utts: &[ptt_store::Utterance]) -> String {
    if let Some(g) = speakers.iter().find(|s| is_ghost(speakers, utts, s)) {
        return g.label.clone();
    }
    let max = speakers
        .iter()
        .filter_map(|s| s.label.strip_prefix("spk")?.parse::<u32>().ok())
        .max();
    format!("spk{}", max.map_or(0, |m| m.saturating_add(1)))
}

/// 拆分（V2-05，UI设计 §8.3）：把 `utt_ids` 这几句从各自的说话人拆给一个**新**说话人（默认称呼“对方 {下一字母}”，
/// `name` 可选）。只处理对方（旁听）的句子；`me`/`unknown`/已被合并者的句子也不拆；进行中的会话不开放
/// （新标签可能与正在聚类的下一个 `spkN` 撞车），请会后拆。一次拆分 = 一条可撤销的回填。
pub fn split_speaker(
    store: &mut dyn Store,
    log: &BackfillLog,
    utt_ids: &[i64],
    name: Option<&str>,
) -> Res<BackfillReceipt> {
    let Some(&first) = utt_ids.first() else {
        return Err(HistoryError::Invalid("empty"));
    };
    let session_id = store.get_utterance(first)?.session_id;
    if is_running(store, session_id) {
        return Err(HistoryError::Invalid("running"));
    }
    let clean: Option<String> = name
        .map(|n| n.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|n| !n.is_empty());
    if clean
        .as_deref()
        .is_some_and(|n| n.chars().count() > MAX_NAME_CHARS)
    {
        return Err(HistoryError::Invalid("too_long"));
    }
    let all = store.list_utterances(session_id);
    let map = session_speakers(store, session_id);
    let prev_of: HashMap<i64, (ChainKind, Option<i64>)> = all
        .iter()
        .map(|u| (u.id, (u.chain, u.speaker_id)))
        .collect();
    let mut ids: Vec<i64> = Vec::new();
    for id in utt_ids {
        if ids.contains(id) {
            continue;
        }
        let Some(&(chain, spk)) = prev_of.get(id) else {
            return Err(HistoryError::Invalid("utterance_session"));
        };
        let cur_label = effective(&map, spk)
            .and_then(|e| map.get(&e))
            .map(|s| s.label.as_str());
        if chain != ChainKind::Listen || matches!(cur_label, Some("me" | "unknown") | None) {
            return Err(HistoryError::Invalid("not_splittable"));
        }
        ids.push(*id);
    }
    let label = split_label(&store.list_speakers(session_id), &all);
    let new_id = store.upsert_speaker(session_id, &label)?;
    if let Some(n) = clean.as_deref() {
        store.set_speaker_name(new_id, Some(n))?;
    }
    let mut moved: Vec<(i64, Option<i64>)> = Vec::new();
    for id in ids {
        let prev = prev_of.get(&id).and_then(|(_, s)| *s);
        if let Err(e) = store.set_utterance_speaker(id, Some(new_id)) {
            for (uid, p) in moved.iter().rev() {
                let _ = store.set_utterance_speaker(*uid, *p);
            }
            let _ = store.set_speaker_name(new_id, None);
            return Err(e.into());
        }
        moved.push((id, prev));
    }
    let n = u32::try_from(moved.len()).unwrap_or(u32::MAX);
    let op_id = log.push(store, session_id, Inverse::Split { new_id, moved })?;
    let mut r = receipt("split", op_id, n, session_id);
    r.new_speaker_id = Some(new_id);
    r.new_label = Some(label);
    Ok(r)
}

/// 改名；`name=None`（或空白）恢复默认称呼。`unknown` 不可改名。
pub fn rename_speaker(
    store: &mut dyn Store,
    log: &BackfillLog,
    id: i64,
    name: Option<&str>,
) -> Res<BackfillReceipt> {
    let sp = store.get_speaker(id)?;
    if is_running(store, sp.session_id) {
        return Err(HistoryError::Invalid("running"));
    }
    if sp.label == "unknown" {
        return Err(HistoryError::Invalid("not_renamable"));
    }
    if sp.merged_into.is_some() {
        return Err(HistoryError::Invalid("merged"));
    }
    let clean: Option<String> = name
        .map(|n| n.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|n| !n.is_empty());
    if clean
        .as_deref()
        .is_some_and(|n| n.chars().count() > MAX_NAME_CHARS)
    {
        return Err(HistoryError::Invalid("too_long"));
    }
    store.set_speaker_name(id, clean.as_deref())?;
    let op_id = log.push(
        store,
        sp.session_id,
        Inverse::Rename {
            id,
            prev: sp.display_name,
        },
    )?;
    Ok(receipt(
        "rename",
        op_id,
        count_of(store, sp.session_id, id),
        sp.session_id,
    ))
}

/// 合并：`from` 并入 `into`。`me`/`unknown` 不可合并；两者须同会话且都未被合并掉。
pub fn merge_speakers(
    store: &mut dyn Store,
    log: &BackfillLog,
    from: i64,
    into: i64,
) -> Res<BackfillReceipt> {
    let a = store.get_speaker(from)?;
    let b = store.get_speaker(into)?;
    if a.session_id != b.session_id {
        return Err(HistoryError::Invalid("session_mismatch"));
    }
    if is_running(store, a.session_id) {
        return Err(HistoryError::Invalid("running"));
    }
    if [&a.label, &b.label]
        .iter()
        .any(|l| l.as_str() == "me" || l.as_str() == "unknown")
    {
        return Err(HistoryError::Invalid("not_mergeable"));
    }
    if a.merged_into.is_some() || b.merged_into.is_some() {
        return Err(HistoryError::Invalid("merged"));
    }
    let moved = count_of(store, a.session_id, from);
    store.merge_speaker(from, into)?;
    let op_id = log.push(store, a.session_id, Inverse::Merge { from })?;
    Ok(receipt("merge", op_id, moved, a.session_id))
}

/// 改归属：`scope=one` 只改 `utt_ids` 给出的句；`all_same` 另把同会话里“与第一句当前同一人”的句子一并改。
pub fn reassign(
    store: &mut dyn Store,
    log: &BackfillLog,
    utt_ids: &[i64],
    to: i64,
    scope: ReassignScope,
) -> Res<BackfillReceipt> {
    let Some(&first) = utt_ids.first() else {
        return Err(HistoryError::Invalid("empty"));
    };
    let target = store.get_speaker(to)?;
    if target.label == "unknown" || target.merged_into.is_some() {
        return Err(HistoryError::Invalid("bad_target"));
    }
    let first_u = store.get_utterance(first)?;
    let session_id = first_u.session_id;
    if target.session_id != session_id {
        return Err(HistoryError::Invalid("session_mismatch"));
    }
    if is_running(store, session_id) {
        return Err(HistoryError::Invalid("running"));
    }
    let all = store.list_utterances(session_id);
    let map = session_speakers(store, session_id);
    let mut ids: Vec<i64> = Vec::new();
    for id in utt_ids {
        if !ids.contains(id) {
            ids.push(*id);
        }
    }
    if scope == ReassignScope::AllSame {
        let from = effective(&map, first_u.speaker_id);
        for u in &all {
            if effective(&map, u.speaker_id) == from && !ids.contains(&u.id) {
                ids.push(u.id);
            }
        }
    }
    let prev_of: HashMap<i64, Option<i64>> = all.iter().map(|u| (u.id, u.speaker_id)).collect();
    let mut moved: Vec<(i64, Option<i64>)> = Vec::new();
    for id in ids {
        let Some(prev) = prev_of.get(&id).copied() else {
            return Err(HistoryError::Invalid("utterance_session"));
        };
        if prev == Some(to) {
            continue;
        }
        if let Err(e) = store.set_utterance_speaker(id, Some(to)) {
            // 中途失败：把已改的还原，不留半截状态。
            for (uid, p) in moved.iter().rev() {
                let _ = store.set_utterance_speaker(*uid, *p);
            }
            return Err(e.into());
        }
        moved.push((id, prev));
    }
    let n = u32::try_from(moved.len()).unwrap_or(u32::MAX);
    let op_id = log.push(store, session_id, Inverse::Reassign { moved })?;
    Ok(receipt("reassign", op_id, n, session_id))
}

/// 撤销一次回填（按后端回执里的 `op_id`）。日志在库里，重启后同一 `op_id` 仍可撤销（bl-09）。
pub fn backfill_undo(store: &mut dyn Store, log: &BackfillLog, op_id: u32) -> Res<()> {
    let Some((session_id, inv)) = log.take(store, op_id)? else {
        return Err(HistoryError::NotFound("backfill_op"));
    };
    let r: Result<(), StoreError> = match &inv {
        Inverse::Rename { id, prev } => store.set_speaker_name(*id, prev.as_deref()),
        Inverse::Merge { from } => store.unmerge_speaker(*from),
        Inverse::Reassign { moved } => moved
            .iter()
            .rev()
            .try_for_each(|(uid, prev)| store.set_utterance_speaker(*uid, *prev)),
        Inverse::Split { new_id, moved } => moved
            .iter()
            .rev()
            .try_for_each(|(uid, prev)| store.set_utterance_speaker(*uid, *prev))
            .and_then(|()| store.set_speaker_name(*new_id, None)),
    };
    match r {
        Ok(()) => Ok(()),
        Err(e) => {
            log.put_back(store, op_id, session_id, inv)?;
            Err(e.into())
        }
    }
}

/// `backfill_recent` 的默认/上限条数（与前端重建撤销栈保持同一口径）。
pub const BACKFILL_RECENT_DEFAULT: u32 = 20;
pub const BACKFILL_RECENT_MAX: u32 = 100;

impl BackfillLog {
    /// 库内一条日志 → 前端可读的反操作；旧格式坏数据按“这条不存在”跳过（与 `take` 同口径）。
    fn decode(op: &BackfillOp) -> Option<BackfillRecentOp> {
        let op_id = u32::try_from(op.id).ok()?;
        let session_id = op.session_id;
        let inv: Inverse = serde_json::from_str(&op.payload).ok()?;
        let moved = |m: Vec<(i64, Option<i64>)>| -> Vec<BackfillMovedUtt> {
            m.into_iter()
                .map(|(utt_id, prev)| BackfillMovedUtt { utt_id, prev })
                .collect()
        };
        Some(match inv {
            Inverse::Rename { id, prev } => BackfillRecentOp::Rename {
                op_id,
                session_id,
                speaker_id: id,
                prev,
            },
            Inverse::Merge { from } => BackfillRecentOp::Merge {
                op_id,
                session_id,
                from,
            },
            Inverse::Reassign { moved: m } => BackfillRecentOp::Reassign {
                op_id,
                session_id,
                moved: moved(m),
            },
            Inverse::Split { new_id, moved: m } => BackfillRecentOp::Split {
                op_id,
                session_id,
                new_speaker_id: new_id,
                new_label: None, // 由 `backfill_recent` 查库补齐（这里拿不到 store）
                moved: moved(m),
            },
        })
    }
}

/// 最近的回填操作（按 `op_id` 倒序；`session_id=None` = 全部会话），供前端跨重启重建撤销栈。
/// 只读：不消耗日志（真正撤销仍走 [`backfill_undo`]）。`limit` 缺省 20、夹到 1..=100。
pub fn backfill_recent(
    store: &dyn Store,
    session_id: Option<i64>,
    limit: Option<u32>,
) -> Vec<BackfillRecentOp> {
    let limit = limit
        .unwrap_or(BACKFILL_RECENT_DEFAULT)
        .clamp(1, BACKFILL_RECENT_MAX) as usize;
    store
        .backfill_recent(session_id, limit)
        .iter()
        .filter_map(BackfillLog::decode)
        .map(|op| match op {
            // 拆分建的新说话人可能已是空行（`speakers_view` 不列它）：把标签一并给前端，
            // 跨重启重建撤销栈时这一条才显示得出名字。只读一次说话人行。
            BackfillRecentOp::Split {
                op_id,
                session_id,
                new_speaker_id,
                moved,
                ..
            } => {
                let new_label = store.get_speaker(new_speaker_id).ok().map(|s| s.label);
                BackfillRecentOp::Split {
                    op_id,
                    session_id,
                    new_speaker_id,
                    new_label,
                    moved,
                }
            }
            other => other,
        })
        .collect()
}

/// 行内编辑译文的最大字数。
pub const MAX_EDIT_CHARS: usize = 2000;

/// 字幕行内编辑译文（X-13，UI设计 §5“行编辑”）：写进历史（`edits` 留旧值、置 `edited`），返回该句原文，
/// 供调用方把翻译上下文里的那一轮同步成新译文。只改译文；空白/超长拒绝；只改对方（旁听）的句子；译文没变则不写。
pub fn edit_translation(
    store: &mut dyn Store,
    utt_id: i64,
    text: &str,
    now: i64,
) -> Res<Option<String>> {
    let clean = text.trim();
    if clean.is_empty() {
        return Err(HistoryError::Invalid("empty_text"));
    }
    if clean.chars().count() > MAX_EDIT_CHARS {
        return Err(HistoryError::Invalid("too_long"));
    }
    let u = store.get_utterance(utt_id)?;
    if u.chain != ChainKind::Listen {
        return Err(HistoryError::Invalid("not_listen"));
    }
    if u.translated.as_deref() == Some(clean) {
        return Ok(None);
    }
    store.edit_utterance(utt_id, ptt_store::EditField::Translated, clean, now)?;
    Ok(Some(u.raw))
}

/// 可编辑的历史句：句存在、所在场次已结束、未取消/撤回、已定稿（`asr_status=done` 且 `tr_status≠pending`）。
/// 编辑与撤销共用同一判据（ADR-0021，票 12）；错误代号见 `spec/ipc/08-history-listen-events.md`。
fn editable_utterance(store: &dyn Store, utt_id: i64) -> Res<ptt_store::Utterance> {
    let u = store.get_utterance(utt_id)?;
    let s = store.get_session(u.session_id)?;
    if s.status == SessionStatus::Running {
        return Err(HistoryError::Invalid("running"));
    }
    if u.cancelled || u.undone {
        return Err(HistoryError::Invalid("cancelled"));
    }
    if u.asr_status != Stage::Done || u.tr_status == Stage::Pending {
        return Err(HistoryError::Invalid("not_final"));
    }
    Ok(u)
}

/// 改一句**历史**译文（ADR-0021，票 11/12）：只改 `translated`，原文/说话人/音频/取消状态不变。
/// 与字幕行内编辑（[`edit_translation`]，限最近 200 句内存映射、仅旁听链）区分：历史入口按库内句 id，
/// 记录中的场次、未定稿、已取消/已撤回的句子拒绝。写库才产生撤销号（同值幂等回执 `op_id=0`）。
/// 返回当前值、原译文、最近编辑时间与撤销号。
pub fn edit_translation_line(
    store: &mut dyn Store,
    log: &HistoryEditLog,
    utt_id: i64,
    text: &str,
    now: i64,
) -> Res<TranslationEditReceipt> {
    let u = editable_utterance(store, utt_id)?;
    let clean = text.trim();
    if clean.is_empty() {
        return Err(HistoryError::Invalid("empty_text"));
    }
    if clean.chars().count() > MAX_EDIT_CHARS {
        return Err(HistoryError::Invalid("too_long"));
    }
    let mut op_id = 0;
    if u.translated.as_deref() != Some(clean) {
        let old = u.translated.clone().unwrap_or_default();
        store.edit_utterance(utt_id, EditField::Translated, clean, now)?;
        op_id = log.push(u.session_id, vec![(utt_id, old)]);
    }
    Ok(translation_edit_receipt(store, u.session_id, utt_id, op_id))
}

/// 替换参数校验（预览与执行同一口径）：原词/新词空白、原词=新词。
fn validate_replace_args(from: &str, to: &str) -> Res<()> {
    if from.trim().is_empty() || to.trim().is_empty() {
        return Err(HistoryError::Invalid("empty_text"));
    }
    if from == to {
        return Err(HistoryError::Invalid("same_text"));
    }
    Ok(())
}

/// 本场可替换的句子与新旧值：预览与执行共用同一份计划，命中数不会两处漂移。
/// 与 [`editable_utterance`] 同口径（记录中整场先拒绝；取消/撤回/未定稿的句子不进计划），
/// 只比当前译文、字面子串、区分大小写。返回 `(句 id, 操作前译文, 替换后译文)`。
fn replace_plan(
    store: &dyn Store,
    session_id: i64,
    from: &str,
    to: &str,
) -> Res<Vec<(i64, String, String)>> {
    let s = store.get_session(session_id)?;
    if s.status == SessionStatus::Running {
        return Err(HistoryError::Invalid("running"));
    }
    let mut plan = Vec::new();
    for u in store.list_utterances(session_id) {
        if u.cancelled || u.undone {
            continue;
        }
        if u.asr_status != Stage::Done || u.tr_status == Stage::Pending {
            continue;
        }
        let Some(old) = u.translated.as_deref() else {
            continue;
        };
        if !old.contains(from) {
            continue;
        }
        let new = old.replace(from, to);
        if new == old {
            continue;
        }
        plan.push((u.id, old.to_string(), new));
    }
    Ok(plan)
}

/// 本场同词替换预览（ADR-0021，票 13）：返回会被改动的**句子数**（不是出现次数）。
/// 只统计当前译文含 `from` 且可编辑的句子；不写库、不产生撤销号。
pub fn replace_preview(store: &dyn Store, session_id: i64, from: &str, to: &str) -> Res<u32> {
    validate_replace_args(from, to)?;
    let plan = replace_plan(store, session_id, from, to)?;
    Ok(u32::try_from(plan.len()).unwrap_or(u32::MAX))
}

/// 本场同词替换（ADR-0021，票 13）：逐句把当前译文里的所有 `from` 换成 `to`，整批单事务、
/// 共享一个 `ts`，每句按 [`edit_translation_line`] 同口径留痕；一次替换 = 一个撤销号。
/// 任一句结果超过 [`MAX_EDIT_CHARS`] → 整批不写；命中 0 句 → `no_hits`（不写库、不产生 op）。
pub fn replace_all(
    store: &mut dyn Store,
    log: &HistoryEditLog,
    session_id: i64,
    from: &str,
    to: &str,
    now: i64,
) -> Res<ReplaceReceipt> {
    validate_replace_args(from, to)?;
    let plan = replace_plan(store, session_id, from, to)?;
    if plan.is_empty() {
        return Err(HistoryError::Invalid("no_hits"));
    }
    if plan
        .iter()
        .any(|(_, _, new)| new.chars().count() > MAX_EDIT_CHARS)
    {
        return Err(HistoryError::Invalid("too_long"));
    }
    let edits: Vec<(i64, String)> = plan.iter().map(|(id, _, new)| (*id, new.clone())).collect();
    store.edit_translations_batch(&edits, now)?;
    let changes: Vec<EditChange> = plan.into_iter().map(|(id, old, _)| (id, old)).collect();
    let hits = u32::try_from(changes.len()).unwrap_or(u32::MAX);
    let op_id = log.push(session_id, changes);
    Ok(ReplaceReceipt {
        op_id,
        hits,
        session_id,
    })
}

/// 撤销一次历史译文编辑（ADR-0021，票 12）：把受影响句恢复为操作前的译文，恢复同样追加留痕/// （`edited` 保持 1，`original_translated` 仍是首条 `old_value`）。同一 op 不可撤销两次
/// （`not_found:history_op`）；句子已不可编辑时按编辑规则报错并保留 op；句子/场次已不存在时丢掉 op。
/// 时间戳由调用方给（同一 op 的恢复共用一个 `now`）。
pub fn history_undo(store: &mut dyn Store, log: &HistoryEditLog, op_id: u32, now: i64) -> Res<()> {
    let Some((session_id, changes)) = log.take(op_id) else {
        return Err(HistoryError::NotFound("history_op"));
    };
    // 先校验全部受影响句仍可编辑，避免改到一半留下不一致。
    for (utt_id, _) in &changes {
        if let Err(e) = editable_utterance(store, *utt_id) {
            // 句子/场次已不存在 → op 作废；暂时不可编辑 → 放回供重试。
            if !matches!(e, HistoryError::NotFound(_)) {
                log.put_back(op_id, session_id, changes.clone());
            }
            return Err(e);
        }
    }
    for (utt_id, old) in &changes {
        if let Err(e) = store.edit_utterance(*utt_id, EditField::Translated, old, now) {
            log.put_back(op_id, session_id, changes.clone());
            return Err(e.into());
        }
    }
    Ok(())
}

/// 编辑回执：撤销号 + 当前译文 + 原译文（首条旧值，空旧值按“原本没有译文”记 `None`）+ 最近编辑时间。
fn translation_edit_receipt(
    store: &dyn Store,
    session_id: i64,
    utt_id: i64,
    op_id: u32,
) -> TranslationEditReceipt {
    let mut original: Option<String> = None;
    let mut edited_at: Option<i64> = None;
    let mut seen = false;
    for e in store
        .list_translation_edits(session_id)
        .into_iter()
        .filter(|e| e.utterance_id == utt_id)
    {
        if !seen {
            original = Some(e.old_value).filter(|t| !t.is_empty());
            seen = true;
        }
        edited_at = Some(e.ts);
    }
    TranslationEditReceipt {
        op_id,
        utterance_id: utt_id,
        translated: store
            .get_utterance(utt_id)
            .ok()
            .and_then(|u| u.translated)
            .unwrap_or_default(),
        original_translated: original,
        edited_at,
    }
}

/// 该场是不是仍在进行（运行中的会话不开放说话人/纪要的编辑与删除以外的写操作时可据此判断）。
pub fn is_running(store: &dyn Store, session_id: i64) -> bool {
    store
        .get_session(session_id)
        .is_ok_and(|s| s.status == SessionStatus::Running)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ptt_store::{EditField, MemoryStore, NewSession, NewUtterance, Tier};

    fn sess(s: &mut MemoryStore) -> i64 {
        s.create_session(NewSession {
            started_at: 1000,
            preset: "careful".into(),
            tier: Tier::B,
            peer_lang: "en".into(),
            my_lang: "zh".into(),
            title: Some("周会".into()),
            no_save: false,
        })
        .unwrap()
    }

    fn utt(s: &mut MemoryStore, sid: i64, sp: Option<i64>, raw: &str, ts: i64) -> i64 {
        let mut n = NewUtterance::new(sid, ChainKind::Listen, raw, ts);
        n.speaker_id = sp;
        s.add_utterance(n).unwrap()
    }

    fn two_speakers() -> (MemoryStore, i64, i64, i64, Vec<i64>) {
        let mut s = MemoryStore::new();
        let a = sess(&mut s);
        let s0 = s.upsert_speaker(a, "spk0").unwrap();
        let s1 = s.upsert_speaker(a, "spk1").unwrap();
        let ids = vec![
            utt(&mut s, a, Some(s0), "hello", 1),
            utt(&mut s, a, Some(s1), "hi", 2),
            utt(&mut s, a, Some(s1), "ok", 3),
        ];
        (s, a, s0, s1, ids)
    }

    #[test]
    fn session_detail_keeps_per_line_scheme_and_counts_mixed_source() {
        let mut s = MemoryStore::new();
        let a = sess(&mut s);
        utt(&mut s, a, None, "本地一", 1);
        let mut cloud = NewUtterance::new(a, ChainKind::Listen, "云端一", 2);
        cloud.source = ptt_store::SourceTag::cloud("gemini", Some("translate".into()));
        s.add_utterance(cloud).unwrap();
        utt(&mut s, a, None, "回本地", 3);
        let d = session_detail(&s, a).unwrap();
        let schemes: Vec<&str> = d.lines.iter().map(|l| l.scheme.as_str()).collect();
        assert_eq!(
            schemes,
            vec!["local", "cloud", "local"],
            "混源不按会话取众数"
        );
        assert_eq!(
            (d.lines[1].provider.as_deref(), d.lines[1].mode.as_deref()),
            (Some("gemini"), Some("translate"))
        );
        assert_eq!(
            (d.lines[0].provider.as_deref(), d.lines[0].mode.as_deref()),
            (None, None)
        );
        assert_eq!((d.session.local_count, d.session.cloud_count), (2, 1));
        let list = session_summaries(&s, None, None);
        assert_eq!((list[0].local_count, list[0].cloud_count), (2, 1));
    }

    #[test]
    fn session_detail_has_lines_and_speakers() {
        let (s, a, s0, _, _) = two_speakers();
        let d = session_detail(&s, a).unwrap();
        assert_eq!((d.lines.len(), d.speakers.len()), (3, 2));
        assert_eq!(d.session.utt_count, 3);
        assert_eq!(d.lines[0].speaker_id, Some(s0));
        assert_eq!(
            session_detail(&s, 999).unwrap_err(),
            HistoryError::NotFound("session")
        );
    }

    #[test]
    fn summary_carries_status_end_reason_and_last_alive() {
        let (mut s, a, _, _, _) = two_speakers();
        s.heartbeat(a, 1500).unwrap();
        let list = session_summaries(&s, None, None);
        assert_eq!(
            (
                list[0].status.as_str(),
                list[0].ended_reason.as_deref(),
                list[0].last_alive_at
            ),
            ("running", None, Some(1500)),
            "记录中：没有结束原因，最后记录时间来自心跳"
        );
        s.set_end_reason(a, ptt_store::EndReason::Sleep).unwrap();
        s.end_session(a, 2000).unwrap();
        let d = session_detail(&s, a).unwrap();
        assert_eq!(
            (
                d.session.status.as_str(),
                d.session.ended_reason.as_deref(),
                d.session.ended_at
            ),
            ("ended", Some("sleep"), Some(2000))
        );
        let list = session_summaries(&s, None, None);
        assert_eq!(
            (list[0].ended_reason.as_deref(), list[0].last_alive_at),
            (Some("sleep"), Some(1500)),
            "收尾不改写最后记录时间"
        );
    }

    #[test]
    fn interrupted_session_reports_no_end_at_and_last_alive() {
        let (mut s, a, _, _, _) = two_speakers();
        s.heartbeat(a, 1800).unwrap();
        assert_eq!(s.mark_interrupted(9000, None), vec![a]);
        let d = session_detail(&s, a).unwrap();
        assert_eq!(
            (d.session.status.as_str(), d.session.ended_at),
            ("interrupted", None),
            "异常中断没有结束时刻，只有最后记录时间"
        );
        assert_eq!(d.session.last_alive_at, Some(1800));
        assert_eq!(d.session.ended_reason, None, "中断原因不猜");
        assert_eq!(
            d.session.abnormal,
            Some(AbnormalIntervalDto {
                from: 1800,
                to: Some(9000)
            }),
            "N-701：异常区间 = [最后心跳, 判定中断的当下]"
        );
    }

    #[test]
    fn list_interruptions_covers_sleep_send_failed_and_abnormal() {
        let mut s = MemoryStore::new();
        // 场 A：一句发言发送失败，正常结束。
        let a = sess(&mut s);
        let mut failed = NewUtterance::new(a, ChainKind::Speak, "没送出去", 40);
        failed.send_failed = true;
        let u = s.add_utterance(failed).unwrap();
        s.end_session(a, 1100).unwrap();
        // 场 B：休眠自动停。
        let b = sess(&mut s);
        s.set_end_reason(b, EndReason::Sleep).unwrap();
        s.end_session(b, 2000).unwrap();
        // 场 C：心跳后异常中断。
        let c = sess(&mut s);
        s.heartbeat(c, 5000).unwrap();
        assert_eq!(s.mark_interrupted(65_001, Some(60_000)), vec![c]);

        let list = list_interruptions(&s, None);
        let kinds: Vec<&str> = list.iter().map(|i| i.kind.as_str()).collect();
        assert_eq!(
            kinds,
            vec!["send_failed", "sleep", "abnormal"],
            "按发生时刻升序"
        );
        assert_eq!(
            (
                list[0].session_id,
                list[0].utterance_id,
                list[0].text.as_deref()
            ),
            (a, Some(u), Some("没送出去"))
        );
        assert_eq!(
            (list[2].from, list[2].to, list[2].at),
            (Some(5000), Some(65_001), 65_001)
        );

        let only_a = list_interruptions(&s, Some(a));
        assert_eq!(only_a.len(), 1);
        assert_eq!(only_a[0].kind, "send_failed");
    }

    #[test]
    fn search_joins_session_title_and_clamps_inputs() {
        let (s, a, _, _, _) = two_speakers();
        let r = search(&s, "hello", 10);
        assert_eq!(r.len(), 1);
        assert_eq!(
            (r[0].session_id, r[0].session_title.as_deref()),
            (a, Some("周会"))
        );
        assert!(search(&s, "   ", 10).is_empty());
        assert_eq!(search(&s, "h", 0).len(), 1, "limit 至少 1；单字词也能搜");
        assert_eq!(search(&s, "h", 10).len(), 2);
        let long = "x".repeat(10_000);
        assert!(search(&s, &long, 10).is_empty());
    }

    #[test]
    fn search_includes_summary_with_kind_and_snippet() {
        let (mut s, a, _, _, _) = two_speakers();
        s.set_session_summary(a, "本场结论：下周发布产品", "DeepSeek", "v1", 9, &[])
            .unwrap();
        let r = search(&s, "产品", 10);
        assert_eq!(r.len(), 1, "总结正文进入检索范围");
        assert_eq!(r[0].kind, "summary");
        assert_eq!(r[0].utterance_id, None);
        assert_eq!(r[0].session_id, a);
        assert!(r[0].text.as_deref().unwrap().contains("产品"));
        assert_eq!(r[0].ts, 9);
    }

    #[test]
    fn rename_undo_restores_previous_name() {
        let (mut s, a, s0, _, _) = two_speakers();
        ended(&mut s, a);
        let log = BackfillLog;
        let r1 = rename_speaker(&mut s, &log, s0, Some("  王  经理 ")).unwrap();
        assert_eq!((r1.op.as_str(), r1.updated_count), ("rename", 1));
        assert_eq!(
            s.get_speaker(s0).unwrap().display_name.as_deref(),
            Some("王 经理")
        );
        let r2 = rename_speaker(&mut s, &log, s0, None).unwrap();
        assert_eq!(s.get_speaker(s0).unwrap().display_name, None);
        assert_ne!(r1.op_id, r2.op_id);
        backfill_undo(&mut s, &log, r2.op_id).unwrap();
        assert_eq!(
            s.get_speaker(s0).unwrap().display_name.as_deref(),
            Some("王 经理")
        );
        backfill_undo(&mut s, &log, r1.op_id).unwrap();
        assert_eq!(s.get_speaker(s0).unwrap().display_name, None);
        assert_eq!(
            backfill_undo(&mut s, &log, r1.op_id).unwrap_err(),
            HistoryError::NotFound("backfill_op"),
            "同一个 op 不能撤销两次"
        );
    }

    #[test]
    fn rename_rejects_unknown_too_long_and_merged() {
        let (mut s, a, s0, s1, _) = two_speakers();
        ended(&mut s, a);
        let unk = s.upsert_speaker(a, "unknown").unwrap();
        let log = BackfillLog;
        assert_eq!(
            rename_speaker(&mut s, &log, unk, Some("x")).unwrap_err(),
            HistoryError::Invalid("not_renamable")
        );
        let long = "名".repeat(MAX_NAME_CHARS + 1);
        assert_eq!(
            rename_speaker(&mut s, &log, s0, Some(&long)).unwrap_err(),
            HistoryError::Invalid("too_long")
        );
        merge_speakers(&mut s, &log, s1, s0).unwrap();
        assert_eq!(
            rename_speaker(&mut s, &log, s1, Some("x")).unwrap_err(),
            HistoryError::Invalid("merged")
        );
    }

    #[test]
    fn merge_counts_and_undo_unmerges() {
        let (mut s, a, s0, s1, _) = two_speakers();
        ended(&mut s, a);
        let me = s.upsert_speaker(a, "me").unwrap();
        let log = BackfillLog;
        let r = merge_speakers(&mut s, &log, s1, s0).unwrap();
        assert_eq!(
            (r.op.as_str(), r.updated_count, r.session_id),
            ("merge", 2, a)
        );
        assert_eq!(s.get_speaker(s1).unwrap().merged_into, Some(s0));
        backfill_undo(&mut s, &log, r.op_id).unwrap();
        assert_eq!(s.get_speaker(s1).unwrap().merged_into, None);
        assert_eq!(
            merge_speakers(&mut s, &log, me, s0).unwrap_err(),
            HistoryError::Invalid("not_mergeable")
        );
        assert_eq!(
            merge_speakers(&mut s, &log, s0, s0)
                .unwrap_err()
                .to_string(),
            "store error",
            "自指由库约束拒绝"
        );
    }

    #[test]
    fn reassign_one_and_all_same_with_undo() {
        let (mut s, a, s0, s1, ids) = two_speakers();
        ended(&mut s, a);
        let log = BackfillLog;
        let r = reassign(&mut s, &log, &[ids[1]], s0, ReassignScope::One).unwrap();
        assert_eq!((r.op.as_str(), r.updated_count), ("reassign", 1));
        assert_eq!(s.get_utterance(ids[1]).unwrap().speaker_id, Some(s0));
        assert_eq!(s.get_utterance(ids[2]).unwrap().speaker_id, Some(s1));
        backfill_undo(&mut s, &log, r.op_id).unwrap();
        assert_eq!(s.get_utterance(ids[1]).unwrap().speaker_id, Some(s1));
        // all_same：第 2、3 句同属 spk1，一并改给 spk0
        let r = reassign(&mut s, &log, &[ids[1]], s0, ReassignScope::AllSame).unwrap();
        assert_eq!(r.updated_count, 2);
        assert!([ids[1], ids[2]]
            .iter()
            .all(|i| s.get_utterance(*i).unwrap().speaker_id == Some(s0)));
        backfill_undo(&mut s, &log, r.op_id).unwrap();
        assert_eq!(s.get_utterance(ids[2]).unwrap().speaker_id, Some(s1));
        // 没有变化也不是错：0 条，且仍给出可撤销的回执
        let r = reassign(&mut s, &log, &[ids[0]], s0, ReassignScope::One).unwrap();
        assert_eq!(r.updated_count, 0);
    }

    #[test]
    fn speaker_mutations_reject_running_session_and_leave_no_log() {
        let (mut s, a, s0, s1, ids) = two_speakers();
        let log = BackfillLog;
        // 四个入口同一口径：进行中的会话一律拒绝，且不留半条日志/半截数据。
        assert_eq!(
            rename_speaker(&mut s, &log, s0, Some("甲")).unwrap_err(),
            HistoryError::Invalid("running")
        );
        assert_eq!(
            merge_speakers(&mut s, &log, s1, s0).unwrap_err(),
            HistoryError::Invalid("running")
        );
        assert_eq!(
            reassign(&mut s, &log, &[ids[1]], s0, ReassignScope::One).unwrap_err(),
            HistoryError::Invalid("running")
        );
        assert_eq!(
            split_speaker(&mut s, &log, &[ids[2]], None).unwrap_err(),
            HistoryError::Invalid("running")
        );
        assert_eq!(s.backfill_count(), 0, "被拒不留可撤销记录");
        assert_eq!(s.get_speaker(s0).unwrap().display_name, None);
        assert_eq!(s.get_speaker(s1).unwrap().merged_into, None);
        assert_eq!(s.get_utterance(ids[1]).unwrap().speaker_id, Some(s1));
        assert_eq!(s.list_speakers(a).len(), 2, "没有新说话人冒出来");

        // 停止记录后同一组操作都成功。
        ended(&mut s, a);
        rename_speaker(&mut s, &log, s0, Some("甲")).unwrap();
        merge_speakers(&mut s, &log, s1, s0).unwrap();
        reassign(&mut s, &log, &[ids[1]], s0, ReassignScope::One).unwrap();
        split_speaker(&mut s, &log, &[ids[2]], None).unwrap();
        assert_eq!(s.backfill_count(), 4, "四个入口各留一条可撤销记录");
    }

    #[test]
    fn reassign_rejects_cross_session_and_empty() {
        let (mut s, _, s0, _, ids) = two_speakers();
        let b = sess(&mut s);
        let sb = s.upsert_speaker(b, "spk0").unwrap();
        let log = BackfillLog;
        assert_eq!(
            reassign(&mut s, &log, &[ids[0]], sb, ReassignScope::One).unwrap_err(),
            HistoryError::Invalid("session_mismatch")
        );
        assert_eq!(
            reassign(&mut s, &log, &[], s0, ReassignScope::One).unwrap_err(),
            HistoryError::Invalid("empty")
        );
    }

    #[test]
    fn undo_ops_out_of_order_and_forget_session() {
        let (mut s, a, s0, _, _) = two_speakers();
        ended(&mut s, a);
        let log = BackfillLog;
        let r1 = rename_speaker(&mut s, &log, s0, Some("甲")).unwrap();
        let r2 = rename_speaker(&mut s, &log, s0, Some("乙")).unwrap();
        // 先撤销较早的一条：恢复到它之前的名字
        backfill_undo(&mut s, &log, r1.op_id).unwrap();
        assert_eq!(s.get_speaker(s0).unwrap().display_name, None);
        log.forget_session(&mut s, a).unwrap();
        assert_eq!(
            backfill_undo(&mut s, &log, r2.op_id).unwrap_err(),
            HistoryError::NotFound("backfill_op")
        );
    }

    fn with_minutes() -> (MemoryStore, i64, Vec<i64>) {
        let mut s = MemoryStore::new();
        let a = sess(&mut s);
        let m = s.ensure_minutes(a, 5).unwrap();
        let w = |k: ItemKind, t: &str| ptt_store::ItemWrite {
            kind: k,
            text: t.into(),
            state: ItemState::Open,
            last_ref_round: 1,
            src_utt_ids: vec![1],
        };
        let ids = vec![
            s.insert_item(m, &w(ItemKind::Todo, "发周报")).unwrap(),
            s.insert_item(m, &w(ItemKind::Todo, "订会议室")).unwrap(),
            s.insert_item(m, &w(ItemKind::Decision, "下周上线"))
                .unwrap(),
        ];
        (s, a, ids)
    }

    #[test]
    fn minutes_view_orders_pinned_first_and_export_matches_engine() {
        let (mut s, a, ids) = with_minutes();
        pin_item(&mut s, ids[1], true).unwrap();
        let v = minutes_view(&s, a, true, false, 0).unwrap();
        assert_eq!(v.items[0].id, ids[1]);
        assert!(v.items[0].pinned);
        assert_eq!(v.items.len(), 3);
        let md = export_minutes(&s, a, MinutesFormat::Md).unwrap();
        // SPEC-MT-02：导出首行用会话标题（无标题时才回落「会议纪要」）。
        assert!(md.starts_with("# 周会"));
        let todo_at = |t: &str| md.find(t).unwrap();
        assert!(todo_at("订会议室") < todo_at("发周报"), "置顶在组内靠前");
        let txt = export_minutes(&s, a, MinutesFormat::Txt).unwrap();
        assert!(txt.starts_with("周会") && txt.contains("【待办】"));
    }

    #[test]
    fn minutes_view_carries_earliest_source_time_and_speaker() {
        let (mut s, a, s0, _, ids) = two_speakers();
        let m = s.ensure_minutes(a, 5).unwrap();
        let item = s
            .insert_item(
                m,
                &ptt_store::ItemWrite {
                    kind: ItemKind::Point,
                    text: "先说 hello".into(),
                    state: ItemState::Open,
                    last_ref_round: 1,
                    // 乱序给出：最早的是 ids[0]（ts=1）
                    src_utt_ids: vec![ids[2], ids[0]],
                },
            )
            .unwrap();
        let v = minutes_view(&s, a, true, true, 0).unwrap();
        let it = v.items.iter().find(|i| i.id == item).unwrap();
        assert_eq!(it.at_ms, Some(1), "取最早来源句的 ts");
        assert_eq!(it.speaker_id, Some(s0), "取最早来源句的说话人");
        assert_eq!(it.src_seg_ids, vec![ids[2], ids[0]]);
    }

    #[test]
    fn minutes_view_without_minutes_is_empty_not_error() {
        let (s, a, _, _, _) = two_speakers();
        let v = minutes_view(&s, a, false, false, 0).unwrap();
        assert!(v.items.is_empty());
        assert_eq!(
            minutes_view(&s, 404, true, false, 0).unwrap_err(),
            HistoryError::NotFound("session")
        );
        assert!(export_minutes(&s, a, MinutesFormat::Md)
            .unwrap()
            .contains("暂无条目"));
    }

    #[test]
    fn minutes_view_reads_topics_tolerantly() {
        // 没有纪要行 / 旧数据 `[]` / 坏 JSON 都按“无话题”，并且不影响条目。
        let (s, a, _) = with_minutes();
        let v = minutes_view(&s, a, true, true, 0).unwrap();
        assert!(v.topics.is_empty());
        assert_eq!(topic_dtos("[]"), Vec::new());
        assert_eq!(topic_dtos("不是 JSON"), Vec::new());
        assert_eq!(topic_dtos(r#"{"id":1}"#), Vec::new(), "整体不是数组");
        // 单个元素不合法只丢该条；缺可选字段按 P0a 缺省值补齐。
        let raw = r#"[
            {"id":1,"title":"预算评审","status":"current","summary":"","item_ids":[],"started_at":70,"user_edited":false},
            {"id":2,"title":"  ","status":"current"},
            {"id":3,"title":"缺状态"},
            {"title":"缺 id","status":"current"},
            "不是对象"
        ]"#;
        let t = topic_dtos(raw);
        assert_eq!(t.len(), 1, "只留下合法的一条");
        assert_eq!(t[0].title, "预算评审");
        assert_eq!(t[0].started_at, 70);
        let min = topic_dtos(r#"[{"id":1,"title":"预算评审","status":"current"}]"#);
        assert_eq!(
            (
                min[0].summary.clone(),
                min[0].item_ids.clone(),
                min[0].started_at,
                min[0].user_edited
            ),
            (String::new(), vec![], 0, false),
            "缺的字段按 P0a 缺省值补齐"
        );
    }

    #[test]
    fn edit_and_delete_item_rules() {
        let (mut s, a, ids) = with_minutes();
        edit_item(&mut s, ids[0], "  发周报\n给王经理 ").unwrap();
        let v = minutes_view(&s, a, true, false, 0).unwrap();
        let it = v.items.iter().find(|i| i.id == ids[0]).unwrap();
        assert_eq!(it.text, "发周报 给王经理");
        assert!(it.user_edited);
        assert_eq!(
            edit_item(&mut s, ids[0], "   ").unwrap_err(),
            HistoryError::Invalid("empty_text")
        );
        let long = "长".repeat(500);
        edit_item(&mut s, ids[1], &long).unwrap();
        assert_eq!(s.get_item(ids[1]).unwrap().text.chars().count(), 200);
        delete_item(&mut s, ids[2]).unwrap();
        assert_eq!(minutes_view(&s, a, true, false, 0).unwrap().items.len(), 2);
        assert_eq!(
            delete_item(&mut s, ids[2]).unwrap_err(),
            HistoryError::NotFound("minutes_item")
        );
    }

    fn ended(s: &mut MemoryStore, a: i64) {
        s.end_session(a, 5000).unwrap();
    }

    #[test]
    fn split_moves_chosen_lines_to_a_new_speaker_and_undo_restores() {
        let (mut s, a, s0, s1, ids) = two_speakers();
        ended(&mut s, a);
        let log = BackfillLog;
        let r = split_speaker(&mut s, &log, &[ids[2]], Some("  小  李 ")).unwrap();
        assert_eq!((r.op.as_str(), r.updated_count), ("split", 1));
        assert_eq!(r.new_label.as_deref(), Some("spk2"), "下一个未占用的 spkN");
        let new_id = r.new_speaker_id.unwrap();
        assert!(new_id != s0 && new_id != s1);
        assert_eq!(s.get_utterance(ids[2]).unwrap().speaker_id, Some(new_id));
        assert_eq!(
            s.get_utterance(ids[1]).unwrap().speaker_id,
            Some(s1),
            "其它句不动"
        );
        assert_eq!(
            s.get_speaker(new_id).unwrap().display_name.as_deref(),
            Some("小 李")
        );
        backfill_undo(&mut s, &log, r.op_id).unwrap();
        assert_eq!(s.get_utterance(ids[2]).unwrap().speaker_id, Some(s1));
        assert_eq!(s.get_speaker(new_id).unwrap().display_name, None);
        let v = speakers_view(&s, a).unwrap();
        assert!(
            v.speakers.iter().all(|x| x.id != new_id),
            "撤销后留下的空行不再列出"
        );
        // 再拆一次：复用同一个标签（空行还在，upsert 命中同一行）
        let r2 = split_speaker(&mut s, &log, &[ids[2]], None).unwrap();
        assert_eq!(r2.new_label.as_deref(), Some("spk2"));
    }

    #[test]
    fn split_rejects_running_session_me_unknown_speak_and_bad_input() {
        let (mut s, a, _, s1, ids) = two_speakers();
        let log = BackfillLog;
        assert_eq!(
            split_speaker(&mut s, &log, &[ids[2]], None).unwrap_err(),
            HistoryError::Invalid("running"),
            "进行中的会话不开放拆分"
        );
        ended(&mut s, a);
        assert_eq!(
            split_speaker(&mut s, &log, &[], None).unwrap_err(),
            HistoryError::Invalid("empty")
        );
        let long = "名".repeat(MAX_NAME_CHARS + 1);
        assert_eq!(
            split_speaker(&mut s, &log, &[ids[2]], Some(&long)).unwrap_err(),
            HistoryError::Invalid("too_long")
        );
        let me = s.upsert_speaker(a, "me").unwrap();
        let mine = utt(&mut s, a, Some(me), "我说的", 7);
        assert_eq!(
            split_speaker(&mut s, &log, &[mine], None).unwrap_err(),
            HistoryError::Invalid("not_splittable")
        );
        let spoken = s
            .add_utterance(NewUtterance::new(a, ChainKind::Speak, "译音", 8))
            .unwrap();
        assert_eq!(
            split_speaker(&mut s, &log, &[spoken], None).unwrap_err(),
            HistoryError::Invalid("not_splittable")
        );
        // 失败不留半截：没有新说话人冒出来
        assert_eq!(
            s.list_speakers(a).iter().filter(|x| x.id != s1).count(),
            3 - 1
        );
    }

    #[test]
    fn edit_translation_writes_history_and_validates() {
        let (mut s, a, _, _, ids) = two_speakers();
        s.set_translation(ids[0], "你好", "t", "m", None).unwrap();
        let raw = edit_translation(&mut s, ids[0], "  您好  ", 9).unwrap();
        assert_eq!(raw.as_deref(), Some("hello"), "返回原文供同步翻译上下文");
        let u = s.get_utterance(ids[0]).unwrap();
        assert_eq!(u.translated.as_deref(), Some("您好"));
        assert!(u.edited);
        let e = s.list_edits(ids[0]);
        assert_eq!(
            (e.len(), e[0].old_value.as_str(), e[0].new_value.as_str()),
            (1, "你好", "您好")
        );
        assert_eq!(
            edit_translation(&mut s, ids[0], "您好", 10).unwrap(),
            None,
            "没变不再写"
        );
        assert_eq!(s.list_edits(ids[0]).len(), 1);
        assert_eq!(
            edit_translation(&mut s, ids[0], "  ", 11).unwrap_err(),
            HistoryError::Invalid("empty_text")
        );
        let long = "长".repeat(MAX_EDIT_CHARS + 1);
        assert_eq!(
            edit_translation(&mut s, ids[0], &long, 12).unwrap_err(),
            HistoryError::Invalid("too_long")
        );
        let spoken = s
            .add_utterance(NewUtterance::new(a, ChainKind::Speak, "我说", 13))
            .unwrap();
        assert_eq!(
            edit_translation(&mut s, spoken, "x", 14).unwrap_err(),
            HistoryError::Invalid("not_listen")
        );
    }

    #[test]
    fn replace_all_counts_sentences_writes_one_batch_and_undoes() {
        let (mut s, a, _, _, ids) = two_speakers();
        s.set_translation(ids[0], "你好木娜，木娜你好", "t", "m", None)
            .unwrap();
        s.set_translation(ids[1], "木娜说你好", "t", "m", None)
            .unwrap();
        s.set_translation(ids[2], "无关的话", "t", "m", None)
            .unwrap();
        // 取消 / 未定稿 / 没译文：都不进计划，不阻塞整批。
        let cancelled = utt(&mut s, a, None, "木娜取消", 4);
        s.set_translation(cancelled, "木娜取消", "t", "m", None)
            .unwrap();
        s.set_cancelled(cancelled).unwrap();
        let pending = utt(&mut s, a, None, "木娜待定", 5);
        s.set_translation(pending, "木娜待定", "t", "m", None)
            .unwrap();
        s.set_tr_status(pending, Stage::Pending).unwrap();
        let blank = utt(&mut s, a, None, "never translated", 6);

        // 记录中整场拒绝（预览与执行同口径）。
        let log = HistoryEditLog::default();
        assert_eq!(
            replace_preview(&s, a, "木娜", "穆娜"),
            Err(HistoryError::Invalid("running"))
        );
        assert_eq!(
            replace_all(&mut s, &log, a, "木娜", "穆娜", 7_000),
            Err(HistoryError::Invalid("running"))
        );
        s.end_session(a, 8_000).unwrap();

        // 参数口径：空白 / 原词=新词。
        assert_eq!(
            replace_preview(&s, a, "  ", "穆娜"),
            Err(HistoryError::Invalid("empty_text"))
        );
        assert_eq!(
            replace_preview(&s, a, "木娜", " "),
            Err(HistoryError::Invalid("empty_text"))
        );
        assert_eq!(
            replace_preview(&s, a, "木娜", "木娜"),
            Err(HistoryError::Invalid("same_text"))
        );
        assert_eq!(
            replace_preview(&s, 99_999, "木娜", "穆娜"),
            Err(HistoryError::NotFound("session"))
        );

        // 命中数是**句子数**（第一句出现两次仍只算一句）；取消/未定稿/没译文不计。
        assert_eq!(replace_preview(&s, a, "木娜", "穆娜").unwrap(), 2);

        // 区分大小写（与契约一致），拉丁词不会误命中。
        assert_eq!(replace_preview(&s, a, "muna", "Muna").unwrap(), 0);

        // 执行：整批一个撤销号，共享 ts，逐句留痕，原文不动。
        let r = replace_all(&mut s, &log, a, "木娜", "穆娜", 9_000).unwrap();
        assert!(r.op_id > 0);
        assert_eq!((r.hits, r.session_id), (2, a));
        let u0 = s.get_utterance(ids[0]).unwrap();
        assert_eq!(u0.translated.as_deref(), Some("你好穆娜，穆娜你好"));
        assert_eq!(u0.raw, "hello", "原文不改");
        assert!(u0.edited);
        assert_eq!(
            s.get_utterance(ids[1]).unwrap().translated.as_deref(),
            Some("穆娜说你好")
        );
        assert_eq!(
            s.get_utterance(ids[2]).unwrap().translated.as_deref(),
            Some("无关的话"),
            "无命中的句不动"
        );
        assert_eq!(
            s.get_utterance(cancelled).unwrap().translated.as_deref(),
            Some("木娜取消"),
            "取消句不改"
        );
        assert_eq!(
            s.get_utterance(pending).unwrap().translated.as_deref(),
            Some("木娜待定"),
            "未定稿句不改"
        );
        assert_eq!(s.get_utterance(blank).unwrap().translated, None);
        for id in [ids[0], ids[1]] {
            let e = s.list_edits(id);
            assert_eq!(e.len(), 1);
            assert_eq!((e[0].field, e[0].ts), (EditField::Translated, 9_000));
        }
        assert_eq!(s.list_edits(ids[0])[0].old_value, "你好木娜，木娜你好");

        // 同源：历史读取与总结输入都读替换后的译文。
        let d = session_detail(&s, a).unwrap();
        assert_eq!(
            d.lines
                .iter()
                .find(|l| l.id == ids[0])
                .unwrap()
                .translated
                .as_deref(),
            Some("你好穆娜，穆娜你好")
        );
        let fed = summary_input(&s, a).unwrap();
        assert_eq!(
            fed.iter().find(|l| l.id == ids[0]).unwrap().text,
            "你好穆娜，穆娜你好"
        );

        // 撤销：整批恢复，一次撤销只对一份 op 生效。
        history_undo(&mut s, &log, r.op_id, 9_500).unwrap();
        assert_eq!(
            s.get_utterance(ids[0]).unwrap().translated.as_deref(),
            Some("你好木娜，木娜你好")
        );
        assert_eq!(
            s.get_utterance(ids[1]).unwrap().translated.as_deref(),
            Some("木娜说你好")
        );
        assert!(s.get_utterance(ids[0]).unwrap().edited, "撤销也留痕");
        assert_eq!(
            history_undo(&mut s, &log, r.op_id, 9_600),
            Err(HistoryError::NotFound("history_op"))
        );

        // 0 命中：不写库、不产生 op；整批长度校验失败也整批不写。
        let edits_before = s.list_translation_edits(a).len();
        assert_eq!(
            replace_all(&mut s, &log, a, "伽马", "Gamma", 10_000),
            Err(HistoryError::Invalid("no_hits"))
        );
        assert_eq!(s.list_translation_edits(a).len(), edits_before);
        let huge = "长".repeat(MAX_EDIT_CHARS);
        assert_eq!(
            replace_all(&mut s, &log, a, "木娜", &huge, 10_100),
            Err(HistoryError::Invalid("too_long"))
        );
        assert_eq!(
            s.get_utterance(ids[0]).unwrap().translated.as_deref(),
            Some("你好木娜，木娜你好"),
            "超长整批不写（不是写一半）"
        );
        assert_eq!(s.list_translation_edits(a).len(), edits_before);
    }

    #[test]
    fn speakers_view_lists_only_listen_lines() {
        let (mut s, a, s0, _, _) = two_speakers();
        s.add_utterance(NewUtterance::new(a, ChainKind::Speak, "我说的", 9))
            .unwrap();
        let v = speakers_view(&s, a).unwrap();
        assert_eq!((v.speakers.len(), v.utterances.len()), (2, 3));
        assert_eq!(v.utterances[0].speaker_id, Some(s0));
    }

    #[test]
    fn summary_input_orders_lines_prefers_translation_and_rejects_edge_states() {
        let (mut s, a, _, _, ids) = two_speakers();
        assert_eq!(
            summary_input(&s, a).unwrap_err(),
            HistoryError::Invalid("running"),
            "运行中的场次不生成总结"
        );
        s.end_session(a, 10_000).unwrap();
        s.edit_utterance(ids[1], EditField::Translated, "你好", 4)
            .unwrap();
        let lines = summary_input(&s, a).unwrap();
        assert_eq!(
            lines.iter().map(|l| l.id).collect::<Vec<_>>(),
            ids,
            "按时间顺序、含全部未取消句子"
        );
        assert_eq!(lines[0].speaker, "发言人 1");
        assert_eq!(lines[1].speaker, "发言人 2");
        assert_eq!(lines[1].text, "你好", "优先译文");
        assert_eq!(lines[0].text, "hello", "没译文时用原文");
        let empty = sess(&mut s);
        s.end_session(empty, 10_000).unwrap();
        assert_eq!(
            summary_input(&s, empty).unwrap_err(),
            HistoryError::Invalid("empty")
        );
    }

    #[test]
    fn save_summary_persists_entries_and_joins_text() {
        let (mut s, a, _, _, ids) = two_speakers();
        s.end_session(a, 10_000).unwrap();
        let entries = vec![
            ptt_minutes::session_summary::Entry {
                text: "结论一".into(),
                src_utt_ids: vec![ids[0]],
            },
            ptt_minutes::session_summary::Entry {
                text: "结论二".into(),
                src_utt_ids: vec![ids[1], ids[2]],
            },
        ];
        let dto = save_summary(&mut s, a, "DeepSeek", "侧重风险", &entries, 9_000).unwrap();
        assert_eq!(dto.text, "结论一\n\n结论二");
        assert_eq!(dto.entries.len(), 2);
        let stored = s.session_summary(a).unwrap();
        assert_eq!(stored.entries.len(), 2);
        assert_eq!(stored.entries[1].src_utt_ids, vec![ids[1], ids[2]]);
        assert_eq!(stored.provider, "DeepSeek");
        assert_eq!(
            save_summary(&mut s, a, "DeepSeek", "", &[], 9_000).unwrap_err(),
            HistoryError::Invalid("empty"),
            "空总结不落库"
        );
    }

    fn speaker(id: i64, label: &str, name: Option<&str>, source: Option<&str>) -> Speaker {
        Speaker {
            id,
            session_id: 1,
            label: label.into(),
            display_name: name.map(Into::into),
            name_source: source.map(Into::into),
            merged_into: None,
        }
    }

    /// 票 26：记录/导出取名与前端 `resolveName` 同序（用户改名 > 声纹名 > 本场自动称呼），
    /// 且只有 `spkN` 才编号——云端供应商标识/空身份一律「发言人 ?」，绝不伪造「发言人 1」。
    #[test]
    fn speaker_name_uses_shared_priority_and_never_fakes_speaker_one() {
        let map: HashMap<i64, Speaker> = [
            (1, speaker(1, "spk0", Some("王经理"), Some("user"))),
            (2, speaker(2, "spk1", Some("李总"), Some("profile"))),
            (3, speaker(3, "spk2", None, None)),
            (4, speaker(4, "provider-person-7", None, None)),
        ]
        .into_iter()
        .collect();
        assert_eq!(speaker_name(&map, Some(1)), "王经理", "用户改名");
        assert_eq!(speaker_name(&map, Some(2)), "李总", "声纹名");
        assert_eq!(speaker_name(&map, Some(3)), "发言人 3", "spk 序号 + 1");
        assert_eq!(
            speaker_name(&map, Some(4)),
            "发言人 ?",
            "云端供应商标识不是 spkN，不能编号"
        );
        assert_ne!(speaker_name(&map, Some(4)), "发言人 1");
        assert_eq!(speaker_name(&map, None), "发言人 ?", "没有说话人不编号");
        assert_eq!(speaker_name(&map, Some(99)), "发言人 ?", "查不到也不编号");
    }

    /// 票 26：合并链上取最终说话人的名字；空/空白名字回落到本场自动称呼。
    #[test]
    fn speaker_name_follows_merge_chain_and_ignores_blank_names() {
        let mut merged = speaker(7, "spk7", None, None);
        merged.merged_into = Some(1);
        let mut blank = speaker(8, "spk8", Some("   "), Some("user"));
        blank.merged_into = Some(1);
        let map: HashMap<i64, Speaker> = [
            (1, speaker(1, "spk0", Some("王经理"), Some("user"))),
            (7, merged),
            (8, blank),
        ]
        .into_iter()
        .collect();
        assert_eq!(speaker_name(&map, Some(8)), "王经理", "沿合并链取名字");
        let only_blank: HashMap<i64, Speaker> = [(9, speaker(9, "spk9", Some("  "), Some("user")))]
            .into_iter()
            .collect();
        assert_eq!(
            speaker_name(&only_blank, Some(9)),
            "发言人 10",
            "空白名字不算命名"
        );
    }

    /// 票 15：回执按实际写入的表示报告；部分成功仍是成功；三个都没写进去映射 `Clipboard`；
    /// 空纪要直接拒绝且不碰剪贴板。真实平台写入见 `tests/e2e_wiring_minutes_copy.rs`。
    #[test]
    fn copy_minutes_receipt_partial_and_total_failure() {
        use ptt_platform::mock::MockClipboard;
        use ptt_store::store::MinutesCommit;
        use ptt_store::{ItemKind, NewItem};

        let mut s = MemoryStore::new();
        let sid = sess(&mut s);
        let mid = s.ensure_minutes(sid, 1).unwrap();
        s.commit_minutes_round(MinutesCommit {
            minutes_id: mid,
            new_cursor: 0,
            topics: None,
            items: vec![NewItem {
                kind: ItemKind::Point,
                text: "路线图下月定".into(),
                src_utt_ids: vec![],
            }],
            round: 1,
            now: 1,
            delete_item_ids: Vec::new(),
        })
        .unwrap();

        let clip = MockClipboard::default();
        let r = copy_minutes(&s, &clip, sid).unwrap();
        assert!(r.html && r.rtfd && r.text, "默认三种表示都成功");
        assert_eq!(clip.writes(), 1);
        let payload = clip.last_write().expect("应记录写入内容");
        assert!(payload.html.contains("路线图下月定"));
        assert_eq!(
            payload.text,
            export_minutes(&s, sid, MinutesFormat::Md).unwrap(),
            "纯文本与 minutes_export 同源"
        );

        // RTFD 生成/写入失败但 HTML/纯文本成功：整体仍成功，回执如实少一项。
        clip.set_formats(ptt_platform::ClipboardFormats {
            html: true,
            rtfd: false,
            text: true,
        });
        let r = copy_minutes(&s, &clip, sid).unwrap();
        assert!(r.html && !r.rtfd && r.text);

        // 三个表示一个都没写进去 → Clipboard（IPC 映射 copy_failed）。
        clip.set_fail(true);
        assert_eq!(copy_minutes(&s, &clip, sid), Err(HistoryError::Clipboard));

        // 空纪要：不读剪贴板也不写，直接 invalid:no_minutes。
        let empty = sess(&mut s);
        let before = clip.writes();
        assert_eq!(
            copy_minutes(&s, &clip, empty),
            Err(HistoryError::Invalid("no_minutes"))
        );
        assert_eq!(clip.writes(), before, "空纪要不得碰剪贴板");
    }

    #[test]
    fn backfill_recent_decodes_inverse_and_is_read_only() {
        let (mut s, a, s0, s1, ids) = two_speakers();
        ended(&mut s, a);
        let log = BackfillLog;
        let r1 = rename_speaker(&mut s, &log, s0, Some("王经理")).unwrap();
        let r2 = merge_speakers(&mut s, &log, s1, s0).unwrap();
        let r3 = reassign(&mut s, &log, &ids, s0, ReassignScope::AllSame).unwrap();

        let recent = backfill_recent(&s, Some(a), None);
        assert_eq!(recent.len(), 3, "默认条数内全返回");
        assert_eq!(
            recent
                .iter()
                .map(|o| match o {
                    BackfillRecentOp::Rename { op_id, .. } => *op_id,
                    BackfillRecentOp::Merge { op_id, .. } => *op_id,
                    BackfillRecentOp::Reassign { op_id, .. } => *op_id,
                    BackfillRecentOp::Split { op_id, .. } => *op_id,
                })
                .collect::<Vec<_>>(),
            vec![r3.op_id, r2.op_id, r1.op_id],
            "按 op_id 倒序（最新在前）"
        );
        assert!(matches!(
            &recent[2],
            BackfillRecentOp::Rename { speaker_id, prev: None, .. } if *speaker_id == s0
        ));
        assert!(matches!(&recent[1], BackfillRecentOp::Merge { from, .. } if *from == s1));
        assert!(matches!(&recent[0], BackfillRecentOp::Reassign { moved, .. } if moved.len() == 2));
        assert_eq!(s.backfill_count(), 3, "读取不消耗日志：仍可逐条撤销");
        // 只取一条 / 别的会话 / 夹取上限都不报错。
        assert_eq!(backfill_recent(&s, Some(a), Some(1)).len(), 1);
        assert!(backfill_recent(&s, Some(999), None).is_empty());
        assert!(
            backfill_recent(&s, Some(a), Some(0)).len() == 1,
            "limit 至少 1"
        );
    }

    #[test]
    fn backfill_recent_keeps_split_label_when_new_speaker_became_empty() {
        let (mut s, a, s0, _, ids) = two_speakers();
        s.end_session(a, 2000).unwrap();
        let log = BackfillLog;
        // 拆出一句到新说话人（不命名），再把这一句改回原说话人：新行成了没名字、没句子的空行，
        // `speakers_view` 不再列出它；跨重启重建撤销栈仍要拿到它的标签。
        let r = split_speaker(&mut s, &log, &[ids[0]], None).unwrap();
        let new_id = r.new_speaker_id.unwrap();
        assert_eq!(r.new_label.as_deref(), Some("spk2"));
        reassign(&mut s, &log, &[ids[0]], s0, ReassignScope::One).unwrap();
        let recent = backfill_recent(&s, Some(a), None);
        let split = recent.iter().find_map(|o| match o {
            BackfillRecentOp::Split {
                new_speaker_id,
                new_label,
                ..
            } => Some((*new_speaker_id, new_label.clone())),
            _ => None,
        });
        assert_eq!(
            split,
            Some((new_id, Some("spk2".into()))),
            "新说话人已是空行也要带标签，撤销项才显示得出名字"
        );
    }

    #[test]
    fn backfill_recent_skips_unparseable_legacy_payload() {
        let (mut s, a, _, _, _) = two_speakers();
        let good = s
            .backfill_push(a, "{\"kind\":\"merge\",\"from\":7}")
            .unwrap();
        s.backfill_push(a, "not-json").unwrap();
        s.backfill_push(a, "{\"kind\":\"unknown_v9\"}").unwrap();
        let recent = backfill_recent(&s, Some(a), None);
        assert_eq!(recent.len(), 1, "坏数据按不存在跳过，不挡后续撤销");
        assert!(matches!(
            &recent[0],
            BackfillRecentOp::Merge { op_id, from, .. } if u32::try_from(good).unwrap() == *op_id && *from == 7
        ));
    }
}
