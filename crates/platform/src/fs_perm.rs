//! 私有文件权限辅助（仅本人可读写）。Unix 为 0600；其他平台沿用默认 ACL（用户目录本身即私有）。
//! 放在平台层以保持业务 crate 无平台条件编译。

use std::fs::File;
use std::io::{self, Write};
use std::path::Path;

/// 创建/截断并写入的私有文件；创建时即为 0600（Unix），再显式 chmod 以覆盖已存在的宽松权限。
pub fn create_private_file(path: &Path) -> io::Result<File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let f = opts.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(f)
}

/// 日志类私有文件：创建即 0600（Unix）、**追加模式**打开、打开时清空旧内容。
/// 交给子进程当 stdout/stderr 时用追加模式：之后另一方把文件截断到 0（会话结束清日志）时，
/// 子进程的下一次写从新的文件末尾开始，不会留下一段零填充的洞。
pub fn create_private_log(path: &Path) -> io::Result<File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let f = opts.open(path)?;
    f.set_len(0)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(f)
}

/// 原子写（全仓库唯一入口）：同目录随机名临时文件 → 写入 → fsync → rename → fsync 目录，
/// 基于成熟库 `atomic-write-file`。任一步失败或进程中途崩溃，目标文件保持旧内容、
/// 不留半截文件（临时文件在失败/Drop 时被清理）；并发写同一路径互不冲突（随机临时名）。
/// 目标已存在时沿用其权限与属主；不存在时按进程 umask 的默认权限创建。
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut f = atomic_write_file::AtomicWriteFile::open(path)?;
    f.write_all(bytes)?;
    f.commit()
}

/// 同 [`write_atomic`]，但目标文件**创建即** 0600（Unix），且无论旧文件权限如何，结果一律 0600
/// （密钥等敏感文件用；临时文件自创建起就是 0600，不存在先宽后收的窗口）。
pub fn write_atomic_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut opts = atomic_write_file::OpenOptions::new();
    #[cfg(unix)]
    {
        use atomic_write_file::unix::OpenOptionsExt as _;
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
        opts.preserve_mode(false);
    }
    let mut f = opts.open(path)?;
    f.write_all(bytes)?;
    f.commit()
}

