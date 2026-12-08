//! 内存实现：语义与 spec/db.sql 一致，外键/唯一/CHECK 约束用代码校验。用于测试与上层逻辑开发。

use std::collections::BTreeMap;

use crate::model::*;
use crate::store::{MinutesCommit, Store, StoreError, StoreResult, BACKFILL_MAX_OPS};

const BG_KEEP: usize = 3;

#[derive(Debug, Default)]
pub struct MemoryStore {
    next_id: i64,
    sessions: BTreeMap<i64, Session>,
    speakers: BTreeMap<i64, Speaker>,
    utterances: BTreeMap<i64, Utterance>,
    edits: BTreeMap<i64, Edit>,
    usage: BTreeMap<i64, Usage>,
    /// 云端方案用量（票 17）；与会话级联删除。
    cloud_usage: BTreeMap<i64, CloudUsage>,
    minutes: BTreeMap<i64, Minutes>,
    items: BTreeMap<i64, MinutesItem>,
    drafts: BTreeMap<i64, (String, i64)>,
    backgrounds: BTreeMap<i64, BackgroundVersion>,
    /// 会后总结（D1）；与会中及时总结并存。
    summaries: BTreeMap<i64, SessionSummaryText>,
    /// 术语表（票 33）：id → 表；BTreeMap 的顺序即创建顺序（id 单调递增）。
    glossary: BTreeMap<String, GlossaryTable>,
    next_glossary: u64,
    /// 说话人回填撤销日志（v14 / bl-09）：id → 操作；`next_backfill` 只增不复用（对齐 SQLite AUTOINCREMENT）。
    backfill_ops: BTreeMap<i64, BackfillOp>,
    next_backfill: i64,
    /// 故障注入（测试用）：为 `Some(e)` 时，`upsert_speaker` / `add_utterance` / `set_translation` 返回 `e`，
    /// 用来模拟“磁盘满 / 写库失败”。默认 `None`，生产路径不设置。
    write_fault: std::sync::Arc<std::sync::Mutex<Option<StoreError>>>,
}

impl MemoryStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// 故障注入句柄（装箱成 `dyn Store` 之前取走，之后随时改）。
    pub fn write_fault_handle(&self) -> std::sync::Arc<std::sync::Mutex<Option<StoreError>>> {
        std::sync::Arc::clone(&self.write_fault)
    }

    fn injected_fault(&self) -> StoreResult<()> {
        let g = self
            .write_fault
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        g.clone().map_or(Ok(()), Err)
    }

    /// 建会话（`source` 由调用方的 Store 方法决定）。
    fn insert_session(&mut self, s: NewSession, source: SessionSource) -> i64 {
        let id = self.alloc();
        self.sessions.insert(
            id,
            Session {
                id,
                started_at: s.started_at,
                ended_at: None,
                preset: s.preset,
                tier: s.tier,
                peer_lang: s.peer_lang,
                my_lang: s.my_lang,
                title: s.title,
                heartbeat_at: Some(s.started_at),
                status: SessionStatus::Running,
                no_save: s.no_save,
                source,
                end_reason: None,
                abnormal_from: None,
                abnormal_to: None,
            },
        );
        id
    }

    fn alloc(&mut self) -> i64 {
        self.next_id += 1;
        self.next_id
    }

    /// 回填日志按 id 从旧到新裁到上限（对齐 SQLite 的 `DELETE ... ORDER BY id DESC LIMIT`）。
    fn trim_backfill(&mut self) {
        let max = usize::try_from(BACKFILL_MAX_OPS).unwrap_or(usize::MAX);
        while self.backfill_ops.len() > max {
            let Some(oldest) = self.backfill_ops.keys().next().copied() else {
                break;
            };
            self.backfill_ops.remove(&oldest);
        }
    }

    fn need_session(&self, id: i64) -> StoreResult<()> {
        if self.sessions.contains_key(&id) {
            Ok(())
        } else {
            Err(StoreError::NotFound("session"))
        }
    }

    /// 级联删除某会话的全部关联行（不含会话行本身）。
    fn purge_session_children(&mut self, id: i64) -> Vec<String> {
        let utt_ids: Vec<i64> = self
            .utterances
            .values()
            .filter(|u| u.session_id == id)
            .map(|u| u.id)
            .collect();
        let mut paths = Vec::new();
        for uid in &utt_ids {
            if let Some(u) = self.utterances.remove(uid) {
                paths.extend(u.audio_path);
            }
        }
        self.edits.retain(|_, e| !utt_ids.contains(&e.utterance_id));
        let mins: Vec<i64> = self
            .minutes
            .values()
            .filter(|m| m.session_id == id)
            .map(|m| m.id)
            .collect();
        self.items.retain(|_, i| !mins.contains(&i.minutes_id));
        self.minutes.retain(|_, m| m.session_id != id);
        self.drafts.remove(&id);
        self.backgrounds.retain(|_, b| b.session_id != id);
        self.speakers.retain(|_, s| s.session_id != id);
        self.backfill_ops.retain(|_, o| o.session_id != id);
        self.summaries.remove(&id);
        paths
    }
}

impl Store for MemoryStore {
    fn create_session(&mut self, s: NewSession) -> StoreResult<i64> {
        Ok(self.insert_session(s, SessionSource::Record))
    }

    fn create_summary_session(&mut self, s: NewSession) -> StoreResult<i64> {
        Ok(self.insert_session(s, SessionSource::Summary))
    }

    fn get_session(&self, id: i64) -> StoreResult<Session> {
        self.sessions
            .get(&id)
            .cloned()
            .ok_or(StoreError::NotFound("session"))
    }

    fn list_sessions(&self) -> Vec<Session> {
        self.sessions.values().cloned().collect()
    }

    fn heartbeat(&mut self, id: i64, now: i64) -> StoreResult<()> {
        let s = self
            .sessions
            .get_mut(&id)
            .ok_or(StoreError::NotFound("session"))?;
        if s.status == SessionStatus::Running {
            s.heartbeat_at = Some(now);
        }
        Ok(())
    }

    fn set_end_reason(&mut self, id: i64, reason: EndReason) -> StoreResult<()> {
        let s = self
            .sessions
            .get_mut(&id)
            .ok_or(StoreError::NotFound("session"))?;
        s.end_reason = Some(reason);
        Ok(())
    }

