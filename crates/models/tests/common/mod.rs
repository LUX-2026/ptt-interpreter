//! 测试共用 fixture：本地 HTTP 服务器、清单/store 构造、tar.bz2 构造。
//! 被 `tests/*.rs` 集成测试与 `src/` 内单元测试（`#[path]`）共同使用；每个测试 crate 用到的子集不同，故允许 dead_code。
#![allow(dead_code)]
// 测试辅助函数不是 #[test]，clippy 的 allow-unwrap-in-tests 覆盖不到，这里显式允许（仅测试代码）。
#![allow(clippy::unwrap_used)]

pub mod test_server;

use ptt_models::{DiskSpace, DownloadConfig, DownloadProgress, Manifest, ModelStore, StoreConfig};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::sync::Arc;
use test_server::TestServer;

pub fn sha(b: &[u8]) -> String {
    let d = Sha256::digest(b);
    d.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn manifest(entries: &str) -> Manifest {
    Manifest::parse(&format!(
        r#"{{"schema_version":1,"install_dir":"x","download":{{"mirror_order":["modelscope","github"]}},"models":[{entries}]}}"#
    ))
    .unwrap()
}

fn cfg(dir: &Path, allow: bool, hosts: Vec<String>) -> StoreConfig {
    let mut c = StoreConfig::new(dir.to_path_buf(), "aarch64");
    c.allow_missing_sha = allow;
    c.download = DownloadConfig {
        stall_timeout: std::time::Duration::from_secs(2),
        ..Default::default()
    };
    c.extra_dir_hosts = hosts;
    c
}

pub fn store(m: Manifest, dir: &Path, disk: Arc<dyn DiskSpace>, allow: bool) -> ModelStore {
    ModelStore::new(m, cfg(dir, allow, Vec::new()), disk).unwrap()
}

/// 把测试服务器主机当作“HF 仓库目录”主机的 store。
pub fn store_dir(
    m: Manifest,
    dir: &Path,
    hosts: &[&TestServer],
    disk: Arc<dyn DiskSpace>,
) -> ModelStore {
    let h = hosts.iter().map(|s| s.host()).collect();
    ModelStore::new(m, cfg(dir, false, h), disk).unwrap()
}

/// `/api/models/org/repo/tree/main?recursive=true` 的列表 JSON：(路径, 内容, 是否带 lfs sha)。
pub fn tree_json(files: &[(&str, &[u8], bool)]) -> Vec<u8> {
    let items: Vec<String> = files
        .iter()
        .map(|(p, b, lfs)| {
            let l = if *lfs {
                format!(r#","lfs":{{"oid":"{}","size":{}}}"#, sha(b), b.len())
            } else {
                String::new()
            };
            format!(r#"{{"type":"file","path":"{p}","size":{}{l}}}"#, b.len())
        })
        .collect();
    format!(
        r#"[{{"type":"directory","path":"sub"}},{}]"#,
        items.join(",")
    )
    .into_bytes()
}

pub const TREE: &str = "/api/models/org/repo/tree/main?recursive=true";

pub fn noprog() -> impl Fn(DownloadProgress) + Send + Sync {
    |_| {}
}

/// 只剩 10 字节的磁盘。
pub struct Tiny;
impl DiskSpace for Tiny {
    fn available_bytes(&self, _: &Path) -> u64 {
        10
    }
}

pub fn tar_bz2_bytes(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let enc = bzip2::write::BzEncoder::new(&mut out, bzip2::Compression::fast());
        let mut b = tar::Builder::new(enc);
        for (n, data) in files {
            let mut h = tar::Header::new_gnu();
            h.set_size(data.len() as u64);
            h.set_mode(0o644);
            h.set_cksum();
            b.append_data(&mut h, n, *data).unwrap();
        }
        b.into_inner().unwrap().finish().unwrap();
    }
    out
}

/// 目录下不以 `.` 开头的条目名。
pub fn visible_entries(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .filter(|n| !n.starts_with('.'))
        .collect()
}
