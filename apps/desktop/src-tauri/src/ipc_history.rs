//! 历史详情 / 全文检索 / 纪要 / 说话人回填命令（T-0058）。薄转发：业务在 `composition::history_svc` 与 `minutes_svc`。
//! 返回值含识别/翻译文本，只交给界面；这里不记任何文本日志，错误只带原因代号。

use std::sync::PoisonError;

use ptt_core::{AppError, ErrorCode};
use ptt_store::{Store, StoreError};
use tauri::State;

use crate::composition::history_svc::{self as h, HistoryError};
use crate::dto::{
    BackfillReceipt, BackfillRecentOp, InterruptionDto, KnownSpeakerDto, MinutesCopyReceipt,
    MinutesDto, MinutesFormat, ReassignScope, ReplaceReceipt, SearchHitDto, SessionDetail,
    SessionSummaryDto, SpeakersView, TranslationEditReceipt,
};
use crate::ipc::{AppErrorDto, AppState, Res};

fn fail(e: HistoryError) -> AppErrorDto {
    match e {
        HistoryError::Invalid(why) => AppError::internal(format!("invalid:{why}")).into(),
        HistoryError::NotFound(what) => AppError::internal(format!("not_found:{what}")).into(),
        // 只读库写入被拒（版本更高 / 迁移失败）：给可识别 detail，前端按 tray_state.read_only 同一条原因文案解释（migration-truth/03）。
        HistoryError::Store(StoreError::ReadOnly) => {
            AppError::with_detail(ErrorCode::Db, "store_read_only".to_string()).into()
        }
        HistoryError::Store(_) => AppError::new(ErrorCode::Db).into(),
        HistoryError::Clipboard => AppError::internal("copy_failed").into(),
    }
}

fn with_store<T>(
    state: &AppState,
    f: impl FnOnce(&mut dyn Store) -> Result<T, HistoryError>,
) -> Res<T> {
    let svc = state.services();
    let mut g = svc.store.lock().unwrap_or_else(PoisonError::into_inner);
    f(&mut **g).map_err(fail)
}

/// 说话人回填命令的失败映射：进行中的场次四个入口给同一个可识别 detail（界面按它说「会后整理」），
/// 其余沿用 [`fail`]。
fn speaker_fail(e: HistoryError) -> AppErrorDto {
    match e {
        HistoryError::Invalid("running") => {
            AppErrorDto::rejected("running", "这一场还在进行，会后再整理说话人")
        }
        HistoryError::Invalid("not_splittable") => {
            AppErrorDto::rejected("not_splittable", "只能拆分“对方”的句子")
        }
        other => fail(other),
    }
}

fn with_store_speaker<T>(
    state: &AppState,
    f: impl FnOnce(&mut dyn Store) -> Result<T, HistoryError>,
) -> Res<T> {
    let svc = state.services();
    let mut g = svc.store.lock().unwrap_or_else(PoisonError::into_inner);
    f(&mut **g).map_err(speaker_fail)
}

/// 一场历史会话的逐句与说话人。
#[tauri::command]
#[specta::specta]
pub fn get_session(state: State<'_, AppState>, id: i64) -> Res<SessionDetail> {
    with_store(&state, |s| h::session_detail(&*s, id))
}

/// 列出中断片段（N-701）：休眠中断 / 发言发送失败 / 异常中断区间三类，按发生时刻升序。
/// `session_id` 传具体场次只列该场；不传则列全部历史。
#[tauri::command]
#[specta::specta]
pub fn list_interruptions(
    state: State<'_, AppState>,
    session_id: Option<i64>,
) -> Res<Vec<InterruptionDto>> {
    let svc = state.services();
    let store = svc.store.lock().unwrap_or_else(PoisonError::into_inner);
    Ok(h::list_interruptions(&**store, session_id))
}

