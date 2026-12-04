//! .tar.bz2 解压（sherpa-onnx 模型包），带路径/链接/总大小安全检查。
//!
//! - 拒绝绝对路径、`..` 与 Windows 前缀；
//! - 符号链接/硬链接目标必须是相对路径且（按词法规整后）不越出目标目录；
//! - 写入前确认目标祖先目录不是符号链接（防止经链接写出目录）；
//! - 声明的总解压大小超过 `max_bytes` 即拒绝（tar 恰好读取声明长度，因此该上限有效）。

use crate::error::ModelError;
use std::path::{Component, Path, PathBuf};

/// 默认总解压大小上限：8 GiB。
pub const DEFAULT_MAX_EXTRACT_BYTES: u64 = 8 * 1024 * 1024 * 1024;

fn bad(msg: impl std::fmt::Display) -> ModelError {
    ModelError::Extract(msg.to_string())
}

/// 词法规整相对路径；越出根（`..` 过多）、绝对或带前缀返回 None。
fn normalize_rel(p: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::Normal(n) => out.push(n),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(out)
}

/// 条目自身路径：不允许 `..`、绝对路径。
fn check_entry_path(p: &Path) -> Result<PathBuf, ModelError> {
    for c in p.components() {
        match c {
            Component::ParentDir => return Err(bad(format!("非法路径（含 ..）: {p:?}"))),
            Component::RootDir | Component::Prefix(_) => {
                return Err(bad(format!("非法路径（绝对路径）: {p:?}")))
            }
            _ => {}
        }
    }
    normalize_rel(p).ok_or_else(|| bad(format!("非法路径: {p:?}")))
}

