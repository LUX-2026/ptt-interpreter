//! 安装目录管理：状态、确保安装（多镜像回退）、校验与修复。

use crate::download::{
    build_client, download_to, DownloadConfig, DownloadOutcome, DownloadProgress,
};
use crate::error::ModelError;
use crate::extract::{extract_tar_bz2, DEFAULT_MAX_EXTRACT_BYTES};
use crate::manifest::{is_hf_directory, url_filename, Manifest, ModelEntry, Source};
use crate::verify::verify_file;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

/// 可用磁盘空间查询（平台实现由 app 注入，业务 crate 不碰平台 API）。
pub trait DiskSpace: Send + Sync {
    fn available_bytes(&self, path: &Path) -> u64;
}

/// 默认：不限制（测试 / 未注入时）。
pub struct UnlimitedDisk;
impl DiskSpace for UnlimitedDisk {
    fn available_bytes(&self, _path: &Path) -> u64 {
        u64::MAX
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelState {
    Ready,
    Missing,
    /// 文件存在但 sha256 不符（已清除，需重新下载）。
    Corrupt,
}

#[derive(Debug, Clone)]
pub struct StoreConfig {
    pub install_dir: PathBuf,
    /// 当前机器架构（`std::env::consts::ARCH`）。
    pub arch: String,
    /// 清单 sha256 为 null 时是否放行（仅开发期；发布构建应为 false）。
    pub allow_missing_sha: bool,
    pub download: DownloadConfig,
    /// 压缩包解压总大小上限（字节），默认 [`DEFAULT_MAX_EXTRACT_BYTES`]（8 GiB）。
    pub max_extract_bytes: u64,
    /// 除 huggingface.co / hf-mirror.com 外，也按“HF 仓库目录”处理的主机（含端口）；只给测试用本地服务器。
    pub extra_dir_hosts: Vec<String>,
}

impl StoreConfig {
    pub fn new(install_dir: PathBuf, arch: impl Into<String>) -> Self {
        Self {
            install_dir,
            arch: arch.into(),
            allow_missing_sha: false,
            download: DownloadConfig::default(),
            max_extract_bytes: DEFAULT_MAX_EXTRACT_BYTES,
            extra_dir_hosts: Vec::new(),
        }
    }
}

/// URL 路径段里要编码的字符：除字母数字和 `. - _ ~` 外全部编码。
const PATH_SEG: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
    .remove(b'.')
    .remove(b'-')
    .remove(b'_')
    .remove(b'~');

/// `ensure` 的可选行为。
#[derive(Default)]
pub struct EnsureOpts<'a> {
    /// 把候选源列表循环左移这么多位：界面“换镜像”后让下一个源排第一（`rotate % 源数`）。
    pub rotate: usize,
    /// 每开始尝试一个源时回调镜像名，供界面显示“正在用哪个镜像”。
    pub on_source: Option<&'a (dyn Fn(&str) + Send + Sync)>,
}

/// HF 目录列表里的一项（`/api/models/<repo>/tree/<rev>?recursive=true`）。
#[derive(serde::Deserialize)]
struct HfEntry {
    #[serde(rename = "type")]
    kind: String,
    path: String,
    #[serde(default)]
    size: Option<u64>,
    #[serde(default)]
    lfs: Option<HfLfs>,
}

#[derive(serde::Deserialize)]
struct HfLfs {
    oid: String,
}

/// `https://host/org/repo[/tree/rev]` → (`https://host`, `org/repo`, `rev`)。
fn parse_hf_repo(url: &str) -> Option<(String, String, String)> {
    let no_q = url.split(['?', '#']).next()?;
    let (scheme, rest) = no_q.split_once("://")?;
    let (host, path) = rest.split_once('/')?;
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    if segs.len() < 2 {
        return None;
    }
    let rev = match segs.get(2) {
        Some(&"tree") => segs.get(3).copied().unwrap_or("main"),
        _ => "main",
    };
    Some((
        format!("{scheme}://{host}"),
        format!("{}/{}", segs[0], segs[1]),
        rev.to_string(),
    ))
}

/// 仓库内相对路径是否安全（不含 `..`、绝对路径、空段、反斜杠）。
fn safe_rel_path(p: &str) -> bool {
    !p.is_empty()
        && !p.starts_with('/')
        && !p.contains('\\')
        && p.split('/').all(|s| !s.is_empty() && s != "." && s != "..")
}

pub struct ModelStore {
    manifest: Manifest,
    cfg: StoreConfig,
    disk: Arc<dyn DiskSpace>,
    client: reqwest::Client,
    /// 按模型 id 的互斥锁：同一模型的 ensure/repair 串行。
    locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl ModelStore {
    pub fn new(
        manifest: Manifest,
        cfg: StoreConfig,
        disk: Arc<dyn DiskSpace>,
    ) -> Result<Self, ModelError> {
        let client = build_client(&cfg.download)?;
        Ok(Self {
            manifest,
            cfg,
            disk,
            client,
            locks: Mutex::new(HashMap::new()),
        })
    }

    fn lock_for(&self, id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut m = self.locks.lock().unwrap_or_else(|e| e.into_inner());
        m.entry(id.to_string()).or_default().clone()
    }

    fn is_dir_url(&self, url: &str) -> bool {
        if is_hf_directory(url) {
            return true;
        }
        let host = url
            .split_once("://")
            .map(|(_, r)| r.split('/').next().unwrap_or(""))
            .unwrap_or("");
        !url.contains("/resolve/") && self.cfg.extra_dir_hosts.iter().any(|h| h == host)
    }

    /// 可用（非 HF 目录型）下载源。
    fn sources(&self, e: &ModelEntry) -> Vec<Source> {
        self.manifest
            .sources(e)
            .into_iter()
            .filter(|s| !self.is_dir_url(&s.url))
            .collect()
    }

    /// 压缩包型或仓库目录型（落盘为 `install_dir/<dir_name>` 目录）。
    fn is_dir_model(&self, e: &ModelEntry) -> bool {
        match self.remote_name(e) {
            Some(n) => Self::is_archive(&n),
            None => !self.dir_sources(e).is_empty(),
        }
    }

    /// HF 仓库目录型下载源（多文件，如 Qwen3-TTS）。
    fn dir_sources(&self, e: &ModelEntry) -> Vec<Source> {
        self.manifest
            .sources(e)
            .into_iter()
            .filter(|s| self.is_dir_url(&s.url))
            .collect()
    }

    /// 卸载一个模型：删除落盘的文件/目录、安装标记与残留的下载暂存；本来就没有也算成功。
    /// 目录型（压缩包/仓库）的目录名取 [`ModelEntry::dir_name`]，含路径分隔或 `..` 的清单名拒绝执行。
    pub fn uninstall(&self, id: &str) -> Result<(), ModelError> {
        let e = self.manifest.get(id)?;
        let target = match self.remote_name(e) {
            Some(n) if !Self::is_archive(&n) => n,
            _ => e.dir_name().to_string(),
        };
        if target.is_empty() || target == "." || target == ".." || target.contains(['/', '\\']) {
            return Err(ModelError::Manifest(format!("{id} 的落盘名不安全")));
        }
        let p = self.cfg.install_dir.join(&target);
        match std::fs::symlink_metadata(&p) {
            Ok(md) if md.is_dir() => std::fs::remove_dir_all(&p)?,
            Ok(_) => std::fs::remove_file(&p)?,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err.into()),
        }
        let _ = std::fs::remove_file(self.marker(id));
        self.clear_partial(id);
        let partial = self.cfg.install_dir.join(".partial");
        let _ = std::fs::remove_dir_all(partial.join(format!("{id}.stage")));
        let _ = std::fs::remove_dir_all(partial.join(format!("{id}.dirpart")));
        Ok(())
    }