    fn end_session(&mut self, id: i64, now: i64) -> StoreResult<Vec<String>> {
        // 故障注入同样覆盖会话收尾（D8：`record_set{on:false}` 必须能透传写库失败）。
        self.injected_fault()?;
        let s = self
            .sessions
            .get_mut(&id)
            .ok_or(StoreError::NotFound("session"))?;
        s.ended_at = Some(now);
        s.status = SessionStatus::Ended;
        if s.no_save {
            return Ok(self.purge_session_children(id));
        }
        Ok(Vec::new())
    }

    fn mark_interrupted(&mut self, now: i64, timeout_ms: Option<i64>) -> Vec<i64> {
        let mut out = Vec::new();
        for s in self.sessions.values_mut() {
            let last = s.heartbeat_at.unwrap_or(s.started_at);
            let stale = match timeout_ms {
                None => true,
                Some(t) => now.saturating_sub(last) > t,
            };
            if s.status == SessionStatus::Running && stale {
                s.status = SessionStatus::Interrupted;
                s.abnormal_from = Some(last);
                s.abnormal_to = Some(now);
                out.push(s.id);
            }
        }
        out
    }

    fn purge_session_body(&mut self, id: i64) -> StoreResult<(bool, Vec<String>)> {
        self.need_session(id)?;
        let had = self.utterances.values().any(|u| u.session_id == id)
            || self.minutes.values().any(|m| m.session_id == id)
            || self.drafts.contains_key(&id)
            || self.backgrounds.values().any(|b| b.session_id == id)
            || self.speakers.values().any(|sp| sp.session_id == id);
        let paths = self.purge_session_children(id);
        Ok((had, paths))
    }

    fn rename_session(&mut self, id: i64, title: Option<&str>) -> StoreResult<()> {
        let title = title.map(str::trim).filter(|t| !t.is_empty());
        let title = title.map(|t| t.chars().take(100).collect::<String>());
        self.sessions
            .get_mut(&id)
            .ok_or(StoreError::NotFound("session"))?
            .title = title;
        Ok(())
    }

    fn delete_session(&mut self, id: i64) -> StoreResult<()> {
        self.need_session(id)?;
        self.purge_session_children(id);
        self.sessions.remove(&id);
        // usage.session_id 为 ON DELETE CASCADE。
        self.usage.retain(|_, u| u.session_id != Some(id));
        self.cloud_usage.retain(|_, u| u.session_id != Some(id));
        Ok(())
    }

    fn clear_all(&mut self) -> StoreResult<Vec<String>> {
        let paths = self
            .utterances
            .values()
            .filter_map(|u| u.audio_path.clone())
            .collect();
        let next = self.next_id;
        let next_backfill = self.next_backfill;
        *self = MemoryStore::default();
        self.next_id = next; // id 不回收，避免旧引用误命中新行
        self.next_backfill = next_backfill; // 回填 op_id 同样只增不复用
        Ok(paths)
    }

    fn upsert_speaker(&mut self, session_id: i64, label: &str) -> StoreResult<i64> {
        self.injected_fault()?;
        self.need_session(session_id)?;
        if let Some(s) = self
            .speakers
            .values()
            .find(|s| s.session_id == session_id && s.label == label)
        {
            return Ok(s.id);
        }
        let id = self.alloc();
        self.speakers.insert(
            id,
            Speaker {
                id,
                session_id,
                label: label.to_string(),
                display_name: None,
                name_source: None,
                merged_into: None,
            },
        );
        Ok(id)
    }

    fn rename_speaker(&mut self, id: i64, display_name: &str) -> StoreResult<()> {
        let s = self
            .speakers
            .get_mut(&id)
            .ok_or(StoreError::NotFound("speaker"))?;
        s.display_name = Some(display_name.to_string());
        s.name_source = Some("user".to_string());
        Ok(())
    }

    fn get_speaker(&self, id: i64) -> StoreResult<Speaker> {
        self.speakers
            .get(&id)
            .cloned()
            .ok_or(StoreError::NotFound("speaker"))
    }

    fn set_speaker_name(&mut self, id: i64, name: Option<&str>) -> StoreResult<()> {
        let s = self
            .speakers
            .get_mut(&id)
            .ok_or(StoreError::NotFound("speaker"))?;
        s.display_name = name.map(str::to_string);
        s.name_source = s
            .display_name
            .as_deref()
            .filter(|n| !n.trim().is_empty())
            .map(|_| "user".to_string());
        Ok(())
    }

    fn unmerge_speaker(&mut self, id: i64) -> StoreResult<()> {
        self.speakers
            .get_mut(&id)
            .ok_or(StoreError::NotFound("speaker"))?
            .merged_into = None;
        Ok(())
    }

    fn set_utterance_speaker(&mut self, utt_id: i64, speaker: Option<i64>) -> StoreResult<()> {
        let session = self
            .utterances
            .get(&utt_id)
            .ok_or(StoreError::NotFound("utterance"))?
            .session_id;
        if let Some(sp) = speaker {
            match self.speakers.get(&sp) {
                None => return Err(StoreError::Constraint("speaker fk")),
                Some(s) if s.session_id != session => {
                    return Err(StoreError::Constraint("speaker session mismatch"))
                }
                _ => {}
            }
        }
        if let Some(u) = self.utterances.get_mut(&utt_id) {
            u.speaker_id = speaker;
        }
        Ok(())
    }

    fn backfill_push(&mut self, session_id: i64, payload: &str) -> StoreResult<i64> {
        self.need_session(session_id)?;
        self.next_backfill = self.next_backfill.saturating_add(1);
        let id = self.next_backfill;
        self.backfill_ops.insert(
            id,
            BackfillOp {
                id,
                session_id,
                payload: payload.to_string(),
            },
        );
        self.trim_backfill();
        Ok(id)
    }

    fn backfill_take(&mut self, op_id: i64) -> StoreResult<Option<BackfillOp>> {
        Ok(self.backfill_ops.remove(&op_id))
    }

    fn backfill_put_back(&mut self, op: BackfillOp) -> StoreResult<()> {
        self.backfill_ops.insert(op.id, op);
        self.trim_backfill();
        Ok(())
    }

