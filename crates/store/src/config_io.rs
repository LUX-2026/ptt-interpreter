//! config.json 读写（JSON）。原子写（临时文件 + fsync + rename + fsync 目录）；
//! 损坏回退推荐配置并保留 `.bak`；版本高于当前 → 只读不写盘（spec/migrations.md §2）。
//! TOML 暂不支持（工作区无 toml 依赖，避免新增外部依赖）。

use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use ptt_core::{AppError, Config, ErrorCode, LoadOutcome};
// 原子写统一入口在 ptt_platform::fs_perm（成熟库 atomic-write-file），此处不再自实现。
// config.json 含 API Key：一律走 0600 版本（`write_atomic` 只按 umask 创建，实测为 0644）。
use ptt_platform::fs_perm::write_atomic_private as write_atomic;

use crate::store::ReadOnlyReason;

pub const CONFIG_FILE: &str = "config.json";

/// 配置备份保留份数（spec/migrations.md §2-2）：`config.json.bak.*` 只留最近 3 份，每份都含 API Key。
pub const CONFIG_BACKUPS_KEEP: usize = 3;

/// 配置加载失败。
///
/// 备份失败单独成类：迁移/损坏路径都要求「先备份再动原文件」，备份失败（磁盘满等）时
/// 与 spec §2-2 一致——**不迁移、不覆盖原文件**，上层据 [`Self::error_code`] 报 `E_DISK_FULL`。
/// （会话库侧同型：备份失败即打开失败，不迁移。）
#[derive(Debug)]
pub enum ConfigLoadError {
    /// 目录/读文件/原子写等 IO 失败。
    Io(io::Error),
    /// 迁移（或损坏回退）前备份原文件失败；原文件未改动。
    BackupFailed(io::Error),
}

impl ConfigLoadError {
    /// 对齐 `spec/errors.md` 的错误码：备份失败多为磁盘满 → `E_DISK_FULL`；其余按内部错误。
    pub fn error_code(&self) -> ErrorCode {
        match self {
            Self::BackupFailed(e) if e.kind() == io::ErrorKind::StorageFull => ErrorCode::DiskFull,
            Self::BackupFailed(_) | Self::Io(_) => ErrorCode::Internal,
        }
    }

    pub fn is_backup_failed(&self) -> bool {
        matches!(self, Self::BackupFailed(_))
    }
}

impl std::fmt::Display for ConfigLoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "config io: {e}"),
            Self::BackupFailed(e) => write!(f, "config backup failed: {e}"),
        }
    }
}

impl std::error::Error for ConfigLoadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) | Self::BackupFailed(e) => Some(e),
        }
    }
}

impl From<io::Error> for ConfigLoadError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

#[derive(Debug)]
pub struct ConfigHandle {
    dir: PathBuf,
    pub config: Config,
    /// 文件来自更新版本或迁移失败：禁止写盘。
    pub read_only: bool,
    /// 只读原因（`read_only == false` 时为 `None`）。
    pub read_only_reason: Option<ReadOnlyReason>,
    pub migrated_from: Option<u32>,
    /// 损坏时的 E_CONFIG_CORRUPT。
    pub corrupt: Option<AppError>,
    /// 本次产生的备份文件路径。
    pub backup: Option<PathBuf>,
    /// 非致命告警（仅元数据，如收紧权限失败），不含配置内容；备份失败是硬错误，不进这里。
    pub warnings: Vec<String>,
}

/// 找一个不存在的备份名：`base`、`base.2`、`base.3`…（不覆盖既有备份）。
fn unique_backup(base: &Path) -> PathBuf {
    if !base.exists() {
        return base.to_path_buf();
    }
    let mut n = 2;
    loop {
        let mut s = base.as_os_str().to_owned();
        s.push(format!(".{n}"));
        let p = PathBuf::from(s);
        if !p.exists() {
            return p;
        }
        n += 1;
    }
}

fn backup_copy(src: &Path, dst: PathBuf) -> io::Result<PathBuf> {
    fs::copy(src, &dst)?;
    // `fs::copy` 带上源文件权限：源若是升级前遗留的 0644，备份（含 API Key）也会是 0644，一律收紧。
    ptt_platform::fs_perm::tighten_existing(&dst)?;
    let f = OpenOptions::new().write(true).open(&dst)?;
    f.sync_all()?;
    // `fs::copy` 可能继承源文件的修改时间；备份的“年龄”须从创建时刻起算，
    // 否则按修改时间裁到最近 3 份时会误删刚写出的备份。
    f.set_modified(SystemTime::now())?;
    Ok(dst)
}

