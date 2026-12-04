//! 损坏会话库的隔离保留：`session.db` → `session.db.corrupt.<毫秒时间戳>`（连同 `-wal` / `-shm`）。
//!
//! 只改名、不删、不读内容：用户可能想找人恢复；改名保留原文件权限（0600）。
//! 里面仍是用户历史，所以“一键清除”要把隔离文件一并清掉（[`remove_corrupt_copies`]）。

use std::ffi::OsString;
use std::path::{Path, PathBuf};

const SIDE_SUFFIXES: [&str; 3] = ["", "-wal", "-shm"];

fn with_suffix(p: &Path, suffix: &str) -> PathBuf {
    let mut s: OsString = p.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

/// 把损坏的库（及 -wal/-shm）改名为 `<库名>.corrupt.<now_ms>[-wal|-shm]`，返回主文件的新路径。
/// 主文件不存在返回 `NotFound`；边车文件缺失无所谓；任何一步改名失败都向上返回（调用方回落内存库）。
pub fn quarantine_corrupt_db(db: &Path, now_ms: u64) -> std::io::Result<PathBuf> {
    let tag = format!(".corrupt.{now_ms}");
    let target = with_suffix(db, &tag);
    std::fs::rename(db, &target)?;
    for side in &SIDE_SUFFIXES[1..] {
        let from = with_suffix(db, side);
        if from.exists() {
            // 边车改名失败不致命：主库已隔离，新库会重新创建自己的 -wal/-shm（旧边车留着无害但会被下次清理）。
            let _ = std::fs::rename(&from, with_suffix(&target, side));
        }
    }
    Ok(target)
}

/// 列出已隔离的损坏库文件（含边车）。
pub fn list_corrupt_copies(db: &Path) -> Vec<PathBuf> {
    let (Some(dir), Some(name)) = (db.parent(), db.file_name().and_then(|n| n.to_str())) else {
        return Vec::new();
    };
    let prefix = format!("{name}.corrupt.");
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    rd.flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(&prefix))
        })
        .collect()
}

/// 删除全部隔离文件（用户清除历史时一并清），返回 (删除个数, 失败个数)。
pub fn remove_corrupt_copies(db: &Path) -> (usize, usize) {
    let (mut ok, mut failed) = (0, 0);
    for p in list_corrupt_copies(db) {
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

    #[test]
    fn quarantine_renames_db_and_wal_files_and_keeps_them_listed() {
        let d = tempfile::tempdir().unwrap();
        let db = d.path().join("session.db");
        std::fs::write(&db, b"garbage").unwrap();
        std::fs::write(with_suffix(&db, "-wal"), b"w").unwrap();
        std::fs::write(with_suffix(&db, "-shm"), b"s").unwrap();
        let to = quarantine_corrupt_db(&db, 1234).unwrap();
        assert_eq!(to.file_name().unwrap(), "session.db.corrupt.1234");
        assert!(!db.exists());
        assert!(to.exists());
        assert!(with_suffix(&to, "-wal").exists());
        assert!(with_suffix(&to, "-shm").exists());
        assert!(!with_suffix(&db, "-wal").exists());
        assert_eq!(list_corrupt_copies(&db).len(), 3);
        assert_eq!(remove_corrupt_copies(&db), (3, 0));
        assert!(list_corrupt_copies(&db).is_empty());
    }

    #[test]
    fn quarantine_missing_db_is_an_error_not_a_panic() {
        let d = tempfile::tempdir().unwrap();
        let e = quarantine_corrupt_db(&d.path().join("session.db"), 1).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::NotFound);
    }
}