    fn backfill_forget_session(&mut self, session_id: i64) -> StoreResult<()> {
        self.backfill_ops.retain(|_, o| o.session_id != session_id);
        Ok(())
    }

    fn backfill_clear(&mut self) -> StoreResult<()> {
        self.backfill_ops.clear();
        Ok(())
    }

    fn backfill_count(&self) -> u32 {
        u32::try_from(self.backfill_ops.len()).unwrap_or(u32::MAX)
    }

    fn backfill_recent(&self, session_id: Option<i64>, limit: usize) -> Vec<BackfillOp> {
        let mut rows: Vec<BackfillOp> = self
            .backfill_ops
            .values()
            .filter(|o| session_id.is_none_or(|s| o.session_id == s))
            .cloned()
            .collect();
        rows.sort_by_key(|o| std::cmp::Reverse(o.id));
        rows.truncate(limit);
        rows
    }

    fn set_session_summary(
        &mut self,
        session_id: i64,
        text: &str,
        provider: &str,
        prompt: &str,
        updated_at: i64,
        entries: &[crate::model::SessionSummaryEntry],
    ) -> StoreResult<()> {
        self.need_session(session_id)?;
        self.summaries.insert(
            session_id,
            SessionSummaryText {
                session_id,
                text: text.to_string(),
                provider: provider.to_string(),
                prompt: prompt.to_string(),
                updated_at,
                entries: entries.to_vec(),
            },
        );
        Ok(())
    }

    fn session_summary(&self, session_id: i64) -> Option<SessionSummaryText> {
        self.summaries.get(&session_id).cloned()
    }