    /// 写安装标记：调用方（app 层）已自行确认磁盘上的文件完好（例如随包复制并校验过）时调用，
    /// 让 [`Self::state`] 把它视为已安装，之后 `ensure` 直接跳过。
    pub fn mark_installed(&self, id: &str) -> Result<(), ModelError> {
        let e = self.manifest.get(id)?;
        let m = self.marker(id);
        if let Some(dir) = m.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&m, e.sha256.clone().unwrap_or_default())?;
        Ok(())
    }

    fn partial_src(&self, id: &str) -> PathBuf {
        self.cfg
            .install_dir
            .join(".partial")
            .join(format!("{id}.part.src"))
    }

    fn clear_partial(&self, id: &str) {
        let _ = std::fs::remove_file(self.partial(id));
        let _ = std::fs::remove_file(self.partial_src(id));
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    fn marker(&self, id: &str) -> PathBuf {
        self.cfg.install_dir.join(".installed").join(id)
    }

    fn partial(&self, id: &str) -> PathBuf {
        self.cfg
            .install_dir
            .join(".partial")
            .join(format!("{id}.part"))
    }

    /// 首个可用源的文件名；用来判断是否压缩包及单文件名。
    fn remote_name(&self, e: &ModelEntry) -> Option<String> {
        self.sources(e)
            .first()
            .map(|s| url_filename(&s.url))
            .filter(|n| !n.is_empty())
    }

    fn is_archive(name: &str) -> bool {
        name.ends_with(".tar.bz2")
    }

    /// 模型落盘路径：单文件为文件路径；压缩包为安装目录（内含解压出的顶层目录）。
    pub fn model_path(&self, id: &str) -> Result<PathBuf, ModelError> {
        let e = self.manifest.get(id)?;
        match self.remote_name(e) {
            Some(n) if !Self::is_archive(&n) => Ok(self.cfg.install_dir.join(n)),
            None if !self.dir_sources(e).is_empty() => Ok(self.cfg.install_dir.join(e.dir_name())),
            _ => Ok(self.cfg.install_dir.clone()),
        }
    }

    /// 廉价状态：有安装标记且（单文件）文件在。
    pub fn state(&self, id: &str) -> Result<ModelState, ModelError> {
        let e = self.manifest.get(id)?;
        if !self.marker(id).exists() {
            return Ok(ModelState::Missing);
        }
        match self.remote_name(e) {
            Some(n) if !Self::is_archive(&n) => {
                if !self.cfg.install_dir.join(n).exists() {
                    return Ok(ModelState::Missing);
                }
            }
            // 压缩包型与仓库型：标记在但解压目录被删/缺标志性文件，同样视为缺失（会重新安装）。
            Some(_) | None if self.is_dir_model(e) => {
                if !e.dir_complete(&self.cfg.install_dir.join(e.dir_name())) {
                    return Ok(ModelState::Missing);
                }
            }
            Some(_) | None => {}
        }
        Ok(ModelState::Ready)
    }

    /// 完整检查：单文件重算 sha256，不符则清除并报 Corrupt。
    ///
    /// 压缩包只在下载期校验 sha256（解压后无法复核）；这里仅复核安装标记
    /// 内记录的 sha 与清单一致，不一致视为 Corrupt（需重新安装）。
    pub async fn check(&self, id: &str) -> Result<ModelState, ModelError> {
        if self.state(id)? != ModelState::Ready {
            return Ok(ModelState::Missing);
        }
        let e = self.manifest.get(id)?;
        let (Some(name), Some(sha)) = (self.remote_name(e), e.sha256.clone()) else {
            return Ok(ModelState::Ready);
        };
        if Self::is_archive(&name) {
            let recorded = std::fs::read_to_string(self.marker(id)).unwrap_or_default();
            if recorded.trim().eq_ignore_ascii_case(sha.trim()) {
                return Ok(ModelState::Ready);
            }
            let _ = std::fs::remove_file(self.marker(id));
            return Ok(ModelState::Corrupt);
        }
        let path = self.cfg.install_dir.join(name);
        let id_s = id.to_string();
        let r = tokio::task::spawn_blocking(move || verify_file(&path, &id_s, Some(&sha)))
            .await
            .map_err(|e| ModelError::Download(e.to_string()))?;
        match r {
            Ok(()) => Ok(ModelState::Ready),
            Err(ModelError::HashMismatch { .. }) => {
                let _ = std::fs::remove_file(self.marker(id));
                Ok(ModelState::Corrupt)
            }
            Err(e) => Err(e),
        }
    }

    /// 确保模型已安装；已就绪直接返回路径。同一模型并发调用会串行。
    pub async fn ensure(
        &self,
        id: &str,
        cancel: &CancellationToken,
        on_progress: &(dyn Fn(DownloadProgress) + Send + Sync),
    ) -> Result<PathBuf, ModelError> {
        self.ensure_opts(id, cancel, on_progress, &EnsureOpts::default())
            .await
    }

    /// 同 [`Self::ensure`]，可指定换镜像与“当前源”回调。
    pub async fn ensure_opts(
        &self,
        id: &str,
        cancel: &CancellationToken,
        on_progress: &(dyn Fn(DownloadProgress) + Send + Sync),
        opts: &EnsureOpts<'_>,
    ) -> Result<PathBuf, ModelError> {
        let lock = self.lock_for(id);
        let _g = lock.lock().await;
        self.ensure_locked(id, cancel, on_progress, opts).await
    }

    async fn ensure_locked(
        &self,
        id: &str,
        cancel: &CancellationToken,
        on_progress: &(dyn Fn(DownloadProgress) + Send + Sync),
        opts: &EnsureOpts<'_>,
    ) -> Result<PathBuf, ModelError> {
        let e = self.manifest.get(id)?.clone();
        if self.state(id)? == ModelState::Ready {
            return self.model_path(id);
        }
        if !e.arch_ok(&self.cfg.arch) {
            return Err(ModelError::Download(format!(
                "{} 需要 {:?} 架构",
                id, e.requires_arch
            )));
        }
        if e.sha256.is_none() && !self.cfg.allow_missing_sha {
            return Err(ModelError::Download(format!(
                "{id} 清单缺少 sha256，拒绝安装"
            )));
        }
        let mut sources = self.sources(&e);
        if sources.is_empty() {
            let dirs = self.dir_sources(&e);
            if !dirs.is_empty() {
                return self.ensure_dir(&e, dirs, cancel, on_progress, opts).await;
            }
            return Err(ModelError::BundledOnly(id.to_string()));
        }
        let n = sources.len();
        sources.rotate_left(opts.rotate % n);
        let name = self
            .remote_name(&e)
            .ok_or_else(|| ModelError::UnsupportedSource(id.to_string()))?;
        let archive = Self::is_archive(&name);

        if let Some(size) = e.size_bytes {
            // 压缩包型按 size×3 预留（下载包 + 解压）；向导侧 `capability::wizard_steps::plan_download` 用
            // “下载量×1.2 + 1GiB”做粗预检，两套口径互不派生，均待真机标定（P3-v1-03-7），改一处须同看另一处。
            let needed = if archive {
                size.saturating_mul(3)
            } else {
                size
            };
            std::fs::create_dir_all(&self.cfg.install_dir)?;
            // 续传：已下载的 partial 不再占新空间。
            let have = std::fs::metadata(self.partial(id)).map_or(0, |m| m.len());
            let needed = needed.saturating_sub(have);
            let avail = self.disk.available_bytes(&self.cfg.install_dir);
            if avail < needed {
                return Err(ModelError::DiskFull {
                    needed,
                    available: avail,
                    path: self.cfg.install_dir.clone(),
                });
            }
        }

        let partial = self.partial(id);
        let mut errors: Vec<String> = Vec::new();
        let mut hash_err: Option<ModelError> = None;
        let mut done = false;
        for src in &sources {
            if let Some(cb) = opts.on_source {
                cb(&src.mirror);
            }
            // partial 只能由同一源续传；来源不明或切换镜像一律清除。
            let tag = std::fs::read_to_string(self.partial_src(id)).unwrap_or_default();
            if tag != src.url {
                self.clear_partial(id);
            }
            if let Some(dir) = partial.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(self.partial_src(id), &src.url)?;
            match download_to(
                &self.client,
                &src.url,
                &partial,
                e.size_bytes,
                &self.cfg.download,
                cancel,
                on_progress,
            )
            .await
            {
                Ok(DownloadOutcome::Cancelled) => return Err(ModelError::Cancelled),
                Ok(DownloadOutcome::Completed) => {
                    let (p, id_s, sha) = (partial.clone(), id.to_string(), e.sha256.clone());
                    let v =
                        tokio::task::spawn_blocking(move || verify_file(&p, &id_s, sha.as_deref()))
                            .await
                            .map_err(|e| ModelError::Download(e.to_string()))?;
                    match v {
                        Ok(()) => {
                            done = true;
                            break;
                        }
                        Err(he @ ModelError::HashMismatch { .. }) => {
                            self.clear_partial(id); // 不依赖 verify_file 的删除
                            errors.push(format!("{}: 校验失败", src.mirror));
                            hash_err = Some(he);
                        }
                        Err(other) => {
                            self.clear_partial(id);
                            errors.push(format!("{}: {other}", src.mirror));
                        }
                    }
                }
                Err(err) => errors.push(format!("{}: {err}", src.mirror)),
            }
        }
        if !done {
            // 全是“校验失败”才返回校验错误（可能被篡改）；校验失败与网络错误混杂时返回聚合错误，
            // 否则用户分不清是镜像内容有问题还是网络不通（P3-v1-03-1）。
            let only_hash = hash_err.is_some() && errors.iter().all(|m| m.ends_with("校验失败"));
            return Err(match hash_err {
                Some(he) if only_hash => he,
                _ => ModelError::AllSourcesFailed(errors.join("; ")),
            });
        }

        std::fs::create_dir_all(&self.cfg.install_dir)?;
        if archive {
            let tmp = self.cfg.install_dir.join(".tmp").join(format!(
                "{id}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0)
            ));
            let (a, t, max) = (partial.clone(), tmp.clone(), self.cfg.max_extract_bytes);
            let dest = self.cfg.install_dir.clone();
            let r = tokio::task::spawn_blocking(move || {
                extract_tar_bz2(&a, &t, max)?;
                install_entries(&t, &dest)
            })
            .await
            .map_err(|e| ModelError::Extract(e.to_string()))
            .and_then(|r| r);
            let _ = std::fs::remove_dir_all(&tmp);
            if let Err(err) = r {
                self.clear_partial(id); // 坏包不留，避免重复失败
                return Err(err);
            }
            self.clear_partial(id);
        } else {
            std::fs::rename(&partial, self.cfg.install_dir.join(&name))?;
            let _ = std::fs::remove_file(self.partial_src(id));
        }
        let m = self.marker(id);
        if let Some(dir) = m.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&m, e.sha256.unwrap_or_default())?;
        self.model_path(id)
    }

