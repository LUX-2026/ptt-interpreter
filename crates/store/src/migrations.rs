//! 数据库迁移表（纯逻辑，不执行 SQL）。版本序列与 spec/db.sql、spec/migrations.md 一致。
//! 规则：只增不改已发布步骤；每步一个事务，末尾 `PRAGMA user_version=to`；
//! 失败回滚并保留 `session.db.bak.<旧版本>`（备份由执行方负责）。

/// 全新安装直接执行的完整 schema（契约 v2）。
pub const SCHEMA_CURRENT: &str = include_str!("../../../spec/db.sql");
pub const CURRENT_USER_VERSION: u32 = 14;

/// v1 基线（用于验证迁移结果与 db.sql 一致；真实 v1 库已不会新建）。
pub const SCHEMA_V1: &str = "
CREATE TABLE sessions (
  id INTEGER PRIMARY KEY,
  started_at INTEGER NOT NULL,
  ended_at INTEGER,
  preset TEXT NOT NULL,
  tier TEXT NOT NULL CHECK (tier IN ('A','B','C')),
  peer_lang TEXT NOT NULL,
  my_lang TEXT NOT NULL,
  title TEXT
);
CREATE TABLE speakers (
  id INTEGER PRIMARY KEY,
  session_id INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  label TEXT NOT NULL,
  display_name TEXT,
  merged_into INTEGER REFERENCES speakers(id),
  UNIQUE(session_id,label)
);
CREATE TABLE utterances (
  id INTEGER PRIMARY KEY,
  session_id INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  chain TEXT NOT NULL CHECK (chain IN ('listen','speak')),
  speaker_id INTEGER REFERENCES speakers(id),
  raw TEXT NOT NULL,
  translated TEXT,
  edited INTEGER NOT NULL DEFAULT 0,
  in_context INTEGER NOT NULL DEFAULT 1,
  sent INTEGER NOT NULL DEFAULT 0,
  cancelled INTEGER NOT NULL DEFAULT 0,
  ts INTEGER NOT NULL,
  asr_ms INTEGER, translate_ms INTEGER, tts_ms INTEGER
);
CREATE INDEX idx_utt_ctx ON utterances(session_id,chain,in_context,ts);
CREATE INDEX idx_utt_spk ON utterances(session_id,speaker_id);
CREATE TABLE edits (
  id INTEGER PRIMARY KEY,
  utterance_id INTEGER NOT NULL REFERENCES utterances(id) ON DELETE CASCADE,
  field TEXT NOT NULL CHECK (field IN ('raw','translated')),
  old_value TEXT NOT NULL,
  new_value TEXT NOT NULL,
  ts INTEGER NOT NULL
);
CREATE INDEX idx_edits_utt ON edits(utterance_id);
";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Step {
    pub from: u32,
    pub to: u32,
    pub sql: &'static str,
}