    fn search_summaries(&self, query: &str, limit: usize) -> Vec<SummarySearchHit> {
        // 票 14：每个词按当前启用术语表扩成等价组（组内 OR、组间 AND）。
        let groups = crate::search::expand_search_terms(query, &self.list_glossary_tables());
        if groups.is_empty() {
            return Vec::new();
        }
        let groups: Vec<Vec<String>> = groups
            .iter()
            .map(|g| g.iter().map(|t| t.to_lowercase()).collect())
            .collect();
        let mut hits: Vec<&SessionSummaryText> = self
            .summaries
            .values()
            .filter(|s| {
                let hay = s.text.to_lowercase();
                groups
                    .iter()
                    .all(|g| g.iter().any(|t| hay.contains(t.as_str())))
            })
            .collect();
        hits.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then(b.session_id.cmp(&a.session_id))
        });
        hits.into_iter()
            .take(limit)
            .map(|s| SummarySearchHit {
                session_id: s.session_id,
                text: s.text.clone(),
                updated_at: s.updated_at,
            })
            .collect()
    }

    fn search_utterances(&self, query: &str, limit: usize) -> Vec<SearchHit> {
        // 票 14：每个词按当前启用术语表扩成等价组（组内 OR、组间 AND）。
        let groups = crate::search::expand_search_terms(query, &self.list_glossary_tables());
        if groups.is_empty() {
            return Vec::new();
        }
        let groups: Vec<Vec<String>> = groups
            .iter()
            .map(|g| g.iter().map(|t| t.to_lowercase()).collect())
            .collect();
        // 旧译文别名（ADR-0021）：改过的句子搜旧词仍能命中；返回的仍是当前译文。
        let mut aliases: BTreeMap<i64, String> = BTreeMap::new();
        for e in self.edits.values() {
            if e.field == EditField::Translated {
                let h = aliases.entry(e.utterance_id).or_default();
                h.push('\n');
                h.push_str(&e.old_value.to_lowercase());
            }
        }
        let mut hits: Vec<&Utterance> = self
            .utterances
            .values()
            .filter(|u| {
                let hay = format!(
                    "{}\n{}{}",
                    u.raw.to_lowercase(),
                    u.translated.as_deref().unwrap_or("").to_lowercase(),
                    aliases.get(&u.id).map(String::as_str).unwrap_or("")
                );
                groups
                    .iter()
                    .all(|g| g.iter().any(|t| hay.contains(t.as_str())))
            })
            .collect();
        hits.sort_by(|a, b| b.ts.cmp(&a.ts).then(b.id.cmp(&a.id)));
        hits.into_iter()
            .take(limit)
            .map(|u| SearchHit {
                utterance_id: u.id,
                session_id: u.session_id,
                ts: u.ts,
                raw: u.raw.clone(),
                translated: u.translated.clone(),
            })
            .collect()
    }

    fn merge_speaker(&mut self, id: i64, into: i64) -> StoreResult<()> {
        if id == into {
            return Err(StoreError::Constraint("speaker self merge"));
        }
        let a = self
            .speakers
            .get(&id)
            .ok_or(StoreError::NotFound("speaker"))?;
        let b = self
            .speakers
            .get(&into)
            .ok_or(StoreError::NotFound("speaker"))?;
        if a.session_id != b.session_id {
            return Err(StoreError::Constraint("speaker session mismatch"));
        }
        // 沿 into 的合并链走，若回到 id 则成环。
        let mut cur = Some(into);
        let mut hops = 0;
        while let Some(c) = cur {
            if c == id {
                return Err(StoreError::Constraint("speaker merge cycle"));
            }
            hops += 1;
            if hops > self.speakers.len() {
                break;
            }
            cur = self.speakers.get(&c).and_then(|s| s.merged_into);
        }
        if let Some(s) = self.speakers.get_mut(&id) {
            s.merged_into = Some(into);
        }
        Ok(())
    }

    fn list_speakers(&self, session_id: i64) -> Vec<Speaker> {
        self.speakers
            .values()
            .filter(|s| s.session_id == session_id)
            .cloned()
            .collect()
    }

    fn add_utterance(&mut self, u: NewUtterance) -> StoreResult<i64> {
        self.injected_fault()?;
        self.need_session(u.session_id)?;
        if let Some(sp) = u.speaker_id {
            match self.speakers.get(&sp) {
                None => return Err(StoreError::Constraint("speaker fk")),
                Some(s) if s.session_id != u.session_id => {
                    return Err(StoreError::Constraint("speaker session mismatch"))
                }
                _ => {}
            }
        }
        let seq = match u.seq {
            Some(s) => s,
            None => {
                self.utterances
                    .values()
                    .filter(|x| x.session_id == u.session_id)
                    .filter_map(|x| x.seq)
                    .max()
                    .unwrap_or(0)
                    + 1
            }
        };
        let id = self.alloc();
        self.utterances.insert(
            id,
            Utterance {
                id,
                session_id: u.session_id,
                chain: u.chain,
                speaker_id: u.speaker_id,
                raw: u.raw,
                translated: u.translated,
                edited: false,
                in_context: true,
                sent: false,
                cancelled: false,
                undone: false,
                ts: u.ts,
                asr_ms: None,
                translate_ms: None,
                tts_ms: None,
                seq: Some(seq),
                backend: None,
                model: None,
                asr_status: u.asr_status,
                tr_status: u.tr_status,
                tts_status: TtsStatus::None,
                audio_path: u.audio_path,
                scheme: u.source.scheme,
                provider: u.source.provider,
                mode: u.source.mode,
                send_failed: u.send_failed,
            },
        );
        Ok(id)
    }

    fn get_utterance(&self, id: i64) -> StoreResult<Utterance> {
        self.utterances
            .get(&id)
            .cloned()
            .ok_or(StoreError::NotFound("utterance"))
    }

    fn list_utterances(&self, session_id: i64) -> Vec<Utterance> {
        let mut v: Vec<Utterance> = self
            .utterances
            .values()
            .filter(|u| u.session_id == session_id)
            .cloned()
            .collect();
        v.sort_by_key(|u| (u.seq.unwrap_or(u.id), u.id));
        v
    }

    fn set_translation(
        &mut self,
        id: i64,
        translated: &str,
        backend: &str,
        model: &str,
        translate_ms: Option<i64>,
    ) -> StoreResult<()> {
        self.injected_fault()?;
        let u = self
            .utterances
            .get_mut(&id)
            .ok_or(StoreError::NotFound("utterance"))?;
        u.translated = Some(translated.to_string());
        u.backend = Some(backend.to_string());
        u.model = Some(model.to_string());
        u.translate_ms = translate_ms;
        u.tr_status = Stage::Done;
        Ok(())
    }

    fn set_tr_status(&mut self, id: i64, st: Stage) -> StoreResult<()> {
        self.utterances
            .get_mut(&id)
            .ok_or(StoreError::NotFound("utterance"))?
            .tr_status = st;
        Ok(())
    }

    fn set_asr_result(&mut self, id: i64, raw: &str, asr_ms: Option<i64>) -> StoreResult<()> {
        let u = self
            .utterances
            .get_mut(&id)
            .ok_or(StoreError::NotFound("utterance"))?;
        u.raw = raw.to_string();
        u.asr_ms = asr_ms;
        u.asr_status = Stage::Done;
        Ok(())
    }

    fn set_tts_status(&mut self, id: i64, st: TtsStatus, sent: bool) -> StoreResult<()> {
        let u = self
            .utterances
            .get_mut(&id)
            .ok_or(StoreError::NotFound("utterance"))?;
        u.tts_status = st;
        u.sent = sent;
        Ok(())
    }

    fn set_undone(&mut self, id: i64) -> StoreResult<()> {
        let u = self
            .utterances
            .get_mut(&id)
            .ok_or(StoreError::NotFound("utterance"))?;
        u.cancelled = true;
        u.undone = true;
        u.in_context = false;
        Ok(())
    }

    fn set_cancelled(&mut self, id: i64) -> StoreResult<()> {
        let u = self
            .utterances
            .get_mut(&id)
            .ok_or(StoreError::NotFound("utterance"))?;
        u.cancelled = true;
        u.in_context = false; // 已取消不入上下文
        Ok(())
    }

    fn set_send_failed(&mut self, id: i64, failed: bool) -> StoreResult<()> {
        let u = self
            .utterances
            .get_mut(&id)
            .ok_or(StoreError::NotFound("utterance"))?;
        u.send_failed = failed;
        Ok(())
    }

    fn clear_context(&mut self, session_id: i64) -> StoreResult<()> {
        self.need_session(session_id)?;
        for u in self
            .utterances
            .values_mut()
            .filter(|u| u.session_id == session_id)
        {
            u.in_context = false;
        }
        Ok(())
    }

    fn edit_utterance(
        &mut self,
        id: i64,
        field: EditField,
        new_value: &str,
        ts: i64,
    ) -> StoreResult<i64> {
        let u = self
            .utterances
            .get_mut(&id)
            .ok_or(StoreError::NotFound("utterance"))?;
        let old = match field {
            EditField::Raw => std::mem::replace(&mut u.raw, new_value.to_string()),
            EditField::Translated => u
                .translated
                .replace(new_value.to_string())
                .unwrap_or_default(),
        };
        u.edited = true;
        let eid = self.alloc();
        self.edits.insert(
            eid,
            Edit {
                id: eid,
                utterance_id: id,
                field,
                old_value: old,
                new_value: new_value.to_string(),
                ts,
            },
        );
        Ok(eid)
    }

    /// 整批改译文（票 13）：先校验全部句存在，再逐句写并留痕；共享 `ts`，不留下半批。
    fn edit_translations_batch(
        &mut self,
        edits: &[(i64, String)],
        ts: i64,
    ) -> StoreResult<Vec<i64>> {
        for (id, _) in edits {
            if !self.utterances.contains_key(id) {
                return Err(StoreError::NotFound("utterance"));
            }
        }
        let mut out = Vec::with_capacity(edits.len());
        for (id, new_value) in edits {
            let old = {
                let u = self
                    .utterances
                    .get_mut(id)
                    .ok_or(StoreError::NotFound("utterance"))?;
                let old = u.translated.replace(new_value.clone()).unwrap_or_default();
                u.edited = true;
                old
            };
            let eid = self.alloc();
            self.edits.insert(
                eid,
                Edit {
                    id: eid,
                    utterance_id: *id,
                    field: EditField::Translated,
                    old_value: old,
                    new_value: new_value.clone(),
                    ts,
                },
            );
            out.push(*id);
        }
        Ok(out)
    }

    fn list_edits(&self, utterance_id: i64) -> Vec<Edit> {
        let mut v: Vec<Edit> = self
            .edits
            .values()
            .filter(|e| e.utterance_id == utterance_id)
            .cloned()
            .collect();
        v.sort_by_key(|e| e.id);
        v
    }

    fn list_translation_edits(&self, session_id: i64) -> Vec<Edit> {
        let ids: std::collections::HashSet<i64> = self
            .utterances
            .values()
            .filter(|u| u.session_id == session_id)
            .map(|u| u.id)
            .collect();
        let mut v: Vec<Edit> = self
            .edits
            .values()
            .filter(|e| e.field == EditField::Translated && ids.contains(&e.utterance_id))
            .cloned()
            .collect();
        v.sort_by_key(|e| e.id);
        v
    }

    fn clear_audio_up_to(&mut self, cutoff_ms: i64) -> StoreResult<Vec<String>> {
        let mut out = Vec::new();
        for u in self.utterances.values_mut() {
            if u.ts <= cutoff_ms {
                out.extend(u.audio_path.take());
            }
        }
        Ok(out)
    }

    fn clear_audio_paths(&mut self, paths: &[String]) -> StoreResult<usize> {
        let mut n = 0;
        for u in self.utterances.values_mut() {
            if u.audio_path.as_ref().is_some_and(|p| paths.contains(p)) {
                u.audio_path = None;
                n += 1;
            }
        }
        Ok(n)
    }

    fn add_usage(
        &mut self,
        session_id: Option<i64>,
        ts: i64,
        task: UsageTask,
        backend: &str,
        in_tokens: i64,
        out_tokens: i64,
    ) -> StoreResult<i64> {
        if in_tokens < 0 || out_tokens < 0 {
            return Err(StoreError::Constraint("usage tokens must be >= 0"));
        }
        if let Some(s) = session_id {
            self.need_session(s)?;
        }
        let id = self.alloc();
        self.usage.insert(
            id,
            Usage {
                id,
                session_id,
                ts,
                task,
                backend: backend.to_string(),
                in_tokens,
                out_tokens,
            },
        );
        Ok(id)
    }

    fn list_usage(&self) -> Vec<Usage> {
        self.usage.values().cloned().collect()
    }

    fn clear_usage(&mut self) -> StoreResult<usize> {
        let n = self.usage.len() + self.cloud_usage.len();
        self.usage.clear();
        self.cloud_usage.clear();
        Ok(n)
    }

    fn add_cloud_usage(&mut self, u: NewCloudUsage) -> StoreResult<i64> {
        if u.audio_ms < 0 || u.in_tokens < 0 || u.out_tokens < 0 {
            return Err(StoreError::Constraint("cloud usage counters must be >= 0"));
        }
        if let Some(s) = u.session_id {
            self.need_session(s)?;
        }
        let id = self.alloc();
        self.cloud_usage.insert(
            id,
            CloudUsage {
                id,
                session_id: u.session_id,
                ts: u.ts,
                provider: u.provider,
                mode: u.mode,
                audio_ms: u.audio_ms,
                in_tokens: u.in_tokens,
                out_tokens: u.out_tokens,
            },
        );
        Ok(id)
    }

    fn update_cloud_usage(
        &mut self,
        id: i64,
        audio_ms: i64,
        in_tokens: i64,
        out_tokens: i64,
    ) -> StoreResult<()> {
        if audio_ms < 0 || in_tokens < 0 || out_tokens < 0 {
            return Err(StoreError::Constraint("cloud usage counters must be >= 0"));
        }
        let row = self
            .cloud_usage
            .get_mut(&id)
            .ok_or(StoreError::NotFound("cloud_usage"))?;
        row.audio_ms = audio_ms;
        row.in_tokens = in_tokens;
        row.out_tokens = out_tokens;
        Ok(())
    }

    fn list_cloud_usage(&self) -> Vec<CloudUsage> {
        self.cloud_usage.values().cloned().collect()
    }

    fn ensure_minutes(&mut self, session_id: i64, now: i64) -> StoreResult<i64> {
        self.need_session(session_id)?;
        if let Some(m) = self.minutes.values().find(|m| m.session_id == session_id) {
            return Ok(m.id);
        }
        let id = self.alloc();
        self.minutes.insert(
            id,
            Minutes {
                id,
                session_id,
                cursor_utt_id: 0,
                topics: "[]".into(),
                updated_at: now,
            },
        );
        Ok(id)
    }

    fn minutes_for_session(&self, session_id: i64) -> Option<Minutes> {
        self.minutes
            .values()
            .find(|m| m.session_id == session_id)
            .cloned()
    }

    fn get_minutes(&self, minutes_id: i64) -> StoreResult<Minutes> {
        self.minutes
            .get(&minutes_id)
            .cloned()
            .ok_or(StoreError::NotFound("minutes"))
    }

    fn commit_minutes_round(&mut self, c: MinutesCommit) -> StoreResult<Vec<i64>> {
        let cur = self
            .minutes
            .get(&c.minutes_id)
            .ok_or(StoreError::NotFound("minutes"))?
            .cursor_utt_id;
        if c.new_cursor < cur {
            return Err(StoreError::Constraint("cursor must not go backwards"));
        }
        // 删条目与话题写入是一个提交：先全部校验，任何一个不存在就整体不写。
        for item_id in &c.delete_item_ids {
            match self.items.get(item_id) {
                Some(it) if it.minutes_id == c.minutes_id => {}
                _ => return Err(StoreError::NotFound("minutes_item")),
            }
        }
        for item_id in &c.delete_item_ids {
            self.items.remove(item_id);
        }
        let mut ids = Vec::with_capacity(c.items.len());
        for it in c.items {
            let id = self.alloc();
            self.items.insert(
                id,
                MinutesItem {
                    id,
                    minutes_id: c.minutes_id,
                    kind: it.kind,
                    text: it.text,
                    state: ItemState::Open,
                    last_ref_round: c.round,
                    src_utt_ids: it.src_utt_ids,
                    pinned: false,
                    user_edited: false,
                },
            );
            ids.push(id);
        }
        if let Some(m) = self.minutes.get_mut(&c.minutes_id) {
            m.cursor_utt_id = c.new_cursor;
            if let Some(t) = c.topics {
                m.topics = t;
            }
            m.updated_at = c.now;
        }
        Ok(ids)
    }

    fn set_item_state(&mut self, item_id: i64, state: ItemState, round: i64) -> StoreResult<()> {
        let i = self
            .items
            .get_mut(&item_id)
            .ok_or(StoreError::NotFound("minutes_item"))?;
        i.state = state;
        i.last_ref_round = round;
        Ok(())
    }

    fn list_items(&self, minutes_id: i64) -> Vec<MinutesItem> {
        self.items
            .values()
            .filter(|i| i.minutes_id == minutes_id)
            .cloned()
            .collect()
    }

    fn get_item(&self, item_id: i64) -> StoreResult<MinutesItem> {
        self.items
            .get(&item_id)
            .cloned()
            .ok_or(StoreError::NotFound("minutes_item"))
    }

    fn insert_item(&mut self, minutes_id: i64, w: &ItemWrite) -> StoreResult<i64> {
        if !self.minutes.contains_key(&minutes_id) {
            return Err(StoreError::NotFound("minutes"));
        }
        let id = self.alloc();
        self.items.insert(
            id,
            MinutesItem {
                id,
                minutes_id,
                kind: w.kind,
                text: w.text.clone(),
                state: w.state,
                last_ref_round: w.last_ref_round,
                src_utt_ids: w.src_utt_ids.clone(),
                pinned: false,
                user_edited: false,
            },
        );
        Ok(id)
    }

    fn update_item(&mut self, item_id: i64, w: &ItemWrite) -> StoreResult<()> {
        let i = self
            .items
            .get_mut(&item_id)
            .ok_or(StoreError::NotFound("minutes_item"))?;
        i.kind = w.kind;
        i.text.clone_from(&w.text);
        i.state = w.state;
        i.last_ref_round = w.last_ref_round;
        i.src_utt_ids.clone_from(&w.src_utt_ids);
        Ok(())
    }

    fn edit_item_text(&mut self, item_id: i64, text: &str) -> StoreResult<()> {
        let i = self
            .items
            .get_mut(&item_id)
            .ok_or(StoreError::NotFound("minutes_item"))?;
        i.text = text.to_string();
        i.user_edited = true;
        Ok(())
    }

    fn set_item_pinned(&mut self, item_id: i64, pinned: bool) -> StoreResult<()> {
        self.items
            .get_mut(&item_id)
            .ok_or(StoreError::NotFound("minutes_item"))?
            .pinned = pinned;
        Ok(())
    }

    fn delete_item(&mut self, item_id: i64) -> StoreResult<()> {
        self.items
            .remove(&item_id)
            .map(|_| ())
            .ok_or(StoreError::NotFound("minutes_item"))
    }

    fn save_draft(&mut self, session_id: i64, payload: &str, ts: i64) -> StoreResult<()> {
        self.need_session(session_id)?;
        self.drafts.insert(session_id, (payload.to_string(), ts));
        Ok(())
    }

    fn load_draft(&self, session_id: i64) -> Option<(String, i64)> {
        self.drafts.get(&session_id).cloned()
    }

    fn clear_draft(&mut self, session_id: i64) {
        self.drafts.remove(&session_id);
    }

    fn add_background(
        &mut self,
        session_id: i64,
        fixed: &str,
        auto: &str,
        source: BgSource,
        ts: i64,
    ) -> StoreResult<i64> {
        self.need_session(session_id)?;
        let id = self.alloc();
        self.backgrounds.insert(
            id,
            BackgroundVersion {
                id,
                session_id,
                fixed_text: fixed.into(),
                auto_text: auto.into(),
                source,
                ts,
            },
        );
        let mut mine: Vec<i64> = self
            .backgrounds
            .values()
            .filter(|b| b.session_id == session_id)
            .map(|b| b.id)
            .collect();
        mine.sort_unstable();
        while mine.len() > BG_KEEP {
            let old = mine.remove(0);
            self.backgrounds.remove(&old);
        }
        Ok(id)
    }

    fn list_backgrounds(&self, session_id: i64) -> Vec<BackgroundVersion> {
        self.backgrounds
            .values()
            .filter(|b| b.session_id == session_id)
            .cloned()
            .collect()
    }

    fn list_glossary_tables(&self) -> Vec<GlossaryTable> {
        self.glossary.values().cloned().collect()
    }

    fn get_glossary_table(&self, id: &str) -> StoreResult<GlossaryTable> {
        self.glossary
            .get(id)
            .cloned()
            .ok_or(StoreError::NotFound("glossary_table"))
    }

    fn create_glossary_table(
        &mut self,
        name: &str,
        direction: GlossaryDirection,
        _now: i64,
    ) -> StoreResult<GlossaryTable> {
        let name = name.trim();
        if name.is_empty()
            || name.chars().count() > GLOSSARY_NAME_MAX_CHARS
            || self.glossary.values().any(|t| t.name == name)
        {
            return Err(StoreError::Constraint("glossary_name"));
        }
        if self.glossary.len() >= GLOSSARY_TABLES_MAX {
            return Err(StoreError::Constraint("glossary_tables_full"));
        }
        self.next_glossary += 1;
        let t = GlossaryTable {
            id: format!("g{}", self.next_glossary),
            name: name.to_string(),
            direction,
            enabled: true,
            words: Vec::new(),
        };
        self.glossary.insert(t.id.clone(), t.clone());
        Ok(t)
    }

    fn rename_glossary_table(&mut self, id: &str, name: &str) -> StoreResult<GlossaryTable> {
        let name = name.trim();
        if name.is_empty()
            || name.chars().count() > GLOSSARY_NAME_MAX_CHARS
            || self.glossary.values().any(|t| t.id != id && t.name == name)
        {
            return Err(StoreError::Constraint("glossary_name"));
        }
        let t = self
            .glossary
            .get_mut(id)
            .ok_or(StoreError::NotFound("glossary_table"))?;
        t.name = name.to_string();
        Ok(t.clone())
    }

    fn set_glossary_enabled(&mut self, id: &str, enabled: bool) -> StoreResult<GlossaryTable> {
        let t = self
            .glossary
            .get_mut(id)
            .ok_or(StoreError::NotFound("glossary_table"))?;
        t.enabled = enabled;
        Ok(t.clone())
    }

    fn add_glossary_word(&mut self, id: &str, word: &str) -> StoreResult<GlossaryTable> {
        let word = word.trim();
        if word.is_empty() || word.chars().count() > GLOSSARY_WORD_MAX_CHARS {
            return Err(StoreError::Constraint("glossary_word"));
        }
        let t = self
            .glossary
            .get_mut(id)
            .ok_or(StoreError::NotFound("glossary_table"))?;
        if !t.words.iter().any(|w| w.word == word) {
            if t.words.len() >= GLOSSARY_WORDS_PER_TABLE_MAX {
                return Err(StoreError::Constraint("glossary_full"));
            }
            t.words.push(GlossaryWord::new(word));
        }
        Ok(t.clone())
    }

    fn update_glossary_word(
        &mut self,
        id: &str,
        old_word: &str,
        new_word: &str,
    ) -> StoreResult<GlossaryTable> {
        let new_word = new_word.trim();
        if new_word.is_empty() || new_word.chars().count() > GLOSSARY_WORD_MAX_CHARS {
            return Err(StoreError::Constraint("glossary_word"));
        }
        let t = self
            .glossary
            .get_mut(id)
            .ok_or(StoreError::NotFound("glossary_table"))?;
        let Some(slot) = t.words.iter().position(|w| w.word == old_word) else {
            return Err(StoreError::NotFound("glossary_word"));
        };
        if new_word != old_word && t.words.iter().any(|w| w.word == new_word) {
            return Err(StoreError::Constraint("glossary_word"));
        }
        t.words[slot].word = new_word.to_string();
        Ok(t.clone())
    }

    fn set_glossary_word(
        &mut self,
        id: &str,
        word: &str,
        target: &str,
        misheard: &[String],
        enabled: bool,
    ) -> StoreResult<GlossaryTable> {
        let t = self
            .glossary
            .get_mut(id)
            .ok_or(StoreError::NotFound("glossary_table"))?;
        let Some(slot) = t.words.iter().position(|w| w.word == word) else {
            return Err(StoreError::NotFound("glossary_word"));
        };
        let mut deduped: Vec<String> = Vec::new();
        for item in misheard {
            let s = item.trim();
            if !s.is_empty() && !deduped.iter().any(|x| x == s) {
                deduped.push(s.to_string());
            }
        }
        t.words[slot].target = target.trim().to_string();
        t.words[slot].misheard = deduped;
        t.words[slot].enabled = enabled;
        Ok(t.clone())
    }

    fn remove_glossary_word(&mut self, id: &str, word: &str) -> StoreResult<GlossaryTable> {
        let t = self
            .glossary
            .get_mut(id)
            .ok_or(StoreError::NotFound("glossary_table"))?;
        t.words.retain(|w| w.word != word);
        Ok(t.clone())
    }

    fn delete_glossary_table(&mut self, id: &str) -> StoreResult<()> {
        if !self.glossary.contains_key(id) {
            return Err(StoreError::NotFound("glossary_table"));
        }
        if self.glossary.len() <= 1 {
            return Err(StoreError::Constraint("glossary_last_table"));
        }
        self.glossary.remove(id);
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn sess(no_save: bool) -> NewSession {
        NewSession {
            started_at: 1000,
            preset: "careful".into(),
            tier: Tier::B,
            peer_lang: "en".into(),
            my_lang: "zh".into(),
            title: None,
            no_save,
        }
    }

    #[test]
    fn fk_and_unique() {
        let mut s = MemoryStore::new();
        assert_eq!(
            s.add_utterance(NewUtterance::new(99, ChainKind::Listen, "x", 1)),
            Err(StoreError::NotFound("session"))
        );
        let a = s.create_session(sess(false)).unwrap();
        let b = s.create_session(sess(false)).unwrap();
        let sp1 = s.upsert_speaker(a, "spk0").unwrap();
        assert_eq!(s.upsert_speaker(a, "spk0").unwrap(), sp1);
        let sp_b = s.upsert_speaker(b, "spk0").unwrap();
        assert_ne!(sp1, sp_b);
        let mut u = NewUtterance::new(a, ChainKind::Listen, "x", 1);
        u.speaker_id = Some(sp_b);
        assert!(matches!(s.add_utterance(u), Err(StoreError::Constraint(_))));
        u = NewUtterance::new(a, ChainKind::Listen, "x", 1);
        u.speaker_id = Some(12345);
        assert!(matches!(s.add_utterance(u), Err(StoreError::Constraint(_))));
    }

    #[test]
    fn seq_monotonic_and_ordering() {
        let mut s = MemoryStore::new();
        let a = s.create_session(sess(false)).unwrap();
        let u1 = s
            .add_utterance(NewUtterance::new(a, ChainKind::Listen, "1", 1))
            .unwrap();
        let u2 = s
            .add_utterance(NewUtterance::new(a, ChainKind::Listen, "2", 2))
            .unwrap();
        assert_eq!(s.get_utterance(u1).unwrap().seq, Some(1));
        assert_eq!(s.get_utterance(u2).unwrap().seq, Some(2));
        let ids: Vec<i64> = s.list_utterances(a).iter().map(|u| u.id).collect();
        assert_eq!(ids, vec![u1, u2]);
    }

    #[test]
    fn backfill_translation_and_status() {
        let mut s = MemoryStore::new();
        let a = s.create_session(sess(false)).unwrap();
        let mut n = NewUtterance::new(a, ChainKind::Listen, "hello", 1);
        n.tr_status = Stage::Pending;
        let u = s.add_utterance(n).unwrap();
        s.set_translation(u, "你好", "deepseek", "m1", Some(80))
            .unwrap();
        let g = s.get_utterance(u).unwrap();
        assert_eq!(
            (g.tr_status, g.backend.as_deref(), g.model.as_deref()),
            (Stage::Done, Some("deepseek"), Some("m1"))
        );
        s.set_tts_status(u, TtsStatus::Played, true).unwrap();
        assert!(s.get_utterance(u).unwrap().sent);
    }

    #[test]
    fn clear_context_keeps_history_and_cancel_excludes() {
        let mut s = MemoryStore::new();
        let a = s.create_session(sess(false)).unwrap();
        let u1 = s
            .add_utterance(NewUtterance::new(a, ChainKind::Speak, "a", 1))
            .unwrap();
        s.add_utterance(NewUtterance::new(a, ChainKind::Speak, "b", 2))
            .unwrap();
        s.set_cancelled(u1).unwrap();
        assert!(!s.get_utterance(u1).unwrap().in_context);
        s.clear_context(a).unwrap();
        let all = s.list_utterances(a);
        assert_eq!(all.len(), 2);
        assert!(all.iter().all(|u| !u.in_context));
    }

    #[test]
    fn edits_recorded() {
        let mut s = MemoryStore::new();
        let a = s.create_session(sess(false)).unwrap();
        let u = s
            .add_utterance(NewUtterance::new(a, ChainKind::Listen, "old", 1))
            .unwrap();
        s.edit_utterance(u, EditField::Raw, "new", 5).unwrap();
        let e = s.list_edits(u);
        assert_eq!(
            (e[0].old_value.as_str(), e[0].new_value.as_str()),
            ("old", "new")
        );
        assert!(s.get_utterance(u).unwrap().edited);
    }

    #[test]
    fn speaker_merge_rules() {
        let mut s = MemoryStore::new();
        let a = s.create_session(sess(false)).unwrap();
        let b = s.create_session(sess(false)).unwrap();
        let x = s.upsert_speaker(a, "spk0").unwrap();
        let y = s.upsert_speaker(a, "spk1").unwrap();
        let z = s.upsert_speaker(b, "spk0").unwrap();
        assert!(s.merge_speaker(x, x).is_err());
        assert!(s.merge_speaker(x, z).is_err());
        s.merge_speaker(x, y).unwrap();
        assert!(s.merge_speaker(y, x).is_err()); // 成环
    }

    #[test]
    fn heartbeat_interrupt_detection() {
        let mut s = MemoryStore::new();
        let a = s.create_session(sess(false)).unwrap(); // heartbeat=1000
        s.heartbeat(a, 5000).unwrap();
        assert!(s.mark_interrupted(65_000, Some(60_000)).is_empty()); // 恰好 60s 不算超
        assert_eq!(s.mark_interrupted(65_001, Some(60_000)), vec![a]);
        assert_eq!(s.get_session(a).unwrap().status, SessionStatus::Interrupted);
    }

    #[test]
    fn no_save_purges_text_on_end() {
        let mut s = MemoryStore::new();
        let a = s.create_session(sess(true)).unwrap();
        let mut n = NewUtterance::new(a, ChainKind::Listen, "secret", 1);
        n.audio_path = Some("a.wav".into());
        let u = s.add_utterance(n).unwrap();
        s.edit_utterance(u, EditField::Raw, "x", 2).unwrap();
        s.ensure_minutes(a, 1).unwrap();
        s.save_draft(a, "{}", 1).unwrap();
        s.end_session(a, 10).unwrap();
        assert!(s.list_utterances(a).is_empty());
        assert!(s.load_draft(a).is_none());
        assert_eq!(s.get_session(a).unwrap().status, SessionStatus::Ended);
        // 普通会话不清除
        let b = s.create_session(sess(false)).unwrap();
        s.add_utterance(NewUtterance::new(b, ChainKind::Listen, "k", 1))
            .unwrap();
        s.end_session(b, 10).unwrap();
        assert_eq!(s.list_utterances(b).len(), 1);
    }

    #[test]
    fn clear_usage_removes_only_usage_rows() {
        let mut s = MemoryStore::new();
        let a = s.create_session(sess(false)).unwrap();
        s.add_usage(Some(a), 1, UsageTask::Translate, "b", 1, 1)
            .unwrap();
        s.add_usage(None, 2, UsageTask::Minutes, "b", 2, 2).unwrap();
        assert_eq!(s.clear_usage().unwrap(), 2);
        assert!(s.list_usage().is_empty());
        assert_eq!(s.list_sessions().len(), 1, "会话不受影响");
        assert_eq!(s.clear_usage().unwrap(), 0, "幂等");
    }

    #[test]
    fn delete_cascades_and_clear_all_returns_audio() {
        let mut s = MemoryStore::new();
        let a = s.create_session(sess(false)).unwrap();
        let mut n = NewUtterance::new(a, ChainKind::Listen, "k", 1);
        n.audio_path = Some("a.wav".into());
        s.add_utterance(n).unwrap();
        s.add_usage(Some(a), 1, UsageTask::Translate, "b", 1, 1)
            .unwrap();
        let m = s.ensure_minutes(a, 1).unwrap();
        assert_eq!(s.ensure_minutes(a, 2).unwrap(), m);
        let paths = s.clear_all().unwrap();
        assert_eq!(paths, vec!["a.wav".to_string()]);
        assert!(s.list_sessions().is_empty() && s.list_usage().is_empty());
        let c = s.create_session(sess(false)).unwrap();
        assert!(c > a);
        s.delete_session(c).unwrap();
        assert_eq!(s.delete_session(c), Err(StoreError::NotFound("session")));
    }

    #[test]
    fn background_keeps_three() {
        let mut s = MemoryStore::new();
        let a = s.create_session(sess(false)).unwrap();
        for i in 0..5 {
            s.add_background(a, "f", "a", BgSource::Minutes, i).unwrap();
        }
        let v = s.list_backgrounds(a);
        assert_eq!(v.iter().map(|b| b.ts).collect::<Vec<_>>(), vec![2, 3, 4]);
    }

    #[test]
    fn clear_audio_boundary_inclusive() {
        let mut s = MemoryStore::new();
        let a = s.create_session(sess(false)).unwrap();
        for ts in [10, 20] {
            let mut n = NewUtterance::new(a, ChainKind::Listen, "k", ts);
            n.audio_path = Some(format!("{ts}.wav"));
            s.add_utterance(n).unwrap();
        }
        assert_eq!(s.clear_audio_up_to(10).unwrap(), vec!["10.wav".to_string()]);
        assert_eq!(s.clear_audio_up_to(10).unwrap(), Vec::<String>::new());
    }
}
