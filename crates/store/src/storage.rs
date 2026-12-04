//! 历史记录的磁盘占用口径（票 78）：只统计数据目录里的会话库家族文件。
//!
//! 契约：`spec/migrations.md` §1b、`spec/ipc/08-history-listen-events.md`（`history_disk_usage`）。
//! 只读文件元数据，不打开库、不读内容；返回字节数，不含路径，也不进日志。

use std::path::Path;

/// 会话库家族：主文件、SQLite 边车、迁移备份、被隔离的损坏库（含边车）。
fn is_history_file(file: &str, db_name: &str) -> bool {
    let Some(rest) = file.strip_prefix(db_name) else {
        return false;
    };
    rest.is_empty()
        || matches!(rest, "-wal" | "-shm" | "-journal")
        || rest
            .strip_prefix(".bak.")
            .is_some_and(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
        || rest.strip_prefix(".corrupt.").is_some_and(is_corrupt_tail)
}

fn is_corrupt_tail(tail: &str) -> bool {
    let core = tail
        .strip_suffix("-wal")
        .or_else(|| tail.strip_suffix("-shm"))
        .unwrap_or(tail);
    !core.is_empty() && core.bytes().all(|b| b.is_ascii_digit())
}

/// `db_path`（通常是 `<数据目录>/session.db`）这一族文件的字节总数。
///
/// 目录不存在 / 读不到 / 没有匹配文件 → `0`；只计入普通文件（目录、符号链接目标不算）。
pub fn history_disk_bytes(db_path: &Path) -> u64 {
    let (Some(dir), Some(name)) = (
        db_path.parent().filter(|d| !d.as_os_str().is_empty()),
        db_path.file_name().and_then(|n| n.to_str()),
    ) else {
        return 0;
    };
    let Ok(rd) = std::fs::read_dir(dir) else {
        return 0;
    };
    rd.flatten()
        .filter(|e| {
            e.file_name()
                .to_str()
                .is_some_and(|f| is_history_file(f, name))
        })
        .filter_map(|e| e.metadata().ok())
        .filter(|m| m.is_file())
        .map(|m| m.len())
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, name: &str, bytes: usize) {
        std::fs::write(dir.join(name), vec![0u8; bytes]).unwrap();
    }

    #[test]
    fn sums_only_the_session_db_family() {
        let d = tempfile::tempdir().unwrap();
        let db = d.path().join("session.db");
        write(d.path(), "session.db", 1000);
        write(d.path(), "session.db-wal", 200);
        write(d.path(), "session.db-shm", 50);
        write(d.path(), "session.db-journal", 25);
        write(d.path(), "session.db.bak.11", 300);
        write(d.path(), "session.db.corrupt.4242", 400);
        write(d.path(), "session.db.corrupt.4242-wal", 10);
        write(d.path(), "session.db.corrupt.4242-shm", 5);
        // 不在口径内：名字像但不是会话库家族。
        write(d.path(), "session.db.backup", 999);
        write(d.path(), "session.dbx", 999);
        write(d.path(), "session.db.bak.", 999);
        write(d.path(), "session.db.bak.x", 999);
        write(d.path(), "audio", 4096);
        write(d.path(), "other.db", 999);
        // 目录不计。
        std::fs::create_dir(d.path().join("session.db.bak.99")).unwrap();

        assert_eq!(
            history_disk_bytes(&db),
            1000 + 200 + 50 + 25 + 300 + 400 + 10 + 5
        );
    }

    #[test]
    fn missing_files_or_dir_is_zero() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(history_disk_bytes(&d.path().join("session.db")), 0);
        // 没有父目录（裸文件名）不猜当前目录，按 0。
        assert_eq!(history_disk_bytes(Path::new("session.db")), 0);
        assert_eq!(
            history_disk_bytes(Path::new("/nonexistent-ptt-storage-test/session.db")),
            0
        );
    }

    #[test]
    fn suffix_matching_is_exact() {
        assert!(is_history_file("session.db", "session.db"));
        assert!(is_history_file("session.db-wal", "session.db"));
        assert!(is_history_file("session.db.bak.12", "session.db"));
        assert!(is_history_file("session.db.corrupt.123-wal", "session.db"));
        assert!(!is_history_file("session.db.bak.12-wal", "session.db"));
        assert!(!is_history_file("session.db.corrupt.-wal", "session.db"));
        assert!(!is_history_file("session.db.old", "session.db"));
    }
}