/// 是否是迁移备份 `config.json.bak.<数字>[.<数字>]`（不含损坏路径的 `config.json.bak` 本身）。
fn is_numbered_backup(name: &str) -> bool {
    let Some(rest) = name
        .strip_prefix(CONFIG_FILE)
        .and_then(|r| r.strip_prefix(".bak."))
    else {
        return false;
    };
    !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit() || b == b'.')
}

/// 只保留最近 [`CONFIG_BACKUPS_KEEP`] 份配置备份（按修改时间，越新越留）。
/// 尽力而为：读目录/删除失败不阻断加载（磁盘满时清不掉，下次启动再试）。
fn prune_config_backups(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut backups: Vec<(SystemTime, PathBuf)> = entries
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_str().is_some_and(is_numbered_backup))
        .map(|e| {
            let modified = e
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            (modified, e.path())
        })
        .collect();
    if backups.len() <= CONFIG_BACKUPS_KEEP {
        return;
    }
    // 新的在前；同时间的按路径倒序，保证结果确定。
    backups.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    for (_, path) in backups.into_iter().skip(CONFIG_BACKUPS_KEEP) {
        let _ = fs::remove_file(path);
    }
}

/// 收紧目录下**既有**备份（`config.json.bak`、`config.json.bak.<n>`）的权限到 0600。
/// 升级前用旧版本生成的备份继承了源文件 0644、内含 API Key，在下一次保存时一并修正（票 bl-03）。
/// 只改权限、不动内容；文件不存在不算错误（目录不存在同样跳过）。
fn tighten_existing_backups(dir: &Path) -> io::Result<()> {
    let plain = format!("{CONFIG_FILE}.bak");
    let numbered = format!("{plain}.");
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == plain || name.starts_with(&numbered) {
            ptt_platform::fs_perm::tighten_existing(&entry.path())?;
        }
    }
    Ok(())
}

/// 备份原文件；失败返回 [`ConfigLoadError::BackupFailed`]（调用方据此**不迁移**）。
fn try_backup(
    backup: &dyn Fn(&Path, PathBuf) -> io::Result<PathBuf>,
    src: &Path,
    dst: PathBuf,
    dir: &Path,
) -> Result<PathBuf, ConfigLoadError> {
    let p = backup(src, dst).map_err(ConfigLoadError::BackupFailed)?;
    prune_config_backups(dir);
    Ok(p)
}

impl ConfigHandle {
    pub fn path(&self) -> PathBuf {
        self.dir.join(CONFIG_FILE)
    }

    /// 启动加载。文件不存在 → 写入推荐配置；迁移 → 先备份 `config.json.bak.<旧版本>` 再写；
    /// 损坏 → 复制为 `config.json.bak` 后写推荐配置；更新版本 / 迁移失败 → 只读，不动文件。
    /// 备份失败 → `Err(BackupFailed)`，**不迁移、不覆盖原文件**（spec §2-2）。
    pub fn load(dir: &Path) -> Result<ConfigHandle, ConfigLoadError> {
        Self::load_with(dir, &backup_copy)
    }

    /// `backup` 可注入以测试备份失败；备份失败 → `Err(BackupFailed)`，调用方据 `error_code()` 报错。
    pub(crate) fn load_with(
        dir: &Path,
        backup: &dyn Fn(&Path, PathBuf) -> io::Result<PathBuf>,
    ) -> Result<ConfigHandle, ConfigLoadError> {
        Self::load_with_migrator(dir, backup, &Config::load_str)
    }