/// 把**已存在**文件的权限收紧到仅本人可读写（Unix 0600；其它平台空操作）。已是私有则不动；文件不存在返回 Ok。
/// 用于升级前遗留的 0644 配置/备份文件。
pub fn tighten_existing(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        match std::fs::metadata(path) {
            Ok(m) if m.is_file() && m.permissions().mode() & 0o077 != 0 => {
                std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            }
            Ok(_) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}

/// 创建目录（含父级）并把**该目录本身**收紧到仅本人可进入（Unix 0700；其它平台等同 `create_dir_all`）。
/// 已存在且权限更宽也会收紧。用于数据目录与 `diagnostics/`（P3-v2-15-4，其中文件本身已是 0600，目录再收一层）。
pub fn create_private_dir_all(path: &Path) -> io::Result<()> {
    std::fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let m = std::fs::metadata(path)?;
        if m.is_dir() && m.permissions().mode() & 0o077 != 0 {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(())
}

/// 文件是否仅本人可访问（非 Unix 恒为 true）。
pub fn is_owner_only(path: &Path) -> io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        Ok(std::fs::metadata(path)?.permissions().mode() & 0o077 == 0)
    }
    #[cfg(not(unix))]
    {
        std::fs::metadata(path).map(|_| true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_file_is_owner_only_even_if_preexisting_loose() {
        let d = std::env::temp_dir().join(format!("ptt-fsperm-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("f");
        std::fs::write(&p, "x").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
            assert!(!is_owner_only(&p).unwrap());
        }
        drop(create_private_file(&p).unwrap());
        assert!(is_owner_only(&p).unwrap());
        // 允许丢弃：临时文件/目录清理，失败不影响断言
        let _ = std::fs::remove_file(&p);
        // 允许丢弃：临时文件/目录清理，失败不影响断言
        let _ = std::fs::remove_dir(&d);
    }

    #[test]
    fn private_log_appends_truncates_on_open_and_survives_external_truncate() {
        use std::io::Write;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.log");
        std::fs::write(&p, "old-secret").unwrap();
        let mut f = create_private_log(&p).unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"", "打开时清空旧内容");
        assert!(is_owner_only(&p).unwrap());
        f.write_all(b"line1\n").unwrap();
        // 外部把文件截断到 0（会话结束清日志）；追加模式下后续写入从头开始，没有零填充的洞。
        std::fs::OpenOptions::new()
            .write(true)
            .open(&p)
            .unwrap()
            .set_len(0)
            .unwrap();
        f.write_all(b"line2\n").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"line2\n");
    }

    #[cfg(unix)]
    #[test]
    fn tighten_existing_fixes_loose_modes_and_ignores_missing() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("c.json");
        assert!(tighten_existing(&p).is_ok(), "不存在不是错误");
        std::fs::write(&p, "x").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        tighten_existing(&p).unwrap();
        assert!(is_owner_only(&p).unwrap());
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn atomic_write_creates_replaces_and_leaves_no_tmp() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.json");
        write_atomic(&p, b"one").unwrap();
        write_atomic(&p, b"two-longer").unwrap();
        write_atomic(&p, b"3").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"3");
        assert_eq!(names(d.path()), vec!["a.json".to_string()]);
    }

    #[test]
    fn atomic_write_missing_dir_errors_without_side_effects() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("nope").join("a.json");
        assert!(write_atomic(&p, b"x").is_err());
        assert!(names(d.path()).is_empty());
    }

    /// 模拟“写到一半崩溃/中断”：写入部分数据后不 commit 即丢弃（等价于进程在 rename 前死亡的可观察结果）。
    #[test]
    fn interrupted_write_keeps_old_content_and_leaves_no_partial() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.json");
        write_atomic(&p, b"old-complete").unwrap();
        {
            let mut f = atomic_write_file::AtomicWriteFile::open(&p).unwrap();
            f.write_all(b"half-wri").unwrap();
            // 不 commit，直接 Drop。
        }
        assert_eq!(std::fs::read(&p).unwrap(), b"old-complete");
        assert_eq!(names(d.path()), vec!["a.json".to_string()]);
    }

    #[test]
    fn private_atomic_write_is_0600_and_tightens_loose_existing() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("secrets.json");
        write_atomic_private(&p, b"k1").unwrap();
        assert!(is_owner_only(&p).unwrap());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
                0o600
            );
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
            assert!(!is_owner_only(&p).unwrap());
        }
        write_atomic_private(&p, b"k2").unwrap();
        assert!(is_owner_only(&p).unwrap());
        assert_eq!(std::fs::read(&p).unwrap(), b"k2");
        assert_eq!(names(d.path()), vec!["secrets.json".to_string()]);
    }

    #[test]
    fn concurrent_writes_do_not_collide() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("x.json");
        std::thread::scope(|sc| {
            for i in 0..8 {
                let p = p.clone();
                sc.spawn(move || {
                    for _ in 0..20 {
                        write_atomic(&p, format!("{i}").as_bytes()).unwrap();
                        write_atomic_private(&p, format!("{i}").as_bytes()).unwrap();
                    }
                });
            }
        });
        let got = std::fs::read_to_string(&p).unwrap();
        assert!(got.len() == 1 && got.parse::<u8>().unwrap() < 8);
        assert_eq!(names(d.path()), vec!["x.json".to_string()]);
    }

    #[cfg(unix)]
    #[test]
    fn private_dir_is_0700_even_if_it_existed_wider() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a/diagnostics");
        std::fs::create_dir_all(&p).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        create_private_dir_all(&p).unwrap();
        assert_eq!(
            std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let q = d.path().join("b/c");
        create_private_dir_all(&q).unwrap();
        assert_eq!(
            std::fs::metadata(&q).unwrap().permissions().mode() & 0o077,
            0
        );
    }
}