/// 改一句历史译文（ADR-0021，票 11/12）。只改译文并留痕；记录中/未定稿/已取消的句子拒绝。
/// 回执带撤销号（`op_id`，同值幂等为 0）；撤销走 [`history_undo`]。
/// 与字幕行内编辑 `utt_edit_translation`（按字幕句 id、仅内存映射内的旁听句）区分：本命令按库内句 id。
#[tauri::command]
#[specta::specta]
pub fn history_edit_translation(
    state: State<'_, AppState>,
    utterance_id: i64,
    text: String,
) -> Res<TranslationEditReceipt> {
    let svc = state.services();
    let log = &svc.history_edits;
    with_store(&state, |s| {
        h::edit_translation_line(&mut *s, log, utterance_id, &text, crate::ipc::now_ms())
    })
}

/// 撤销一次历史译文编辑（ADR-0021，票 12）：`op_id` 来自 `history_edit_translation` 的回执；
/// 恢复操作前译文并同样留痕。同一 op 只能撤销一次（`not_found:history_op`）；日志在内存、重启即失效。
#[tauri::command]
#[specta::specta]
pub fn history_undo(state: State<'_, AppState>, op_id: u32) -> Res<()> {
    let svc = state.services();
    let log = &svc.history_edits;
    with_store(&state, |s| {
        h::history_undo(&mut *s, log, op_id, crate::ipc::now_ms())
    })
}

/// 本场同词替换预览（ADR-0021，票 13）：只读，返回会被改动的**句子数**（不是出现次数）。
/// 记录中/不存在的场次按编辑同口径拒绝；原词/新词空白与相同也拒绝。
#[tauri::command]
#[specta::specta]
pub fn history_replace_preview(
    state: State<'_, AppState>,
    session_id: i64,
    from: String,
    to: String,
) -> Res<u32> {
    with_store(&state, |s| h::replace_preview(&*s, session_id, &from, &to))
}

/// 本场同词替换（ADR-0021，票 13）：逐句改当前译文，整批单事务、共享一个 `ts`、每句留痕；
/// 回执带撤销号，撤销走 [`history_undo`]。只改译文，原文/说话人/取消状态不变。
#[tauri::command]
#[specta::specta]
pub fn history_replace(
    state: State<'_, AppState>,
    session_id: i64,
    from: String,
    to: String,
) -> Res<ReplaceReceipt> {
    let svc = state.services();
    let log = &svc.history_edits;
    with_store(&state, |s| {
        h::replace_all(&mut *s, log, session_id, &from, &to, crate::ipc::now_ms())
    })
}

/// 生成一整篇会后总结（历史右列「生成总结/生成一整篇」，就地展开的面板调用）。
///
/// 运行中的场次拒绝（`invalid:running`），空场次拒绝（`invalid:empty`）；模型失败/输出不可解析统一为
/// `E_INTERNAL` detail `summary_failed`（不含文本），旧总结保持不动。成功才写库并整篇替换。
#[tauri::command]
#[specta::specta]
pub async fn session_summary_generate(
    state: State<'_, AppState>,
    session_id: i64,
    prompt: Option<String>,
) -> Res<SessionSummaryDto> {
    let svc = state.services();
    let Some(hub) = svc.llm.get().cloned() else {
        return Err(AppError::internal("summary_failed").into());
    };
    let prompt = prompt.unwrap_or_default().trim().to_string();
    let (lines, provider, lang) = {
        let g = svc.store.lock().unwrap_or_else(PoisonError::into_inner);
        let lines = h::summary_input(&**g, session_id).map_err(fail)?;
        let cfg = svc.config.get();
        let provider = cfg
            .get_str("llm.tasks.translate.primary")
            .unwrap_or_default()
            .to_string();
        let lang = cfg.get_str("lang.mine").unwrap_or("zh").to_string();
        (lines, provider, lang)
    };
    let valid: Vec<i64> = lines.iter().map(|l| l.id).collect();
    let (system, user, max_tokens) =
        ptt_minutes::session_summary::build_prompt(&lines, &prompt, &lang);
    let raw = hub
        .complete_raw(system, user, max_tokens)
        .await
        .map_err(|_| AppErrorDto::from(AppError::internal("summary_failed")))?;
    let entries = ptt_minutes::session_summary::parse_output(&raw, &valid)
        .map_err(|_| AppErrorDto::from(AppError::internal("summary_failed")))?;
    with_store(&state, |s| {
        h::save_summary(
            s,
            session_id,
            &provider,
            &prompt,
            &entries,
            crate::ipc::now_ms(),
        )
    })
}

