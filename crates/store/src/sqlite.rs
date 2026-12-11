//! SQLite 后端（rusqlite bundled + rusqlite_migration）。语义与 `MemoryStore` 一致，schema 见 spec/db.sql。
//!
//! 要点：
//! - 开库：目录自动创建、新库创建即 0600（`ptt_platform::fs_perm`，业务 crate 不写平台条件编译）、
//!   WAL、`foreign_keys=ON`、`busy_timeout`；迁移交给 `rusqlite_migration`（`user_version` 即已应用步数，
//!   与 spec 的 user_version 语义一致）；迁移前复制 `session.db.bak.<旧版本>`；库版本高于程序则只读打开。
//! - 所有 SQL 参数化；多语句写操作走事务（`end_session(no_save)`、`commit_minutes_round`、清除类）。
//! - 错误只保留错误码类别，不带 SQL 文本/参数（避免识别/翻译文本进日志）。
//! - trait 的读方法签名是不可失败的（`Vec`/`Option`）：底层出错时返回空，不 panic；写方法返回 `StoreError`。
//! - 与 MemoryStore 的差异：id 为每表独立的 rowid（`clear_all` 后可能从 1 重新开始）；见后续评估（FT-60）。

use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::types::Type;
use rusqlite::{params, Connection, ErrorCode, OpenFlags, OptionalExtension, Row};
use rusqlite_migration::{Migrations, M};

use crate::migrations::{
    backup_name, CURRENT_USER_VERSION, SCHEMA_V1, STEP_10_TO_11_BODY, STEP_11_TO_12_BODY,
    STEP_12_TO_13_BODY, STEP_13_TO_14_BODY, STEP_1_TO_2_BODY, STEP_2_TO_3_BODY, STEP_3_TO_4_BODY,
    STEP_4_TO_5_BODY, STEP_5_TO_6_BODY, STEP_6_TO_7_BODY, STEP_7_TO_8_BODY, STEP_8_TO_9_BODY,
    STEP_9_TO_10_BODY,
};
use crate::model::*;
use crate::store::{
    MinutesCommit, ReadOnlyReason, Store, StoreError, StoreResult, BACKFILL_MAX_OPS,
};

const BG_KEEP: i64 = 3;
const BUSY_TIMEOUT: Duration = Duration::from_millis(5_000);

const SESSION_COLS: &str =
    "id,started_at,ended_at,preset,tier,peer_lang,my_lang,title,heartbeat_at,status,no_save,source,end_reason,abnormal_from,abnormal_to";
const UTT_COLS: &str = "id,session_id,chain,speaker_id,raw,translated,edited,in_context,sent,cancelled,ts,asr_ms,translate_ms,tts_ms,seq,backend,model,asr_status,tr_status,tts_status,audio_path,undone,scheme,provider,mode,send_failed";

/// 总结段落编码成 JSON（`[{text,src_utt_ids}]`；v7 列）。
fn encode_entries(entries: &[SessionSummaryEntry]) -> String {
    let v: Vec<serde_json::Value> = entries
        .iter()
        .map(|e| serde_json::json!({"text": e.text, "src_utt_ids": e.src_utt_ids}))
        .collect();
    serde_json::Value::Array(v).to_string()
}

/// 解码 v7 的段落列；旧行/坏数据一律降级为空（界面按整篇正文显示）。
fn decode_entries(raw: &str) -> Vec<SessionSummaryEntry> {
    let Ok(serde_json::Value::Array(a)) = serde_json::from_str::<serde_json::Value>(raw) else {
        return Vec::new();
    };
    a.iter()
        .filter_map(|e| {
            let text = e.get("text")?.as_str()?.to_string();
            let src_utt_ids = e
                .get("src_utt_ids")
                .and_then(|x| x.as_array())
                .map(|ids| ids.iter().filter_map(|i| i.as_i64()).collect())
                .unwrap_or_default();
            Some(SessionSummaryEntry { text, src_utt_ids })
        })
        .collect()
}

/// 「常被听成」编码成 JSON 字符串数组（v10 列，与 `topics`/`src_utt_ids` 同表做法一致）。
fn encode_misheard(items: &[String]) -> String {
    serde_json::Value::Array(items.iter().map(|s| serde_json::json!(s)).collect()).to_string()
}

/// 解码 v10 的「常被听成」列；旧行/坏数据一律降级为空数组。
fn decode_misheard(raw: &str) -> Vec<String> {
    match serde_json::from_str::<serde_json::Value>(raw) {
        Ok(serde_json::Value::Array(a)) => a
            .into_iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect(),
        _ => Vec::new(),
    }
}

/// 规范「常被听成」输入：逐项去首尾空白、丢空项、保序去重。
fn normalize_misheard(items: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in items {
        let s = item.trim();
        if !s.is_empty() && !out.iter().any(|x| x == s) {
            out.push(s.to_string());
        }
    }
    out
}

fn migrations() -> Migrations<'static> {
    // user_version = 已应用步数：第 1 步 = v1 基线，第 2 步 = v1→v2，第 3 步 = v2→v3，第 4 步 = v3→v4。新增步骤只能追加。
    Migrations::new(vec![
        M::up(SCHEMA_V1),
        M::up(STEP_1_TO_2_BODY),
        M::up(STEP_2_TO_3_BODY),
        M::up(STEP_3_TO_4_BODY),
        M::up(STEP_4_TO_5_BODY),
        M::up(STEP_5_TO_6_BODY),
        M::up(STEP_6_TO_7_BODY),
        M::up(STEP_7_TO_8_BODY),
        M::up(STEP_8_TO_9_BODY),
        M::up(STEP_9_TO_10_BODY),
        M::up(STEP_10_TO_11_BODY),
        M::up(STEP_11_TO_12_BODY),
        M::up(STEP_12_TO_13_BODY),
        M::up(STEP_13_TO_14_BODY),
    ])
}

pub(crate) fn map_err(e: rusqlite::Error) -> StoreError {
    match e {
        rusqlite::Error::QueryReturnedNoRows => StoreError::NotFound("row"),
        rusqlite::Error::SqliteFailure(f, _) if f.code == ErrorCode::ConstraintViolation => {
            StoreError::Constraint("sqlite constraint")
        }
        rusqlite::Error::SqliteFailure(f, _) if f.code == ErrorCode::DiskFull => {
            StoreError::DiskFull
        }
        // 只读连接上的写操作（版本更高或迁移失败时打开）：库完好，只是不允许写。
        rusqlite::Error::SqliteFailure(f, _) if f.code == ErrorCode::ReadOnly => {
            StoreError::ReadOnly
        }
        rusqlite::Error::SqliteFailure(f, _)
            if matches!(f.code, ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase) =>
        {
            StoreError::Corrupt
        }
        rusqlite::Error::SqliteFailure(f, _) => StoreError::Io(format!("sqlite {:?}", f.code)),
        _ => StoreError::Io("sqlite error".to_string()),
    }
}

fn bad_enum(idx: usize) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(idx, Type::Text, "invalid enum value".into())
}

fn en<T>(row: &Row<'_>, idx: usize, parse: fn(&str) -> Option<T>) -> rusqlite::Result<T> {
    let s: String = row.get(idx)?;
    parse(&s).ok_or_else(|| bad_enum(idx))
}

fn session_row(r: &Row<'_>) -> rusqlite::Result<Session> {
    Ok(Session {
        id: r.get(0)?,
        started_at: r.get(1)?,
        ended_at: r.get(2)?,
        preset: r.get(3)?,
        tier: en(r, 4, Tier::parse)?,
        peer_lang: r.get(5)?,
        my_lang: r.get(6)?,
        title: r.get(7)?,
        heartbeat_at: r.get(8)?,
        status: en(r, 9, SessionStatus::parse)?,
        no_save: r.get::<_, i64>(10)? != 0,
        source: en(r, 11, SessionSource::parse)?,
        end_reason: match r.get::<_, Option<String>>(12)? {
            Some(s) => Some(EndReason::parse(&s).ok_or_else(|| bad_enum(12))?),
            None => None,
        },
        abnormal_from: r.get(13)?,
        abnormal_to: r.get(14)?,
    })
}

fn utt_row(r: &Row<'_>) -> rusqlite::Result<Utterance> {
    Ok(Utterance {
        id: r.get(0)?,
        session_id: r.get(1)?,
        chain: en(r, 2, ChainKind::parse)?,
        speaker_id: r.get(3)?,
        raw: r.get(4)?,
        translated: r.get(5)?,
        edited: r.get::<_, i64>(6)? != 0,
        in_context: r.get::<_, i64>(7)? != 0,
        sent: r.get::<_, i64>(8)? != 0,
        cancelled: r.get::<_, i64>(9)? != 0,
        ts: r.get(10)?,
        asr_ms: r.get(11)?,
        translate_ms: r.get(12)?,
        tts_ms: r.get(13)?,
        seq: r.get(14)?,
        backend: r.get(15)?,
        model: r.get(16)?,
        asr_status: en(r, 17, Stage::parse)?,
        tr_status: en(r, 18, Stage::parse)?,
        tts_status: en(r, 19, TtsStatus::parse)?,
        audio_path: r.get(20)?,
        undone: r.get::<_, i64>(21)? != 0,
        scheme: en(r, 22, UtteranceScheme::parse)?,
        provider: r.get(23)?,
        mode: r.get(24)?,
        send_failed: r.get::<_, i64>(25)? != 0,
    })
}

fn minutes_row(r: &Row<'_>) -> rusqlite::Result<Minutes> {
    Ok(Minutes {
        id: r.get(0)?,
        session_id: r.get(1)?,
        cursor_utt_id: r.get(2)?,
        topics: r.get(3)?,
        updated_at: r.get(4)?,
    })
}

fn item_row(r: &Row<'_>) -> rusqlite::Result<MinutesItem> {
    let ids: String = r.get(6)?;
    Ok(MinutesItem {
        id: r.get(0)?,
        minutes_id: r.get(1)?,
        kind: en(r, 2, ItemKind::parse)?,
        text: r.get(3)?,
        state: en(r, 4, ItemState::parse)?,
        last_ref_round: r.get(5)?,
        src_utt_ids: serde_json::from_str(&ids).unwrap_or_default(),
        pinned: r.get::<_, i64>(7)? != 0,
        user_edited: r.get::<_, i64>(8)? != 0,
    })
}

const ITEM_COLS: &str =
    "id,minutes_id,kind,text,state,last_ref_round,src_utt_ids,pinned,user_edited";

/// 用户输入的检索词拆成 (FTS 短语, LIKE 模式)：≥3 字符走 FTS5 trigram；更短的词 trigram 查不到，用 LIKE 兜底。
fn like_escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('%');
    for c in s.chars() {
        if matches!(c, '%' | '_' | '\\') {
            o.push('\\');
        }
        o.push(c);
    }
    o.push('%');
    o
}

/// 逐句检索里单个查询形式的条件：≥3 字走 FTS5 trigram 短语，1–2 字走 LIKE；
/// 两者并查旧译文别名（ADR-0021）。参数按占位符顺序 push 进 `args`。
fn utterance_term_condition(term: &str, args: &mut Vec<String>) -> String {
    let alias = "id IN (SELECT utterance_id FROM edits WHERE field='translated' AND old_value LIKE ? ESCAPE '\\')";
    if term.chars().count() >= 3 {
        args.push(format!("\"{}\"", term.replace('"', "\"\"")));
        args.push(like_escape(term));
        format!("(id IN (SELECT rowid FROM utt_fts WHERE utt_fts MATCH ?) OR {alias})")
    } else {
        let p = like_escape(term);
        args.push(p.clone());
        args.push(p.clone());
        args.push(p);
        format!("(raw LIKE ? ESCAPE '\\' OR COALESCE(translated,'') LIKE ? ESCAPE '\\' OR {alias})")
    }
}

/// 总结检索里单个查询形式的条件（与逐句同一字数回退口径；总结没有编辑别名）。
fn summary_term_condition(term: &str, args: &mut Vec<String>) -> String {
    if term.chars().count() >= 3 {
        args.push(format!("\"{}\"", term.replace('"', "\"\"")));
        "session_id IN (SELECT rowid FROM summary_fts WHERE summary_fts MATCH ?)".to_string()
    } else {
        args.push(like_escape(term));
        "text LIKE ? ESCAPE '\\'".to_string()
    }
}

/// 在任意 `Connection`（含事务）上查一行是否存在。`table` 只来自本文件的字面量。
fn exists(conn: &Connection, sql: &str, id: i64) -> rusqlite::Result<bool> {
    conn.query_row(sql, [id], |_| Ok(()))
        .optional()
        .map(|o| o.is_some())
}

fn need_session(conn: &Connection, id: i64) -> StoreResult<()> {
    match exists(conn, "SELECT 1 FROM sessions WHERE id=?1", id).map_err(map_err)? {
        true => Ok(()),
        false => Err(StoreError::NotFound("session")),
    }
}

fn changed(n: usize, what: &'static str) -> StoreResult<()> {
    if n == 0 {
        Err(StoreError::NotFound(what))
    } else {
        Ok(())
    }
}