    /// 修复：缺失/损坏则清除残留后重新下载；健康则不动。与 ensure 共用按模型 id 的锁。
    pub async fn repair(
        &self,
        id: &str,
        cancel: &CancellationToken,
        on_progress: &(dyn Fn(DownloadProgress) + Send + Sync),
    ) -> Result<PathBuf, ModelError> {
        let lock = self.lock_for(id);
        let _g = lock.lock().await;
        if self.check(id).await? == ModelState::Ready {
            return self.model_path(id);
        }
        let e = self.manifest.get(id)?;
        if let Some(n) = self.remote_name(e) {
            if !Self::is_archive(&n) {
                let _ = std::fs::remove_file(self.cfg.install_dir.join(n));
            }
        } else if !self.dir_sources(e).is_empty() {
            let _ = std::fs::remove_dir_all(self.cfg.install_dir.join(e.dir_name()));
        }
        let _ = std::fs::remove_file(self.marker(id));
        self.clear_partial(id);
        self.ensure_locked(id, cancel, on_progress, &EnsureOpts::default())
            .await
    }

    /// HF 仓库目录型模型：列目录 → 逐文件续传下载并校验（有 lfs sha256 的校验哈希，其余校验大小）→
    /// 全部就绪后整体改名为安装目录下的 `<dir_name>`。已校验完的文件留在暂存目录，中断后重试不重下。
    async fn ensure_dir(
        &self,
        e: &ModelEntry,
        mut sources: Vec<Source>,
        cancel: &CancellationToken,
        on_progress: &(dyn Fn(DownloadProgress) + Send + Sync),
        opts: &EnsureOpts<'_>,
    ) -> Result<PathBuf, ModelError> {
        let n = sources.len();
        sources.rotate_left(opts.rotate % n);
        let mut errors: Vec<String> = Vec::new();
        for src in &sources {
            if let Some(cb) = opts.on_source {
                cb(&src.mirror);
            }
            match self.fetch_dir(e, &src.url, cancel, on_progress).await {
                Ok(()) => {
                    self.mark_installed(&e.id)?;
                    return self.model_path(&e.id);
                }
                Err(
                    err @ (ModelError::Cancelled
                    | ModelError::DiskFull { .. }
                    | ModelError::HashMismatch { .. }),
                ) => return Err(err),
                Err(err) => errors.push(format!("{}: {err}", src.mirror)),
            }
        }
        Err(ModelError::AllSourcesFailed(errors.join("; ")))
    }