/// 跨会话全文检索（原文+译文）。查询词与命中文本都不进日志。
#[tauri::command]
#[specta::specta]
pub fn search_history(
    state: State<'_, AppState>,
    query: String,
    limit: u32,
) -> Res<Vec<SearchHitDto>> {
    with_store(&state, |s| {
        Ok(h::search(
            &*s,
            &query,
            usize::try_from(limit).unwrap_or(h::MAX_SEARCH_HITS),
        ))
    })
}

/// 纪要页数据。`session_id` 缺省：正在开的会议，否则最近一场。
#[tauri::command]
#[specta::specta]
pub fn minutes_get(state: State<'_, AppState>, session_id: Option<i64>) -> Res<MinutesDto> {
    let svc = state.services();
    let hub = svc.minutes.get();
    let live_id = hub.and_then(|m| m.live_session());
    with_store(&state, |s| {
        let id = match session_id.or(live_id) {
            Some(id) => id,
            None => s
                .list_sessions()
                .iter()
                .map(|x| x.id)
                .max()
                .ok_or(HistoryError::NotFound("session"))?,
        };
        let enabled = hub.is_some_and(|m| m.enabled());
        let live = live_id == Some(id);
        let fails = if live {
            hub.map_or(0, |m| m.fail_streak())
        } else {
            0
        };
        h::minutes_view(&*s, id, enabled, live, fails)
    })
}

/// 立即生成一轮纪要（会议进行中）。没有进行中的会议返回 `false`；纪要总开关关着返回 `invalid:disabled`（不发任何请求）。
#[tauri::command]
#[specta::specta]
pub fn minutes_refresh(state: State<'_, AppState>) -> Res<bool> {
    use crate::composition::minutes_svc::RefreshResult;
    match state.services().minutes.get().map(|m| m.request_refresh()) {
        Some(RefreshResult::Sent) => Ok(true),
        Some(RefreshResult::Disabled) => Err(AppError::internal("invalid:disabled").into()),
        Some(RefreshResult::NoMeeting) | None => Ok(false),
    }
}

#[tauri::command]
#[specta::specta]
pub fn minutes_item_edit(state: State<'_, AppState>, item_id: i64, text: String) -> Res<()> {
    with_store(&state, |s| h::edit_item(s, item_id, &text))
}

#[tauri::command]
#[specta::specta]
pub fn minutes_item_pin(state: State<'_, AppState>, item_id: i64, pinned: bool) -> Res<()> {
    with_store(&state, |s| h::pin_item(s, item_id, pinned))
}

#[tauri::command]
#[specta::specta]
pub fn minutes_item_delete(state: State<'_, AppState>, item_id: i64) -> Res<()> {
    // 有正在跑的纪要线程时先写库、再同步引擎内存（SPEC-MT-02；库写成功即算成功）。
    match state.services().minutes.get() {
        Some(hub) => hub.delete_item(item_id).map_err(fail),
        None => with_store(&state, |s| h::delete_item(s, item_id)),
    }
}

/// 话题改名（MT-8）：trim 后 1–20 字，置 `user_edited`（之后模型不再覆盖标题）。
#[tauri::command]
#[specta::specta]
pub fn minutes_topic_rename(
    state: State<'_, AppState>,
    session_id: i64,
    topic_id: i64,
    title: String,
) -> Res<()> {
    match state.services().minutes.get() {
        Some(hub) => hub.rename_topic(session_id, topic_id, &title).map_err(fail),
        None => with_store(&state, |s| h::rename_topic(s, session_id, topic_id, &title)),
    }
}