/// 清除某会话的全部关联行（保留会话行），返回 (是否有内容, 待删音频路径)。须在事务内调用。
fn purge_children(conn: &Connection, id: i64) -> rusqlite::Result<(bool, Vec<String>)> {
    let paths: Vec<String> = {
        let mut st = conn.prepare(
            "SELECT audio_path FROM utterances WHERE session_id=?1 AND audio_path IS NOT NULL ORDER BY id",
        )?;
        let rows = st.query_map([id], |r| r.get::<_, String>(0))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let had = exists(
        conn,
        "SELECT 1 FROM utterances WHERE session_id=?1 LIMIT 1",
        id,
    )? || exists(
        conn,
        "SELECT 1 FROM minutes WHERE session_id=?1 LIMIT 1",
        id,
    )? || exists(conn, "SELECT 1 FROM minutes_draft WHERE session_id=?1", id)?
        || exists(
            conn,
            "SELECT 1 FROM background_versions WHERE session_id=?1 LIMIT 1",
            id,
        )?
        || exists(
            conn,
            "SELECT 1 FROM speakers WHERE session_id=?1 LIMIT 1",
            id,
        )?;
    // edits / minutes_items 靠外键级联；speakers 须在 utterances 之后删。
    conn.execute("DELETE FROM utterances WHERE session_id=?1", [id])?;
    conn.execute("DELETE FROM minutes WHERE session_id=?1", [id])?;
    conn.execute("DELETE FROM minutes_draft WHERE session_id=?1", [id])?;
    conn.execute("DELETE FROM background_versions WHERE session_id=?1", [id])?;
    conn.execute("DELETE FROM speakers WHERE session_id=?1", [id])?;
    // v14（bl-09）：正文清掉后该场的回填日志已无意义，一并删（回填 op 引用的句子/说话人都不在了）。
    conn.execute("DELETE FROM backfill_ops WHERE session_id=?1", [id])?;
    rebuild_fts(conn)?;
    Ok((had, paths))
}

/// 重建全文索引。外部内容表的 `'delete'` 只写墓碑，旧句子的三字片段仍留在 `utt_fts_data`（隐私：清除后磁盘上仍能找到）；
/// `rebuild` 按现存内容重写整套索引，旧段随即被 secure_delete 零填充，之后 `scrub_deleted`（VACUUM）回收。
fn rebuild_fts(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute("INSERT INTO utt_fts(utt_fts) VALUES('rebuild')", [])
        .map(|_| ())
}

pub struct SqliteStore {
    conn: Connection,
    path: Option<PathBuf>,
    read_only: bool,
    /// 只读打开的原因（版本更高 / 迁移失败）；可写时 `None`。
    read_only_reason: Option<ReadOnlyReason>,
}

impl std::fmt::Debug for SqliteStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqliteStore")
            .field("path", &self.path)
            .field("read_only", &self.read_only)
            .field("read_only_reason", &self.read_only_reason)
            .finish()
    }
}

impl SqliteStore {
    /// 建会话行（`source` 由调用方的 Store 方法决定）。
    fn insert_session(&mut self, s: NewSession, source: SessionSource) -> StoreResult<i64> {
        self.conn
            .execute(
                "INSERT INTO sessions(started_at,preset,tier,peer_lang,my_lang,title,heartbeat_at,status,no_save,source)
                 VALUES(?1,?2,?3,?4,?5,?6,?1,'running',?7,?8)",
                params![
                    s.started_at,
                    s.preset,
                    s.tier.as_str(),
                    s.peer_lang,
                    s.my_lang,
                    s.title,
                    s.no_save as i64,
                    source.as_str()
                ],
            )
            .map_err(map_err)?;
        Ok(self.conn.last_insert_rowid())
    }

