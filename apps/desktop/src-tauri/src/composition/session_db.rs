//! 启动时打开会话库（`<app_data_dir>/session.db`）；打不开时回落内存库，并把原因变成“本次不保存历史”横幅。
//!
//! - **迁移失败**（`user_version` 低于程序但迁移步骤报错）：**不回落内存库**——以只读方式打开原库，
//!   既有历史可读、写入被拒；原因经 [`OpenedSessionStore::read_only`] 交给上层（启动提示见 03）。
//! - **版本更高**（用户装了旧版）：同样只读打开，原因 [`ReadOnlyReason::NewerVersion`]。
//! - 库文件**损坏**（`StoreError::Corrupt`：不是 SQLite 库 / 页损坏）：改名保留为 `session.db.corrupt.<毫秒时间戳>`
//!   （连同 -wal/-shm，权限不变仍 0600；里面是用户旧历史，不删）。权限/占用/磁盘满等**非损坏**失败**不改名**
//!   （库本身可能完好，改名会把用户的好库藏起来）。
//! - 打不开（损坏/权限/磁盘满）时本次运行用内存库、会议继续、字幕翻译不受影响；横幅见
//!   [`crate::quick_banner::storage_banner`]（`E_DB`）。
//! - 日志只写原因分类，不含路径内容与任何识别/翻译文本。

use std::path::Path;

use ptt_store::{ReadOnlyReason, Store, StoreError};

use super::privacy_svc::SESSION_DB_FILE;
use crate::quick_banner::StorageNotice;

/// 会话库打开结果：库 + 失败横幅 + 只读原因（可写时为 `None`）。
pub struct OpenedSessionStore {
    pub store: Box<dyn Store + Send>,
    pub notice: Option<StorageNotice>,
    /// 只读打开的原因（版本更高 / 迁移失败），供 03 生成启动提示；`None` = 可写。
    pub read_only: Option<ReadOnlyReason>,
}

/// 打开会话库。`now_ms` 只用于隔离文件名（测试可注入）。返回 `(库, 需要告知用户的原因)`；永不 panic。
pub fn open_session_store(data_dir: Option<&Path>, now_ms: u64) -> OpenedSessionStore {
    let Some(dir) = data_dir else {
        tracing::warn!(target: "ptt::app", "no app data dir, using in-memory session store (history will not persist)");
        return OpenedSessionStore {
            store: memory(),
            notice: Some(StorageNotice::DbUnavailable),
            read_only: None,
        };
    };
    let db = dir.join(SESSION_DB_FILE);
    match ptt_store::SqliteStore::open(&db) {
        Ok(s) => {
            let read_only = s.read_only_reason();
            match read_only {
                Some(ReadOnlyReason::NewerVersion { found }) => tracing::warn!(
                    target: "ptt::app",
                    found,
                    "session db from newer version, opened read-only"
                ),
                Some(ReadOnlyReason::MigrationFailed { found }) => tracing::warn!(
                    target: "ptt::app",
                    found,
                    "session db migration failed, opened read-only (original and backup kept)"
                ),
                None => {}
            }
            // 迁移备份含迁移前的全量历史：稳定运行 `BACKUP_TTL_DAYS` 天后删除（本次刚迁移出的备份年龄≈0，不会被删）。
            let n = ptt_store::migrations::prune_migration_backups(
                &db,
                std::time::SystemTime::now(),
                ptt_store::migrations::BACKUP_TTL,
            );
            if n > 0 {
                tracing::info!(target: "ptt::app", count = n, "expired migration backups removed");
            }
            OpenedSessionStore {
                store: Box::new(s),
                notice: None,
                read_only,
            }
        }
        Err(e) => {
            let kind = failure_kind(&e);
            if e.is_corrupt() {
                match ptt_store::quarantine::quarantine_corrupt_db(&db, now_ms) {
                    Ok(_) => {
                        tracing::warn!(target: "ptt::app", err = kind, "session db corrupt, set aside as session.db.corrupt.*")
                    }
                    Err(re) => {
                        tracing::warn!(target: "ptt::app", err = ?re.kind(), "session db corrupt and could not be set aside");
                    }
                }
            } else {
                tracing::warn!(target: "ptt::app", err = kind, "session db unavailable (left untouched)");
            }
            OpenedSessionStore {
                store: memory(),
                notice: Some(StorageNotice::DbUnavailable),
                read_only: None,
            }
        }
    }
}

fn memory() -> Box<dyn Store + Send> {
    Box::new(ptt_store::MemoryStore::new())
}