/// 删除话题（MT-9）：话题下的条目保留，变为未归类。
#[tauri::command]
#[specta::specta]
pub fn minutes_topic_delete(state: State<'_, AppState>, session_id: i64, topic_id: i64) -> Res<()> {
    match state.services().minutes.get() {
        Some(hub) => hub.delete_topic(session_id, topic_id).map_err(fail),
        None => with_store(&state, |s| h::delete_topic(s, session_id, topic_id)),
    }
}

/// 导出纪要文本（Markdown / 纯文本），由界面写文件或复制。
#[tauri::command]
#[specta::specta]
pub fn minutes_export(
    state: State<'_, AppState>,
    session_id: i64,
    format: MinutesFormat,
) -> Res<String> {
    with_store(&state, |s| h::export_minutes(&*s, session_id, format))
}

/// 复制及时总结（票 15 / C5）：一次写入 HTML / RTFD / Markdown 纯文本，回执按位报告实际写入的表示。
/// 空纪要 → `invalid:no_minutes`（不碰剪贴板）；剪贴板三个表示全失败 → `copy_failed`。只读、不联网。
#[tauri::command]
#[specta::specta]
pub fn minutes_copy(state: State<'_, AppState>, session_id: i64) -> Res<MinutesCopyReceipt> {
    let clipboard = crate::platform::services().clipboard.clone();
    with_store(&state, |s| h::copy_minutes(&*s, &*clipboard, session_id))
}

#[tauri::command]
#[specta::specta]
pub fn speakers_view(state: State<'_, AppState>, session_id: i64) -> Res<SpeakersView> {
    with_store(&state, |s| h::speakers_view(&*s, session_id))
}

/// 改名；`name=null` 恢复默认称呼。回执里的 `op_id` 用于 `backfill_undo`。
///
/// 票 26：库写成功后把同一个改名同步到旁听 actor 的内存账本，后续句子/下一场继续用这个名字
/// （`speakers_known` 读回）。同步失败不向界面报错：库已是真值，账本下次刷新自然收敛。
#[tauri::command]
#[specta::specta]
pub fn speakers_rename(
    state: State<'_, AppState>,
    id: i64,
    name: Option<String>,
) -> Res<BackfillReceipt> {
    let svc = state.services();
    let label = {
        let store = svc.store.lock().unwrap_or_else(PoisonError::into_inner);
        store.get_speaker(id).ok().map(|s| s.label)
    };
    let log = &svc.backfill;
    let receipt = with_store_speaker(&state, |s| h::rename_speaker(s, log, id, name.as_deref()))?;
    if let (Some(tagger), Some(label)) = (svc.tagger.get(), label.as_deref()) {
        tagger.apply_user_rename(label, name.as_deref());
    }
    Ok(receipt)
}

/// 票 26：本次运行内存账本里已确认的显示名（`spkN` → 名字）。字幕窗在记录开始与每句定稿后读，
/// 把用户改名/声纹匹配的结果带到后续句子与下一场。只读内存；跨会持久化不在 v2 范围。
#[tauri::command]
#[specta::specta]
pub fn speakers_known(state: State<'_, AppState>) -> Vec<KnownSpeakerDto> {
    state
        .services()
        .tagger
        .get()
        .map(|t| {
            t.known_names()
                .into_iter()
                .map(|k| KnownSpeakerDto {
                    label: k.label,
                    name: k.name,
                    source: k.source.to_string(),
                })
                .collect()
        })
        .unwrap_or_default()
}