    /// 同 [`Self::load_with`]，加载函数可注入以测试“迁移失败”路径（生产恒为 `Config::load_str`）。
    pub(crate) fn load_with_migrator(
        dir: &Path,
        backup: &dyn Fn(&Path, PathBuf) -> io::Result<PathBuf>,
        loader: &dyn Fn(&str) -> LoadOutcome,
    ) -> Result<ConfigHandle, ConfigLoadError> {
        fs::create_dir_all(dir)?;
        let path = dir.join(CONFIG_FILE);
        let mut h = ConfigHandle {
            dir: dir.to_path_buf(),
            config: Config::default(),
            read_only: false,
            read_only_reason: None,
            migrated_from: None,
            corrupt: None,
            backup: None,
            warnings: Vec::new(),
        };
        let bytes = match fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                write_atomic(&path, h.config.to_json_string().as_bytes())?;
                return Ok(h);
            }
            Err(e) => return Err(e.into()),
        };
        // 升级前遗留的 0644 config.json（含 API Key）：加载时收紧到 0600（评审 P2 #15）。
        // 只读新版本文件也收紧权限（不改内容）；失败只记告警，不阻止启动。
        if let Err(e) = ptt_platform::fs_perm::tighten_existing(&path) {
            h.warnings
                .push(format!("config chmod failed ({:?})", e.kind()));
        }
        // 非 UTF-8 一律按损坏处理。
        let outcome = match std::str::from_utf8(&bytes) {
            Ok(text) => loader(text),
            Err(_) => loader("\u{0}"),
        };
        match outcome {
            LoadOutcome::Ok {
                config,
                migrated_from,
            } => {
                if let Some(v) = migrated_from {
                    // 备份失败 → `?` 直接中止：原文件不动，不写迁移结果（spec §2-2）。
                    h.backup = Some(try_backup(
                        backup,
                        &path,
                        unique_backup(&dir.join(format!("{CONFIG_FILE}.bak.{v}"))),
                        dir,
                    )?);
                    write_atomic(&path, config.to_json_string().as_bytes())?;
                }
                h.config = config;
                h.migrated_from = migrated_from;
            }
            LoadOutcome::ReadOnlyNewer { found, config } => {
                h.config = config;
                h.read_only = true;
                h.read_only_reason = Some(ReadOnlyReason::NewerVersion { found });
            }
            // 迁移失败 ≠ 文件损坏：**不写盘、不覆盖原文件**，以只读视图运行（spec §2-4）。
            LoadOutcome::MigrationFailed { config, found } => {
                h.config = config;
                h.read_only = true;
                h.read_only_reason = Some(ReadOnlyReason::MigrationFailed { found });
            }
            // 损坏（不是迁移失败）：保留既有处置——备份原文件后写推荐配置；备份失败同样不覆盖。
            LoadOutcome::Corrupt { error, config, .. } => {
                h.backup = Some(try_backup(
                    backup,
                    &path,
                    unique_backup(&dir.join(format!("{CONFIG_FILE}.bak"))),
                    dir,
                )?);
                write_atomic(&path, config.to_json_string().as_bytes())?;
                h.corrupt = Some(error);
                h.config = config;
            }
        }
        Ok(h)
    }

    /// 保存（只读模式拒绝：文件来自更新版本或迁移失败）。
    pub fn save(&mut self, config: Config) -> io::Result<()> {
        if self.read_only {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "config is read-only",
            ));
        }
        // 升级前遗留的 0644 备份（含 API Key）在下一次保存时一并收紧为 0600（票 bl-03）。
        tighten_existing_backups(&self.dir)?;
        write_atomic(&self.path(), config.to_json_string().as_bytes())?;
        self.config = config;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_writes_default() {
        let d = tempfile::tempdir().unwrap();
        let h = ConfigHandle::load(d.path()).unwrap();
        assert_eq!(h.config, Config::default());
        assert!(d.path().join(CONFIG_FILE).exists());
        let again = ConfigHandle::load(d.path()).unwrap();
        assert!(again.backup.is_none() && again.corrupt.is_none());
    }

    #[test]
    fn save_roundtrip_and_no_tmp_left() {
        let d = tempfile::tempdir().unwrap();
        let mut h = ConfigHandle::load(d.path()).unwrap();
        let mut v = h.config.as_value().clone();
        v["privacy"]["retention_days"] = serde_json::json!(30);
        h.save(Config::from_value(v).unwrap()).unwrap();
        let h2 = ConfigHandle::load(d.path()).unwrap();
        assert_eq!(h2.config.get_i64("privacy.retention_days"), Some(30));
        let names: Vec<String> = fs::read_dir(d.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into())
            .collect();
        assert_eq!(names, vec![CONFIG_FILE.to_string()]);
    }

    #[test]
    fn corrupt_is_backed_up_and_replaced() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join(CONFIG_FILE), b"{ not json").unwrap();
        let h = ConfigHandle::load(d.path()).unwrap();
        assert!(h.corrupt.is_some());
        let bak = h.backup.unwrap();
        assert_eq!(fs::read(&bak).unwrap(), b"{ not json");
        // 第二次损坏不覆盖旧备份
        fs::write(d.path().join(CONFIG_FILE), b"[]").unwrap();
        let h2 = ConfigHandle::load(d.path()).unwrap();
        assert_ne!(h2.backup.unwrap(), bak);
        assert_eq!(fs::read(&bak).unwrap(), b"{ not json");
        assert!(ConfigHandle::load(d.path()).unwrap().corrupt.is_none());
    }

    /// spec §2-2：备份失败（磁盘满等）→ **不迁移、不覆盖原文件**，报可区分的错误（`E_DISK_FULL`）。
    #[test]
    fn backup_failure_stops_migration_and_reports_disk_full() {
        let fail = |_: &Path, _: PathBuf| -> io::Result<PathBuf> {
            Err(io::Error::from(io::ErrorKind::StorageFull))
        };
        // 迁移路径：原文件保持旧版本字节，未被迁移结果覆盖。
        let d = tempfile::tempdir().unwrap();
        let original = br#"{"schema_version": 1}"#;
        fs::write(d.path().join(CONFIG_FILE), original).unwrap();
        let e = ConfigHandle::load_with(d.path(), &fail).unwrap_err();
        assert!(e.is_backup_failed(), "{e:?}");
        assert_eq!(e.error_code(), ErrorCode::DiskFull);
        assert_eq!(
            fs::read(d.path().join(CONFIG_FILE)).unwrap(),
            original,
            "备份失败不得写迁移结果"
        );

        // 损坏路径：同样先备份再覆盖；备份失败则原文件不动。
        let d = tempfile::tempdir().unwrap();
        let original = b"{ not json";
        fs::write(d.path().join(CONFIG_FILE), original).unwrap();
        let e = ConfigHandle::load_with(d.path(), &fail).unwrap_err();
        assert!(e.is_backup_failed());
        assert_eq!(fs::read(d.path().join(CONFIG_FILE)).unwrap(), original);

        // 非磁盘满的备份失败仍是“可区分”的错误（内部错误，不误报磁盘满）。
        let denied = |_: &Path, _: PathBuf| -> io::Result<PathBuf> {
            Err(io::Error::new(io::ErrorKind::PermissionDenied, "no"))
        };
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join(CONFIG_FILE), br#"{"schema_version": 1}"#).unwrap();
        let e = ConfigHandle::load_with(d.path(), &denied).unwrap_err();
        assert!(e.is_backup_failed());
        assert_eq!(e.error_code(), ErrorCode::Internal);
    }

    /// spec §2-2：`config.json.bak.*` 只保留最近 3 份（按修改时间）；新建的备份必须算作最新。
    #[test]
    fn keeps_only_latest_three_config_backups() {
        let d = tempfile::tempdir().unwrap();
        // 造 3 份更旧的备份：`.bak.1`、`.bak.2`、`.bak.3`（时间依次变新，但都早于本次迁移）。
        for (i, name) in [
            "config.json.bak.1",
            "config.json.bak.2",
            "config.json.bak.3",
        ]
        .iter()
        .enumerate()
        {
            let p = d.path().join(name);
            fs::write(&p, format!("{{\"schema_version\":{i}}}")).unwrap();
            let old = SystemTime::now() - std::time::Duration::from_secs(3600 * (10 - i as u64));
            OpenOptions::new()
                .write(true)
                .open(&p)
                .unwrap()
                .set_modified(old)
                .unwrap();
        }
        fs::write(d.path().join(CONFIG_FILE), br#"{"schema_version": 1}"#).unwrap();
        let h = ConfigHandle::load(d.path()).unwrap();
        let created = h.backup.expect("迁移应产生备份");
        assert!(created.exists(), "刚写出的备份必须保留");
        let mut numbered: Vec<String> = fs::read_dir(d.path())
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| is_numbered_backup(n))
            .collect();
        numbered.sort();
        assert_eq!(numbered.len(), CONFIG_BACKUPS_KEEP, "{numbered:?}");
        // 最旧的那份被删，稍新的两份留着。
        assert!(!d.path().join("config.json.bak.1").exists(), "{numbered:?}");
        assert!(d.path().join("config.json.bak.2").exists());
        assert!(d.path().join("config.json.bak.3").exists());
    }

    #[test]
    fn concurrent_saves_leave_single_file() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("x.json");
        std::thread::scope(|sc| {
            for i in 0..8 {
                let p = p.clone();
                sc.spawn(move || {
                    for _ in 0..20 {
                        write_atomic(&p, format!("{i}").as_bytes()).unwrap();
                    }
                });
            }
        });
        assert_eq!(fs::read_dir(d.path()).unwrap().count(), 1);
    }

    /// config.json 含 API Key：创建、保存（含覆盖已存在的 0644 旧文件）、损坏回退、迁移都必须是 0600。
    #[test]
    fn config_file_is_always_owner_only() {
        use ptt_platform::fs_perm::is_owner_only;
        // 新建
        let d = tempfile::tempdir().unwrap();
        let mut h = ConfigHandle::load(d.path()).unwrap();
        assert!(is_owner_only(&h.path()).unwrap(), "新建");
        // 升级前遗留的“宽权限”旧文件（fs::write 按 umask 创建）：保存后必须收紧
        fs::write(h.path(), h.config.to_json_string()).unwrap();
        h.save(Config::default()).unwrap();
        assert!(is_owner_only(&h.path()).unwrap(), "保存覆盖旧文件");
        // 损坏回退
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join(CONFIG_FILE), b"{ not json").unwrap();
        let h = ConfigHandle::load(d.path()).unwrap();
        assert!(is_owner_only(&h.path()).unwrap(), "损坏回退");
        // 迁移
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join(CONFIG_FILE), br#"{"schema_version": 1}"#).unwrap();
        let h = ConfigHandle::load(d.path()).unwrap();
        assert!(is_owner_only(&h.path()).unwrap(), "迁移");
    }

    /// 评审 P2 #15：升级前遗留的 0644 `config.json` 在**仅加载**（无迁移、无保存）时也要收紧；其备份同样是 0600。
    #[test]
    fn load_tightens_preexisting_loose_config_and_its_backup() {
        use ptt_platform::fs_perm::is_owner_only;
        // `fs::write` 按 umask 创建（通常 0644）：模拟升级前遗留的宽权限旧文件。
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join(CONFIG_FILE);
        fs::write(&p, Config::default().to_json_string()).unwrap();
        ConfigHandle::load(d.path()).unwrap();
        assert!(is_owner_only(&p).unwrap(), "加载即收紧");
        // 备份（迁移触发）也是 0600
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join(CONFIG_FILE);
        fs::write(&p, br#"{"schema_version": 1}"#).unwrap();
        let h = ConfigHandle::load(d.path()).unwrap();
        let bak = h.backup.expect("迁移应产生备份");
        assert!(is_owner_only(&bak).unwrap(), "备份 0600");
    }

    /// 票 bl-03：升级前遗留的既有备份（`config.json.bak`、`config.json.bak.<n>`）在下一次保存时
    /// 一并收紧为 0600；备份内容不变。
    #[test]
    fn save_tightens_preexisting_loose_backups() {
        use ptt_platform::fs_perm::is_owner_only;
        let d = tempfile::tempdir().unwrap();
        let mut h = ConfigHandle::load(d.path()).unwrap();
        let names = ["config.json.bak", "config.json.bak.2", "config.json.bak.4"];
        // `fs::write` 按 umask 创建（通常 0644）：模拟升级前遗留的宽权限备份。
        for name in names {
            fs::write(d.path().join(name), b"{\"schema_version\": 4}").unwrap();
        }
        h.save(Config::default()).unwrap();
        for name in names {
            let p = d.path().join(name);
            assert!(is_owner_only(&p).unwrap(), "保存时收紧既有备份 {name}");
            assert_eq!(
                fs::read(&p).unwrap(),
                b"{\"schema_version\": 4}",
                "备份内容不变"
            );
        }
    }

    #[test]
    fn invalid_utf8_is_corrupt() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join(CONFIG_FILE), [0xff, 0xfe, 0x00]).unwrap();
        assert!(ConfigHandle::load(d.path()).unwrap().corrupt.is_some());
    }

    #[test]
    fn newer_version_is_read_only_and_untouched() {
        let d = tempfile::tempdir().unwrap();
        let text = br#"{"schema_version": 99}"#;
        fs::write(d.path().join(CONFIG_FILE), text).unwrap();
        let mut h = ConfigHandle::load(d.path()).unwrap();
        assert!(h.read_only);
        assert_eq!(
            h.read_only_reason,
            Some(ReadOnlyReason::NewerVersion { found: 99 })
        );
        assert!(h.save(Config::default()).is_err());
        assert_eq!(fs::read(d.path().join(CONFIG_FILE)).unwrap(), text);
    }

    /// spec §2-4：迁移失败 → 不覆盖原文件、只读运行，且只读原因可被上层读到。
    #[test]
    fn migration_failure_keeps_file_and_reports_read_only_reason() {
        use ptt_core::migrate::MigrateError;
        let d = tempfile::tempdir().unwrap();
        let original = br#"{"schema_version": 1, "privacy": {"retention_days": 30}}"#;
        fs::write(d.path().join(CONFIG_FILE), original).unwrap();
        let loader = |text: &str| Config::load_str_with(text, |_, _| Err(MigrateError::NotObject));
        let mut h = ConfigHandle::load_with_migrator(d.path(), &backup_copy, &loader).unwrap();
        assert!(h.read_only);
        assert_eq!(
            h.read_only_reason,
            Some(ReadOnlyReason::MigrationFailed { found: 1 })
        );
        assert!(h.backup.is_none(), "迁移失败不改动/不备份原文件");
        assert_eq!(
            fs::read(d.path().join(CONFIG_FILE)).unwrap(),
            original,
            "原文件字节不变"
        );
        assert!(h.save(Config::default()).is_err(), "只读保存必须被拒");
        assert_eq!(
            h.config.get_i64("privacy.retention_days"),
            Some(30),
            "只读视图保留用户设置"
        );
    }

    #[test]
    fn v1_is_migrated_with_backup() {
        let d = tempfile::tempdir().unwrap();
        let text = br#"{"schema_version": 1}"#;
        fs::write(d.path().join(CONFIG_FILE), text).unwrap();
        let h = ConfigHandle::load(d.path()).unwrap();
        if h.corrupt.is_none() {
            assert_eq!(h.migrated_from, Some(1));
            assert_eq!(fs::read(h.backup.unwrap()).unwrap(), text);
            assert_eq!(
                h.config.get_i64("schema_version"),
                Some(i64::from(ptt_core::config::SCHEMA_VERSION))
            );
        } else {
            // 极简 v1 若被 core 判为不合法，则走损坏流程，同样须保留备份。
            assert_eq!(fs::read(h.backup.unwrap()).unwrap(), text);
        }
    }

    /// V2-1A：v2 文件加载期迁移到 v3——迁移前备份原文件、落盘新版本、显式写入原有效模式、重复加载无变化（幂等）。
    #[test]
    fn v2_is_migrated_to_v3_with_backup_and_explicit_speak_mode_and_is_idempotent() {
        let d = tempfile::tempdir().unwrap();
        let text = br#"{"schema_version": 2, "speak": {"trigger": "live"}}"#;
        fs::write(d.path().join(CONFIG_FILE), text).unwrap();
        let h = ConfigHandle::load(d.path()).unwrap();
        assert!(h.corrupt.is_none(), "{:?}", h.corrupt);
        assert_eq!(h.migrated_from, Some(2));
        assert_eq!(
            fs::read(h.backup.as_ref().unwrap()).unwrap(),
            text,
            "迁移前备份原文件"
        );
        assert_eq!(
            h.config.get_i64("schema_version"),
            Some(i64::from(ptt_core::config::SCHEMA_VERSION))
        );
        assert_eq!(
            h.config.get_str("speak.mode"),
            Some("auto"),
            "live 用户不被改成别的模式"
        );
        assert!(
            h.config
                .get("subtitle")
                .and_then(|v| v.get("ball"))
                .is_none(),
            "球键已删除"
        );
        // 落盘的是当前版本文件（迁移链一路到 SCHEMA_VERSION）
        let on_disk: serde_json::Value =
            serde_json::from_slice(&fs::read(d.path().join(CONFIG_FILE)).unwrap()).unwrap();
        assert_eq!(
            on_disk["schema_version"],
            serde_json::json!(ptt_core::config::SCHEMA_VERSION)
        );
        assert_eq!(on_disk["speak"]["mode"], "auto");
        // 重复加载：不再迁移、内容不变
        let again = ConfigHandle::load(d.path()).unwrap();
        assert_eq!(again.migrated_from, None);
        assert_eq!(again.config, h.config);
    }
}