/// db v1→v2（见 migrations.md §4）：旧行 status 置 'ended'、seq 按 id 回填。
///
/// 语句体单独成宏，供两处复用：`STEP_1_TO_2`（带 BEGIN/COMMIT/版本戳，契约与测试用）
/// 与 `STEP_1_TO_2_BODY`（交给 rusqlite_migration，事务与 user_version 由它管理）。
macro_rules! step_1_to_2_body {
    () => {
        "
ALTER TABLE sessions ADD COLUMN heartbeat_at INTEGER;
ALTER TABLE sessions ADD COLUMN status TEXT NOT NULL DEFAULT 'running' CHECK (status IN ('running','ended','interrupted'));
ALTER TABLE sessions ADD COLUMN no_save INTEGER NOT NULL DEFAULT 0;
UPDATE sessions SET status='ended';
ALTER TABLE utterances ADD COLUMN seq INTEGER;
ALTER TABLE utterances ADD COLUMN backend TEXT;
ALTER TABLE utterances ADD COLUMN model TEXT;
ALTER TABLE utterances ADD COLUMN asr_status TEXT NOT NULL DEFAULT 'done' CHECK (asr_status IN ('done','pending','failed'));
ALTER TABLE utterances ADD COLUMN tr_status TEXT NOT NULL DEFAULT 'done' CHECK (tr_status IN ('done','pending','failed'));
ALTER TABLE utterances ADD COLUMN tts_status TEXT NOT NULL DEFAULT 'none' CHECK (tts_status IN ('none','played','skipped','expired','replayed'));
ALTER TABLE utterances ADD COLUMN audio_path TEXT;
UPDATE utterances SET seq=id;
CREATE TABLE usage (
  id INTEGER PRIMARY KEY,
  session_id INTEGER REFERENCES sessions(id) ON DELETE CASCADE,
  ts INTEGER NOT NULL,
  task TEXT NOT NULL CHECK (task IN ('translate','minutes','background','backtranslate')),
  backend TEXT NOT NULL,
  in_tokens INTEGER NOT NULL DEFAULT 0,
  out_tokens INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX idx_usage_ts ON usage(ts);
CREATE TABLE minutes (
  id INTEGER PRIMARY KEY,
  session_id INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  cursor_utt_id INTEGER NOT NULL DEFAULT 0,
  topics TEXT NOT NULL DEFAULT '[]',
  updated_at INTEGER NOT NULL
);
CREATE TABLE minutes_items (
  id INTEGER PRIMARY KEY,
  minutes_id INTEGER NOT NULL REFERENCES minutes(id) ON DELETE CASCADE,
  kind TEXT NOT NULL CHECK (kind IN ('decision','todo','point','question')),
  text TEXT NOT NULL,
  state TEXT NOT NULL DEFAULT 'open' CHECK (state IN ('open','closed','frozen')),
  last_ref_round INTEGER NOT NULL DEFAULT 0,
  src_utt_ids TEXT NOT NULL DEFAULT '[]'
);
CREATE INDEX idx_min_items ON minutes_items(minutes_id,state);
CREATE TABLE minutes_draft (
  session_id INTEGER PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
  payload TEXT NOT NULL, ts INTEGER NOT NULL
);
CREATE TABLE background_versions (
  id INTEGER PRIMARY KEY,
  session_id INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  fixed_text TEXT NOT NULL DEFAULT '',
  auto_text TEXT NOT NULL DEFAULT '',
  source TEXT NOT NULL CHECK (source IN ('user','minutes','reset')),
  ts INTEGER NOT NULL
);
"
    };
}

pub const STEP_1_TO_2: &str = concat!(
    "\nBEGIN;",
    step_1_to_2_body!(),
    "PRAGMA user_version=2;\nCOMMIT;\n"
);

/// v1→v2 的纯语句体（无事务/版本戳），给 rusqlite_migration 用。
pub const STEP_1_TO_2_BODY: &str = step_1_to_2_body!();

/// db v2→v3（见 migrations.md §4）：纪要条目加 `pinned`/`user_edited`；历史全文检索（FTS5 trigram 外部内容表 + 同步触发器，
/// 并把既有句子回填进索引）。语句体单独成宏，理由同 `step_1_to_2_body`。
macro_rules! step_2_to_3_body {
    () => {
        "
ALTER TABLE minutes_items ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0;
ALTER TABLE minutes_items ADD COLUMN user_edited INTEGER NOT NULL DEFAULT 0;
CREATE VIRTUAL TABLE utt_fts USING fts5(raw, translated, content='utterances', content_rowid='id', tokenize='trigram');
INSERT INTO utt_fts(rowid,raw,translated) SELECT id,raw,translated FROM utterances;
CREATE TRIGGER utt_fts_ai AFTER INSERT ON utterances BEGIN
  INSERT INTO utt_fts(rowid,raw,translated) VALUES (new.id,new.raw,new.translated);
END;
CREATE TRIGGER utt_fts_ad AFTER DELETE ON utterances BEGIN
  INSERT INTO utt_fts(utt_fts,rowid,raw,translated) VALUES ('delete',old.id,old.raw,old.translated);
END;
CREATE TRIGGER utt_fts_au AFTER UPDATE OF raw, translated ON utterances BEGIN
  INSERT INTO utt_fts(utt_fts,rowid,raw,translated) VALUES ('delete',old.id,old.raw,old.translated);
  INSERT INTO utt_fts(rowid,raw,translated) VALUES (new.id,new.raw,new.translated);
END;
"
    };
}

pub const STEP_2_TO_3: &str = concat!(
    "\nBEGIN;",
    step_2_to_3_body!(),
    "PRAGMA user_version=3;\nCOMMIT;\n"
);

/// v2→v3 的纯语句体，给 rusqlite_migration 用。
pub const STEP_2_TO_3_BODY: &str = step_2_to_3_body!();

/// db v3→v4（G19）：`utterances.undone`（撤回窗口内撤回；与 `cancelled` 一起区分「已撤回/已取消」）。
macro_rules! step_3_to_4_body {
    () => {
        "
ALTER TABLE utterances ADD COLUMN undone INTEGER NOT NULL DEFAULT 0;
"
    };
}

pub const STEP_3_TO_4: &str = concat!(
    "\nBEGIN;",
    step_3_to_4_body!(),
    "PRAGMA user_version=4;\nCOMMIT;\n"
);

/// v3→v4 的纯语句体，给 rusqlite_migration 用。
pub const STEP_3_TO_4_BODY: &str = step_3_to_4_body!();

/// db v4→v5（D1/D2，2026-11-11 裁定）：会话总结 `session_summaries` 与其全文检索 `summary_fts`。
macro_rules! step_4_to_5_body {
    () => {
        "
CREATE TABLE session_summaries (
  session_id  INTEGER PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
  text        TEXT NOT NULL DEFAULT '',
  provider    TEXT NOT NULL DEFAULT '',
  prompt      TEXT NOT NULL DEFAULT '',
  updated_at  INTEGER NOT NULL
);
CREATE VIRTUAL TABLE summary_fts USING fts5(text, content='session_summaries', content_rowid='session_id', tokenize='trigram');
CREATE TRIGGER summary_fts_ai AFTER INSERT ON session_summaries BEGIN
  INSERT INTO summary_fts(rowid,text) VALUES (new.session_id,new.text);
END;
CREATE TRIGGER summary_fts_ad AFTER DELETE ON session_summaries BEGIN
  INSERT INTO summary_fts(summary_fts,rowid,text) VALUES ('delete',old.session_id,old.text);
END;
CREATE TRIGGER summary_fts_au AFTER UPDATE OF text ON session_summaries BEGIN
  INSERT INTO summary_fts(summary_fts,rowid,text) VALUES ('delete',old.session_id,old.text);
  INSERT INTO summary_fts(rowid,text) VALUES (new.session_id,new.text);
END;
"
    };
}

pub const STEP_4_TO_5: &str = concat!(
    "\nBEGIN;",
    step_4_to_5_body!(),
    "PRAGMA user_version=5;\nCOMMIT;\n"
);

/// v4→v5 的纯语句体，给 rusqlite_migration 用。
pub const STEP_4_TO_5_BODY: &str = step_4_to_5_body!();

/// db v5→v6（WB-2，票 28）：会话来源 `sessions.source`（`record` 用户显式记录 / `summary` 只为保存及时总结条目自动建的总结记录）。
/// 旧行一律视为 `record`。
macro_rules! step_5_to_6_body {
    () => {
        "
ALTER TABLE sessions ADD COLUMN source TEXT NOT NULL DEFAULT 'record' CHECK (source IN ('record','summary'));
"
    };
}

pub const STEP_5_TO_6: &str = concat!(
    "\nBEGIN;",
    step_5_to_6_body!(),
    "PRAGMA user_version=6;\nCOMMIT;\n"
);

/// v5→v6 的纯语句体，给 rusqlite_migration 用。
pub const STEP_5_TO_6_BODY: &str = step_5_to_6_body!();

/// db v6→v7（票 54）：会后总结加段落出处 `session_summaries.entries`（JSON `[{text,src_utt_ids}]`）。
/// 旧行一律为空数组，界面按整篇正文降级（不丢已生成的总结）。
macro_rules! step_6_to_7_body {
    () => {
        "
ALTER TABLE session_summaries ADD COLUMN entries TEXT NOT NULL DEFAULT '[]';
"
    };
}

pub const STEP_6_TO_7: &str = concat!(
    "\nBEGIN;",
    step_6_to_7_body!(),
    "PRAGMA user_version=7;\nCOMMIT;\n"
);

/// v6→v7 的纯语句体，给 rusqlite_migration 用。
pub const STEP_6_TO_7_BODY: &str = step_6_to_7_body!();

/// db v7→v8（票 33）：术语表多表实体。表名/方向/整表开关在 `glossary_tables`，
/// 词条只存词本身（同表同词主键去重），删表级联删词；不影响历史与音色。
macro_rules! step_7_to_8_body {
    () => {
        "
CREATE TABLE glossary_tables (
  id         TEXT PRIMARY KEY,
  name       TEXT NOT NULL UNIQUE,
  direction  TEXT NOT NULL CHECK (direction IN ('peer','mine','both')),
  enabled    INTEGER NOT NULL DEFAULT 1,
  created_at INTEGER NOT NULL
);
CREATE TABLE glossary_words (
  table_id TEXT NOT NULL REFERENCES glossary_tables(id) ON DELETE CASCADE,
  word     TEXT NOT NULL,
  PRIMARY KEY (table_id, word)
);
"
    };
}

pub const STEP_7_TO_8: &str = concat!(
    "\nBEGIN;",
    step_7_to_8_body!(),
    "PRAGMA user_version=8;\nCOMMIT;\n"
);

/// v7→v8 的纯语句体，给 rusqlite_migration 用。
pub const STEP_7_TO_8_BODY: &str = step_7_to_8_body!();

/// db v8→v9（票 17，2026-11-27）：记录方案标注 + 云端用量。
/// - `utterances` 加 `scheme`（缺省 `local`，旧数据按本地解释，不迁移内容）、`provider`、`mode`；
/// - 新表 `cloud_usage`（云端方案的真实计数：豆包音频时长 / Gemini token），空表无需回填。
macro_rules! step_8_to_9_body {
    () => {
        "
ALTER TABLE utterances ADD COLUMN scheme TEXT NOT NULL DEFAULT 'local' CHECK (scheme IN ('local','cloud'));
ALTER TABLE utterances ADD COLUMN provider TEXT;
ALTER TABLE utterances ADD COLUMN mode TEXT;
CREATE TABLE cloud_usage (
  id          INTEGER PRIMARY KEY,
  session_id  INTEGER REFERENCES sessions(id) ON DELETE CASCADE,
  ts          INTEGER NOT NULL,
  provider    TEXT NOT NULL,
  mode        TEXT,
  audio_ms    INTEGER NOT NULL DEFAULT 0,
  in_tokens   INTEGER NOT NULL DEFAULT 0,
  out_tokens  INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX idx_cloud_usage_ts ON cloud_usage(ts);
CREATE INDEX idx_cloud_usage_session ON cloud_usage(session_id);
"
    };
}

pub const STEP_8_TO_9: &str = concat!(
    "\nBEGIN;",
    step_8_to_9_body!(),
    "PRAGMA user_version=9;\nCOMMIT;\n"
);

/// v8→v9 的纯语句体，给 rusqlite_migration 用。
pub const STEP_8_TO_9_BODY: &str = step_8_to_9_body!();

/// db v9→v10（票 21 / N-1252）：术语表词条携带目标译名、常被听成与逐词开关。
/// - `glossary_words` 加 `target`（空串 = 缺译名）、`misheard`（JSON 字符串数组）、`enabled`（逐词开关）；
/// - **只加列**：旧词 target 留空、misheard 空数组、enabled=1；不改已有语义。
macro_rules! step_9_to_10_body {
    () => {
        "
ALTER TABLE glossary_words ADD COLUMN target TEXT NOT NULL DEFAULT '';
ALTER TABLE glossary_words ADD COLUMN misheard TEXT NOT NULL DEFAULT '[]';
ALTER TABLE glossary_words ADD COLUMN enabled INTEGER NOT NULL DEFAULT 1;
"
    };
}

pub const STEP_9_TO_10: &str = concat!(
    "\nBEGIN;",
    step_9_to_10_body!(),
    "PRAGMA user_version=10;\nCOMMIT;\n"
);

/// v9→v10 的纯语句体，给 rusqlite_migration 用。
pub const STEP_9_TO_10_BODY: &str = step_9_to_10_body!();

/// db v10→v11（票 72，2026-11-27）：记录非用户主动的结束原因。
/// - `sessions` 加 `end_reason`：`sleep` = 电脑休眠时自动停记录；NULL = 用户停止或未知；
/// - **只加列**：旧行一律 NULL，不改已有语义；异常中断仍由 `status='interrupted'` + `heartbeat_at` 表达。
macro_rules! step_10_to_11_body {
    () => {
        "
ALTER TABLE sessions ADD COLUMN end_reason TEXT CHECK (end_reason IN ('sleep'));
"
    };
}

pub const STEP_10_TO_11: &str = concat!(
    "\nBEGIN;",
    step_10_to_11_body!(),
    "PRAGMA user_version=11;\nCOMMIT;\n"
);

/// v10→v11 的纯语句体，给 rusqlite_migration 用。
pub const STEP_10_TO_11_BODY: &str = step_10_to_11_body!();

/// db v11→v12（票 26，2026-11-27）：说话人显示名带来源。
/// - `speakers` 加 `name_source`：`user` = 用户改名，`profile` = 声纹匹配，NULL = 本场自动称呼；
/// - 迁移把既有非空 `display_name` 回填为 `user`（v12 前只有用户改名会写名），不改名字本身。
macro_rules! step_11_to_12_body {
    () => {
        "
ALTER TABLE speakers ADD COLUMN name_source TEXT CHECK (name_source IN ('user','profile'));
UPDATE speakers SET name_source='user' WHERE display_name IS NOT NULL AND trim(display_name) <> '';
"
    };
}

pub const STEP_11_TO_12: &str = concat!(
    "\nBEGIN;",
    step_11_to_12_body!(),
    "PRAGMA user_version=12;\nCOMMIT;\n"
);

/// v11→v12 的纯语句体，给 rusqlite_migration 用。
pub const STEP_11_TO_12_BODY: &str = step_11_to_12_body!();

/// db v12→v13（N-701，票 01）：历史缺字段——发言发送失败 + 异常中断区间。
/// - `utterances` 加 `send_failed`：发言链路写入虚拟麦克风失败；旧行默认 0；
/// - `sessions` 加 `abnormal_from`/`abnormal_to`：异常中断区间；旧中断会话把
///   `abnormal_from` 回填为最后心跳（缺则开始时间），`abnormal_to` 留 NULL——旧数据没有恢复时刻，不编造。
macro_rules! step_12_to_13_body {
    () => {
        "
ALTER TABLE utterances ADD COLUMN send_failed INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sessions ADD COLUMN abnormal_from INTEGER;
ALTER TABLE sessions ADD COLUMN abnormal_to INTEGER;
UPDATE sessions SET abnormal_from = COALESCE(heartbeat_at, started_at) WHERE status='interrupted';
"
    };
}

pub const STEP_12_TO_13: &str = concat!(
    "\nBEGIN;",
    step_12_to_13_body!(),
    "PRAGMA user_version=13;\nCOMMIT;\n"
);

/// v12→v13 的纯语句体，给 rusqlite_migration 用。
pub const STEP_12_TO_13_BODY: &str = step_12_to_13_body!();

/// db v13→v14（bl-09，2026-11-30）：说话人回填撤销日志落库。
/// - 新表 `backfill_ops`：`payload` 是 app 层序列化的反操作（store 不解释），`id` 即回执里的 `op_id`；
/// - `AUTOINCREMENT` 让 `op_id` 只增不复用（重启/清空后旧 id 不会误命中新操作）；
/// - 外键随会话级联删除；空表无需回填。
macro_rules! step_13_to_14_body {
    () => {
        "
CREATE TABLE backfill_ops (
  id         INTEGER PRIMARY KEY AUTOINCREMENT,
  session_id INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  payload    TEXT NOT NULL
);
CREATE INDEX idx_backfill_ops_session ON backfill_ops(session_id);
"
    };
}

pub const STEP_13_TO_14: &str = concat!(
    "\nBEGIN;",
    step_13_to_14_body!(),
    "PRAGMA user_version=14;\nCOMMIT;\n"
);

/// v13→v14 的纯语句体，给 rusqlite_migration 用。
pub const STEP_13_TO_14_BODY: &str = step_13_to_14_body!();

/// 有序迁移列表。新增步骤：追加一项并同步 CURRENT_USER_VERSION、db.sql、migrations.md、fixtures。
pub const STEPS: &[Step] = &[
    Step {
        from: 1,
        to: 2,
        sql: STEP_1_TO_2,
    },
    Step {
        from: 2,
        to: 3,
        sql: STEP_2_TO_3,
    },
    Step {
        from: 3,
        to: 4,
        sql: STEP_3_TO_4,
    },
    Step {
        from: 4,
        to: 5,
        sql: STEP_4_TO_5,
    },
    Step {
        from: 5,
        to: 6,
        sql: STEP_5_TO_6,
    },
    Step {
        from: 6,
        to: 7,
        sql: STEP_6_TO_7,
    },
    Step {
        from: 7,
        to: 8,
        sql: STEP_7_TO_8,
    },
    Step {
        from: 8,
        to: 9,
        sql: STEP_8_TO_9,
    },
    Step {
        from: 9,
        to: 10,
        sql: STEP_9_TO_10,
    },
    Step {
        from: 10,
        to: 11,
        sql: STEP_10_TO_11,
    },
    Step {
        from: 11,
        to: 12,
        sql: STEP_11_TO_12,
    },
    Step {
        from: 12,
        to: 13,
        sql: STEP_12_TO_13,
    },
    Step {
        from: 13,
        to: 14,
        sql: STEP_13_TO_14,
    },
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    /// user_version=0 且库为空：直接执行 SCHEMA_CURRENT。
    Fresh,
    UpToDate,
    /// 库版本高于程序：只读，不写盘。
    ReadOnlyNewer {
        found: u32,
    },
    Run(Vec<Step>),
}

pub fn plan(current: u32) -> Plan {
    match current {
        0 => Plan::Fresh,
        v if v == CURRENT_USER_VERSION => Plan::UpToDate,
        v if v > CURRENT_USER_VERSION => Plan::ReadOnlyNewer { found: v },
        v => Plan::Run(STEPS.iter().filter(|s| s.from >= v).copied().collect()),
    }
}

/// 备份文件名：`session.db.bak.<旧版本>`。
pub fn backup_name(db_file: &str, from_version: u32) -> String {
    format!("{db_file}.bak.{from_version}")
}

/// 迁移备份的保留天数：备份含迁移前的**全量历史**，迁移成功并稳定运行这么久后由启动流程删除
/// （`prune_migration_backups`）。7 天够发现“升级后数据不对”并回滚；更久只会让历史多留一份副本。
pub const BACKUP_TTL_DAYS: u64 = 7;

/// `BACKUP_TTL_DAYS` 的 `Duration` 形式。
pub const BACKUP_TTL: std::time::Duration =
    std::time::Duration::from_secs(BACKUP_TTL_DAYS * 24 * 60 * 60);

/// `file` 是否形如 `<db_file>.bak.<数字>`。
fn is_backup_file(file: &str, db_file: &str) -> bool {
    file.strip_prefix(db_file)
        .and_then(|r| r.strip_prefix(".bak."))
        .is_some_and(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
}

/// 列出 `db_path` 旁的迁移备份。
fn list_backups(db_path: &std::path::Path) -> Vec<std::path::PathBuf> {
    let (Some(dir), Some(name)) = (
        db_path.parent().filter(|d| !d.as_os_str().is_empty()),
        db_path.file_name().and_then(|n| n.to_str()),
    ) else {
        return Vec::new();
    };
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    rd.filter_map(Result::ok)
        .filter(|e| {
            e.file_name()
                .to_str()
                .is_some_and(|f| is_backup_file(f, name))
        })
        .map(|e| e.path())
        .collect()
}

/// 删除已过期（修改时间距 `now` ≥ `ttl`）的迁移备份，返回删除个数。启动时调用；读不到时间的备份保守保留。
pub fn prune_migration_backups(
    db_path: &std::path::Path,
    now: std::time::SystemTime,
    ttl: std::time::Duration,
) -> usize {
    list_backups(db_path)
        .into_iter()
        .filter(|p| {
            std::fs::metadata(p)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| now.duration_since(t).ok())
                .is_some_and(|age| age >= ttl)
        })
        .filter(|p| std::fs::remove_file(p).is_ok())
        .count()
}

/// 删除全部迁移备份（用户清除历史时一并清：备份里有旧历史），返回 (删除个数, 删除失败个数)。
pub fn remove_migration_backups(db_path: &std::path::Path) -> (usize, usize) {
    let (mut ok, mut failed) = (0, 0);
    for p in list_backups(db_path) {
        match std::fs::remove_file(&p) {
            Ok(()) => ok += 1,
            Err(_) => failed += 1,
        }
    }
    (ok, failed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};

    fn strip_comments(sql: &str) -> String {
        sql.lines()
            .map(|l| l.split("--").next().unwrap_or(""))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn statements(sql: &str) -> Vec<String> {
        strip_comments(sql)
            .split(';')
            .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|s| !s.is_empty())
            .collect()
    }

    /// 顶层逗号切分（忽略括号内逗号）。
    fn split_top(body: &str) -> Vec<String> {
        let (mut depth, mut cur, mut out) = (0i32, String::new(), Vec::new());
        for ch in body.chars() {
            match ch {
                '(' => depth += 1,
                ')' => depth -= 1,
                ',' if depth == 0 => {
                    out.push(std::mem::take(&mut cur));
                    continue;
                }
                _ => {}
            }
            cur.push(ch);
        }
        out.push(cur);
        out.into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect()
    }

    /// 表名 → 列集合（含 ALTER ADD COLUMN 的结果）。
    fn schema_of(sql: &str) -> BTreeMap<String, BTreeSet<String>> {
        let mut m: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for st in statements(sql) {
            if let Some(rest) = st.strip_prefix("CREATE TABLE ") {
                let (name, tail) = rest.split_once(" (").expect("create table syntax");
                let body = tail.rsplit_once(')').expect("close").0;
                let cols = split_top(body)
                    .into_iter()
                    .filter(|c| {
                        !["UNIQUE", "PRIMARY", "FOREIGN", "CHECK"]
                            .iter()
                            .any(|k| c.starts_with(k))
                    })
                    .map(|c| c.split_whitespace().next().unwrap_or("").to_string())
                    .collect();
                m.insert(name.to_string(), cols);
            } else if let Some(rest) = st.strip_prefix("ALTER TABLE ") {
                let mut it = rest.split_whitespace();
                let t = it.next().unwrap().to_string();
                assert_eq!((it.next(), it.next()), (Some("ADD"), Some("COLUMN")));
                let c = it.next().unwrap().to_string();
                assert!(m.get_mut(&t).expect("alter before create").insert(c));
            }
        }
        m
    }

    fn indexes_of(sql: &str) -> BTreeSet<String> {
        statements(sql)
            .into_iter()
            .filter_map(|s| {
                s.strip_prefix("CREATE INDEX ")
                    .map(|r| r.split_whitespace().next().unwrap_or("").to_string())
            })
            .collect()
    }

    #[test]
    fn versions_contiguous_and_reach_current() {
        let mut v = 1;
        for s in STEPS {
            assert_eq!(s.from, v);
            assert_eq!(s.to, v + 1);
            v = s.to;
        }
        assert_eq!(v, CURRENT_USER_VERSION);
    }

    #[test]
    fn current_matches_spec_user_version() {
        let last = statements(SCHEMA_CURRENT)
            .into_iter()
            .rfind(|s| s.starts_with("PRAGMA user_version"))
            .unwrap();
        assert_eq!(last, format!("PRAGMA user_version={CURRENT_USER_VERSION}"));
    }

    #[test]
    fn steps_are_transactional_and_stamp_version() {
        for s in STEPS {
            let st = statements(s.sql);
            assert_eq!(st.first().map(String::as_str), Some("BEGIN"));
            assert_eq!(st.last().map(String::as_str), Some("COMMIT"));
            assert_eq!(st[st.len() - 2], format!("PRAGMA user_version={}", s.to));
            // 幂等标记：版本号只在末尾写一次；其余语句不含 IF NOT EXISTS 之外的版本写入
            assert_eq!(
                st.iter()
                    .filter(|x| x.starts_with("PRAGMA user_version"))
                    .count(),
                1
            );
        }
    }

    /// P3-v2-10-2：真正在 SQLite 里跑一遍——“V1 + 全部迁移步骤”与“全新库（spec/db.sql）”的 `sqlite_master`
    /// （表/索引/触发器/虚拟表含 FTS 及其影子表）逐项一致；上面的文本比对只看表、列与索引，看不到触发器和 FTS。
    #[test]
    fn migrated_and_fresh_databases_have_identical_sqlite_master() {
        fn master(conn: &rusqlite::Connection) -> BTreeSet<(String, String)> {
            let mut st = conn
                .prepare(
                    "SELECT type, name FROM sqlite_master WHERE name NOT LIKE 'sqlite_%' ORDER BY 1, 2",
                )
                .unwrap();
            st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                .unwrap()
                .map(Result::unwrap)
                .collect()
        }
        let migrated = rusqlite::Connection::open_in_memory().unwrap();
        migrated.execute_batch(SCHEMA_V1).unwrap();
        for s in STEPS {
            migrated.execute_batch(s.sql).unwrap();
        }
        let fresh = rusqlite::Connection::open_in_memory().unwrap();
        fresh.execute_batch(SCHEMA_CURRENT).unwrap();
        assert_eq!(master(&migrated), master(&fresh));
    }

    #[test]
    fn v1_plus_steps_equals_spec_tables_and_columns() {
        let mut all = SCHEMA_V1.to_string();
        for s in STEPS {
            all.push_str(s.sql);
        }
        assert_eq!(schema_of(&all), schema_of(SCHEMA_CURRENT));
        assert_eq!(indexes_of(&all), indexes_of(SCHEMA_CURRENT));
    }

    #[test]
    fn spec_has_fourth_round_columns() {
        let s = schema_of(SCHEMA_CURRENT);
        for c in [
            "seq",
            "backend",
            "model",
            "tr_status",
            "tts_status",
            "asr_status",
            "audio_path",
        ] {
            assert!(s["utterances"].contains(c), "{c}");
        }
        for c in ["heartbeat_at", "status", "no_save", "end_reason"] {
            assert!(s["sessions"].contains(c), "{c}");
        }
        for c in ["display_name", "name_source", "merged_into"] {
            assert!(s["speakers"].contains(c), "{c}");
        }
    }

    #[test]
    fn spec_has_glossary_word_detail_columns() {
        // 票 21：词条带目标译名 / 常被听成 / 逐词开关。
        let s = schema_of(SCHEMA_CURRENT);
        for c in ["word", "target", "misheard", "enabled"] {
            assert!(s["glossary_words"].contains(c), "{c}");
        }
    }

    #[test]
    fn spec_has_backfill_ops_table() {
        // bl-09（v14）：说话人回填撤销日志落库。
        let s = schema_of(SCHEMA_CURRENT);
        for c in ["id", "session_id", "payload"] {
            assert!(s["backfill_ops"].contains(c), "{c}");
        }
    }

    #[test]
    fn plan_cases() {
        assert_eq!(plan(0), Plan::Fresh);
        assert_eq!(plan(14), Plan::UpToDate);
        assert_eq!(plan(15), Plan::ReadOnlyNewer { found: 15 });
        match plan(13) {
            Plan::Run(v) => assert_eq!(v.len(), 1),
            p => panic!("{p:?}"),
        }
        match plan(12) {
            Plan::Run(v) => assert_eq!(v.len(), 2),
            p => panic!("{p:?}"),
        }
        match plan(11) {
            Plan::Run(v) => assert_eq!(v.len(), 3),
            p => panic!("{p:?}"),
        }
        match plan(10) {
            Plan::Run(v) => assert_eq!(v.len(), 4),
            p => panic!("{p:?}"),
        }
        match plan(9) {
            Plan::Run(v) => assert_eq!(v.len(), 5),
            p => panic!("{p:?}"),
        }
        match plan(8) {
            Plan::Run(v) => assert_eq!(v.len(), 6),
            p => panic!("{p:?}"),
        }
        match plan(7) {
            Plan::Run(v) => assert_eq!(v.len(), 7),
            p => panic!("{p:?}"),
        }
        match plan(6) {
            Plan::Run(v) => assert_eq!(v.len(), 8),
            p => panic!("{p:?}"),
        }
        match plan(5) {
            Plan::Run(v) => assert_eq!(v.len(), 9),
            p => panic!("{p:?}"),
        }
        match plan(4) {
            Plan::Run(v) => assert_eq!(v.len(), 10),
            p => panic!("{p:?}"),
        }
        match plan(3) {
            Plan::Run(v) => assert_eq!(v.len(), 11),
            p => panic!("{p:?}"),
        }
        match plan(2) {
            Plan::Run(v) => assert_eq!(v.len(), 12),
            p => panic!("{p:?}"),
        }
        match plan(1) {
            Plan::Run(v) => assert_eq!(v.len(), 13),
            p => panic!("{p:?}"),
        }
        assert_eq!(backup_name("session.db", 1), "session.db.bak.1");
    }

    #[test]
    fn rerun_plan_after_upgrade_is_noop() {
        // 幂等：升级到 CURRENT 后再次规划不再执行任何步骤。
        assert_eq!(plan(CURRENT_USER_VERSION), Plan::UpToDate);
    }
}