#[tauri::command]
#[specta::specta]
pub fn speakers_merge(state: State<'_, AppState>, from: i64, into: i64) -> Res<BackfillReceipt> {
    let svc = state.services();
    let log = &svc.backfill;
    with_store_speaker(&state, |s| h::merge_speakers(s, log, from, into))
}

#[tauri::command]
#[specta::specta]
pub fn speakers_reassign(
    state: State<'_, AppState>,
    utt_ids: Vec<i64>,
    to: i64,
    scope: ReassignScope,
) -> Res<BackfillReceipt> {
    let svc = state.services();
    let log = &svc.backfill;
    with_store_speaker(&state, |s| h::reassign(s, log, &utt_ids, to, scope))
}

/// 拆分（V2-05）：把 `utt_ids` 这几句拆给一个新说话人（`name` 缺省 = 默认称呼“对方 {下一字母}”）；
/// 回执带新说话人的 `new_speaker_id`/`new_label`。进行中的会话不开放（会后拆）。撤销走 `backfill_undo`。
#[tauri::command]
#[specta::specta]
pub fn speakers_split(
    state: State<'_, AppState>,
    utt_ids: Vec<i64>,
    name: Option<String>,
) -> Res<BackfillReceipt> {
    let svc = state.services();
    let log = &svc.backfill;
    with_store_speaker(&state, |s| {
        h::split_speaker(s, log, &utt_ids, name.as_deref())
    })
}

/// 字幕行内编辑译文（X-13）：`utt_id` 是字幕行的句 id（与 `subtitle_final.utt_id` 同一个，不是库内 id）。
/// 写进历史（`edits` 留旧值、置 `edited`），并让翻译上下文与补读缓存改用新译文。只能改最近 200 句里的对方句子；
/// 暂停保存期间没入库的句子改不了（给白话原因）。
#[tauri::command]
#[specta::specta]
pub fn utt_edit_translation(state: State<'_, AppState>, utt_id: u64, text: String) -> Res<()> {
    let svc = state.services();
    let Some(l) = svc.listen_replay.get() else {
        return Err(AppErrorDto::rejected(
            "not_ready",
            "字幕还没准备好，稍后再改",
        ));
    };
    let Some(store_id) = l.store_id_of(utt_id) else {
        // 无记录（G07 id 映射）：这一句没进库、也没有库行可改——只改内存（补读缓存 + 翻译上下文），历史不动。
        if svc
            .session_marker
            .load(std::sync::atomic::Ordering::Relaxed)
            == 0
        {
            if let Some(raw) = l.raw_of(utt_id) {
                let t = text.trim();
                if t.is_empty() {
                    return Err(AppErrorDto::rejected("empty_text", "译文不能是空的"));
                }
                if t.chars().count() > 2000 {
                    return Err(AppErrorDto::rejected(
                        "too_long",
                        "译文太长了，最多 2000 字",
                    ));
                }
                l.edit_translation(utt_id, &raw, t);
                return Ok(());
            }
        }
        return Err(AppErrorDto::rejected(
            "utt_gone",
            "这一句已经不能改了（只能改最近的句子，且要已保存到历史）",
        ));
    };
    let raw = {
        let mut g = svc.store.lock().unwrap_or_else(PoisonError::into_inner);
        h::edit_translation(&mut **g, store_id, &text, crate::ipc::now_ms()).map_err(
            |e| match e {
                HistoryError::Invalid("empty_text") => {
                    AppErrorDto::rejected("empty_text", "译文不能是空的")
                }
                HistoryError::Invalid("too_long") => {
                    AppErrorDto::rejected("too_long", "译文太长了，最多 2000 字")
                }
                other => fail(other),
            },
        )?
    };
    if let Some(raw) = raw {
        l.edit_translation(utt_id, &raw, text.trim());
    }
    Ok(())
}