/// 失败分类（固定短语，进日志）。
fn failure_kind(e: &StoreError) -> &'static str {
    match e {
        StoreError::Corrupt => "corrupt",
        StoreError::DiskFull => "disk_full",
        StoreError::ReadOnly => "read_only",
        StoreError::Io(_) => "io",
        StoreError::NotFound(_) | StoreError::Constraint(_) => "other",
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use ptt_store::NewSession;

    #[test]
    fn corrupt_db_is_set_aside_then_memory_store_and_notice_no_panic() {
        let d = tempfile::tempdir().unwrap();
        let db = d.path().join(SESSION_DB_FILE);
        std::fs::write(&db, b"this is definitely not a sqlite database file at all").unwrap();
        let opened = open_session_store(Some(d.path()), 4242);
        let mut store = opened.store;
        assert_eq!(opened.notice, Some(StorageNotice::DbUnavailable));
        assert!(opened.read_only.is_none(), "回落内存库不算只读原因");
        assert!(!db.exists(), "坏库应被改名而不是留在原处");
        assert!(
            d.path().join("session.db.corrupt.4242").exists(),
            "坏库应以 session.db.corrupt.<毫秒> 保留"
        );
        // 内存库可用：会议照常进行。
        let s = NewSession {
            started_at: 1,
            preset: "careful".into(),
            tier: ptt_store::Tier::A,
            peer_lang: "en".into(),
            my_lang: "zh".into(),
            title: None,
            no_save: false,
        };
        assert!(store.create_session(s).is_ok());
    }

    #[test]
    fn non_corruption_failure_does_not_rename_the_db() {
        let d = tempfile::tempdir().unwrap();
        // 库路径被一个目录占着：打开失败，但不是“库损坏”，不得改名。
        let db = d.path().join(SESSION_DB_FILE);
        std::fs::create_dir(&db).unwrap();
        let opened = open_session_store(Some(d.path()), 7);
        assert_eq!(opened.notice, Some(StorageNotice::DbUnavailable));
        assert!(db.is_dir());
        assert!(!d.path().join("session.db.corrupt.7").exists());
    }

    /// spec §2-4：迁移失败 → 不回落内存库；以只读打开原库，历史可读、写入被拒，原因交给上层（03）。
    #[test]
    fn migration_failure_opens_read_only_and_reports_reason() {
        let d = tempfile::tempdir().unwrap();
        let db = d.path().join(SESSION_DB_FILE);
        let sid;
        {
            let mut s = ptt_store::SqliteStore::open(&db).unwrap();
            sid = s
                .create_session(NewSession {
                    started_at: 1,
                    preset: "careful".into(),
                    tier: ptt_store::Tier::A,
                    peer_lang: "en".into(),
                    my_lang: "zh".into(),
                    title: None,
                    no_save: false,
                })
                .unwrap();
            s.add_utterance(ptt_store::NewUtterance::new(
                sid,
                ptt_store::ChainKind::Listen,
                "既有句子",
                1,
            ))
            .unwrap();
        }
        // 版本退回 13 且 backfill_ops 已存在 → v13→v14 迁移必然失败。
        {
            let c = rusqlite::Connection::open(&db).unwrap();
            c.pragma_update(None, "user_version", 13u32).unwrap();
        }
        let opened = open_session_store(Some(d.path()), 1);
        assert_eq!(opened.notice, None, "不是“打不开”，不该回落内存库");
        assert_eq!(
            opened.read_only,
            Some(ReadOnlyReason::MigrationFailed { found: 13 }),
            "只读原因可被上层读到"
        );
        let mut store = opened.store;
        assert_eq!(store.list_sessions().len(), 1, "历史可读");
        assert_eq!(store.list_utterances(sid)[0].raw, "既有句子");
        assert!(
            store
                .create_session(NewSession {
                    started_at: 2,
                    preset: "careful".into(),
                    tier: ptt_store::Tier::A,
                    peer_lang: "en".into(),
                    my_lang: "zh".into(),
                    title: None,
                    no_save: false,
                })
                .is_err(),
            "只读库写入必须被拒"
        );
    }

    #[test]
    fn healthy_db_opens_without_notice_and_missing_dir_gives_notice() {
        let d = tempfile::tempdir().unwrap();
        let opened = open_session_store(Some(d.path()), 1);
        assert_eq!(opened.notice, None);
        assert!(opened.read_only.is_none());
        assert!(d.path().join(SESSION_DB_FILE).exists());
        let opened = open_session_store(None, 1);
        assert_eq!(opened.notice, Some(StorageNotice::DbUnavailable));
    }
}
