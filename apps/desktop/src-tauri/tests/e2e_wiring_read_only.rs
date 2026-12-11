//! migration-truth/03 真实装配断言：只读状态从真实的 config.json / session.db 读出来，
//! 写入口被拒且错误可被前端识别（`config_read_only` / `store_read_only`），`tray_state.read_only` 聚合正确。
//! 不用 mock：文件与 SQLite 都是真的，走 `ConfigService::open` / `open_session_store` 同一条装配路径。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ptt_app::composition::config_svc::ConfigService;
use ptt_app::composition::session_db::open_session_store;
use ptt_app::quick::{read_only_snapshot, ReadOnlyKind};
use ptt_store::config_io::CONFIG_FILE;
use ptt_store::ReadOnlyReason;

/// 数据来自更新版本：只读、原文件字节不变、保存被拒且 detail 可识别。
#[test]
fn config_newer_version_is_read_only_and_rejects_save() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join(CONFIG_FILE);
    let original = br#"{"schema_version": 99}"#;
    std::fs::write(&path, original).unwrap();

    let svc = ConfigService::open(d.path()).unwrap();
    assert_eq!(
        svc.notes().read_only,
        Some(ReadOnlyReason::NewerVersion { found: 99 })
    );

    let err = svc
        .set_patch(&serde_json::json!({"privacy": {"retention_days": 30}}))
        .expect_err("只读配置的保存必须被拒");
    assert_eq!(err.detail.as_deref(), Some("config_read_only"));
    assert_eq!(
        std::fs::read(&path).unwrap(),
        original,
        "只读时原文件字节不变"
    );

    // 聚合出 tray_state 需要的只读快照。
    let snap = read_only_snapshot(svc.notes().read_only, None).unwrap();
    assert_eq!(snap.reason, ReadOnlyKind::NewerVersion);
    assert_eq!(snap.found, 99);
}

/// 迁移失败：原库只读打开、历史可读、写入被 `StoreError::ReadOnly` 拒。
#[test]
fn db_migration_failure_is_read_only_and_rejects_write() {
    use ptt_store::{NewSession, StoreError, Tier};

    let d = tempfile::tempdir().unwrap();
    let db = d.path().join("session.db");
    {
        // 建到最新版本，再把 user_version 退回 13：v13→v14 的 `CREATE TABLE backfill_ops` 必然失败。
        // 句柄用完即弃（建库失败会被下面的 unwrap 暴露），故不绑定返回值。
        ptt_store::SqliteStore::open(&db).unwrap();
        let c = rusqlite::Connection::open(&db).unwrap();
        c.pragma_update(None, "user_version", 13u32).unwrap();
    }

    let opened = open_session_store(Some(d.path()), 1);
    assert_eq!(opened.notice, None, "迁移失败不回落内存库");
    assert_eq!(
        opened.read_only,
        Some(ReadOnlyReason::MigrationFailed { found: 13 })
    );
    let mut store = opened.store;
    let err = store
        .create_session(NewSession {
            started_at: 1,
            preset: "careful".into(),
            tier: Tier::A,
            peer_lang: "en".into(),
            my_lang: "zh".into(),
            title: None,
            no_save: false,
        })
        .expect_err("只读库写入必须被拒");
    assert_eq!(err, StoreError::ReadOnly);

    let snap = read_only_snapshot(None, opened.read_only).unwrap();
    assert_eq!(snap.reason, ReadOnlyKind::MigrationFailed);
    assert_eq!(snap.found, 13);
}

/// 两者都报时迁移失败优先；都没有时不出只读状态。
#[test]
fn aggregate_read_only_snapshot_priority() {
    assert!(read_only_snapshot(None, None).is_none());
    let both = read_only_snapshot(
        Some(ReadOnlyReason::NewerVersion { found: 99 }),
        Some(ReadOnlyReason::MigrationFailed { found: 13 }),
    )
    .unwrap();
    assert_eq!(both.reason, ReadOnlyKind::MigrationFailed);
    assert_eq!(both.found, 13);
}