/// 重新识别（G18，`（未识别）[重新识别]`）：对“识别排队 >12 秒/没识别出来”的句子，用保留的落盘音频重投识别；
/// 回填走既有 `subtitle_patch{field:raw}`。这一句的音频已经没了（过期/没落盘）→ `audio_gone`，给一句白话，不静默。
#[tauri::command]
#[specta::specta]
pub fn asr_retry(state: State<'_, AppState>, utt_id: u64) -> Res<()> {
    asr_retry_of(state.services(), utt_id)
}

fn asr_retry_of(svc: &crate::composition::Services, utt_id: u64) -> Res<()> {
    if svc.listen_replay.get().is_some_and(|l| l.retry_asr(utt_id)) {
        return Ok(());
    }
    Err(AppErrorDto::rejected(
        "audio_gone",
        "这一句的录音已经没有了，没法重新识别",
    ))
}

/// 字幕行的句 id → 库内句 id（说话人更正“这句不是 TA”用：`speakers_reassign` 吃库内 id）。
/// 没入库（没开记录/暂停保存期间）或已淘汰 → `null`。
#[tauri::command]
#[specta::specta]
pub fn utt_store_id(state: State<'_, AppState>, utt_id: u64) -> Res<Option<i64>> {
    Ok(state
        .services()
        .listen_replay
        .get()
        .and_then(|l| l.store_id_of(utt_id)))
}

/// 撤销一次说话人回填（`op_id` = 回执里的后端操作号，不是前端本地序号）。
#[tauri::command]
#[specta::specta]
pub fn backfill_undo(state: State<'_, AppState>, op_id: u32) -> Res<()> {
    let svc = state.services();
    let log = &svc.backfill;
    with_store(&state, |s| h::backfill_undo(s, log, op_id))
}

/// 最近的回填操作（按 `op_id` 倒序；`session_id=null` = 全部会话）。跨重启重建撤销栈用，只读不消耗日志。
#[tauri::command]
#[specta::specta]
pub fn backfill_recent(
    state: State<'_, AppState>,
    session_id: Option<i64>,
    limit: Option<u32>,
) -> Res<Vec<BackfillRecentOp>> {
    with_store(&state, |s| Ok(h::backfill_recent(&*s, session_id, limit)))
}

#[cfg(test)]
mod asr_retry_tests {
    use super::*;
    use crate::composition::Services;
    use crate::listen::ports::ListenReplay;
    use std::sync::Arc;

    /// migration-truth/03：只读库的写入被拒必须可被前端识别（`detail=store_read_only`），
    /// 其余库错误仍按 `E_DB` 泛口径，不把只读暴露成普通故障。
    #[test]
    fn read_only_store_error_maps_to_recognizable_detail() {
        let ro = fail(HistoryError::Store(StoreError::ReadOnly));
        assert_eq!(ro.detail.as_deref(), Some("store_read_only"));
        let normal = fail(HistoryError::Store(StoreError::DiskFull));
        assert_ne!(normal.detail.as_deref(), Some("store_read_only"));
    }

    struct Replay {
        retry: bool,
    }
    impl ListenReplay for Replay {
        fn replay(&self, _: u64) -> bool {
            false
        }
        fn replay_latest(&self) -> bool {
            false
        }
        fn retry_asr(&self, utt_id: u64) -> bool {
            self.retry && utt_id == 7
        }
    }

    /// G18：没有听链运行时/没保留音频 → `audio_gone`（白话），有 → 通过。
    #[test]
    fn asr_retry_rejects_when_audio_is_gone() {
        let svc = Services::in_memory();
        let e = asr_retry_of(&svc, 7).unwrap_err();
        assert_eq!(e.detail.as_deref(), Some("rejected:audio_gone"));
        // 允许丢弃：测试装配注入，返回值不参与断言
        let _ = svc.listen_replay.set(Arc::new(Replay { retry: true }));
        assert!(asr_retry_of(&svc, 7).is_ok());
        assert_eq!(
            asr_retry_of(&svc, 8).unwrap_err().detail.as_deref(),
            Some("rejected:audio_gone")
        );
    }
}