    /// 打开（必要时创建并迁移）文件库。库版本高于程序时以只读方式打开（`is_read_only()` 为真，写入返回错误）。
    pub fn open(path: &Path) -> StoreResult<Self> {
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)
                .map_err(|e| StoreError::Io(format!("mkdir: {:?}", e.kind())))?;
        }
        if !path.exists() {
            // 创建即 0600；SQLite 的 -wal/-shm 沿用主库权限。
            ptt_platform::fs_perm::create_private_file(path)
                .map_err(|e| StoreError::Io(format!("create db: {:?}", e.kind())))?;
        }
        // 升级前遗留的宽权限库文件（及其 -wal/-shm）收紧到 0600（尽力而为，失败不阻止打开）。
        for ext in ["", "-wal", "-shm"] {
            let mut p = path.as_os_str().to_owned();
            p.push(ext);
            let _ = ptt_platform::fs_perm::tighten_existing(Path::new(&p));
        }
        let mut conn = Connection::open(path).map_err(map_err)?;
        conn.busy_timeout(BUSY_TIMEOUT).map_err(map_err)?;
        let ver: u32 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .map_err(map_err)?;
        if ver > CURRENT_USER_VERSION {
            drop(conn);
            let conn = Self::open_read_only(path)?;
            return Ok(Self {
                conn,
                path: Some(path.to_path_buf()),
                read_only: true,
                read_only_reason: Some(ReadOnlyReason::NewerVersion { found: ver }),
            });
        }
        Self::apply_pragmas(&conn)?;
        if ver > 0 && ver < CURRENT_USER_VERSION {
            Self::backup_before_migrate(&conn, path, ver)?;
        }
        if migrations().to_latest(&mut conn).is_err() {
            // 迁移失败（spec/migrations.md §2-4）：不回落内存库、不删除原库或备份；
            // 丢弃写连接，以只读方式重开原库——既有历史仍可读，写入被拒（`StoreError::ReadOnly`）。
            drop(conn);
            let conn = Self::open_read_only(path)?;
            let found: u32 = conn
                .pragma_query_value(None, "user_version", |r| r.get(0))
                .unwrap_or(ver);
            return Ok(Self {
                conn,
                path: Some(path.to_path_buf()),
                read_only: true,
                read_only_reason: Some(ReadOnlyReason::MigrationFailed { found }),
            });
        }
        Ok(Self {
            conn,
            path: Some(path.to_path_buf()),
            read_only: false,
            read_only_reason: None,
        })
    }

    /// 只读打开（版本更高 / 迁移失败）：可用 `is_read_only()` 观察，写入返回 `StoreError::ReadOnly`。
    fn open_read_only(path: &Path) -> StoreResult<Connection> {
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(map_err)?;
        conn.busy_timeout(BUSY_TIMEOUT).map_err(map_err)?;
        // P3-v2-10-1：只读降级连接同样开外键约束（连接级设置，只读库也允许）。
        conn.pragma_update(None, "foreign_keys", "ON")
            .map_err(map_err)?;
        Ok(conn)
    }

    /// 内存库（测试/回落用）；同样迁移到最新。
    pub fn open_in_memory() -> StoreResult<Self> {
        let mut conn = Connection::open_in_memory().map_err(map_err)?;
        conn.pragma_update(None, "foreign_keys", "ON")
            .map_err(map_err)?;
        Self::apply_secure_delete(&conn)?;
        migrations()
            .to_latest(&mut conn)
            .map_err(|_| StoreError::Io("migration failed".to_string()))?;
        Ok(Self {
            conn,
            path: None,
            read_only: false,
            read_only_reason: None,
        })
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    /// 只读打开的原因（可写时为 `None`）；上层据此生成启动提示（03）。
    pub fn read_only_reason(&self) -> Option<ReadOnlyReason> {
        self.read_only_reason
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    fn apply_pragmas(conn: &Connection) -> StoreResult<()> {
        conn.pragma_update_and_check(None, "journal_mode", "WAL", |r| r.get::<_, String>(0))
            .map_err(map_err)?;
        conn.pragma_update(None, "foreign_keys", "ON")
            .map_err(map_err)?;
        conn.pragma_update(None, "synchronous", "NORMAL")
            .map_err(map_err)?;
        Self::apply_secure_delete(conn)
    }

    /// 删除即覆写：被删内容所在页用零填充，不留在库文件的空闲页里（隐私：清除/no_save 后历史文本不残留）。
    fn apply_secure_delete(conn: &Connection) -> StoreResult<()> {
        conn.pragma_update(None, "secure_delete", "ON")
            .map_err(map_err)
    }

    /// 把 WAL 合并进主库并截断（WAL 里的旧页版本才不会留着已删内容）。尽力而为：失败不影响已提交的清除。
    fn checkpoint_truncate(&self) {
        let _ = self
            .conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
    }

    fn backup_before_migrate(conn: &Connection, path: &Path, ver: u32) -> StoreResult<()> {
        // 先把 WAL 合并进主库，再复制，保证备份自洽。
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
            .map_err(map_err)?;
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("session.db");
        let bak = path.with_file_name(backup_name(name, ver));
        std::fs::copy(path, &bak).map_err(|e| StoreError::Io(format!("backup: {:?}", e.kind())))?;
        // 备份的“年龄”从迁移时刻起算（过期清理依据修改时间；不同平台的 copy 可能带上源文件的时间）。
        if let Ok(f) = std::fs::OpenOptions::new().write(true).open(&bak) {
            let _ = f.set_modified(std::time::SystemTime::now());
        }
        Ok(())
    }

    /// 读类查询：出错返回空列表（trait 读方法不可失败）。
    fn rows<T>(
        &self,
        sql: &str,
        p: impl rusqlite::Params,
        f: fn(&Row<'_>) -> rusqlite::Result<T>,
    ) -> Vec<T> {
        let run = || -> rusqlite::Result<Vec<T>> {
            let mut st = self.conn.prepare(sql)?;
            let it = st.query_map(p, f)?;
            it.collect()
        };
        run().unwrap_or_default()
    }

    fn one<T>(
        &self,
        sql: &str,
        id: i64,
        f: fn(&Row<'_>) -> rusqlite::Result<T>,
        what: &'static str,
    ) -> StoreResult<T> {
        self.conn
            .query_row(sql, [id], f)
            .optional()
            .map_err(map_err)?
            .ok_or(StoreError::NotFound(what))
    }

    /// 读一张术语表（含按加入顺序排列的词）。
    fn glossary_one(&self, id: &str) -> StoreResult<GlossaryTable> {
        let (name, direction, enabled) = self
            .conn
            .query_row(
                "SELECT name,direction,enabled FROM glossary_tables WHERE id=?1",
                [id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        en(r, 1, GlossaryDirection::parse)?,
                        r.get::<_, i64>(2)? != 0,
                    ))
                },
            )
            .optional()
            .map_err(map_err)?
            .ok_or(StoreError::NotFound("glossary_table"))?;
        let words = self.rows(
            "SELECT word,target,misheard,enabled FROM glossary_words WHERE table_id=?1 ORDER BY rowid",
            [id],
            |r| {
                Ok(GlossaryWord {
                    word: r.get(0)?,
                    target: r.get(1)?,
                    misheard: decode_misheard(&r.get::<_, String>(2)?),
                    enabled: r.get::<_, i64>(3)? != 0,
                })
            },
        );
        Ok(GlossaryTable {
            id: id.to_string(),
            name,
            direction,
            enabled,
            words,
        })
    }
}

impl Store for SqliteStore {
    fn backing_path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    fn create_session(&mut self, s: NewSession) -> StoreResult<i64> {
        self.insert_session(s, SessionSource::Record)
    }

    fn create_summary_session(&mut self, s: NewSession) -> StoreResult<i64> {
        self.insert_session(s, SessionSource::Summary)
    }

    fn get_session(&self, id: i64) -> StoreResult<Session> {
        self.one(
            &format!("SELECT {SESSION_COLS} FROM sessions WHERE id=?1"),
            id,
            session_row,
            "session",
        )
    }

    fn list_sessions(&self) -> Vec<Session> {
        self.rows(
            &format!("SELECT {SESSION_COLS} FROM sessions ORDER BY id"),
            [],
            session_row,
        )
    }

    fn utterance_counts(&self) -> std::collections::HashMap<i64, u32> {
        let Ok(mut st) = self
            .conn
            .prepare("SELECT session_id, COUNT(*) FROM utterances GROUP BY session_id")
        else {
            return std::collections::HashMap::new();
        };
        let rows = st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)));
        match rows {
            Ok(it) => it
                .filter_map(Result::ok)
                .map(|(id, n)| (id, u32::try_from(n).unwrap_or(u32::MAX)))
                .collect(),
            Err(_) => std::collections::HashMap::new(),
        }
    }

    fn utterance_scheme_counts(&self) -> std::collections::HashMap<i64, SchemeCounts> {
        let Ok(mut st) = self.conn.prepare(
            "SELECT session_id, scheme, COUNT(*) FROM utterances GROUP BY session_id, scheme",
        ) else {
            return std::collections::HashMap::new();
        };
        let rows = st.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
            ))
        });
        let mut out: std::collections::HashMap<i64, SchemeCounts> =
            std::collections::HashMap::new();
        match rows {
            Ok(it) => {
                for (id, scheme, n) in it.filter_map(Result::ok) {
                    let n = u32::try_from(n).unwrap_or(u32::MAX);
                    let c = out.entry(id).or_default();
                    match UtteranceScheme::parse(&scheme) {
                        Some(UtteranceScheme::Cloud) => {
                            c.cloud = c.cloud.saturating_add(n);
                        }
                        // 未知/损坏值按旧数据口径归本地（不丢句数）。
                        _ => c.local = c.local.saturating_add(n),
                    }
                }
                out
            }
            Err(_) => std::collections::HashMap::new(),
        }
    }

    fn heartbeat(&mut self, id: i64, now: i64) -> StoreResult<()> {
        need_session(&self.conn, id)?;
        self.conn
            .execute(
                "UPDATE sessions SET heartbeat_at=?2 WHERE id=?1 AND status='running'",
                params![id, now],
            )
            .map_err(map_err)?;
        Ok(())
    }

    fn set_end_reason(&mut self, id: i64, reason: EndReason) -> StoreResult<()> {
        need_session(&self.conn, id)?;
        self.conn
            .execute(
                "UPDATE sessions SET end_reason=?2 WHERE id=?1",
                params![id, reason.as_str()],
            )
            .map_err(map_err)?;
        Ok(())
    }

    fn end_session(&mut self, id: i64, now: i64) -> StoreResult<Vec<String>> {
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(map_err)?;
        let n = tx
            .execute(
                "UPDATE sessions SET ended_at=?2, status='ended' WHERE id=?1",
                params![id, now],
            )
            .map_err(map_err)?;
        changed(n, "session")?;
        let no_save: i64 = tx
            .query_row("SELECT no_save FROM sessions WHERE id=?1", [id], |r| {
                r.get(0)
            })
            .map_err(map_err)?;
        let paths = if no_save != 0 {
            purge_children(&tx, id).map_err(map_err)?.1
        } else {
            Vec::new()
        };
        tx.commit().map_err(map_err)?;
        if no_save != 0 {
            // no_save 会话结束：正文已删，立刻把它从库文件/WAL 里抹掉（尽力而为，失败不影响会话已结束这一事实）。
            // 只对 no_save 会话做 VACUUM；普通会话结束不做（VACUUM 随库体积变慢）。
            let _ = self.scrub_deleted();
        }
        Ok(paths)
    }

    fn mark_interrupted(&mut self, now: i64, timeout_ms: Option<i64>) -> Vec<i64> {
        let mut run = || -> rusqlite::Result<Vec<i64>> {
            let tx = self
                .conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let running: Vec<(i64, i64)> = {
                let mut st = tx.prepare(
                    "SELECT id, COALESCE(heartbeat_at, started_at) FROM sessions WHERE status='running' ORDER BY id",
                )?;
                let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
                rows.collect::<rusqlite::Result<_>>()?
            };
            let mut out = Vec::new();
            for (id, last) in running {
                // 在 Rust 侧做 saturating 减法，避免 SQL 里 now - hb 对极端值溢出。
                let stale = match timeout_ms {
                    None => true,
                    Some(t) => now.saturating_sub(last) > t,
                };
                if stale {
                    tx.execute(
                        "UPDATE sessions SET status='interrupted', abnormal_from=?2, abnormal_to=?3 WHERE id=?1",
                        rusqlite::params![id, last, now],
                    )?;
                    out.push(id);
                }
            }
            tx.commit()?;
            Ok(out)
        };
        run().unwrap_or_default()
    }

    fn purge_session_body(&mut self, id: i64) -> StoreResult<(bool, Vec<String>)> {
        need_session(&self.conn, id)?;
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(map_err)?;
        let r = purge_children(&tx, id).map_err(map_err)?;
        tx.commit().map_err(map_err)?;
        self.checkpoint_truncate();
        Ok(r)
    }

    fn rename_session(&mut self, id: i64, title: Option<&str>) -> StoreResult<()> {
        need_session(&self.conn, id)?;
        let title = title
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(|t| t.chars().take(100).collect::<String>());
        self.conn
            .execute(
                "UPDATE sessions SET title=?1 WHERE id=?2",
                params![title, id],
            )
            .map_err(map_err)?;
        Ok(())
    }

    fn delete_session(&mut self, id: i64) -> StoreResult<()> {
        need_session(&self.conn, id)?;
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(map_err)?;
        purge_children(&tx, id).map_err(map_err)?;
        // usage.session_id 为 ON DELETE CASCADE。
        tx.execute("DELETE FROM sessions WHERE id=?1", [id])
            .map_err(map_err)?;
        tx.commit().map_err(map_err)?;
        self.checkpoint_truncate();
        Ok(())
    }

    fn scrub_deleted(&mut self) -> StoreResult<()> {
        self.checkpoint_truncate();
        self.conn.execute_batch("VACUUM").map_err(map_err)?;
        // VACUUM 经 WAL 写入：再截断一次，旧页版本不留在 WAL 文件里。
        self.checkpoint_truncate();
        Ok(())
    }

    fn clear_all(&mut self) -> StoreResult<Vec<String>> {
        let mut run = || -> rusqlite::Result<Vec<String>> {
            let tx = self
                .conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let paths: Vec<String> = {
                let mut st = tx.prepare(
                    "SELECT audio_path FROM utterances WHERE audio_path IS NOT NULL ORDER BY id",
                )?;
                let rows = st.query_map([], |r| r.get::<_, String>(0))?;
                rows.collect::<rusqlite::Result<_>>()?
            };
            // 先删子表再删 sessions，避免依赖级联顺序；usage 含 session_id 为空的行，须显式清。
            for t in [
                "edits",
                "utterances",
                "minutes_items",
                "minutes",
                "minutes_draft",
                "background_versions",
                "speakers",
                "backfill_ops",
                "usage",
                "cloud_usage",
                "sessions",
            ] {
                tx.execute(&format!("DELETE FROM {t}"), [])?;
            }
            rebuild_fts(&tx)?;
            tx.commit()?;
            Ok(paths)
        };
        let paths = run().map_err(map_err)?;
        self.checkpoint_truncate();
        Ok(paths)
    }

    fn upsert_speaker(&mut self, session_id: i64, label: &str) -> StoreResult<i64> {
        need_session(&self.conn, session_id)?;
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(map_err)?;
        tx.execute(
            "INSERT INTO speakers(session_id,label) VALUES(?1,?2) ON CONFLICT(session_id,label) DO NOTHING",
            params![session_id, label],
        )
        .map_err(map_err)?;
        let id: i64 = tx
            .query_row(
                "SELECT id FROM speakers WHERE session_id=?1 AND label=?2",
                params![session_id, label],
                |r| r.get(0),
            )
            .map_err(map_err)?;
        tx.commit().map_err(map_err)?;
        Ok(id)
    }

    fn rename_speaker(&mut self, id: i64, display_name: &str) -> StoreResult<()> {
        let n = self
            .conn
            .execute(
                "UPDATE speakers SET display_name=?2, name_source='user' WHERE id=?1",
                params![id, display_name],
            )
            .map_err(map_err)?;
        changed(n, "speaker")
    }

    fn get_speaker(&self, id: i64) -> StoreResult<Speaker> {
        self.one(
            "SELECT id,session_id,label,display_name,name_source,merged_into FROM speakers WHERE id=?1",
            id,
            |r| {
                Ok(Speaker {
                    id: r.get(0)?,
                    session_id: r.get(1)?,
                    label: r.get(2)?,
                    display_name: r.get(3)?,
                    name_source: r.get(4)?,
                    merged_into: r.get(5)?,
                })
            },
            "speaker",
        )
    }

    fn set_speaker_name(&mut self, id: i64, name: Option<&str>) -> StoreResult<()> {
        let source = name.filter(|n| !n.trim().is_empty()).map(|_| "user");
        let n = self
            .conn
            .execute(
                "UPDATE speakers SET display_name=?2, name_source=?3 WHERE id=?1",
                params![id, name, source],
            )
            .map_err(map_err)?;
        changed(n, "speaker")
    }

    fn unmerge_speaker(&mut self, id: i64) -> StoreResult<()> {
        let n = self
            .conn
            .execute("UPDATE speakers SET merged_into=NULL WHERE id=?1", [id])
            .map_err(map_err)?;
        changed(n, "speaker")
    }

    fn set_utterance_speaker(&mut self, utt_id: i64, speaker: Option<i64>) -> StoreResult<()> {
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(map_err)?;
        let session: i64 = tx
            .query_row(
                "SELECT session_id FROM utterances WHERE id=?1",
                [utt_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(map_err)?
            .ok_or(StoreError::NotFound("utterance"))?;
        if let Some(sp) = speaker {
            let sess: Option<i64> = tx
                .query_row("SELECT session_id FROM speakers WHERE id=?1", [sp], |r| {
                    r.get(0)
                })
                .optional()
                .map_err(map_err)?;
            match sess {
                None => return Err(StoreError::Constraint("speaker fk")),
                Some(s) if s != session => {
                    return Err(StoreError::Constraint("speaker session mismatch"))
                }
                _ => {}
            }
        }
        tx.execute(
            "UPDATE utterances SET speaker_id=?2 WHERE id=?1",
            params![utt_id, speaker],
        )
        .map_err(map_err)?;
        tx.commit().map_err(map_err)
    }

    fn backfill_push(&mut self, session_id: i64, payload: &str) -> StoreResult<i64> {
        need_session(&self.conn, session_id)?;
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(map_err)?;
        tx.execute(
            "INSERT INTO backfill_ops(session_id,payload) VALUES(?1,?2)",
            params![session_id, payload],
        )
        .map_err(map_err)?;
        let id = tx.last_insert_rowid();
        tx.execute(
            "DELETE FROM backfill_ops WHERE id NOT IN (SELECT id FROM backfill_ops ORDER BY id DESC LIMIT ?1)",
            params![BACKFILL_MAX_OPS],
        )
        .map_err(map_err)?;
        tx.commit().map_err(map_err)?;
        Ok(id)
    }

    fn backfill_take(&mut self, op_id: i64) -> StoreResult<Option<BackfillOp>> {
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(map_err)?;
        let row: Option<(i64, i64, String)> = tx
            .query_row(
                "SELECT id,session_id,payload FROM backfill_ops WHERE id=?1",
                [op_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(map_err)?;
        if row.is_none() {
            return Ok(None);
        }
        tx.execute("DELETE FROM backfill_ops WHERE id=?1", [op_id])
            .map_err(map_err)?;
        tx.commit().map_err(map_err)?;
        Ok(row.map(|(id, session_id, payload)| BackfillOp {
            id,
            session_id,
            payload,
        }))
    }

    fn backfill_put_back(&mut self, op: BackfillOp) -> StoreResult<()> {
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(map_err)?;
        tx.execute(
            "INSERT OR REPLACE INTO backfill_ops(id,session_id,payload) VALUES(?1,?2,?3)",
            params![op.id, op.session_id, op.payload],
        )
        .map_err(map_err)?;
        tx.execute(
            "DELETE FROM backfill_ops WHERE id NOT IN (SELECT id FROM backfill_ops ORDER BY id DESC LIMIT ?1)",
            params![BACKFILL_MAX_OPS],
        )
        .map_err(map_err)?;
        tx.commit().map_err(map_err)
    }

    fn backfill_forget_session(&mut self, session_id: i64) -> StoreResult<()> {
        self.conn
            .execute("DELETE FROM backfill_ops WHERE session_id=?1", [session_id])
            .map_err(map_err)?;
        Ok(())
    }

    fn backfill_clear(&mut self) -> StoreResult<()> {
        self.conn
            .execute("DELETE FROM backfill_ops", [])
            .map_err(map_err)?;
        Ok(())
    }

    fn backfill_count(&self) -> u32 {
        self.conn
            .query_row("SELECT COUNT(*) FROM backfill_ops", [], |r| {
                r.get::<_, i64>(0)
            })
            .ok()
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(0)
    }

    fn backfill_recent(&self, session_id: Option<i64>, limit: usize) -> Vec<BackfillOp> {
        let Ok(limit) = i64::try_from(limit) else {
            return Vec::new();
        };
        let Ok(mut stmt) = self.conn.prepare(
            "SELECT id,session_id,payload FROM backfill_ops \
             WHERE (?1 IS NULL OR session_id=?1) ORDER BY id DESC LIMIT ?2",
        ) else {
            return Vec::new();
        };
        let rows = stmt.query_map(params![session_id, limit], |r| {
            Ok(BackfillOp {
                id: r.get(0)?,
                session_id: r.get(1)?,
                payload: r.get(2)?,
            })
        });
        rows.map(|it| it.filter_map(Result::ok).collect())
            .unwrap_or_default()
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
        need_session(&self.conn, session_id)?;
        let entries = encode_entries(entries);
        self.conn
            .execute(
                "INSERT INTO session_summaries(session_id,text,provider,prompt,updated_at,entries)
                 VALUES(?1,?2,?3,?4,?5,?6)
                 ON CONFLICT(session_id) DO UPDATE SET
                   text=excluded.text, provider=excluded.provider,
                   prompt=excluded.prompt, updated_at=excluded.updated_at,
                   entries=excluded.entries",
                params![session_id, text, provider, prompt, updated_at, entries],
            )
            .map_err(map_err)?;
        Ok(())
    }

    fn session_summary(&self, session_id: i64) -> Option<SessionSummaryText> {
        self.conn
            .query_row(
                "SELECT session_id,text,provider,prompt,updated_at,entries
                 FROM session_summaries WHERE session_id=?1",
                [session_id],
                |r| {
                    let entries: String = r.get(5)?;
                    Ok(SessionSummaryText {
                        session_id: r.get(0)?,
                        text: r.get(1)?,
                        provider: r.get(2)?,
                        prompt: r.get(3)?,
                        updated_at: r.get(4)?,
                        entries: decode_entries(&entries),
                    })
                },
            )
            .optional()
            .ok()
            .flatten()
    }

    fn search_summaries(&self, query: &str, limit: usize) -> Vec<SummarySearchHit> {
        // 票 14：每个词按当前启用术语表扩成等价组（组内 OR、组间 AND）。
        let groups = crate::search::expand_search_terms(query, &self.list_glossary_tables());
        if groups.is_empty() {
            return Vec::new();
        }
        let mut conds: Vec<String> = Vec::new();
        let mut args: Vec<String> = Vec::new();
        for group in &groups {
            let mut alts: Vec<String> = Vec::with_capacity(group.len());
            for term in group {
                alts.push(summary_term_condition(term, &mut args));
            }
            conds.push(format!("({})", alts.join(" OR ")));
        }
        let lim = i64::try_from(limit).unwrap_or(i64::MAX);
        let sql = format!(
            "SELECT session_id,text,updated_at FROM session_summaries WHERE {} ORDER BY updated_at DESC, session_id DESC LIMIT {lim}",
            conds.join(" AND ")
        );
        let run = || -> rusqlite::Result<Vec<SummarySearchHit>> {
            let mut st = self.conn.prepare(&sql)?;
            let it = st.query_map(rusqlite::params_from_iter(args.iter()), |r| {
                Ok(SummarySearchHit {
                    session_id: r.get(0)?,
                    text: r.get(1)?,
                    updated_at: r.get(2)?,
                })
            })?;
            it.collect()
        };
        run().unwrap_or_else(|e| {
            tracing::warn!(target: "ptt::store", err = ?e.sqlite_error_code(), "summary search failed");
            Vec::new()
        })
    }

    fn search_utterances(&self, query: &str, limit: usize) -> Vec<SearchHit> {
        // 票 14：每个词按当前启用术语表扩成等价组（组内 OR、组间 AND）；
        // 每个形式仍按现有口径（≥3 字 FTS、1–2 字 LIKE）并查旧译文别名（ADR-0021）。
        let groups = crate::search::expand_search_terms(query, &self.list_glossary_tables());
        if groups.is_empty() {
            return Vec::new();
        }
        let mut conds: Vec<String> = Vec::new();
        let mut args: Vec<String> = Vec::new();
        for group in &groups {
            let mut alts: Vec<String> = Vec::with_capacity(group.len());
            for term in group {
                alts.push(utterance_term_condition(term, &mut args));
            }
            conds.push(format!("({})", alts.join(" OR ")));
        }
        let lim = i64::try_from(limit).unwrap_or(i64::MAX);
        let sql = format!(
            "SELECT id,session_id,ts,raw,translated FROM utterances WHERE {} ORDER BY ts DESC, id DESC LIMIT {lim}",
            conds.join(" AND ")
        );
        let run = || -> rusqlite::Result<Vec<SearchHit>> {
            let mut st = self.conn.prepare(&sql)?;
            let it = st.query_map(rusqlite::params_from_iter(args.iter()), |r| {
                Ok(SearchHit {
                    utterance_id: r.get(0)?,
                    session_id: r.get(1)?,
                    ts: r.get(2)?,
                    raw: r.get(3)?,
                    translated: r.get(4)?,
                })
            })?;
            it.collect()
        };
        run().unwrap_or_else(|e| {
            // 出错与“没搜到”要能区分：只记错误类别，不记检索词与句子（隐私）。
            tracing::warn!(target: "ptt::store", err = ?e.sqlite_error_code(), "utterance search failed");
            Vec::new()
        })
    }

    fn merge_speaker(&mut self, id: i64, into: i64) -> StoreResult<()> {
        if id == into {
            return Err(StoreError::Constraint("speaker self merge"));
        }
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(map_err)?;
        let sess_of = |sid: i64| -> StoreResult<i64> {
            tx.query_row("SELECT session_id FROM speakers WHERE id=?1", [sid], |r| {
                r.get(0)
            })
            .optional()
            .map_err(map_err)?
            .ok_or(StoreError::NotFound("speaker"))
        };
        let (a, b) = (sess_of(id)?, sess_of(into)?);
        if a != b {
            return Err(StoreError::Constraint("speaker session mismatch"));
        }
        // 沿 into 的合并链走，若回到 id 则成环（步数上限防库内已有环）。
        let total: i64 = tx
            .query_row("SELECT COUNT(*) FROM speakers", [], |r| r.get(0))
            .map_err(map_err)?;
        let mut cur = Some(into);
        let mut hops = 0;
        while let Some(c) = cur {
            if c == id {
                return Err(StoreError::Constraint("speaker merge cycle"));
            }
            hops += 1;
            if hops > total {
                break;
            }
            cur = tx
                .query_row("SELECT merged_into FROM speakers WHERE id=?1", [c], |r| {
                    r.get::<_, Option<i64>>(0)
                })
                .optional()
                .map_err(map_err)?
                .flatten();
        }
        tx.execute(
            "UPDATE speakers SET merged_into=?2 WHERE id=?1",
            params![id, into],
        )
        .map_err(map_err)?;
        tx.commit().map_err(map_err)
    }

    fn list_speakers(&self, session_id: i64) -> Vec<Speaker> {
        self.rows(
            "SELECT id,session_id,label,display_name,name_source,merged_into FROM speakers WHERE session_id=?1 ORDER BY id",
            [session_id],
            |r| {
                Ok(Speaker {
                    id: r.get(0)?,
                    session_id: r.get(1)?,
                    label: r.get(2)?,
                    display_name: r.get(3)?,
                    name_source: r.get(4)?,
                    merged_into: r.get(5)?,
                })
            },
        )
    }

    fn add_utterance(&mut self, u: NewUtterance) -> StoreResult<i64> {
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(map_err)?;
        need_session(&tx, u.session_id)?;
        if let Some(sp) = u.speaker_id {
            let sess: Option<i64> = tx
                .query_row("SELECT session_id FROM speakers WHERE id=?1", [sp], |r| {
                    r.get(0)
                })
                .optional()
                .map_err(map_err)?;
            match sess {
                None => return Err(StoreError::Constraint("speaker fk")),
                Some(s) if s != u.session_id => {
                    return Err(StoreError::Constraint("speaker session mismatch"))
                }
                _ => {}
            }
        }
        let seq = match u.seq {
            Some(s) => s,
            None => tx
                .query_row(
                    "SELECT COALESCE(MAX(seq),0)+1 FROM utterances WHERE session_id=?1",
                    [u.session_id],
                    |r| r.get(0),
                )
                .map_err(map_err)?,
        };
        tx.execute(
            "INSERT INTO utterances(session_id,chain,speaker_id,raw,translated,ts,seq,asr_status,tr_status,audio_path,scheme,provider,mode,send_failed)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
            params![
                u.session_id,
                u.chain.as_str(),
                u.speaker_id,
                u.raw,
                u.translated,
                u.ts,
                seq,
                u.asr_status.as_str(),
                u.tr_status.as_str(),
                u.audio_path,
                u.source.scheme.as_str(),
                u.source.provider,
                u.source.mode,
                u.send_failed
            ],
        )
        .map_err(map_err)?;
        let id = tx.last_insert_rowid();
        tx.commit().map_err(map_err)?;
        Ok(id)
    }

    fn get_utterance(&self, id: i64) -> StoreResult<Utterance> {
        self.one(
            &format!("SELECT {UTT_COLS} FROM utterances WHERE id=?1"),
            id,
            utt_row,
            "utterance",
        )
    }

    fn list_utterances(&self, session_id: i64) -> Vec<Utterance> {
        self.rows(
            &format!(
                "SELECT {UTT_COLS} FROM utterances WHERE session_id=?1 ORDER BY COALESCE(seq,id), id"
            ),
            [session_id],
            utt_row,
        )
    }

    fn set_translation(
        &mut self,
        id: i64,
        translated: &str,
        backend: &str,
        model: &str,
        translate_ms: Option<i64>,
    ) -> StoreResult<()> {
        let n = self
            .conn
            .execute(
                "UPDATE utterances SET translated=?2,backend=?3,model=?4,translate_ms=?5,tr_status='done' WHERE id=?1",
                params![id, translated, backend, model, translate_ms],
            )
            .map_err(map_err)?;
        changed(n, "utterance")
    }

    fn set_tr_status(&mut self, id: i64, st: Stage) -> StoreResult<()> {
        let n = self
            .conn
            .execute(
                "UPDATE utterances SET tr_status=?2 WHERE id=?1",
                params![id, st.as_str()],
            )
            .map_err(map_err)?;
        changed(n, "utterance")
    }

    fn set_asr_result(&mut self, id: i64, raw: &str, asr_ms: Option<i64>) -> StoreResult<()> {
        let n = self
            .conn
            .execute(
                "UPDATE utterances SET raw=?2,asr_ms=?3,asr_status='done' WHERE id=?1",
                params![id, raw, asr_ms],
            )
            .map_err(map_err)?;
        changed(n, "utterance")
    }

    fn set_tts_status(&mut self, id: i64, st: TtsStatus, sent: bool) -> StoreResult<()> {
        let n = self
            .conn
            .execute(
                "UPDATE utterances SET tts_status=?2,sent=?3 WHERE id=?1",
                params![id, st.as_str(), sent as i64],
            )
            .map_err(map_err)?;
        changed(n, "utterance")
    }

    fn set_undone(&mut self, id: i64) -> StoreResult<()> {
        let n = self
            .conn
            .execute(
                "UPDATE utterances SET cancelled=1,undone=1,in_context=0 WHERE id=?1",
                [id],
            )
            .map_err(map_err)?;
        changed(n, "utterance")
    }

    fn set_cancelled(&mut self, id: i64) -> StoreResult<()> {
        let n = self
            .conn
            .execute(
                "UPDATE utterances SET cancelled=1,in_context=0 WHERE id=?1",
                [id],
            )
            .map_err(map_err)?;
        changed(n, "utterance")
    }

    fn set_send_failed(&mut self, id: i64, failed: bool) -> StoreResult<()> {
        let n = self
            .conn
            .execute(
                "UPDATE utterances SET send_failed=?2 WHERE id=?1",
                params![id, failed],
            )
            .map_err(map_err)?;
        changed(n, "utterance")
    }

    fn clear_context(&mut self, session_id: i64) -> StoreResult<()> {
        need_session(&self.conn, session_id)?;
        self.conn
            .execute(
                "UPDATE utterances SET in_context=0 WHERE session_id=?1",
                [session_id],
            )
            .map_err(map_err)?;
        Ok(())
    }

    fn edit_utterance(
        &mut self,
        id: i64,
        field: EditField,
        new_value: &str,
        ts: i64,
    ) -> StoreResult<i64> {
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(map_err)?;
        let (old, upd) = match field {
            EditField::Raw => (
                tx.query_row("SELECT raw FROM utterances WHERE id=?1", [id], |r| {
                    r.get::<_, String>(0)
                }),
                "UPDATE utterances SET raw=?2,edited=1 WHERE id=?1",
            ),
            EditField::Translated => (
                tx.query_row("SELECT translated FROM utterances WHERE id=?1", [id], |r| {
                    r.get::<_, Option<String>>(0).map(Option::unwrap_or_default)
                }),
                "UPDATE utterances SET translated=?2,edited=1 WHERE id=?1",
            ),
        };
        let old = old
            .optional()
            .map_err(map_err)?
            .ok_or(StoreError::NotFound("utterance"))?;
        tx.execute(upd, params![id, new_value]).map_err(map_err)?;
        tx.execute(
            "INSERT INTO edits(utterance_id,field,old_value,new_value,ts) VALUES(?1,?2,?3,?4,?5)",
            params![id, field.as_str(), old, new_value, ts],
        )
        .map_err(map_err)?;
        let eid = tx.last_insert_rowid();
        // 旧文本的三字片段不能留在索引里（见 `rebuild_fts`）。
        rebuild_fts(&tx).map_err(map_err)?;
        tx.commit().map_err(map_err)?;
        Ok(eid)
    }

    fn list_edits(&self, utterance_id: i64) -> Vec<Edit> {
        self.rows(
            "SELECT id,utterance_id,field,old_value,new_value,ts FROM edits WHERE utterance_id=?1 ORDER BY id",
            [utterance_id],
            |r| {
                Ok(Edit {
                    id: r.get(0)?,
                    utterance_id: r.get(1)?,
                    field: en(r, 2, EditField::parse)?,
                    old_value: r.get(3)?,
                    new_value: r.get(4)?,
                    ts: r.get(5)?,
                })
            },
        )
    }

    /// 整批改译文：同一事务“先校验全部句存在、再写”，共享一个 `ts`，提交前只重建一次 FTS。
    /// 任一句不存在 → 整批回滚（不会留下半批）。
    fn edit_translations_batch(
        &mut self,
        edits: &[(i64, String)],
        ts: i64,
    ) -> StoreResult<Vec<i64>> {
        let mut run = || -> StoreResult<Vec<i64>> {
            let tx = self
                .conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(map_err)?;
            // 先全部校验：缺一句就整体不写。
            for (id, _) in edits {
                let exists = tx
                    .query_row("SELECT 1 FROM utterances WHERE id=?1", [id], |_| Ok(()))
                    .optional()
                    .map_err(map_err)?
                    .is_some();
                if !exists {
                    return Err(StoreError::NotFound("utterance"));
                }
            }
            let mut out = Vec::with_capacity(edits.len());
            for (id, new_value) in edits {
                let old: Option<String> = tx
                    .query_row("SELECT translated FROM utterances WHERE id=?1", [id], |r| {
                        r.get::<_, Option<String>>(0)
                    })
                    .map_err(map_err)?;
                tx.execute(
                    "UPDATE utterances SET translated=?2,edited=1 WHERE id=?1",
                    params![id, new_value],
                )
                .map_err(map_err)?;
                tx.execute(
                    "INSERT INTO edits(utterance_id,field,old_value,new_value,ts) VALUES(?1,'translated',?2,?3,?4)",
                    params![id, old.unwrap_or_default(), new_value, ts],
                )
                .map_err(map_err)?;
                out.push(*id);
            }
            // 旧文本的三字片段不能留在索引里（见 `rebuild_fts`）；整批只重建一次。
            rebuild_fts(&tx).map_err(map_err)?;
            tx.commit().map_err(map_err)?;
            Ok(out)
        };
        run()
    }

    fn list_translation_edits(&self, session_id: i64) -> Vec<Edit> {
        self.rows(
            "SELECT e.id,e.utterance_id,e.field,e.old_value,e.new_value,e.ts
             FROM edits e JOIN utterances u ON u.id=e.utterance_id
             WHERE u.session_id=?1 AND e.field='translated'
             ORDER BY e.id",
            [session_id],
            |r| {
                Ok(Edit {
                    id: r.get(0)?,
                    utterance_id: r.get(1)?,
                    field: en(r, 2, EditField::parse)?,
                    old_value: r.get(3)?,
                    new_value: r.get(4)?,
                    ts: r.get(5)?,
                })
            },
        )
    }

    fn clear_audio_up_to(&mut self, cutoff_ms: i64) -> StoreResult<Vec<String>> {
        let mut run = || -> rusqlite::Result<Vec<String>> {
            let tx = self
                .conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let paths: Vec<String> = {
                let mut st = tx.prepare(
                    "SELECT audio_path FROM utterances WHERE ts<=?1 AND audio_path IS NOT NULL ORDER BY id",
                )?;
                let rows = st.query_map([cutoff_ms], |r| r.get::<_, String>(0))?;
                rows.collect::<rusqlite::Result<_>>()?
            };
            tx.execute(
                "UPDATE utterances SET audio_path=NULL WHERE ts<=?1 AND audio_path IS NOT NULL",
                [cutoff_ms],
            )?;
            tx.commit()?;
            Ok(paths)
        };
        run().map_err(map_err)
    }

    fn clear_audio_paths(&mut self, paths: &[String]) -> StoreResult<usize> {
        let mut run = || -> rusqlite::Result<usize> {
            let tx = self
                .conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let mut n = 0;
            {
                let mut st =
                    tx.prepare("UPDATE utterances SET audio_path=NULL WHERE audio_path=?1")?;
                for p in paths {
                    n += st.execute([p])?;
                }
            }
            tx.commit()?;
            Ok(n)
        };
        run().map_err(map_err)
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
            need_session(&self.conn, s)?;
        }
        self.conn
            .execute(
                "INSERT INTO usage(session_id,ts,task,backend,in_tokens,out_tokens) VALUES(?1,?2,?3,?4,?5,?6)",
                params![session_id, ts, task.as_str(), backend, in_tokens, out_tokens],
            )
            .map_err(map_err)?;
        Ok(self.conn.last_insert_rowid())
    }

    fn list_usage(&self) -> Vec<Usage> {
        self.rows(
            "SELECT id,session_id,ts,task,backend,in_tokens,out_tokens FROM usage ORDER BY id",
            [],
            |r| {
                Ok(Usage {
                    id: r.get(0)?,
                    session_id: r.get(1)?,
                    ts: r.get(2)?,
                    task: en(r, 3, UsageTask::parse)?,
                    backend: r.get(4)?,
                    in_tokens: r.get(5)?,
                    out_tokens: r.get(6)?,
                })
            },
        )
    }

    fn clear_usage(&mut self) -> StoreResult<usize> {
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(map_err)?;
        let a = tx.execute("DELETE FROM usage", []).map_err(map_err)?;
        let b = tx.execute("DELETE FROM cloud_usage", []).map_err(map_err)?;
        tx.commit().map_err(map_err)?;
        Ok(a + b)
    }

    fn add_cloud_usage(&mut self, u: NewCloudUsage) -> StoreResult<i64> {
        if u.audio_ms < 0 || u.in_tokens < 0 || u.out_tokens < 0 {
            return Err(StoreError::Constraint("cloud usage counters must be >= 0"));
        }
        if let Some(s) = u.session_id {
            need_session(&self.conn, s)?;
        }
        self.conn
            .execute(
                "INSERT INTO cloud_usage(session_id,ts,provider,mode,audio_ms,in_tokens,out_tokens)
                 VALUES(?1,?2,?3,?4,?5,?6,?7)",
                params![
                    u.session_id,
                    u.ts,
                    u.provider,
                    u.mode,
                    u.audio_ms,
                    u.in_tokens,
                    u.out_tokens
                ],
            )
            .map_err(map_err)?;
        Ok(self.conn.last_insert_rowid())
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
        let n = self
            .conn
            .execute(
                "UPDATE cloud_usage SET audio_ms=?2,in_tokens=?3,out_tokens=?4 WHERE id=?1",
                params![id, audio_ms, in_tokens, out_tokens],
            )
            .map_err(map_err)?;
        if n == 0 {
            return Err(StoreError::NotFound("cloud_usage"));
        }
        Ok(())
    }

    fn list_cloud_usage(&self) -> Vec<CloudUsage> {
        self.rows(
            "SELECT id,session_id,ts,provider,mode,audio_ms,in_tokens,out_tokens FROM cloud_usage ORDER BY id",
            [],
            |r| {
                Ok(CloudUsage {
                    id: r.get(0)?,
                    session_id: r.get(1)?,
                    ts: r.get(2)?,
                    provider: r.get(3)?,
                    mode: r.get(4)?,
                    audio_ms: r.get(5)?,
                    in_tokens: r.get(6)?,
                    out_tokens: r.get(7)?,
                })
            },
        )
    }

    fn ensure_minutes(&mut self, session_id: i64, now: i64) -> StoreResult<i64> {
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(map_err)?;
        need_session(&tx, session_id)?;
        let cur: Option<i64> = tx
            .query_row(
                "SELECT id FROM minutes WHERE session_id=?1 ORDER BY id LIMIT 1",
                [session_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(map_err)?;
        let id = match cur {
            Some(id) => id,
            None => {
                tx.execute(
                    "INSERT INTO minutes(session_id,cursor_utt_id,topics,updated_at) VALUES(?1,0,'[]',?2)",
                    params![session_id, now],
                )
                .map_err(map_err)?;
                tx.last_insert_rowid()
            }
        };
        tx.commit().map_err(map_err)?;
        Ok(id)
    }

    fn get_minutes(&self, minutes_id: i64) -> StoreResult<Minutes> {
        self.one(
            "SELECT id,session_id,cursor_utt_id,topics,updated_at FROM minutes WHERE id=?1",
            minutes_id,
            minutes_row,
            "minutes",
        )
    }

    /// minutes 表无 UNIQUE(session_id)：多行时取最小 id（与 `ensure_minutes` 一致，结果确定）。
    fn minutes_for_session(&self, session_id: i64) -> Option<Minutes> {
        self.rows(
            "SELECT id,session_id,cursor_utt_id,topics,updated_at FROM minutes WHERE session_id=?1 ORDER BY id LIMIT 1",
            [session_id],
            minutes_row,
        )
        .into_iter()
        .next()
    }

    fn commit_minutes_round(&mut self, c: MinutesCommit) -> StoreResult<Vec<i64>> {
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(map_err)?;
        let cur: i64 = tx
            .query_row(
                "SELECT cursor_utt_id FROM minutes WHERE id=?1",
                [c.minutes_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(map_err)?
            .ok_or(StoreError::NotFound("minutes"))?;
        if c.new_cursor < cur {
            return Err(StoreError::Constraint("cursor must not go backwards"));
        }
        // 用户删条目与话题摘除在同一事务：任一步失败都整体回滚，不会留下“条目没了、话题还引用它”。
        for item_id in &c.delete_item_ids {
            let n = tx
                .execute(
                    "DELETE FROM minutes_items WHERE id=?1 AND minutes_id=?2",
                    params![item_id, c.minutes_id],
                )
                .map_err(map_err)?;
            if n == 0 {
                return Err(StoreError::NotFound("minutes_item"));
            }
        }
        let mut ids = Vec::with_capacity(c.items.len());
        for it in &c.items {
            let src = serde_json::to_string(&it.src_utt_ids)
                .map_err(|_| StoreError::Io("encode src ids".to_string()))?;
            tx.execute(
                "INSERT INTO minutes_items(minutes_id,kind,text,state,last_ref_round,src_utt_ids) VALUES(?1,?2,?3,'open',?4,?5)",
                params![c.minutes_id, it.kind.as_str(), it.text, c.round, src],
            )
            .map_err(map_err)?;
            ids.push(tx.last_insert_rowid());
        }
        tx.execute(
            "UPDATE minutes SET cursor_utt_id=?2, topics=COALESCE(?3,topics), updated_at=?4 WHERE id=?1",
            params![c.minutes_id, c.new_cursor, c.topics, c.now],
        )
        .map_err(map_err)?;
        tx.commit().map_err(map_err)?;
        Ok(ids)
    }

    fn set_item_state(&mut self, item_id: i64, state: ItemState, round: i64) -> StoreResult<()> {
        let n = self
            .conn
            .execute(
                "UPDATE minutes_items SET state=?2,last_ref_round=?3 WHERE id=?1",
                params![item_id, state.as_str(), round],
            )
            .map_err(map_err)?;
        changed(n, "minutes_item")
    }

    fn list_items(&self, minutes_id: i64) -> Vec<MinutesItem> {
        self.rows(
            &format!("SELECT {ITEM_COLS} FROM minutes_items WHERE minutes_id=?1 ORDER BY id"),
            [minutes_id],
            item_row,
        )
    }

    fn get_item(&self, item_id: i64) -> StoreResult<MinutesItem> {
        self.one(
            &format!("SELECT {ITEM_COLS} FROM minutes_items WHERE id=?1"),
            item_id,
            item_row,
            "minutes_item",
        )
    }

    fn insert_item(&mut self, minutes_id: i64, w: &ItemWrite) -> StoreResult<i64> {
        let src = serde_json::to_string(&w.src_utt_ids)
            .map_err(|_| StoreError::Io("encode src ids".to_string()))?;
        self.conn
            .execute(
                "INSERT INTO minutes_items(minutes_id,kind,text,state,last_ref_round,src_utt_ids) VALUES(?1,?2,?3,?4,?5,?6)",
                params![
                    minutes_id,
                    w.kind.as_str(),
                    w.text,
                    w.state.as_str(),
                    w.last_ref_round,
                    src
                ],
            )
            .map_err(map_err)?;
        Ok(self.conn.last_insert_rowid())
    }

    fn update_item(&mut self, item_id: i64, w: &ItemWrite) -> StoreResult<()> {
        let src = serde_json::to_string(&w.src_utt_ids)
            .map_err(|_| StoreError::Io("encode src ids".to_string()))?;
        let n = self
            .conn
            .execute(
                "UPDATE minutes_items SET kind=?2,text=?3,state=?4,last_ref_round=?5,src_utt_ids=?6 WHERE id=?1",
                params![
                    item_id,
                    w.kind.as_str(),
                    w.text,
                    w.state.as_str(),
                    w.last_ref_round,
                    src
                ],
            )
            .map_err(map_err)?;
        changed(n, "minutes_item")
    }

    fn edit_item_text(&mut self, item_id: i64, text: &str) -> StoreResult<()> {
        let n = self
            .conn
            .execute(
                "UPDATE minutes_items SET text=?2,user_edited=1 WHERE id=?1",
                params![item_id, text],
            )
            .map_err(map_err)?;
        changed(n, "minutes_item")
    }

    fn set_item_pinned(&mut self, item_id: i64, pinned: bool) -> StoreResult<()> {
        let n = self
            .conn
            .execute(
                "UPDATE minutes_items SET pinned=?2 WHERE id=?1",
                params![item_id, i64::from(pinned)],
            )
            .map_err(map_err)?;
        changed(n, "minutes_item")
    }

    fn delete_item(&mut self, item_id: i64) -> StoreResult<()> {
        let n = self
            .conn
            .execute("DELETE FROM minutes_items WHERE id=?1", [item_id])
            .map_err(map_err)?;
        changed(n, "minutes_item")
    }

    fn save_draft(&mut self, session_id: i64, payload: &str, ts: i64) -> StoreResult<()> {
        need_session(&self.conn, session_id)?;
        self.conn
            .execute(
                "INSERT INTO minutes_draft(session_id,payload,ts) VALUES(?1,?2,?3)
                 ON CONFLICT(session_id) DO UPDATE SET payload=excluded.payload, ts=excluded.ts",
                params![session_id, payload, ts],
            )
            .map_err(map_err)?;
        Ok(())
    }

    fn load_draft(&self, session_id: i64) -> Option<(String, i64)> {
        self.conn
            .query_row(
                "SELECT payload,ts FROM minutes_draft WHERE session_id=?1",
                [session_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .ok()
            .flatten()
    }

    fn clear_draft(&mut self, session_id: i64) {
        let _ = self.conn.execute(
            "DELETE FROM minutes_draft WHERE session_id=?1",
            [session_id],
        );
    }

    fn add_background(
        &mut self,
        session_id: i64,
        fixed: &str,
        auto: &str,
        source: BgSource,
        ts: i64,
    ) -> StoreResult<i64> {
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(map_err)?;
        need_session(&tx, session_id)?;
        tx.execute(
            "INSERT INTO background_versions(session_id,fixed_text,auto_text,source,ts) VALUES(?1,?2,?3,?4,?5)",
            params![session_id, fixed, auto, source.as_str(), ts],
        )
        .map_err(map_err)?;
        let id = tx.last_insert_rowid();
        tx.execute(
            "DELETE FROM background_versions WHERE session_id=?1 AND id NOT IN
             (SELECT id FROM background_versions WHERE session_id=?1 ORDER BY id DESC LIMIT ?2)",
            params![session_id, BG_KEEP],
        )
        .map_err(map_err)?;
        tx.commit().map_err(map_err)?;
        Ok(id)
    }

    fn list_backgrounds(&self, session_id: i64) -> Vec<BackgroundVersion> {
        self.rows(
            "SELECT id,session_id,fixed_text,auto_text,source,ts FROM background_versions WHERE session_id=?1 ORDER BY id",
            [session_id],
            |r| {
                Ok(BackgroundVersion {
                    id: r.get(0)?,
                    session_id: r.get(1)?,
                    fixed_text: r.get(2)?,
                    auto_text: r.get(3)?,
                    source: en(r, 4, BgSource::parse)?,
                    ts: r.get(5)?,
                })
            },
        )
    }

    fn list_glossary_tables(&self) -> Vec<GlossaryTable> {
        let ids = self.rows("SELECT id FROM glossary_tables ORDER BY rowid", [], |r| {
            r.get::<_, String>(0)
        });
        ids.iter()
            .filter_map(|id| self.glossary_one(id).ok())
            .collect()
    }

    fn get_glossary_table(&self, id: &str) -> StoreResult<GlossaryTable> {
        self.glossary_one(id)
    }

    fn create_glossary_table(
        &mut self,
        name: &str,
        direction: GlossaryDirection,
        now: i64,
    ) -> StoreResult<GlossaryTable> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > GLOSSARY_NAME_MAX_CHARS {
            return Err(StoreError::Constraint("glossary_name"));
        }
        let count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM glossary_tables", [], |r| r.get(0))
            .map_err(map_err)?;
        if count as usize >= GLOSSARY_TABLES_MAX {
            return Err(StoreError::Constraint("glossary_tables_full"));
        }
        let next: i64 = self
            .conn
            .query_row(
                "SELECT COALESCE(MAX(CAST(SUBSTR(id,2) AS INTEGER)),0)+1 FROM glossary_tables WHERE id GLOB 'g[0-9]*'",
                [],
                |r| r.get(0),
            )
            .map_err(map_err)?;
        let id = format!("g{next}");
        self.conn
            .execute(
                "INSERT INTO glossary_tables(id,name,direction,enabled,created_at) VALUES(?1,?2,?3,1,?4)",
                params![id, name, direction.as_str(), now],
            )
            .map_err(map_err)?;
        self.glossary_one(&id)
    }

    fn rename_glossary_table(&mut self, id: &str, name: &str) -> StoreResult<GlossaryTable> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > GLOSSARY_NAME_MAX_CHARS {
            return Err(StoreError::Constraint("glossary_name"));
        }
        let n = self
            .conn
            .execute(
                "UPDATE glossary_tables SET name=?2 WHERE id=?1",
                params![id, name],
            )
            .map_err(map_err)?;
        changed(n, "glossary_table")?;
        self.glossary_one(id)
    }

    fn set_glossary_enabled(&mut self, id: &str, enabled: bool) -> StoreResult<GlossaryTable> {
        let n = self
            .conn
            .execute(
                "UPDATE glossary_tables SET enabled=?2 WHERE id=?1",
                params![id, enabled as i64],
            )
            .map_err(map_err)?;
        changed(n, "glossary_table")?;
        self.glossary_one(id)
    }

    fn add_glossary_word(&mut self, id: &str, word: &str) -> StoreResult<GlossaryTable> {
        let word = word.trim();
        if word.is_empty() || word.chars().count() > GLOSSARY_WORD_MAX_CHARS {
            return Err(StoreError::Constraint("glossary_word"));
        }
        if self.glossary_one(id).is_err() {
            return Err(StoreError::NotFound("glossary_table"));
        }
        let exists = self
            .conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM glossary_words WHERE table_id=?1 AND word=?2)",
                params![id, word],
                |r| r.get::<_, i64>(0),
            )
            .map_err(map_err)?
            != 0;
        if !exists {
            let count: i64 = self
                .conn
                .query_row(
                    "SELECT COUNT(*) FROM glossary_words WHERE table_id=?1",
                    [id],
                    |r| r.get(0),
                )
                .map_err(map_err)?;
            if count as usize >= GLOSSARY_WORDS_PER_TABLE_MAX {
                return Err(StoreError::Constraint("glossary_full"));
            }
            self.conn
                .execute(
                    "INSERT INTO glossary_words(table_id,word) VALUES(?1,?2)",
                    params![id, word],
                )
                .map_err(map_err)?;
        }
        self.glossary_one(id)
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
        if self.glossary_one(id).is_err() {
            return Err(StoreError::NotFound("glossary_table"));
        }
        let has_old = self
            .conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM glossary_words WHERE table_id=?1 AND word=?2)",
                params![id, old_word],
                |r| r.get::<_, i64>(0),
            )
            .map_err(map_err)?
            != 0;
        if !has_old {
            return Err(StoreError::NotFound("glossary_word"));
        }
        if new_word != old_word {
            let has_new = self
                .conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM glossary_words WHERE table_id=?1 AND word=?2)",
                    params![id, new_word],
                    |r| r.get::<_, i64>(0),
                )
                .map_err(map_err)?
                != 0;
            if has_new {
                return Err(StoreError::Constraint("glossary_word"));
            }
            self.conn
                .execute(
                    "UPDATE glossary_words SET word=?3 WHERE table_id=?1 AND word=?2",
                    params![id, old_word, new_word],
                )
                .map_err(map_err)?;
        }
        self.glossary_one(id)
    }

    fn set_glossary_word(
        &mut self,
        id: &str,
        word: &str,
        target: &str,
        misheard: &[String],
        enabled: bool,
    ) -> StoreResult<GlossaryTable> {
        if self.glossary_one(id).is_err() {
            return Err(StoreError::NotFound("glossary_table"));
        }
        let n = self
            .conn
            .execute(
                "UPDATE glossary_words SET target=?3,misheard=?4,enabled=?5 WHERE table_id=?1 AND word=?2",
                params![
                    id,
                    word,
                    target.trim(),
                    encode_misheard(&normalize_misheard(misheard)),
                    enabled as i64
                ],
            )
            .map_err(map_err)?;
        if n == 0 {
            return Err(StoreError::NotFound("glossary_word"));
        }
        self.glossary_one(id)
    }

    fn remove_glossary_word(&mut self, id: &str, word: &str) -> StoreResult<GlossaryTable> {
        if self.glossary_one(id).is_err() {
            return Err(StoreError::NotFound("glossary_table"));
        }
        self.conn
            .execute(
                "DELETE FROM glossary_words WHERE table_id=?1 AND word=?2",
                params![id, word],
            )
            .map_err(map_err)?;
        self.glossary_one(id)
    }

    fn delete_glossary_table(&mut self, id: &str) -> StoreResult<()> {
        let count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM glossary_tables", [], |r| r.get(0))
            .map_err(map_err)?;
        if self.glossary_one(id).is_err() {
            return Err(StoreError::NotFound("glossary_table"));
        }
        if count <= 1 {
            return Err(StoreError::Constraint("glossary_last_table"));
        }
        self.conn
            .execute("DELETE FROM glossary_tables WHERE id=?1", [id])
            .map_err(map_err)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::{contract_suite, sess};
    use crate::{memory::MemoryStore, recovery, retention};

    mod contract_sqlite {
        use super::*;
        contract_suite!(SqliteStore::open_in_memory().unwrap());
    }

    mod contract_memory {
        use super::*;
        contract_suite!(MemoryStore::new());
    }

    fn file_store() -> (tempfile::TempDir, SqliteStore) {
        let dir = tempfile::tempdir().unwrap();
        let s = SqliteStore::open(&dir.path().join("session.db")).unwrap();
        (dir, s)
    }

    fn db_path(dir: &tempfile::TempDir) -> PathBuf {
        dir.path().join("session.db")
    }

    #[test]
    fn legacy_utterance_rows_without_scheme_read_as_local() {
        // 旧 v8 行不会写 scheme/provider/mode；迁移只加列，读回必须按本地解释（票 17）。
        let (_dir, mut s) = file_store();
        let sid = s.create_session(sess(false)).unwrap();
        s.conn
            .execute(
                "INSERT INTO utterances(session_id,chain,raw,ts,seq) VALUES(?1,'listen','旧句',1,1)",
                [sid],
            )
            .unwrap();
        let u = &s.list_utterances(sid)[0];
        assert_eq!(u.scheme, UtteranceScheme::Local);
        assert_eq!((u.provider.as_deref(), u.mode.as_deref()), (None, None));
        assert_eq!(
            s.utterance_scheme_counts()
                .get(&sid)
                .copied()
                .unwrap_or_default(),
            SchemeCounts { local: 1, cloud: 0 }
        );
    }

    #[test]
    fn persists_across_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let p = db_path(&dir);
        let (sid, uid);
        {
            let mut s = SqliteStore::open(&p).unwrap();
            sid = s.create_session(sess(false)).unwrap();
            uid = s
                .add_utterance(NewUtterance::new(sid, ChainKind::Listen, "你好", 5))
                .unwrap();
            s.add_usage(Some(sid), 5, UsageTask::Translate, "b", 3, 4)
                .unwrap();
            let m = s.ensure_minutes(sid, 1).unwrap();
            s.save_draft(sid, "{}", 2).unwrap();
            assert_eq!(s.minutes_for_session(sid).unwrap().id, m);
        }
        let s = SqliteStore::open(&p).unwrap();
        assert_eq!(s.get_session(sid).unwrap().status, SessionStatus::Running);
        assert_eq!(s.get_utterance(uid).unwrap().raw, "你好");
        assert_eq!(s.list_usage().len(), 1);
        assert!(s.minutes_for_session(sid).is_some());
        assert_eq!(s.load_draft(sid), Some(("{}".to_string(), 2)));
    }

    #[test]
    fn startup_recovery_marks_running_as_interrupted_after_restart() {
        let dir = tempfile::tempdir().unwrap();
        let p = db_path(&dir);
        let sid = {
            let mut s = SqliteStore::open(&p).unwrap();
            s.create_session(sess(false)).unwrap()
        };
        let mut s = SqliteStore::open(&p).unwrap();
        assert_eq!(s.mark_interrupted(2000, None), vec![sid]);
        assert_eq!(
            s.get_session(sid).unwrap().status,
            SessionStatus::Interrupted
        );
        // 恢复流程经 trait 对象可用（保留期清理同样）。
        // 允许丢弃：仅为消除未使用类型引用告警
        let _ = (
            retention::clear_everything as fn(&mut dyn Store) -> StoreResult<Vec<String>>,
            recovery::persist_final as fn(_, _, _, _) -> _,
        );
        let paths = retention::clear_everything(&mut s).unwrap();
        assert!(paths.is_empty() && s.list_sessions().is_empty());
    }

    #[test]
    fn migration_is_idempotent_and_matches_spec_version() {
        let dir = tempfile::tempdir().unwrap();
        let p = db_path(&dir);
        drop(SqliteStore::open(&p).unwrap());
        drop(SqliteStore::open(&p).unwrap());
        let c = Connection::open(&p).unwrap();
        let v: u32 = c
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(v, CURRENT_USER_VERSION);
        let n: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='minutes_items'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1);
        // 无备份文件（全新库不需要备份）。
        assert!(!dir.path().join("session.db.bak.0").exists());
    }

    /// 票 21：v9 老库升级后老词仍在、新列有默认值（target=''/misheard=[]/enabled=1），并留备份。
    #[test]
    fn v9_upgrade_keeps_old_words_and_backfills_new_columns() {
        use crate::migrations::{
            STEP_1_TO_2_BODY, STEP_2_TO_3_BODY, STEP_3_TO_4_BODY, STEP_4_TO_5_BODY,
            STEP_5_TO_6_BODY, STEP_6_TO_7_BODY, STEP_7_TO_8_BODY,
        };
        let dir = tempfile::tempdir().unwrap();
        let p = db_path(&dir);
        {
            let c = Connection::open(&p).unwrap();
            c.execute_batch(SCHEMA_V1).unwrap();
            for body in [
                STEP_1_TO_2_BODY,
                STEP_2_TO_3_BODY,
                STEP_3_TO_4_BODY,
                STEP_4_TO_5_BODY,
                STEP_5_TO_6_BODY,
                STEP_6_TO_7_BODY,
                STEP_7_TO_8_BODY,
                STEP_8_TO_9_BODY,
            ] {
                c.execute_batch(body).unwrap();
            }
            c.execute_batch("PRAGMA user_version=9;").unwrap();
            c.execute_batch(
                "INSERT INTO glossary_tables(id,name,direction,enabled,created_at) VALUES('g1','产品术语','peer',1,1);",
            )
            .unwrap();
            c.execute_batch("INSERT INTO glossary_words(table_id,word) VALUES('g1','Zephyr');")
                .unwrap();
        }
        let s = SqliteStore::open(&p).unwrap();
        let v: u32 = s
            .conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(v, CURRENT_USER_VERSION);
        let t = s.get_glossary_table("g1").unwrap();
        assert_eq!(t.words.len(), 1, "老词不能丢");
        assert_eq!(t.words[0].word, "Zephyr");
        assert_eq!(t.words[0].target, "", "老词缺省缺译名");
        assert!(t.words[0].misheard.is_empty(), "老词缺省无误听");
        assert!(t.words[0].enabled, "老词缺省启用");
        assert!(
            dir.path().join("session.db.bak.9").exists(),
            "迁移前留 v9 备份"
        );
    }

    /// 票 72：v10 老库升到当前版本后会话仍在，`end_reason` 一律 NULL（旧数据没有结束原因），并留 v10 备份。
    #[test]
    fn v10_upgrade_keeps_sessions_and_leaves_end_reason_null() {
        use crate::migrations::{
            STEP_1_TO_2_BODY, STEP_2_TO_3_BODY, STEP_3_TO_4_BODY, STEP_4_TO_5_BODY,
            STEP_5_TO_6_BODY, STEP_6_TO_7_BODY, STEP_7_TO_8_BODY, STEP_8_TO_9_BODY,
            STEP_9_TO_10_BODY,
        };
        let dir = tempfile::tempdir().unwrap();
        let p = db_path(&dir);
        {
            let c = Connection::open(&p).unwrap();
            c.execute_batch(SCHEMA_V1).unwrap();
            for body in [
                STEP_1_TO_2_BODY,
                STEP_2_TO_3_BODY,
                STEP_3_TO_4_BODY,
                STEP_4_TO_5_BODY,
                STEP_5_TO_6_BODY,
                STEP_6_TO_7_BODY,
                STEP_7_TO_8_BODY,
                STEP_8_TO_9_BODY,
                STEP_9_TO_10_BODY,
            ] {
                c.execute_batch(body).unwrap();
            }
            c.execute_batch("PRAGMA user_version=10;").unwrap();
            c.execute_batch(
                "INSERT INTO sessions(started_at,preset,tier,peer_lang,my_lang,status) \
                 VALUES(1000,'careful','B','en','zh','ended');",
            )
            .unwrap();
        }
        let s = SqliteStore::open(&p).unwrap();
        let v: u32 = s
            .conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(v, CURRENT_USER_VERSION);
        let g = s.list_sessions();
        assert_eq!(g.len(), 1, "老会话不能丢");
        assert_eq!(g[0].end_reason, None, "旧数据没有结束原因，不推断");
        assert!(
            dir.path().join("session.db.bak.10").exists(),
            "迁移前留 v10 备份"
        );
    }

    /// N-701：v12 老库升到当前版本后会话与句子仍在；`send_failed` 默认 0，异常中断的会话
    /// 补 `abnormal_from`（最后心跳）而 `abnormal_to` 留 NULL（旧数据没有恢复时刻），并留 v12 备份。
    #[test]
    fn v12_upgrade_keeps_history_and_backfills_interruption_fields() {
        use crate::migrations::{
            STEP_10_TO_11_BODY, STEP_11_TO_12_BODY, STEP_1_TO_2_BODY, STEP_2_TO_3_BODY,
            STEP_3_TO_4_BODY, STEP_4_TO_5_BODY, STEP_5_TO_6_BODY, STEP_6_TO_7_BODY,
            STEP_7_TO_8_BODY, STEP_8_TO_9_BODY, STEP_9_TO_10_BODY,
        };
        let dir = tempfile::tempdir().unwrap();
        let p = db_path(&dir);
        {
            let c = Connection::open(&p).unwrap();
            c.execute_batch(SCHEMA_V1).unwrap();
            for body in [
                STEP_1_TO_2_BODY,
                STEP_2_TO_3_BODY,
                STEP_3_TO_4_BODY,
                STEP_4_TO_5_BODY,
                STEP_5_TO_6_BODY,
                STEP_6_TO_7_BODY,
                STEP_7_TO_8_BODY,
                STEP_8_TO_9_BODY,
                STEP_9_TO_10_BODY,
                STEP_10_TO_11_BODY,
                STEP_11_TO_12_BODY,
            ] {
                c.execute_batch(body).unwrap();
            }
            c.execute_batch("PRAGMA user_version=12;").unwrap();
            c.execute_batch(
                "INSERT INTO sessions(id,started_at,heartbeat_at,preset,tier,peer_lang,my_lang,status) \
                 VALUES(1,1000,4000,'careful','B','en','zh','interrupted');",
            )
            .unwrap();
            c.execute_batch(
                "INSERT INTO utterances(session_id,chain,raw,ts) VALUES(1,'speak','没送出去',1500);",
            )
            .unwrap();
        }
        let s = SqliteStore::open(&p).unwrap();
        let v: u32 = s
            .conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(v, CURRENT_USER_VERSION);
        let g = s.get_session(1).unwrap();
        assert_eq!(
            (g.status, g.abnormal_from, g.abnormal_to),
            (crate::model::SessionStatus::Interrupted, Some(4000), None),
            "旧中断会话补最后心跳为起点，终点未知不编造"
        );
        let utts = s.list_utterances(1);
        assert_eq!(utts.len(), 1, "老句子不能丢");
        assert!(!utts[0].send_failed, "旧句子默认未标记发送失败");
        assert!(
            dir.path().join("session.db.bak.12").exists(),
            "迁移前留 v12 备份"
        );
    }

    #[test]
    fn v13_upgrade_adds_empty_backfill_log_and_keeps_history() {
        use crate::migrations::{
            STEP_10_TO_11_BODY, STEP_11_TO_12_BODY, STEP_12_TO_13_BODY, STEP_1_TO_2_BODY,
            STEP_2_TO_3_BODY, STEP_3_TO_4_BODY, STEP_4_TO_5_BODY, STEP_5_TO_6_BODY,
            STEP_6_TO_7_BODY, STEP_7_TO_8_BODY, STEP_8_TO_9_BODY, STEP_9_TO_10_BODY,
        };
        let dir = tempfile::tempdir().unwrap();
        let p = db_path(&dir);
        {
            let c = Connection::open(&p).unwrap();
            c.execute_batch(SCHEMA_V1).unwrap();
            for body in [
                STEP_1_TO_2_BODY,
                STEP_2_TO_3_BODY,
                STEP_3_TO_4_BODY,
                STEP_4_TO_5_BODY,
                STEP_5_TO_6_BODY,
                STEP_6_TO_7_BODY,
                STEP_7_TO_8_BODY,
                STEP_8_TO_9_BODY,
                STEP_9_TO_10_BODY,
                STEP_10_TO_11_BODY,
                STEP_11_TO_12_BODY,
                STEP_12_TO_13_BODY,
            ] {
                c.execute_batch(body).unwrap();
            }
            c.execute_batch("PRAGMA user_version=13;").unwrap();
            c.execute_batch(
                "INSERT INTO sessions(id,started_at,preset,tier,peer_lang,my_lang,status) \
                 VALUES(1,1000,'careful','B','en','zh','ended');",
            )
            .unwrap();
            c.execute_batch(
                "INSERT INTO utterances(session_id,chain,raw,ts) VALUES(1,'listen','旧句子',1500);",
            )
            .unwrap();
        }
        let mut s = SqliteStore::open(&p).unwrap();
        let v: u32 = s
            .conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(v, CURRENT_USER_VERSION);
        assert_eq!(s.list_utterances(1).len(), 1, "老句子不能丢");
        assert_eq!(s.backfill_count(), 0, "旧库升级来的回填日志为空");
        // 新表可用：写一条再取回。
        let id = s.backfill_push(1, "{\"kind\":\"rename\"}").unwrap();
        assert_eq!(s.backfill_take(id).unwrap().unwrap().session_id, 1);
        assert!(
            dir.path().join("session.db.bak.13").exists(),
            "迁移前留 v13 备份"
        );
    }

    /// 库文件与 WAL 的全部字节（用来断言“清除后文本不残留在磁盘上”）。
    fn raw_bytes(p: &Path) -> Vec<u8> {
        let mut all = std::fs::read(p).unwrap_or_default();
        let mut wal = p.as_os_str().to_owned();
        wal.push("-wal");
        all.extend(std::fs::read(PathBuf::from(wal)).unwrap_or_default());
        all
    }

    fn contains(hay: &[u8], needle: &[u8]) -> bool {
        hay.windows(needle.len()).any(|w| w == needle)
    }

    /// 评审 P1 #2：清除失败不得伪装成“没有内容”（只读库上 clear_all / clear_audio_up_to / clear_usage 必须 Err）。
    #[test]
    fn clear_operations_report_failure_instead_of_empty_success() {
        let dir = tempfile::tempdir().unwrap();
        let p = db_path(&dir);
        {
            let c = Connection::open(&p).unwrap();
            c.execute_batch("PRAGMA journal_mode=WAL;").ok();
            c.execute_batch(&format!(
                "PRAGMA user_version={};",
                CURRENT_USER_VERSION + 1
            ))
            .unwrap();
        }
        let mut s = SqliteStore::open(&p).unwrap();
        assert!(s.is_read_only());
        let fk: i64 = s
            .conn
            .pragma_query_value(None, "foreign_keys", |r| r.get(0))
            .unwrap();
        assert_eq!(fk, 1, "只读降级连接也要开外键（P3-v2-10-1）");
        assert!(s.clear_all().is_err(), "只读库清除必须报错");
        assert!(s.clear_audio_up_to(i64::MAX).is_err());
        assert!(s.clear_usage().is_err());
    }

    /// 评审 P1 #3：开库即 secure_delete；清除后明文不再出现在库文件或 WAL 里。
    #[test]
    fn erase_leaves_no_plaintext_in_db_or_wal() {
        let (dir, mut s) = file_store();
        let v: i64 = s
            .conn
            .query_row("PRAGMA secure_delete", [], |r| r.get(0))
            .unwrap();
        assert_ne!(v, 0, "secure_delete 必须打开");
        let marker = "ZQX-MARKER-密语-98765";
        let sid = s.create_session(sess(false)).unwrap();
        for i in 0..20 {
            s.add_utterance(NewUtterance::new(
                sid,
                ChainKind::Listen,
                &format!("{marker}-{i}"),
                i,
            ))
            .unwrap();
        }
        assert!(contains(&raw_bytes(&db_path(&dir)), marker.as_bytes()));
        s.clear_all().unwrap();
        s.scrub_deleted().unwrap();
        assert!(
            !contains(&raw_bytes(&db_path(&dir)), marker.as_bytes()),
            "清除 + scrub 后文本不得残留"
        );
        let wal = std::fs::metadata(dir.path().join("session.db-wal"))
            .map(|m| m.len())
            .unwrap_or(0);
        assert_eq!(wal, 0, "WAL 已截断");
    }

    /// 评审 P1 #3：no_save 会话结束即抹掉（不等下次清除）。
    #[test]
    fn no_save_session_end_scrubs_text_from_disk() {
        let (dir, mut s) = file_store();
        let marker = "NOSAVE-MARKER-秘-24680";
        let sid = s.create_session(sess(true)).unwrap();
        s.add_utterance(NewUtterance::new(sid, ChainKind::Listen, marker, 1))
            .unwrap();
        assert!(contains(&raw_bytes(&db_path(&dir)), marker.as_bytes()));
        s.end_session(sid, 9).unwrap();
        assert!(!contains(&raw_bytes(&db_path(&dir)), marker.as_bytes()));
    }

    /// 全文索引（trigram）只存三字片段，不会出现完整 marker；这里检查 marker 的**任一**三字符片段是否还在库文件字节里。
    fn trigram_residue(dir: &tempfile::TempDir, marker: &str) -> bool {
        let bytes = raw_bytes(&db_path(dir));
        let chars: Vec<char> = marker.chars().collect();
        chars
            .windows(3)
            .any(|w| contains(&bytes, w.iter().collect::<String>().as_bytes()))
    }

    const FTS_MARKER: &str = "qzxjvkw";

    fn store_with_marker(no_save: bool) -> (tempfile::TempDir, SqliteStore, i64) {
        let (dir, mut s) = file_store();
        let sid = s.create_session(sess(no_save)).unwrap();
        for i in 0..5 {
            let mut u = NewUtterance::new(sid, ChainKind::Listen, FTS_MARKER, i);
            u.translated = Some(FTS_MARKER.to_string());
            s.add_utterance(u).unwrap();
        }
        assert!(
            trigram_residue(&dir, FTS_MARKER),
            "写入后索引里应有片段（测试前提）"
        );
        (dir, s, sid)
    }

    /// 评审 P1：FTS5 外部内容表的 'delete' 只写墓碑，三字片段会留在 utt_fts_data；清除后必须一并抹掉。
    #[test]
    fn fts_fragments_are_scrubbed_after_clear_all() {
        let (dir, mut s, _) = store_with_marker(false);
        s.clear_all().unwrap();
        s.scrub_deleted().unwrap();
        assert!(!trigram_residue(&dir, FTS_MARKER));
        assert!(s.search_utterances(FTS_MARKER, 5).is_empty());
    }

    #[test]
    fn fts_fragments_are_scrubbed_after_delete_session_and_other_sessions_stay_searchable() {
        let (dir, mut s, sid) = store_with_marker(false);
        let other = s.create_session(sess(false)).unwrap();
        s.add_utterance(NewUtterance::new(
            other,
            ChainKind::Listen,
            "keepme words",
            1,
        ))
        .unwrap();
        s.delete_session(sid).unwrap();
        s.scrub_deleted().unwrap();
        assert!(!trigram_residue(&dir, FTS_MARKER));
        assert_eq!(s.search_utterances("keepme", 5).len(), 1, "其余场次仍可搜");
        assert_eq!(s.search_utterances("words", 5).len(), 1);
    }

    #[test]
    fn fts_fragments_are_scrubbed_after_purge_session_body() {
        let (dir, mut s, sid) = store_with_marker(false);
        s.purge_session_body(sid).unwrap();
        s.scrub_deleted().unwrap();
        assert!(!trigram_residue(&dir, FTS_MARKER));
    }

    #[test]
    fn fts_fragments_are_scrubbed_when_no_save_session_ends() {
        let (dir, mut s, sid) = store_with_marker(true);
        s.end_session(sid, 9).unwrap(); // 内部自带 scrub
        assert!(!trigram_residue(&dir, FTS_MARKER));
    }

    #[test]
    fn fts_fragments_of_edited_text_are_scrubbed() {
        let (dir, mut s, _) = store_with_marker(false);
        let id = s.search_utterances(FTS_MARKER, 1)[0].utterance_id;
        s.edit_utterance(id, EditField::Raw, "other text", 5)
            .unwrap();
        s.edit_utterance(id, EditField::Translated, "other text", 6)
            .unwrap();
        s.clear_all().unwrap();
        s.scrub_deleted().unwrap();
        assert!(!trigram_residue(&dir, FTS_MARKER));
    }

    /// 评审（W5 遗留②）：升级前遗留的 0644 库文件在打开时收紧到 0600。
    #[test]
    fn open_tightens_preexisting_loose_db_file() {
        let dir = tempfile::tempdir().unwrap();
        let p = db_path(&dir);
        drop(SqliteStore::open(&p).unwrap());
        // 模拟升级前遗留：按 umask 重写一份同内容的文件（通常是 0644；本平台无此概念时断言平凡成立）。
        let bytes = std::fs::read(&p).unwrap();
        std::fs::remove_file(&p).unwrap();
        std::fs::write(&p, bytes).unwrap();
        drop(SqliteStore::open(&p).unwrap());
        assert!(ptt_platform::fs_perm::is_owner_only(&p).unwrap());
    }

    /// 评审 P1 #3：迁移备份按修改时间过期删除，未到期保留，只动 `<db>.bak.<数字>`。
    #[test]
    fn migration_backups_expire_and_can_be_removed() {
        use crate::migrations::{prune_migration_backups, remove_migration_backups, BACKUP_TTL};
        let dir = tempfile::tempdir().unwrap();
        let p = db_path(&dir);
        std::fs::write(&p, b"db").unwrap();
        for n in [
            "session.db.bak.1",
            "session.db.bak.2",
            "session.db.bakx",
            "other.bak.1",
        ] {
            std::fs::write(dir.path().join(n), b"x").unwrap();
        }
        let now = std::time::SystemTime::now();
        // 现在：都没到期。
        assert_eq!(prune_migration_backups(&p, now, BACKUP_TTL), 0);
        // 8 天后：两个备份到期，其余文件不动。
        let later = now + BACKUP_TTL + std::time::Duration::from_secs(24 * 3600);
        assert_eq!(prune_migration_backups(&p, later, BACKUP_TTL), 2);
        assert!(!dir.path().join("session.db.bak.1").exists());
        assert!(dir.path().join("session.db.bakx").exists());
        assert!(dir.path().join("other.bak.1").exists());
        std::fs::write(dir.path().join("session.db.bak.3"), b"x").unwrap();
        assert_eq!(remove_migration_backups(&p), (1, 0));
        assert!(p.exists());
    }

    #[test]
    fn migrates_v1_database_with_backup() {
        let dir = tempfile::tempdir().unwrap();
        let p = db_path(&dir);
        {
            let c = Connection::open(&p).unwrap();
            c.execute_batch(SCHEMA_V1).unwrap();
            c.execute_batch(
                "INSERT INTO sessions(id,started_at,preset,tier,peer_lang,my_lang) VALUES(1,10,'careful','B','en','zh');
                 INSERT INTO utterances(id,session_id,chain,raw,ts) VALUES(7,1,'listen','old',10);
                 PRAGMA user_version=1;",
            )
            .unwrap();
        }
        let s = SqliteStore::open(&p).unwrap();
        assert!(dir.path().join("session.db.bak.1").exists());
        let g = s.get_session(1).unwrap();
        assert_eq!(g.status, SessionStatus::Ended, "旧会话置 ended");
        let u = s.get_utterance(7).unwrap();
        assert_eq!(
            (u.seq, u.asr_status),
            (Some(7), Stage::Done),
            "seq 按 id 回填"
        );
    }

    #[test]
    fn migrates_v2_database_and_backfills_search_index() {
        let dir = tempfile::tempdir().unwrap();
        let p = db_path(&dir);
        {
            let c = Connection::open(&p).unwrap();
            c.execute_batch(SCHEMA_V1).unwrap();
            c.execute_batch(STEP_1_TO_2_BODY).unwrap();
            c.execute_batch(
                "INSERT INTO sessions(id,started_at,preset,tier,peer_lang,my_lang) VALUES(1,10,'careful','B','en','zh');
                 INSERT INTO utterances(id,session_id,chain,raw,translated,ts) VALUES(7,1,'listen','legacy sentence','旧会议内容',10);
                 INSERT INTO minutes(id,session_id,updated_at) VALUES(1,1,10);
                 INSERT INTO minutes_items(id,minutes_id,kind,text) VALUES(1,1,'todo','x');
                 PRAGMA user_version=2;",
            )
            .unwrap();
        }
        let s = SqliteStore::open(&p).unwrap();
        assert!(dir.path().join("session.db.bak.2").exists());
        assert_eq!(
            s.search_utterances("legacy", 5).len(),
            1,
            "旧句子被回填进索引"
        );
        assert_eq!(s.search_utterances("会议内容", 5).len(), 1);
        let it = s.get_item(1).unwrap();
        assert_eq!((it.pinned, it.user_edited), (false, false));
        // v3→v4（G19）：旧行 undone 恒 0，并可标记撤回
        assert!(!s.get_utterance(7).unwrap().undone);
        let mut s = s;
        s.set_undone(7).unwrap();
        let u = s.get_utterance(7).unwrap();
        assert!(u.undone && u.cancelled);
    }

    #[test]
    fn newer_database_opens_read_only() {
        let dir = tempfile::tempdir().unwrap();
        let p = db_path(&dir);
        {
            let mut s = SqliteStore::open(&p).unwrap();
            s.create_session(sess(false)).unwrap();
        }
        {
            let c = Connection::open(&p).unwrap();
            c.pragma_update(None, "user_version", CURRENT_USER_VERSION + 1)
                .unwrap();
        }
        let mut s = SqliteStore::open(&p).unwrap();
        assert!(s.is_read_only());
        assert_eq!(
            s.read_only_reason(),
            Some(ReadOnlyReason::NewerVersion {
                found: CURRENT_USER_VERSION + 1
            })
        );
        assert_eq!(s.list_sessions().len(), 1, "仍可读");
        assert!(matches!(
            s.create_session(sess(false)),
            Err(StoreError::ReadOnly)
        ));
    }

    /// spec §2-4：迁移步骤失败 → 以只读打开原库（历史可读），写入被拒；不回落内存库、不删原库/备份。
    #[test]
    fn migration_failure_opens_read_only_and_keeps_history() {
        let dir = tempfile::tempdir().unwrap();
        let p = db_path(&dir);
        let sid;
        {
            let mut s = SqliteStore::open(&p).unwrap();
            sid = s.create_session(sess(false)).unwrap();
            s.add_utterance(NewUtterance::new(sid, ChainKind::Listen, "既有句子", 1000))
                .unwrap();
        }
        // 造一次必然失败的迁移：把版本退回 13，而 `backfill_ops` 已在库里——
        // v13→v14 的 `CREATE TABLE backfill_ops` 会报“已存在”，整个步骤事务回滚。
        {
            let c = Connection::open(&p).unwrap();
            c.pragma_update(None, "user_version", 13u32).unwrap();
        }
        let mut s = SqliteStore::open(&p).unwrap();
        assert!(s.is_read_only());
        assert_eq!(
            s.read_only_reason(),
            Some(ReadOnlyReason::MigrationFailed { found: 13 })
        );
        assert_eq!(s.list_sessions().len(), 1, "原库仍可打开");
        let utts = s.list_utterances(sid);
        assert_eq!(utts.len(), 1, "既有历史可读");
        assert_eq!(utts[0].raw, "既有句子");
        assert!(matches!(
            s.create_session(sess(false)),
            Err(StoreError::ReadOnly)
        ));
        assert!(p.exists(), "原库不删除");
        assert!(
            dir.path().join("session.db.bak.13").exists(),
            "迁移前备份保留"
        );
    }

    #[test]
    fn corrupt_file_is_an_error_not_a_panic() {
        let dir = tempfile::tempdir().unwrap();
        let p = db_path(&dir);
        std::fs::write(
            &p,
            b"this is definitely not a sqlite database, just text padding.....................",
        )
        .unwrap();
        let e = SqliteStore::open(&p).unwrap_err();
        assert!(e.is_corrupt(), "{e:?}");
        // 错误信息不带库内容。
        assert!(!format!("{e}").contains("padding"));
    }

    #[test]
    fn unwritable_location_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        // 父路径是一个普通文件：无法建目录/库。
        let f = dir.path().join("file");
        std::fs::write(&f, b"x").unwrap();
        assert!(matches!(
            SqliteStore::open(&f.join("sub").join("session.db")),
            Err(StoreError::Io(_))
        ));
        // 目标路径是目录。
        assert!(SqliteStore::open(dir.path()).is_err());
    }

    #[test]
    fn read_only_directory_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("ro");
        std::fs::create_dir(&sub).unwrap();
        let mut perm = std::fs::metadata(&sub).unwrap().permissions();
        perm.set_readonly(true);
        std::fs::set_permissions(&sub, perm.clone()).unwrap();
        let r = SqliteStore::open(&sub.join("session.db"));
        #[allow(clippy::permissions_set_readonly_false)]
        perm.set_readonly(false);
        std::fs::set_permissions(&sub, perm).unwrap();
        // root 下权限不生效，仅在非 root 时断言。
        if std::env::var("USER").map(|u| u != "root").unwrap_or(true) {
            assert!(matches!(r, Err(StoreError::Io(_))), "{r:?}");
        }
    }

    #[test]
    fn new_db_file_is_owner_only() {
        let (dir, mut s) = file_store();
        s.create_session(sess(false)).unwrap();
        assert!(ptt_platform::fs_perm::is_owner_only(&db_path(&dir)).unwrap());
        for ext in ["session.db-wal", "session.db-shm"] {
            let f = dir.path().join(ext);
            if f.exists() {
                assert!(ptt_platform::fs_perm::is_owner_only(&f).unwrap(), "{ext}");
            }
        }
    }

    #[test]
    fn wal_and_foreign_keys_enabled() {
        let (_d, s) = file_store();
        let mode: String = s
            .conn
            .pragma_query_value(None, "journal_mode", |r| r.get(0))
            .unwrap();
        assert_eq!(mode.to_lowercase(), "wal");
        let fk: i64 = s
            .conn
            .pragma_query_value(None, "foreign_keys", |r| r.get(0))
            .unwrap();
        assert_eq!(fk, 1);
    }

    /// G（spec/db.sql 头注释）：文件库 WAL + synchronous=NORMAL(1) + secure_delete；每句写入后在**另一条连接**里立刻可见（进程崩溃不丢）。
    #[test]
    fn pragmas_wal_normal_secure_delete_and_commit_visible_to_other_connection() {
        let (d, mut s) = file_store();
        let sync: i64 = s
            .conn
            .pragma_query_value(None, "synchronous", |r| r.get(0))
            .unwrap();
        assert_eq!(sync, 1, "NORMAL");
        let sd: i64 = s
            .conn
            .pragma_query_value(None, "secure_delete", |r| r.get(0))
            .unwrap();
        assert_ne!(sd, 0);
        let id = s.create_session(sess(false)).unwrap();
        // 不关主连接：另开一条只读连接，提交后的行必须已可见（数据在 WAL 里，崩溃后可恢复）
        let other = Connection::open(d.path().join("session.db")).unwrap();
        let n: i64 = other
            .query_row("SELECT COUNT(*) FROM sessions WHERE id=?1", [id], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(n, 1);
    }

    #[test]
    fn minutes_for_session_is_deterministic_with_duplicate_rows() {
        let (_d, mut s) = file_store();
        let a = s.create_session(sess(false)).unwrap();
        // 表无 UNIQUE(session_id)：人为造两行，取最小 id。
        s.conn
            .execute_batch(&format!(
                "INSERT INTO minutes(id,session_id,updated_at) VALUES(20,{a},1),(10,{a},2);"
            ))
            .unwrap();
        assert_eq!(s.minutes_for_session(a).unwrap().id, 10);
        assert_eq!(s.ensure_minutes(a, 3).unwrap(), 10);
    }

    #[test]
    fn concurrent_connections_read_and_write() {
        let dir = tempfile::tempdir().unwrap();
        let p = db_path(&dir);
        let sid = {
            let mut s = SqliteStore::open(&p).unwrap();
            s.create_session(sess(false)).unwrap()
        };
        let mut hs = Vec::new();
        for t in 0..4i64 {
            let p = p.clone();
            hs.push(std::thread::spawn(move || {
                let mut s = SqliteStore::open(&p).unwrap();
                for i in 0..25 {
                    s.add_utterance(NewUtterance::new(sid, ChainKind::Listen, "x", t * 100 + i))
                        .unwrap();
                    // 读写交错
                    // 允许丢弃：测试装配返回值不参与断言
                    let _ = s.list_utterances(sid);
                    s.heartbeat(sid, i).unwrap();
                }
            }));
        }
        for h in hs {
            h.join().unwrap();
        }
        let s = SqliteStore::open(&p).unwrap();
        let all = s.list_utterances(sid);
        assert_eq!(all.len(), 100);
        let mut seqs: Vec<i64> = all.iter().filter_map(|u| u.seq).collect();
        seqs.sort_unstable();
        seqs.dedup();
        assert_eq!(seqs.len(), 100, "并发下 seq 不重复");
    }

    #[test]
    fn errors_do_not_leak_text() {
        let mut s = SqliteStore::open_in_memory().unwrap();
        let a = s.create_session(sess(false)).unwrap();
        // 违反 CHECK 的内部写：错误只带类别。
        let e = s
            .conn
            .execute(
                "INSERT INTO utterances(session_id,chain,raw,ts) VALUES(?1,'bogus','SECRET-TEXT',1)",
                [a],
            )
            .map_err(map_err)
            .unwrap_err();
        assert_eq!(e, StoreError::Constraint("sqlite constraint"));
        assert!(!format!("{e}").contains("SECRET"));
    }
}