    async fn fetch_dir(
        &self,
        e: &ModelEntry,
        url: &str,
        cancel: &CancellationToken,
        on_progress: &(dyn Fn(DownloadProgress) + Send + Sync),
    ) -> Result<(), ModelError> {
        let bad = |m: &str| ModelError::Download(m.to_string());
        let (origin, repo, rev) = parse_hf_repo(url).ok_or_else(|| bad("不是仓库地址"))?;
        let list_url = format!("{origin}/api/models/{repo}/tree/{rev}?recursive=true");
        let resp = tokio::select! {
            () = cancel.cancelled() => return Err(ModelError::Cancelled),
            r = tokio::time::timeout(
                self.cfg.download.stall_timeout,
                self.client.get(&list_url).send(),
            ) => r.map_err(|_| bad("取文件列表超时"))?.map_err(|e| ModelError::Download(e.to_string()))?,
        };
        if !resp.status().is_success() {
            return Err(ModelError::Download(format!(
                "取文件列表失败（HTTP {}）",
                resp.status().as_u16()
            )));
        }
        let body = tokio::select! {
            () = cancel.cancelled() => return Err(ModelError::Cancelled),
            r = tokio::time::timeout(self.cfg.download.stall_timeout, resp.bytes()) =>
                r.map_err(|_| bad("取文件列表超时"))?.map_err(|e| ModelError::Download(e.to_string()))?,
        };
        let entries: Vec<HfEntry> =
            serde_json::from_slice(&body).map_err(|_| bad("文件列表格式不对"))?;
        let files: Vec<(String, u64, Option<String>)> = entries
            .into_iter()
            .filter(|f| f.kind == "file")
            .map(|f| {
                let oid = f.lfs.map(|l| l.oid);
                (f.path, f.size.unwrap_or(0), oid)
            })
            .collect();
        if files.is_empty() || files.iter().any(|(p, _, _)| !safe_rel_path(p)) {
            return Err(bad("文件列表为空或含不安全路径"));
        }
        let total: u64 = files.iter().map(|(_, s, _)| *s).sum();
        std::fs::create_dir_all(&self.cfg.install_dir)?;
        let avail = self.disk.available_bytes(&self.cfg.install_dir);
        if avail < total {
            return Err(ModelError::DiskFull {
                needed: total,
                available: avail,
                path: self.cfg.install_dir.clone(),
            });
        }
        let stage = self
            .cfg
            .install_dir
            .join(".partial")
            .join(format!("{}.stage", e.id));
        let parts = self
            .cfg
            .install_dir
            .join(".partial")
            .join(format!("{}.dirpart", e.id));
        std::fs::create_dir_all(&stage)?;
        std::fs::create_dir_all(&parts)?;
        let mut done_before: u64 = 0;
        for (path, size, oid) in &files {
            let dest = stage.join(path);
            if std::fs::metadata(&dest).is_ok_and(|m| m.len() == *size) {
                done_before += size; // 上次已下载并校验过
                continue;
            }
            let part = parts.join(format!("{}.part", path.replace('/', "%2F")));
            let enc = path
                .split('/')
                .map(|s| percent_encoding::utf8_percent_encode(s, PATH_SEG).to_string())
                .collect::<Vec<_>>()
                .join("/");
            let file_url = format!("{origin}/{repo}/resolve/{rev}/{enc}");
            let base = done_before;
            let progress = |p: DownloadProgress| {
                on_progress(DownloadProgress {
                    downloaded: base + p.downloaded,
                    total: Some(total),
                    bytes_per_sec: p.bytes_per_sec,
                });
            };
            match download_to(
                &self.client,
                &file_url,
                &part,
                Some(*size),
                &self.cfg.download,
                cancel,
                &progress,
            )
            .await?
            {
                DownloadOutcome::Cancelled => return Err(ModelError::Cancelled),
                DownloadOutcome::Completed => {}
            }
            let actual = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
            if actual != *size {
                let _ = std::fs::remove_file(&part);
                return Err(ModelError::Download(format!("文件大小不符: {path}")));
            }
            if let Some(oid) = oid.clone() {
                let (p, id_s) = (part.clone(), e.id.clone());
                tokio::task::spawn_blocking(move || verify_file(&p, &id_s, Some(&oid)))
                    .await
                    .map_err(|e| ModelError::Download(e.to_string()))??;
            }
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::rename(&part, &dest)?;
            done_before += size;
        }
        let final_dir = self.cfg.install_dir.join(e.dir_name());
        if final_dir.exists() {
            std::fs::remove_dir_all(&final_dir)?;
        }
        std::fs::rename(&stage, &final_dir)?;
        let _ = std::fs::remove_dir_all(&parts);
        Ok(())
    }
}

/// 把临时目录的顶层条目逐个 rename 到安装目录（同一文件系统，已存在则先替换）。
fn install_entries(tmp: &Path, dest: &Path) -> Result<(), ModelError> {
    std::fs::create_dir_all(dest)?;
    for ent in std::fs::read_dir(tmp)? {
        let ent = ent?;
        let target = dest.join(ent.file_name());
        if let Ok(md) = std::fs::symlink_metadata(&target) {
            if md.is_dir() {
                std::fs::remove_dir_all(&target)?;
            } else {
                std::fs::remove_file(&target)?;
            }
        }
        std::fs::rename(ent.path(), &target)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