pub fn extract_tar_bz2(archive: &Path, dest: &Path, max_bytes: u64) -> Result<(), ModelError> {
    let f = std::fs::File::open(archive)?;
    let dec = bzip2::read::BzDecoder::new(f);
    let mut ar = tar::Archive::new(dec);
    std::fs::create_dir_all(dest)?;
    let mut total: u64 = 0;
    for entry in ar.entries().map_err(bad)? {
        let mut entry = entry.map_err(bad)?;
        let rel = check_entry_path(&entry.path().map_err(bad)?)?;
        total = total.saturating_add(entry.header().size().map_err(bad)?);
        if total > max_bytes {
            return Err(bad(format!("解压总大小超过上限 {max_bytes} 字节")));
        }
        let kind = entry.header().entry_type();
        if kind.is_symlink() || kind.is_hard_link() {
            let target = entry
                .link_name()
                .map_err(bad)?
                .ok_or_else(|| bad("链接条目缺少目标"))?
                .into_owned();
            if target.is_absolute() || target.has_root() {
                return Err(bad(format!("链接目标为绝对路径: {target:?}")));
            }
            let resolved = if kind.is_symlink() {
                // 相对于链接所在目录解析
                let parent = rel.parent().unwrap_or(Path::new(""));
                normalize_rel(&parent.join(&target))
            } else {
                // 硬链接目标相对于归档根
                normalize_rel(&target)
            };
            if resolved.is_none() {
                return Err(bad(format!("链接越出目标目录: {rel:?} -> {target:?}")));
            }
        }
        // 祖先不得是符号链接
        let mut cur = dest.to_path_buf();
        if let Some(parent) = rel.parent() {
            for c in parent.components() {
                cur.push(c);
                if let Ok(md) = std::fs::symlink_metadata(&cur) {
                    if md.file_type().is_symlink() {
                        return Err(bad(format!("经符号链接写入: {rel:?}")));
                    }
                }
            }
        }
        entry.unpack_in(dest).map_err(bad)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    pub fn make_tar_bz2(path: &Path, files: &[(&str, &[u8])]) {
        let f = std::fs::File::create(path).unwrap();
        let enc = bzip2::write::BzEncoder::new(f, bzip2::Compression::fast());
        let mut b = tar::Builder::new(enc);
        for (name, data) in files {
            let mut h = tar::Header::new_gnu();
            h.set_size(data.len() as u64);
            h.set_mode(0o644);
            h.set_cksum();
            b.append_data(&mut h, name, *data).unwrap();
        }
        b.into_inner().unwrap().finish().unwrap().flush().unwrap();
    }

    #[test]
    fn extracts_files() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("m.tar.bz2");
        make_tar_bz2(
            &a,
            &[("model/x.onnx", b"hello"), ("model/tokens.txt", b"t")],
        );
        let out = d.path().join("out");
        extract_tar_bz2(&a, &out, DEFAULT_MAX_EXTRACT_BYTES).unwrap();
        assert_eq!(std::fs::read(out.join("model/x.onnx")).unwrap(), b"hello");
    }

    #[test]
    fn corrupt_archive_errors() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("bad.tar.bz2");
        std::fs::write(&a, b"not bz2").unwrap();
        let e = extract_tar_bz2(&a, &d.path().join("o"), DEFAULT_MAX_EXTRACT_BYTES).unwrap_err();
        assert_eq!(e.code(), "E_DL_FAIL");
    }

    /// 手工构造原始条目（绕过 tar::Builder 对 `..` 的拒绝）。
    fn raw_tar_bz2(path: &Path, entries: &[(&str, tar::EntryType, &str, &[u8])]) {
        let f = std::fs::File::create(path).unwrap();
        let enc = bzip2::write::BzEncoder::new(f, bzip2::Compression::fast());
        let mut b = tar::Builder::new(enc);
        for (name, ty, link, data) in entries {
            let mut h = tar::Header::new_gnu();
            h.set_entry_type(*ty);
            h.set_size(data.len() as u64);
            h.set_mode(0o644);
            {
                let g = h.as_gnu_mut().unwrap();
                let nb = name.as_bytes();
                g.name[..nb.len()].copy_from_slice(nb);
            }
            if !link.is_empty() {
                h.set_link_name(link).unwrap();
            }
            h.set_cksum();
            b.append(&h, *data).unwrap();
        }
        b.into_inner().unwrap().finish().unwrap().flush().unwrap();
    }

    #[test]
    fn rejects_parent_dir_and_absolute() {
        let d = tempfile::tempdir().unwrap();
        for name in ["../x", "a/../../x", "/abs/x"] {
            let a = d.path().join("p.tar.bz2");
            raw_tar_bz2(&a, &[(name, tar::EntryType::Regular, "", b"x")]);
            let out = d.path().join("out");
            let e = extract_tar_bz2(&a, &out, DEFAULT_MAX_EXTRACT_BYTES).unwrap_err();
            assert!(matches!(e, ModelError::Extract(_)), "{name}");
            assert!(!d.path().join("x").exists());
            // 允许丢弃：临时文件/目录清理，失败不影响断言
            let _ = std::fs::remove_dir_all(&out);
        }
    }

    #[test]
    fn rejects_escaping_symlink_and_hardlink() {
        let d = tempfile::tempdir().unwrap();
        let cases = [
            ("l", tar::EntryType::Symlink, "../../etc"),
            ("l", tar::EntryType::Symlink, "/etc/passwd"),
            ("l", tar::EntryType::Link, "../secret"),
            ("l", tar::EntryType::Link, "/etc/passwd"),
        ];
        for (name, ty, link) in cases {
            let a = d.path().join("p.tar.bz2");
            raw_tar_bz2(&a, &[(name, ty, link, b"")]);
            let out = d.path().join("out");
            assert!(
                extract_tar_bz2(&a, &out, DEFAULT_MAX_EXTRACT_BYTES).is_err(),
                "{link}"
            );
            // 允许丢弃：临时文件/目录清理，失败不影响断言
            let _ = std::fs::remove_dir_all(&out);
        }
    }

    #[test]
    fn rejects_write_through_symlink_dir() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("p.tar.bz2");
        raw_tar_bz2(
            &a,
            &[
                ("l", tar::EntryType::Symlink, ".", b""),
                ("l/f", tar::EntryType::Regular, "", b"x"),
            ],
        );
        assert!(extract_tar_bz2(&a, &d.path().join("out"), DEFAULT_MAX_EXTRACT_BYTES).is_err());
    }

    #[test]
    fn allows_inner_symlink() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("p.tar.bz2");
        raw_tar_bz2(
            &a,
            &[
                ("pkg/real", tar::EntryType::Regular, "", b"x"),
                ("pkg/alias", tar::EntryType::Symlink, "real", b""),
            ],
        );
        extract_tar_bz2(&a, &d.path().join("out"), DEFAULT_MAX_EXTRACT_BYTES).unwrap();
        assert!(d.path().join("out/pkg/alias").exists());
    }

    #[test]
    fn enforces_total_size_limit() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("m.tar.bz2");
        make_tar_bz2(&a, &[("a", &[1u8; 600]), ("b", &[2u8; 600])]);
        let e = extract_tar_bz2(&a, &d.path().join("out"), 1000).unwrap_err();
        assert!(matches!(e, ModelError::Extract(_)));
        extract_tar_bz2(&a, &d.path().join("out2"), 1200).unwrap();
    }
}
