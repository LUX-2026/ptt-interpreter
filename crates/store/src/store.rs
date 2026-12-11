//! Store trait：同步接口，语义对应 spec/db.sql。日后由 rusqlite 实现同一 trait。
//! 外键/唯一约束语义：违反返回 `StoreError::Constraint`（不含任何文本内容）。

use crate::model::*;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StoreError {
    #[error("not found: {0}")]
    NotFound(&'static str),
    #[error("constraint violated: {0}")]
    Constraint(&'static str),
    #[error("io: {0}")]
    Io(String),
    /// 磁盘空间不足（SQLite `SQLITE_FULL`）：写入失败，库本身完好，空间恢复后可继续写。
    #[error("disk full")]
    DiskFull,
    /// 库文件损坏或根本不是 SQLite 库（`SQLITE_CORRUPT` / `SQLITE_NOTADB`）：应隔离保留后换新库。
    #[error("database corrupt")]
    Corrupt,
    /// 库以只读方式打开（版本高于程序或迁移失败）：写入被 SQLite 拒绝，库本身完好。
    #[error("database is read-only")]
    ReadOnly,
}

impl StoreError {
    /// 是否值得把库文件改名隔离（只有“损坏”类；权限/占用/磁盘满都不是）。
    pub fn is_corrupt(&self) -> bool {
        matches!(self, Self::Corrupt)
    }

    pub fn is_disk_full(&self) -> bool {
        matches!(self, Self::DiskFull)
    }
}

pub type StoreResult<T> = Result<T, StoreError>;

/// 以只读方式打开持久化文件的原因（config 与 session.db 共用形状）。
/// 上层据此区分启动提示：旧版本数据（`NewerVersion`）与迁移失败（`MigrationFailed`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadOnlyReason {
    /// 文件版本高于当前程序（用户装了旧版）。
    NewerVersion { found: u32 },
    /// 迁移步骤失败：原文件保留、不落盘，只读运行。
    MigrationFailed { found: u32 },
}

/// 说话人回填撤销日志的条数上限（v14 / bl-09）：全局只保留最新这么多次操作，更早的按写入顺序裁掉。
/// 与 `spec/db.sql` 的 `backfill_ops` 注释同口径。
pub const BACKFILL_MAX_OPS: i64 = 100;

/// 纪要一轮的提交内容（与游标同一原子操作）。
#[derive(Debug, Clone, PartialEq)]
pub struct MinutesCommit {
    pub minutes_id: i64,
    pub new_cursor: i64,
    pub topics: Option<String>,
    pub items: Vec<NewItem>,
    pub round: i64,
    pub now: i64,
    /// 同一事务里删掉的条目（用户删条目：删除与话题 `item_ids` 的摘除必须一起成功或一起回滚）。
    /// 空 = 不删。条目不存在 → `NotFound("minutes_item")`，整次提交不写。
    pub delete_item_ids: Vec<i64>,
}

pub trait Store {
    /// 本实现背后的库文件（内存实现为 `None`）。清除历史时用它判断磁盘上的 `session.db` 是否由当前库管理。
    fn backing_path(&self) -> Option<&std::path::Path> {
        None
    }

    // 会话
    fn create_session(&mut self, s: NewSession) -> StoreResult<i64>;
    /// 建一条来源为「总结」的会话（WB-2）：只为保存及时总结条目，不等同于用户显式开始的记录。
    /// 默认实现退回普通会话（内存实现按普通记录处理，SQLite 覆盖为 `source='summary'`）。
    fn create_summary_session(&mut self, s: NewSession) -> StoreResult<i64> {
        self.create_session(s)
    }
    fn get_session(&self, id: i64) -> StoreResult<Session>;
    fn list_sessions(&self) -> Vec<Session>;
    /// 各会话的句子数（P3-v1-07-2：历史列表一次取全，避免每场会话各取一遍全文）。无句子的会话可缺省。
    /// 默认实现逐场统计；SQLite 覆盖为一条 `GROUP BY`。
    fn utterance_counts(&self) -> std::collections::HashMap<i64, u32> {
        self.list_sessions()
            .into_iter()
            .map(|s| {
                let n = u32::try_from(self.list_utterances(s.id).len()).unwrap_or(u32::MAX);
                (s.id, n)
            })
            .collect()
    }
    /// 各会话按方案（本地/云端）的句数（票 17：历史列表短标与过滤）。含取消句。
    /// 默认实现逐场统计；SQLite 覆盖为一条 `GROUP BY session_id, scheme`。
    fn utterance_scheme_counts(&self) -> std::collections::HashMap<i64, SchemeCounts> {
        let mut out = std::collections::HashMap::new();
        for s in self.list_sessions() {
            let mut c = SchemeCounts::default();
            for u in self.list_utterances(s.id) {
                match u.scheme {
                    UtteranceScheme::Local => c.local = c.local.saturating_add(1),
                    UtteranceScheme::Cloud => c.cloud = c.cloud.saturating_add(1),
                }
            }
            out.insert(s.id, c);
        }
        out
    }
    fn heartbeat(&mut self, id: i64, now: i64) -> StoreResult<()>;
    /// 标记非用户主动的结束原因（票 72，v11）。须在 `end_session` 前调用；会话不存在 → `NotFound("session")`。
    /// 只写事实，不按结束时间推断；同一场重复写以最后一次为准。
    fn set_end_reason(&mut self, id: i64, reason: EndReason) -> StoreResult<()>;
    /// 结束会话；`no_save` 的会话同时清除正文（utterances/edits/minutes/draft/background/speakers），仅保留会话行。
    /// 返回待删音频路径（仅 `no_save` 会话的正文被清时非空；调用方负责删文件，否则成为孤儿文件）。
    /// SQLite 后端对 `no_save` 会话的清除额外做 checkpoint + VACUUM（见 [`Store::scrub_deleted`]）。
    fn end_session(&mut self, id: i64, now: i64) -> StoreResult<Vec<String>>;
    /// 把 running 且心跳超时（`now - 心跳 > timeout_ms`，实现须用 saturating/checked 减法）的会话置 interrupted，
    /// 返回其 id。`timeout_ms = None` 表示调用方已持 single-instance 锁：所有 running 会话一律算中断（不做减法比较）。
    /// 置 interrupted 时同时记下异常区间：起点 = 最后心跳（缺则开始时间），终点 = `now`。
    fn mark_interrupted(&mut self, now: i64, timeout_ms: Option<i64>) -> Vec<i64>;
    /// 清除会话正文（utterances/edits/minutes/draft/background/speakers），保留会话行；幂等。
    /// 返回 (是否确有内容被清, 待删音频路径)。用于崩溃/中断后的 no_save 会话与「不保存历史」策略。
    fn purge_session_body(&mut self, id: i64) -> StoreResult<(bool, Vec<String>)>;
    /// 改场次名称；`None`/空白恢复默认名（行内仍显示时间）。名称去首尾空白，最多 100 字。
    fn rename_session(&mut self, id: i64, title: Option<&str>) -> StoreResult<()>;
    /// 删除会话（级联）。
    fn delete_session(&mut self, id: i64) -> StoreResult<()>;
    /// 一键清除：删除全部会话及关联数据，返回被清掉的音频路径（调用方删文件）。
    /// 失败返回 `Err`（不得把“没清成”伪装成“没有内容”：调用方据此如实报告清除结果）。
    fn clear_all(&mut self) -> StoreResult<Vec<String>>;

    /// 把已删除的内容从库文件/WAL 里物理抹掉（SQLite：`wal_checkpoint(TRUNCATE)` + `VACUUM`；内存库空操作）。
    /// 用户主动清除后调用；`VACUUM` 与库体积成正比，所以不在每次会话结束时调用。
    fn scrub_deleted(&mut self) -> StoreResult<()> {
        Ok(())
    }

    // 说话人
    /// (session_id,label) 唯一：已存在则返回原 id。
    fn upsert_speaker(&mut self, session_id: i64, label: &str) -> StoreResult<i64>;
    /// 用户改名：写显示名并把 `name_source` 置为 `user`。
    fn rename_speaker(&mut self, id: i64, display_name: &str) -> StoreResult<()>;
    /// 合并：同会话、不可自指、不可成环。
    fn merge_speaker(&mut self, id: i64, into: i64) -> StoreResult<()>;
    fn list_speakers(&self, session_id: i64) -> Vec<Speaker>;
    fn get_speaker(&self, id: i64) -> StoreResult<Speaker>;
    /// 改显示名；`None`/空白恢复默认称呼（清空 display_name 与 `name_source`）；非空按 `user` 记来源。
    fn set_speaker_name(&mut self, id: i64, name: Option<&str>) -> StoreResult<()>;
    /// 撤销合并：把 `merged_into` 置空。
    fn unmerge_speaker(&mut self, id: i64) -> StoreResult<()>;
    /// 改一句的说话人归属（同会话）；`None` = 未归属。
    fn set_utterance_speaker(&mut self, utt_id: i64, speaker: Option<i64>) -> StoreResult<()>;

    // 说话人回填撤销日志（v14 / bl-09）：跨重启保留；`payload` 由 app 层序列化，store 不解释内容。
    /// 追加一条日志并返回 `op_id`（即行 id，只增不复用）；超过 [`BACKFILL_MAX_OPS`] 时按 id 从旧到新裁掉。
    /// 会话不存在 → `NotFound("session")`。
    fn backfill_push(&mut self, session_id: i64, payload: &str) -> StoreResult<i64>;
    /// 按 `op_id` 取出并删除；不存在返回 `None`。读出的 `payload` 由调用方反序列化。
    fn backfill_take(&mut self, op_id: i64) -> StoreResult<Option<BackfillOp>>;
    /// 撤销失败时把操作原样放回（沿用同一 `op_id`），用户可重试。
    fn backfill_put_back(&mut self, op: BackfillOp) -> StoreResult<()>;
    /// 删除某场的全部回填日志（会话删除/清除时；外键级联之外的显式兜底）。
    fn backfill_forget_session(&mut self, session_id: i64) -> StoreResult<()>;
    /// 清空全部回填日志（清空历史时）。
    fn backfill_clear(&mut self) -> StoreResult<()>;
    /// 当前日志条数（测试/诊断）。
    fn backfill_count(&self) -> u32;
    /// 按 `id` 倒序返回最近的日志（`session_id=None` = 全部会话），最多 `limit` 条；不删除。
    /// 供前端跨重启重建撤销栈（`backfill_recent`），`payload` 由调用方反序列化。
    fn backfill_recent(&self, session_id: Option<i64>, limit: usize) -> Vec<BackfillOp>;

    /// 历史全文检索：空格分词、全部命中（原文、当前译文，或编辑留痕里的旧译文别名），按时间新到旧，最多 `limit` 条。
    /// 旧译文别名（ADR-0021）命中时返回的仍是当前 `raw`/`translated`，不是旧值。
    /// 票 14：每个词先按当前启用术语表（整表 + 逐词启用）扩展为等价形式组——与词条 `word` 或任一
    /// `misheard` 大小写不敏感地完全相等时，把该词条的 `word` 与全部 `misheard` 并入；组内 OR、组间 AND，
    /// 每个形式仍按 ≥3 字 FTS / 1–2 字 LIKE 匹配。表方向不筛选；无词表时行为与旧口径一致。
    /// 结果含文本，调用方不得写日志。
    fn search_utterances(&self, query: &str, limit: usize) -> Vec<SearchHit>;
    /// 会后总结（D1）：写入/覆盖一场的总结；`session_id` 不存在返回 `NotFound("session")`。
    fn set_session_summary(
        &mut self,
        session_id: i64,
        text: &str,
        provider: &str,
        prompt: &str,
        updated_at: i64,
        entries: &[crate::model::SessionSummaryEntry],
    ) -> StoreResult<()>;
    /// 一场的会后总结；没有返回 `None`。
    fn session_summary(&self, session_id: i64) -> Option<SessionSummaryText>;
    /// 总结正文全文检索（与 `search_utterances` 同一分词、术语表等价扩展与回退口径）。
    fn search_summaries(&self, _query: &str, _limit: usize) -> Vec<SummarySearchHit> {
        Vec::new()
    }

    // 句子
    fn add_utterance(&mut self, u: NewUtterance) -> StoreResult<i64>;
    fn get_utterance(&self, id: i64) -> StoreResult<Utterance>;
    /// 按 seq（缺省按 id）升序。
    fn list_utterances(&self, session_id: i64) -> Vec<Utterance>;
    /// 补译/补识别回填：写 translated/backend/model/tr_status。
    fn set_translation(
        &mut self,
        id: i64,
        translated: &str,
        backend: &str,
        model: &str,
        translate_ms: Option<i64>,
    ) -> StoreResult<()>;
    fn set_tr_status(&mut self, id: i64, st: Stage) -> StoreResult<()>;
    fn set_asr_result(&mut self, id: i64, raw: &str, asr_ms: Option<i64>) -> StoreResult<()>;
    fn set_tts_status(&mut self, id: i64, st: TtsStatus, sent: bool) -> StoreResult<()>;
    fn set_cancelled(&mut self, id: i64) -> StoreResult<()>;
    /// 撤回窗口内撤回：`cancelled=1,undone=1`，不入上下文（G19）。
    fn set_undone(&mut self, id: i64) -> StoreResult<()>;
    /// 标/清一句的发送失败标记（发言链路写入虚拟麦克风失败）；不存在返回 `NotFound("utterance")`。
    fn set_send_failed(&mut self, id: i64, failed: bool) -> StoreResult<()>;
    /// 清空上下文：只置 in_context=0，字幕历史保留。
    fn clear_context(&mut self, session_id: i64) -> StoreResult<()>;
    /// 编辑：记 edits，置 edited=1。
    fn edit_utterance(
        &mut self,
        id: i64,
        field: EditField,
        new_value: &str,
        ts: i64,
    ) -> StoreResult<i64>;
    fn list_edits(&self, utterance_id: i64) -> Vec<Edit>;
    /// 整批改译文（ADR-0021，票 13 同词替换）：把每句 `translated` 写成新值、置 `edited=1`，
    /// 并给每句追加一条 `field='translated'` 留痕（整批共享同一个 `ts`）。同一事务内
    /// “先校验全部句存在、再写”，任一句不存在则整体不写；成功后返回受影响句 id（与入参同序）。
    /// 调用方负责只传本场、可编辑、结果非空且不超过字数上限的句子。
    fn edit_translations_batch(
        &mut self,
        edits: &[(i64, String)],
        ts: i64,
    ) -> StoreResult<Vec<i64>>;
    /// 一场会话里所有「译文编辑」留痕（`field='translated'`，按 id 升序）。
    /// 历史页据此给每句补原译文（首条 `old_value`）与编辑时间（末条 `ts`）；旧值同时是搜索别名。
    /// 结果含文本，调用方不得写日志。
    fn list_translation_edits(&self, session_id: i64) -> Vec<Edit>;
    /// 清除 ts <= cutoff 的音频路径（含边界），返回被清路径。
    fn clear_audio_up_to(&mut self, cutoff_ms: i64) -> StoreResult<Vec<String>>;
    /// 清除指定音频路径在库里的引用（磁盘清理按总量上限删了文件后调用，避免悬空 `audio_path`，R-B6），返回清掉的行数。
    fn clear_audio_paths(&mut self, paths: &[String]) -> StoreResult<usize>;

    // 用量
    fn add_usage(
        &mut self,
        session_id: Option<i64>,
        ts: i64,
        task: UsageTask,
        backend: &str,
        in_tokens: i64,
        out_tokens: i64,
    ) -> StoreResult<i64>;
    fn list_usage(&self) -> Vec<Usage>;
    /// 清空全部用量行（“清除用量统计”，W1；票 17 起同时清云端用量行）；返回删除的行数。不影响会话与历史。
    fn clear_usage(&mut self) -> StoreResult<usize>;
    /// 追加一条云端方案用量（票 17）。只记录真实计数；不设上限、不拦截。
    fn add_cloud_usage(&mut self, u: NewCloudUsage) -> StoreResult<i64>;
    /// 覆盖一条云端用量行的真实计数（票 07）：建连时建行，句末/断连把累计值刷进同一行，
    /// 因此 `calls` 仍是真实建连次数。行不存在返回 `NotFound("cloud_usage")`，负数返回 `Constraint`。
    fn update_cloud_usage(
        &mut self,
        id: i64,
        audio_ms: i64,
        in_tokens: i64,
        out_tokens: i64,
    ) -> StoreResult<()>;
    /// 全部云端用量行（按 id 升序）；趋势/诊断页按 `ts` 过滤由调用方聚合。
    fn list_cloud_usage(&self) -> Vec<CloudUsage>;

    // 纪要
    /// 每会话一份；已存在则返回现有 id。
    fn ensure_minutes(&mut self, session_id: i64, now: i64) -> StoreResult<i64>;
    fn get_minutes(&self, minutes_id: i64) -> StoreResult<Minutes>;
    /// 按会话查纪要（只读，不创建）；崩溃恢复判定用。
    fn minutes_for_session(&self, session_id: i64) -> Option<Minutes>;
    /// 原子提交一轮：游标只能前进（new_cursor < 当前 → Constraint），写入条目与 topics。返回新条目 id。
    fn commit_minutes_round(&mut self, c: MinutesCommit) -> StoreResult<Vec<i64>>;
    fn set_item_state(&mut self, item_id: i64, state: ItemState, round: i64) -> StoreResult<()>;
    fn list_items(&self, minutes_id: i64) -> Vec<MinutesItem>;
    fn get_item(&self, item_id: i64) -> StoreResult<MinutesItem>;
    /// 引擎同步：新增一条（`pinned`/`user_edited` 默认 0）。返回条目 id。
    fn insert_item(&mut self, minutes_id: i64, w: &ItemWrite) -> StoreResult<i64>;
    /// 引擎同步：覆盖 kind/text/state/last_ref_round/src_utt_ids；不动 `pinned`/`user_edited`。
    fn update_item(&mut self, item_id: i64, w: &ItemWrite) -> StoreResult<()>;
    /// 用户改文本：置 `user_edited=1`。
    fn edit_item_text(&mut self, item_id: i64, text: &str) -> StoreResult<()>;
    fn set_item_pinned(&mut self, item_id: i64, pinned: bool) -> StoreResult<()>;
    fn delete_item(&mut self, item_id: i64) -> StoreResult<()>;
    fn save_draft(&mut self, session_id: i64, payload: &str, ts: i64) -> StoreResult<()>;
    fn load_draft(&self, session_id: i64) -> Option<(String, i64)>;
    fn clear_draft(&mut self, session_id: i64);

    // 会议背景版本（每会话仅保留最近 3 版）
    fn add_background(
        &mut self,
        session_id: i64,
        fixed: &str,
        auto: &str,
        source: BgSource,
        ts: i64,
    ) -> StoreResult<i64>;
    fn list_backgrounds(&self, session_id: i64) -> Vec<BackgroundVersion>;

    // 术语表（票 33；与历史/音色完全独立，删表不影响它们）
    /// 全部表，按创建顺序；每张表带按加入顺序排列的词。
    fn list_glossary_tables(&self) -> Vec<GlossaryTable>;
    fn get_glossary_table(&self, id: &str) -> StoreResult<GlossaryTable>;
    /// 新建（默认整表启用）。名字去首尾空白后 1–20 字、不重名；最多 12 张；方向可为 peer/mine/both。
    fn create_glossary_table(
        &mut self,
        name: &str,
        direction: GlossaryDirection,
        now: i64,
    ) -> StoreResult<GlossaryTable>;
    /// 改名（1–20 字、不重名）。
    fn rename_glossary_table(&mut self, id: &str, name: &str) -> StoreResult<GlossaryTable>;
    /// 整表开关（可同时启用多张）。
    fn set_glossary_enabled(&mut self, id: &str, enabled: bool) -> StoreResult<GlossaryTable>;
    /// 加词（去首尾空白；空/超 40 字拒绝；同表同词幂等；每表最多 200 条，超了 `Constraint("glossary_full")`）。
    fn add_glossary_word(&mut self, id: &str, word: &str) -> StoreResult<GlossaryTable>;
    /// 删词（不存在也成功；返回表）。
    fn remove_glossary_word(&mut self, id: &str, word: &str) -> StoreResult<GlossaryTable>;
    /// 原地改词（N-1108）：`new_word` 走与加词相同的长度校验；`old_word` 不存在则 `NotFound("glossary_word")`；
    /// 改成同表已有词拒绝（`Constraint("glossary_word")`）；满额表也可改，不占新槽。
    fn update_glossary_word(
        &mut self,
        id: &str,
        old_word: &str,
        new_word: &str,
    ) -> StoreResult<GlossaryTable>;
    /// 写词条的目标译名 / 「常被听成」/ 逐词开关（票 21）；词不存在 `NotFound("glossary_word")`，不增删词条。
    /// `target` 去首尾空白后可为空（缺译名）；`misheard` 逐项去空白、丢空项，保序去重。
    fn set_glossary_word(
        &mut self,
        id: &str,
        word: &str,
        target: &str,
        misheard: &[String],
        enabled: bool,
    ) -> StoreResult<GlossaryTable>;
    /// 删表（级联删词）。至少保留一张表，否则 `Constraint("glossary_last_table")`。不动历史与音色。
    fn delete_glossary_table(&mut self, id: &str) -> StoreResult<()>;
}
