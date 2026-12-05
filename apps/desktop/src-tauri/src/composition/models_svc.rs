//! 模型供给（C6，波 5 P1）：把 `ptt-models` 的 `ModelStore` 装配进 app，统一回答“某个模型现在在哪、怎么备齐”。
//!
//! 备齐一个模型的顺序（`supply_one`）：
//! 0. 注入了 `ModelRoots` 且该 id 是推荐包成员：只从 `<Resources>/models` 就地廉价校验（不哈希）；
//!    就绪直接完成，缺失/损坏只给“重新安装应用”（不复制、不下载、不写 `.part`）。
//!    `PackBroken`（标记在但资源不可读）时所有模型都直接失败给重装提示。
//! 1. 数据目录里已有且校验通过（单文件重算 sha256；目录型确认非空）→ 跳过，只补安装标记（重装/升级不重复下载）；
//! 2. 旧的最小包测试路径（构造时未注入 roots）：资源目录 `<Resources>/models/` 里有同名文件/目录 → 复制到数据目录
//!    （单文件复制后校验 sha256）；同一卷上先做零成本克隆（macOS 上 `std::fs::copy` 走 `fclonefileat`，不支持时 std
//!    内部回落普通复制）；克隆/复制因磁盘不足或无权限失败 → 直接报“随包复制失败”（不再静默退到下载）；
//!    随包内容本身缺失/不符才退到下载。
//! 3. 否则按清单镜像顺序下载（`ModelStore::ensure_opts`：续传、sha256/大小校验、解压、HF 仓库目录逐文件）。
//!
//! 约定：资源目录里的 `models/` 与模型根目录同构（单文件放文件，压缩包/仓库型放**已解压**的目录，目录名 =
//! `ModelEntry::dir_name`）。目录型没有可复核的哈希（清单的 sha256 是压缩包的），只确认复制完整、非空（登记为后续评估）。
//!
//! 并发：同一时刻只跑一个供给任务（`serial` 锁），任务间按提交顺序排队；`cancel_all` 取消当前与排队中的全部。
//! 日志只记模型 id 与错误码，不含路径/文本。

use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use ptt_models::roots::{ModelRoots, Pack};
use ptt_models::store::DiskSpace;
use ptt_models::verify::verify_file;
use ptt_models::{
    DownloadProgress, EnsureOpts, Manifest, ModelEntry, ModelError, ModelState, ModelStore,
    StoreConfig,
};
use tokio_util::sync::CancellationToken;

use crate::ipc_models::{artifact, probe_model, ModelStatusDto};

/// 完整包里模型所在的资源子目录（与 `ptt_models::roots` 同一约定）。
pub const BUNDLE_SUBDIR: &str = ptt_models::roots::BUNDLE_SUBDIR;
/// 同一个任务两次进度通知的最小间隔。
const NOTIFY_EVERY: Duration = Duration::from_millis(200);
/// 复制缓冲。
const COPY_BUF: usize = 1 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Queued,
    Copying,
    Running,
    Verifying,
    Done,
    Failed,
    Cancelled,
}

impl Phase {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Copying => "copying",
            Self::Running => "running",
            Self::Verifying => "verifying",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    /// 还在排队/进行中（不能重复提交）。
    pub const fn active(self) -> bool {
        matches!(
            self,
            Self::Queued | Self::Copying | Self::Running | Self::Verifying
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailKind {
    Download,
    Hash,
    DiskFull,
    /// 随包资源缺失/损坏或整包不可读：只给“重新安装应用”，重试/换镜像没有意义。
    Reinstall,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub kind: FailKind,
    /// 磁盘不足时还差多少字节。
    pub short_bytes: Option<u64>,
    /// 白话：出了什么事 + 下一步。
    pub message: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct JobSnap {
    pub phase: Phase,
    pub done: u64,
    pub total: u64,
    /// 当前镜像的白话名；复制/未开始为空。
    pub mirror: String,
    /// 正在处理的文件/目录名（清单里的落盘名）。
    pub file: String,
    pub failure: Option<Failure>,
}

/// 进度通知出口：`(模型 id, 当前快照)`。
pub type Notify = Arc<dyn Fn(&str, &JobSnap) + Send + Sync>;

/// 一条可回收的用户旧副本（推荐包成员在用户根留下的同 artifact 文件/目录）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftoverCopy {
    pub id: String,
    pub bytes: u64,
}

/// 删除旧副本的失败原因：不是当前列出的旧副本，或实际删除失败。
#[derive(Debug)]
pub enum LeftoverDeleteError {
    NotLeftover,
    Delete(ModelError),
}

/// 数据来源（界面显示用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// 已在数据目录。
    Installed,
    /// 随包资源里有，可直接复制。
    Bundled,
    /// 需要下载。
    Download,
}

pub struct ModelSupply {
    manifest: Manifest,
    install_dir: PathBuf,
    arch: String,
    disk: Arc<dyn DiskSpace>,
    /// 注入的包根；`None` = 旧的最小包测试路径（`install_dir` + 可选 `set_bundle_dir` 复制）。
    roots: Option<ModelRoots>,
    bundle_dir: Mutex<Option<PathBuf>>,
    store: Mutex<Option<Arc<ModelStore>>>,
    jobs: Mutex<BTreeMap<String, JobSnap>>,
    /// 每个模型“换镜像”的累计次数（源列表循环左移的位数）。
    rotate: Mutex<HashMap<String, usize>>,
    cancel: Mutex<CancellationToken>,
    serial: tokio::sync::Mutex<()>,
    /// 当前这一批备齐任务的计数（N-280：状态胶囊/托盘“准备中 done/total”）：批内总数与已到终态数。
    batch: Mutex<Batch>,
    /// 批计数变化钩子（生产 = 触发 `tray_state` 合并发布）。
    batch_hook: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

#[derive(Default)]
struct Batch {
    ids: std::collections::BTreeSet<String>,
    finished: std::collections::BTreeSet<String>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 真实磁盘剩余空间（`DiskSpace` 的 sysinfo 实现；查不到时按“不限”处理，由实际写入失败兜底）。
pub struct SysDisk;

impl DiskSpace for SysDisk {
    fn available_bytes(&self, path: &Path) -> u64 {
        use ptt_capability::wizard_steps::DiskProbe;
        super::process::SysDiskProbe {
            dir: path.to_path_buf(),
        }
        .free_bytes()
        .unwrap_or(u64::MAX)
    }
}

/// 内嵌清单是否解析失败（安装包损坏）。供缺项横幅提示“请重新安装”（X-15）。
pub fn manifest_broken_of(json: &str) -> bool {
    Manifest::parse(json).is_err()
}

/// 构造本进程用的供给服务：清单内嵌，安装目录 = 注入的 [`ModelRoots`] 解析结果
/// （与旁听/TTS/自测读模型同一处）。推荐包成员就地读 `bundled_root`，不复制。
pub fn for_roots(roots: &ModelRoots) -> ModelSupply {
    let manifest = Manifest::parse(crate::ipc_models::MANIFEST_JSON).unwrap_or_else(|_| {
        tracing::error!(target: "ptt::app", "embedded models manifest invalid");
        Manifest::empty()
    });
    let mut s = ModelSupply::new(
        manifest,
        roots.resolve().to_path_buf(),
        std::env::consts::ARCH,
        Arc::new(SysDisk),
    );
    s.roots = Some(roots.clone());
    s
}

/// 镜像键 → 白话名。
pub fn mirror_label(key: &str) -> String {
    match key {
        "modelscope" => "国内镜像（魔搭）".into(),
        "internal" => "内部镜像".into(),
        "hf_mirror" => "国内镜像（HF-Mirror）".into(),
        "huggingface" => "HuggingFace".into(),
        "github" => "GitHub".into(),
        "official" => "官方站点".into(),
        other => other.into(),
    }
}

/// 字节数的白话（约 1.2 GB / 35 MB）。
pub fn human_bytes(b: u64) -> String {
    #[allow(clippy::cast_precision_loss)]
    let f = b as f64;
    if f >= 1e9 {
        format!("{:.1} GB", f / 1e9)
    } else {
        format!("{:.0} MB", (f / 1e6).max(1.0))
    }
}

/// 下载/复制失败 → 白话失败信息；取消不算失败（`None`）。
pub fn failure_of(err: &ModelError) -> Option<Failure> {
    Some(match err {
        ModelError::Cancelled => return None,
        ModelError::DiskFull {
            needed, available, ..
        } => {
            let short = needed.saturating_sub(*available);
            Failure {
                kind: FailKind::DiskFull,
                short_bytes: Some(short),
                message: format!(
                    "磁盘空间不够，还差约 {}。请清理磁盘后点“重试”。",
                    human_bytes(short)
                ),
            }
        }
        ModelError::HashMismatch { .. } => Failure {
            kind: FailKind::Hash,
            short_bytes: None,
            message: "下载的文件没通过校验（可能是网络中途出错）。请点“换镜像”或“重试”。".into(),
        },
        ModelError::BundledOnly(_) => Failure {
            kind: FailKind::Download,
            short_bytes: None,
            message: "这个模型没有可用的下载源，请重新安装完整版应用。".into(),
        },
        // 写入中途磁盘被占满（预检可用空间之后）：必须显示“空间不足”，不能落成普通下载失败。
        ModelError::Io(e) if e.raw_os_error() == Some(28) => Failure {
            kind: FailKind::DiskFull,
            short_bytes: None,
            message: "空间不足 · 已下载的部分会保留，请清理磁盘后点“重试”。".into(),
        },
        ModelError::Extract(_) | ModelError::Io(_) => Failure {
            kind: FailKind::Download,
            short_bytes: None,
            message: "文件没能保存好，请检查磁盘空间和权限后点“重试”。".into(),
        },
        _ => Failure {
            kind: FailKind::Download,
            short_bytes: None,
            message: "下载没成功，可能是网络不通或这个下载站点暂时不可用。请检查网络后点“重试”，或点“换镜像”。"
                .into(),
        },
    })
}

/// 随包模型缺失/损坏或整包资源读不出来：只给“重新安装应用”，不写、不下载。
fn reinstall_failure() -> Failure {
    Failure {
        kind: FailKind::Reinstall,
        short_bytes: None,
        message: "随包模型缺失或损坏，请重新安装应用。".into(),
    }
}
/// ENOSPC 发生在写入中途：`failure_of` 没有剩余字节，用任务的 done/total 补齐。
fn with_remaining(mut failure: Option<Failure>, done: u64, total: u64) -> Option<Failure> {
    if let Some(f) = failure.as_mut() {
        if f.kind == FailKind::DiskFull && f.short_bytes.is_none() {
            let short = total.saturating_sub(done);
            if short > 0 {
                f.short_bytes = Some(short);
                f.message = format!(
                    "空间不足 · 还差约 {}。已下载的部分会保留，请清理磁盘后点“重试”。",
                    human_bytes(short)
                );
            }
        }
    }
    failure
}

/// 随包复制里“再下载也没用、必须直接告诉用户”的失败（磁盘不足/无写入权限）。
/// 返回 `None` 的（随包文件缺失、哈希不符等）仍按旧逻辑退到下载。
fn bundle_failure_of(err: &ModelError) -> Option<Failure> {
    match err {
        ModelError::DiskFull {
            needed, available, ..
        } => {
            let short = needed.saturating_sub(*available);
            Some(Failure {
                kind: FailKind::DiskFull,
                short_bytes: Some(short),
                message: format!(
                    "磁盘空间不够，随包模型复制失败（不是网络问题），还差约 {}。请清理磁盘后点“重试”。",
                    human_bytes(short)
                ),
            })
        }
        // ENOSPC：写入过程中磁盘被占满（预检可用空间之后）。
        ModelError::Io(e) if e.raw_os_error() == Some(28) => Some(Failure {
            kind: FailKind::DiskFull,
            short_bytes: None,
            message: "磁盘空间不够，随包模型复制失败（不是网络问题）。请清理磁盘后点“重试”。".into(),
        }),
        ModelError::Io(e) if e.kind() == std::io::ErrorKind::PermissionDenied => Some(Failure {
            kind: FailKind::Download,
            short_bytes: None,
            message: "随包模型复制失败：应用没有写入模型目录的权限（不是网络问题）。请检查 ~/Library/Application Support 的权限后点“重试”。"
                .into(),
        }),
        _ => None,
    }
}

/// 目录内所有普通文件大小之和；目录不存在/读失败按 0 计（暂停态只是展示）。
/// artifact 落盘名能否安全拼进模型根：必须是单层名字，不能是 `.`/`..` 或带路径分隔符。
pub(crate) fn safe_artifact_name(name: &str) -> bool {
    !name.is_empty() && !name.contains(['/', '\\']) && name != ".." && name != "."
}

fn dir_bytes(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => dir_bytes(&e.path()),
            Ok(t) if t.is_file() => e.metadata().map_or(0, |m| m.len()),
            _ => 0,
        })
        .sum()
}

impl ModelSupply {
    pub fn new(
        manifest: Manifest,
        install_dir: PathBuf,
        arch: impl Into<String>,
        disk: Arc<dyn DiskSpace>,
    ) -> Self {
        Self {
            manifest,
            install_dir,
            arch: arch.into(),
            disk,
            roots: None,
            bundle_dir: Mutex::new(None),
            store: Mutex::new(None),
            jobs: Mutex::new(BTreeMap::new()),
            rotate: Mutex::new(HashMap::new()),
            cancel: Mutex::new(CancellationToken::new()),
            serial: tokio::sync::Mutex::new(()),
            batch: Mutex::new(Batch::default()),
            batch_hook: Mutex::new(None),
        }
    }

    /// 绑定批计数变化钩子（N-280）。
    pub fn set_batch_hook(&self, f: Arc<dyn Fn() + Send + Sync>) {
        *lock(&self.batch_hook) = Some(f);
    }

    fn batch_changed(&self) {
        let f = lock(&self.batch_hook).clone();
        if let Some(f) = f {
            f();
        }
    }

    /// 模型准备进度 `{done,total}`（N-280）：有排队/进行中的备齐任务时 = 当前这一批里已到终态数 / 批内总数；否则 `None`。
    pub fn prepare_progress(&self) -> Option<crate::quick::PrepareProgress> {
        if !self.any_active() {
            return None;
        }
        let b = lock(&self.batch);
        let total = u32::try_from(b.ids.len()).unwrap_or(u32::MAX);
        let done = u32::try_from(b.finished.intersection(&b.ids).count()).unwrap_or(u32::MAX);
        (total > 0).then_some(crate::quick::PrepareProgress { done, total })
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    pub fn install_dir(&self) -> &Path {
        &self.install_dir
    }

    pub fn arch(&self) -> &str {
        &self.arch
    }

    /// 设置完整包的资源目录（`<Resources>/models`）；轻量包没有该目录时不设或目录不存在均可。
    pub fn set_bundle_dir(&self, dir: PathBuf) {
        *lock(&self.bundle_dir) = Some(dir);
    }

    fn store(&self) -> Result<Arc<ModelStore>, ModelError> {
        let mut g = lock(&self.store);
        if let Some(s) = g.as_ref() {
            return Ok(Arc::clone(s));
        }
        let mut cfg = StoreConfig::new(self.install_dir.clone(), self.arch.clone());
        // 开发期清单 sha256 为 null 的条目放行（发布构建拒绝，spec/models-manifest.json 的 _note）。
        cfg.allow_missing_sha = cfg!(debug_assertions);
        let s = Arc::new(ModelStore::new(
            self.manifest.clone(),
            cfg,
            Arc::clone(&self.disk),
        )?);
        *g = Some(Arc::clone(&s));
        Ok(s)
    }

    /// 去重并保持顺序（同一模型可能被多个入口同时点名）。
    pub fn expand_ids(ids: &[String]) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for id in ids {
            if !out.contains(id) {
                out.push(id.clone());
            }
        }
        out
    }

    /// 指定计划在本机可运行的成员 id；按档位过滤（`tier` 未知则取所有档位的并集），按架构过滤，不含驱动。
    pub fn plan_ids(
        &self,
        selection: &ptt_models::PlanSelection,
        tier: Option<&str>,
    ) -> Vec<String> {
        ptt_models::runnable_ids(&self.manifest, selection, tier, &self.arch).unwrap_or_else(|e| {
            tracing::error!(target: "ptt::app", err = %e, "model plan invalid");
            Vec::new()
        })
    }

    // ───────────── 状态 ─────────────

    pub fn jobs(&self) -> BTreeMap<String, JobSnap> {
        lock(&self.jobs).clone()
    }

    pub fn job(&self, id: &str) -> Option<JobSnap> {
        lock(&self.jobs).get(id).cloned()
    }

    fn bundle_path(&self, e: &ModelEntry) -> Option<PathBuf> {
        // 注入了 `ModelRoots` 时随包成员只走就地读（`supply_one` 的 sealed 分支）；
        // 非成员不得因为 `<Resources>/models` 里恰好有同名文件而变成 bundled。
        if self.roots.is_some() {
            return None;
        }
        let root = lock(&self.bundle_dir).clone()?;
        let (name, _) = artifact(&self.manifest, e);
        if !safe_artifact_name(&name) {
            return None;
        }
        let p = root.join(name);
        let has = if p.is_dir() {
            e.dir_complete(&p)
        } else {
            p.is_file()
        };
        has.then_some(p)
    }

    /// 界面“来源”：随包成员恒为 bundled（文件缺失/损坏不改来源）；其余按已装/可复制/需下载。
    pub fn source_of(&self, e: &ModelEntry, status: ModelStatusDto) -> Source {
        if self.sealed(&e.id) {
            return Source::Bundled;
        }
        if status == ModelStatusDto::Ready {
            Source::Installed
        } else if self.bundle_path(e).is_some() {
            Source::Bundled
        } else {
            Source::Download
        }
    }

    /// 注入推荐包时，该 id 是否只读取自 `bundled_root`。
    fn sealed(&self, id: &str) -> bool {
        self.roots
            .as_ref()
            .is_some_and(|r| r.sealed_member(&self.manifest, id))
    }

    /// 该 id 的读取根；没有注入 roots 时就是 `install_dir`（旧行为）。
    fn read_root(&self, id: &str) -> &Path {
        self.roots.as_ref().map_or(self.install_dir.as_path(), |r| {
            r.resolve_member(&self.manifest, id)
        })
    }

    /// 该 id 可用的随包副本（注入 roots 时只看 `bundled_root` 的推荐成员）。
    fn bundled_artifact_path(&self, id: &str) -> Option<PathBuf> {
        let e = self.manifest.get(id).ok()?;
        let (name, is_file) = artifact(&self.manifest, e);
        if !safe_artifact_name(&name) {
            return None;
        }
        let p = if let Some(roots) = self.roots.as_ref() {
            if !roots.sealed_member(&self.manifest, id) {
                return None;
            }
            roots.bundled_root.as_deref()?.join(name)
        } else {
            lock(&self.bundle_dir).as_deref()?.join(name)
        };
        let has = if is_file {
            p.is_file()
        } else {
            e.dir_complete(&p)
        };
        has.then_some(p)
    }

    /// 该模型是否有可用的随包副本（duplicate 删除时组合保持不变）。
    pub fn bundled_available(&self, id: &str) -> bool {
        self.bundled_artifact_path(id).is_some()
    }

    /// 推荐包成员在用户根留下的、当前不再用于解析的旧副本。
    ///
    /// 只看 `ModelRoots` + 实际文件：随包 artifact 实际可用，且用户模型根里同 artifact 实际存在。
    /// 不读 `.installed` 标记，也不把 `.part` 当作副本。字节按实际文件/目录递归求和。
    pub fn leftover_copies(&self) -> Vec<LeftoverCopy> {
        let Some(roots) = self.roots.as_ref() else {
            return Vec::new();
        };
        self.manifest
            .models
            .iter()
            .filter(|e| roots.sealed_member(&self.manifest, &e.id))
            .filter(|e| self.bundled_artifact_path(&e.id).is_some())
            .filter_map(|e| {
                let (name, is_file) = artifact(&self.manifest, e);
                if !safe_artifact_name(&name) {
                    return None;
                }
                let p = self.install_dir.join(name);
                let md = std::fs::symlink_metadata(&p).ok()?;
                let bytes = if is_file {
                    md.is_file().then_some(md.len())?
                } else {
                    md.is_dir().then(|| dir_bytes(&p))?
                };
                Some(LeftoverCopy {
                    id: e.id.clone(),
                    bytes,
                })
            })
            .collect()
    }

    /// 删除一条当前列出的旧副本，返回释放字节；只落用户根，不改计划。
    ///
    /// 不在 `leftover_copies()` 里的 id 一律拒绝，避免把随包或计划内副本误删。
    pub fn delete_leftover(&self, id: &str) -> Result<u64, LeftoverDeleteError> {
        let copy = self
            .leftover_copies()
            .into_iter()
            .find(|l| l.id == id)
            .ok_or(LeftoverDeleteError::NotLeftover)?;
        self.uninstall(id).map_err(LeftoverDeleteError::Delete)?;
        Ok(copy.bytes)
    }

    /// 数据目录里是否有这个模型的用户副本（文件或目录存在即可，不要求校验通过）。
    pub fn user_copy_exists(&self, id: &str) -> bool {
        self.manifest.get(id).ok().is_some_and(|e| {
            let (name, _) = artifact(&self.manifest, e);
            !name.is_empty() && self.install_dir.join(name).exists()
        })
    }

    /// 已下载但未装好的暂存字节数（重启后没有 job 时界面据此显示暂停态）。
    /// 单文件是 `.partial/<id>.part`；目录型（压缩包/仓库）是 `.partial/<id>.stage`
    /// 里已校验的文件加上 `.partial/<id>.dirpart` 里下到一半的文件。
    pub fn partial_bytes(&self, id: &str) -> u64 {
        let partial = self.install_dir.join(".partial");
        let single = partial.join(format!("{id}.part"));
        if let Ok(m) = std::fs::metadata(&single) {
            return m.len();
        }
        [format!("{id}.stage"), format!("{id}.dirpart")]
            .iter()
            .map(|name| dir_bytes(&partial.join(name)))
            .sum()
    }

    /// 该模型是否有排队/进行中的备齐任务。
    pub fn is_busy(&self, id: &str) -> bool {
        self.job(id).is_some_and(|j| j.phase.active())
    }

    /// 是否有任何排队/进行中的备齐任务。
    pub fn any_active(&self) -> bool {
        lock(&self.jobs).values().any(|j| j.phase.active())
    }

    /// 删除一个已装模型（文件/目录 + 安装标记 + 暂存），并清掉它的任务记录。
    /// 与同一模型的备齐任务互斥（`ModelStore` 的按 id 锁）；仍在进行中的任务拒绝删除（调用方应先取消）。
    pub fn uninstall(&self, id: &str) -> Result<(), ModelError> {
        if self.is_busy(id) {
            return Err(ModelError::Download(format!("{id} 正在备齐，不能删除")));
        }
        self.store()?.uninstall(id)?;
        lock(&self.jobs).remove(id);
        Ok(())
    }

    // ───────────── 任务 ─────────────

    /// 取消当前与排队中的全部任务（下载保留 partial，下次续传）。
    pub fn cancel_all(&self) {
        let mut g = lock(&self.cancel);
        g.cancel();
        *g = CancellationToken::new();
    }

    fn update(&self, id: &str, f: impl FnOnce(&mut JobSnap)) -> JobSnap {
        let mut g = lock(&self.jobs);
        let j = g.entry(id.to_string()).or_insert_with(|| JobSnap {
            phase: Phase::Queued,
            done: 0,
            total: 0,
            mirror: String::new(),
            file: String::new(),
            failure: None,
        });
        f(j);
        j.clone()
    }

    fn finish(&self, id: &str, notify: &Notify, f: impl FnOnce(&mut JobSnap)) {
        let snap = self.update(id, f);
        if snap.phase == Phase::Done {
            lock(&self.jobs).remove(id);
        }
        if matches!(snap.phase, Phase::Done | Phase::Failed | Phase::Cancelled) {
            lock(&self.batch).finished.insert(id.to_string());
            self.batch_changed();
        }
        notify(id, &snap);
    }

    /// 提交一批模型（已展开）。已在排队/进行中的跳过；`switch_mirror` 让这些模型的源列表换下一个镜像打头。
    /// 返回真正提交了的 id（不含被跳过的）。任务在后台跑，进度走 `notify`。
    pub fn start(
        self: &Arc<Self>,
        ids: Vec<String>,
        switch_mirror: bool,
        notify: Notify,
    ) -> Vec<String> {
        let mut accepted = Vec::new();
        // 没有进行中的任务 = 新一批：计数从头算。
        let fresh = !self.any_active();
        for id in ids {
            if self.manifest.get(&id).is_err() || accepted.contains(&id) {
                continue;
            }
            if self.job(&id).is_some_and(|j| j.phase.active()) {
                continue;
            }
            if switch_mirror {
                *lock(&self.rotate).entry(id.clone()).or_insert(0) += 1;
            }
            let file = self
                .manifest
                .get(&id)
                .map(|e| artifact(&self.manifest, e).0)
                .unwrap_or_default();
            let snap = self.update(&id, |j| {
                *j = JobSnap {
                    phase: Phase::Queued,
                    done: 0,
                    total: 0,
                    mirror: String::new(),
                    file,
                    failure: None,
                };
            });
            notify(&id, &snap);
            accepted.push(id);
        }
        if !accepted.is_empty() {
            {
                let mut b = lock(&self.batch);
                if fresh {
                    *b = Batch::default();
                }
                b.ids.extend(accepted.iter().cloned());
                for id in &accepted {
                    b.finished.remove(id);
                }
            }
            self.batch_changed();
            let token = lock(&self.cancel).child_token();
            let (me, ids) = (Arc::clone(self), accepted.clone());
            tokio::spawn(async move { me.run(ids, token, notify).await });
        }
        accepted
    }

    /// 串行备齐一批模型（测试直接 await；生产经 [`Self::start`] 在后台跑）。
    pub async fn run(self: &Arc<Self>, ids: Vec<String>, token: CancellationToken, notify: Notify) {
        let _g = self.serial.lock().await;
        for id in ids {
            self.supply_one(&id, &token, &notify).await;
        }
    }

    async fn probe(self: &Arc<Self>, e: &ModelEntry) -> ModelStatusDto {
        let root = self.read_root(&e.id).to_path_buf();
        // 推荐包成员只做 stat/marker 校验，不逐文件哈希（spec §3.1）。
        let verify_hash = !self.sealed(&e.id);
        let (me, e) = (Arc::clone(self), e.clone());
        tokio::task::spawn_blocking(move || probe_model(&root, &me.manifest, &e, verify_hash))
            .await
            .unwrap_or(ModelStatusDto::Missing)
    }

    async fn supply_one(self: &Arc<Self>, id: &str, token: &CancellationToken, notify: &Notify) {
        let Ok(e) = self.manifest.get(id).cloned() else {
            return;
        };
        if token.is_cancelled() {
            self.finish(id, notify, |j| j.phase = Phase::Cancelled);
            return;
        }
        let size = e.size_bytes.unwrap_or(0);
        if self.roots.as_ref().is_some_and(|r| r.pack == Pack::Broken) {
            tracing::warn!(target: "ptt::app", "model pack resources unreadable: {id}");
            self.finish(id, notify, |j| {
                j.phase = Phase::Failed;
                j.total = size;
                j.failure = Some(reinstall_failure());
            });
            return;
        }
        if self.sealed(id) {
            // 只读资源：就地校验；Ready 直接完成，缺失/损坏只给重装（不复制、不下载、不写 .part）。
            let status = self.probe(&e).await;
            self.finish(id, notify, |j| {
                j.total = size;
                if status == ModelStatusDto::Ready {
                    j.phase = Phase::Done;
                    j.done = size;
                } else {
                    j.phase = Phase::Failed;
                    j.failure = Some(reinstall_failure());
                }
            });
            return;
        }
        self.finish(id, notify, |j| {
            j.phase = Phase::Running;
            j.total = size;
        });

        // 1. 已有且校验通过 → 跳过。
        let status = self.probe(&e).await;
        if status == ModelStatusDto::Ready {
            self.adopt(id);
            self.finish(id, notify, |j| {
                j.phase = Phase::Done;
                j.done = j.total;
            });
            return;
        }
        if status == ModelStatusDto::Corrupt {
            // 单文件哈希不符 / 目录型缺标志性文件：删掉重来。目录型要整目录清掉，否则半解压残留会和新装的文件混在一起
            // （P3-v2-06-3）。只清安装目录下的单层安全名。
            let (name, is_file) = artifact(&self.manifest, &e);
            if is_file {
                let _ = std::fs::remove_file(self.install_dir.join(name));
            } else if safe_artifact_name(&name) {
                let _ = std::fs::remove_dir_all(self.install_dir.join(name));
            }
        }

        // 2. 完整包：随包资源复制。
        if let Some(src) = self.bundle_path(&e) {
            self.finish(id, notify, |j| {
                j.phase = Phase::Copying;
                j.done = 0;
            });
            match self.copy_bundle(&e, src, token, notify).await {
                Ok(()) => {
                    self.adopt(id);
                    self.finish(id, notify, |j| {
                        j.phase = Phase::Done;
                        j.done = j.total;
                    });
                    return;
                }
                Err(ModelError::Cancelled) => {
                    self.finish(id, notify, |j| j.phase = Phase::Cancelled);
                    return;
                }
                Err(err) => {
                    // 磁盘不足/无权限：退到下载也没用，直接把真实原因给用户（不再静默变“下载失败”）。
                    if let Some(failure) = bundle_failure_of(&err) {
                        tracing::warn!(target: "ptt::app", code = err.code(), "bundled model copy failed (terminal): {id}");
                        self.finish(id, notify, |j| {
                            j.phase = Phase::Failed;
                            j.failure = Some(failure);
                        });
                        return;
                    }
                    // 随包文件有问题（缺失/校验不符）：退到下载，不报错给用户。
                    tracing::warn!(target: "ptt::app", code = err.code(), "bundled model copy failed, falling back to download: {id}");
                }
            }
        }

        // 3. 下载。
        self.finish(id, notify, |j| {
            j.phase = Phase::Running;
            j.done = 0;
            j.mirror = String::new();
        });
        let store = match self.store() {
            Ok(s) => s,
            Err(err) => {
                self.fail(id, notify, &err);
                return;
            }
        };
        let last = Mutex::new(
            Instant::now()
                .checked_sub(NOTIFY_EVERY)
                .unwrap_or_else(Instant::now),
        );
        let on_progress = |p: DownloadProgress| {
            let total = p.total.unwrap_or(size);
            let verifying = total > 0 && p.downloaded >= total;
            let snap = self.update(id, |j| {
                j.done = p.downloaded;
                j.total = total;
                j.phase = if verifying {
                    Phase::Verifying
                } else {
                    Phase::Running
                };
            });
            let mut l = lock(&last);
            if verifying || l.elapsed() >= NOTIFY_EVERY {
                *l = Instant::now();
                notify(id, &snap);
            }
        };
        let on_source = |mirror: &str| {
            let snap = self.update(id, |j| j.mirror = mirror_label(mirror));
            notify(id, &snap);
        };
        let rotate = lock(&self.rotate).get(id).copied().unwrap_or(0);
        let opts = EnsureOpts {
            rotate,
            on_source: Some(&on_source),
        };
        let r = store.ensure_opts(id, token, &on_progress, &opts).await;
        match r {
            Ok(_) => self.finish(id, notify, |j| {
                j.phase = Phase::Done;
                j.done = j.total;
            }),
            Err(ModelError::Cancelled) => self.finish(id, notify, |j| j.phase = Phase::Cancelled),
            Err(err) => self.fail(id, notify, &err),
        }
    }

    fn fail(&self, id: &str, notify: &Notify, err: &ModelError) {
        tracing::warn!(target: "ptt::app", code = err.code(), "model supply failed: {id}");
        // 写入中途 ENOSPC 时 `failure_of` 只看到 I/O 错误，拿不到“还差多少”；
        // 用任务当前的 done/total 补上，行文案才能显示“空间不足 · 还差约 X”。
        let snap = self.job(id);
        let failure = with_remaining(
            failure_of(err),
            snap.as_ref().map_or(0, |j| j.done),
            snap.as_ref().map_or(0, |j| j.total),
        );
        self.finish(id, notify, |j| {
            j.phase = Phase::Failed;
            j.failure = failure;
        });
    }

    /// 磁盘上已有完好的模型但没有安装标记（随包/脚本放入）：补标记，让 `ModelStore` 之后也认它。
    fn adopt(&self, id: &str) {
        if let Ok(s) = self.store() {
            if s.state(id).ok() != Some(ModelState::Ready) {
                let _ = s.mark_installed(id);
            }
        }
    }

    /// 把随包资源复制到数据目录（带进度、可取消）。单文件复制后校验 sha256；目录型确认非空。
    async fn copy_bundle(
        self: &Arc<Self>,
        e: &ModelEntry,
        src: PathBuf,
        token: &CancellationToken,
        notify: &Notify,
    ) -> Result<(), ModelError> {
        let (name, is_file) = artifact(&self.manifest, e);
        let id = e.id.clone();
        let total = tree_size(&src);
        let snap = self.update(&id, |j| j.total = total);
        notify(&id, &snap);
        if is_file && e.sha256.is_none() && !cfg!(debug_assertions) {
            return Err(ModelError::Download(format!("{id} 清单缺少 sha256")));
        }
        std::fs::create_dir_all(&self.install_dir)?;
        let avail = self.disk.available_bytes(&self.install_dir);
        if avail < total {
            return Err(ModelError::DiskFull {
                needed: total,
                available: avail,
                path: self.install_dir.clone(),
            });
        }
        let tmp = self
            .install_dir
            .join(".partial")
            .join(format!("{id}.bundle"));
        let dest = self.install_dir.join(&name);
        let sha = e.sha256.clone();
        let entry = e.clone();
        let (me, tok, nt) = (Arc::clone(self), token.clone(), Arc::clone(notify));
        let last = Mutex::new(
            Instant::now()
                .checked_sub(NOTIFY_EVERY)
                .unwrap_or_else(Instant::now),
        );
        let id2 = id.clone();
        tokio::task::spawn_blocking(move || {
            let report = |done: u64| {
                let snap = me.update(&id2, |j| j.done = done);
                let mut l = lock(&last);
                if l.elapsed() >= NOTIFY_EVERY {
                    *l = Instant::now();
                    nt(&id2, &snap);
                }
            };
            let _ = std::fs::remove_dir_all(&tmp);
            let _ = std::fs::remove_file(&tmp);
            let r = if is_file {
                copy_file(&src, &tmp, &tok, 0, &report)
                    .and_then(|_| verify_file(&tmp, &id2, sha.as_deref()))
                    .and_then(|()| replace(&tmp, &dest))
            } else {
                copy_dir(&src, &tmp, &tok, &report)
                    .and_then(|()| {
                        if entry.dir_complete(&tmp) {
                            Ok(())
                        } else {
                            Err(ModelError::Missing("随包模型缺少关键文件".into()))
                        }
                    })
                    .and_then(|()| replace(&tmp, &dest))
            };
            if r.is_err() {
                let _ = std::fs::remove_dir_all(&tmp);
                let _ = std::fs::remove_file(&tmp);
            }
            r
        })
        .await
        .map_err(|e| ModelError::Download(e.to_string()))?
    }
}

/// 目录/文件的总字节数（不跟符号链接）。
fn tree_size(p: &Path) -> u64 {
    walkdir::WalkDir::new(p)
        .follow_links(false)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file())
        .filter_map(|e| e.metadata().ok())
        .map(|m| m.len())
        .sum()
}

/// 零成本克隆：macOS 上 `std::fs::copy` 走 `fclonefileat`（同卷 APFS/APFS 克隆），
/// 文件系统不支持克隆时 std 内部回落 `fcopyfile`；跨卷或其它平台就是普通复制。返回写入字节数。
fn clone_file(src: &Path, dest: &Path) -> std::io::Result<u64> {
    std::fs::copy(src, dest)
}

/// 带进度复制一个文件；返回累计字节（`base` + 本文件）。
fn copy_file(
    src: &Path,
    dest: &Path,
    token: &CancellationToken,
    base: u64,
    report: &dyn Fn(u64),
) -> Result<u64, ModelError> {
    copy_file_with(&clone_file, src, dest, token, base, report)
}

/// `copy_file` 的可替换克隆实现（测试注入“克隆成功/克隆不支持”两种行为）。
/// 先试克隆：成功则一次报告进度；失败再逐块复制（保留进度与取消）。
fn copy_file_with(
    cloner: &dyn Fn(&Path, &Path) -> std::io::Result<u64>,
    src: &Path,
    dest: &Path,
    token: &CancellationToken,
    base: u64,
    report: &dyn Fn(u64),
) -> Result<u64, ModelError> {
    if let Some(dir) = dest.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if token.is_cancelled() {
        return Err(ModelError::Cancelled);
    }
    // 1. 克隆（零拷贝）优先；失败（不支持/跨卷/权限）回落逐块复制。
    if let Ok(n) = cloner(src, dest) {
        if token.is_cancelled() {
            let _ = std::fs::remove_file(dest);
            return Err(ModelError::Cancelled);
        }
        let done = base.saturating_add(n);
        report(done);
        return Ok(done);
    }
    // 2. 普通复制（带进度、可取消）。
    let mut r = std::fs::File::open(src)?;
    let mut w = std::fs::File::create(dest)?;
    let mut buf = vec![0u8; COPY_BUF];
    let mut done = base;
    loop {
        if token.is_cancelled() {
            return Err(ModelError::Cancelled);
        }
        let n = r.read(&mut buf)?;
        if n == 0 {
            break;
        }
        w.write_all(&buf[..n])?;
        done += n as u64;
        report(done);
    }
    w.flush()?;
    Ok(done)
}

fn copy_dir(
    src: &Path,
    dest: &Path,
    token: &CancellationToken,
    report: &dyn Fn(u64),
) -> Result<(), ModelError> {
    std::fs::create_dir_all(dest)?;
    let mut done = 0u64;
    let mut copied = 0usize;
    for ent in walkdir::WalkDir::new(src).follow_links(false) {
        let ent = ent.map_err(|e| ModelError::Io(std::io::Error::other(e.to_string())))?;
        let Ok(rel) = ent.path().strip_prefix(src) else {
            continue;
        };
        if ent.file_type().is_dir() {
            std::fs::create_dir_all(dest.join(rel))?;
        } else if ent.file_type().is_file() {
            done = copy_file(ent.path(), &dest.join(rel), token, done, report)?;
            copied += 1;
        }
    }
    if copied == 0 {
        return Err(ModelError::Missing("随包模型目录是空的".into()));
    }
    Ok(())
}

/// 把临时文件/目录改名成正式位置（已存在则先删）。
fn replace(tmp: &Path, dest: &Path) -> Result<(), ModelError> {
    if let Ok(md) = std::fs::symlink_metadata(dest) {
        if md.is_dir() {
            std::fs::remove_dir_all(dest)?;
        } else {
            std::fs::remove_file(dest)?;
        }
    }
    std::fs::rename(tmp, dest)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ptt_models::store::UnlimitedDisk;
    use ptt_models::verify::sha256_file;

    fn sha(b: &[u8]) -> String {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("x");
        std::fs::write(&p, b).unwrap();
        sha256_file(&p).unwrap()
    }

    /// 最小 HTTP 服务器：对任何请求回 200 + 固定内容（不处理 Range，测试里文件从头下载）。
    fn serve_once(body: Vec<u8>) -> String {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        std::thread::spawn(move || {
            while let Ok((mut s, _)) = l.accept() {
                let mut buf = [0u8; 2048];
                // 允许丢弃：测试内假 socket 读写，连接状态由后续断言检查
                let _ = s.read(&mut buf);
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                // 允许丢弃：测试内假 socket 读写，连接状态由后续断言检查
                let _ = s.write_all(head.as_bytes());
                // 允许丢弃：测试内假 socket 读写，连接状态由后续断言检查
                let _ = s.write_all(&body);
            }
        });
        format!("http://{addr}/v.onnx")
    }

    fn manifest(entries: &str) -> Manifest {
        Manifest::parse(&format!(
            r#"{{"schema_version":1,"install_dir":"x","download":{{"mirror_order":["modelscope","github"]}},"models":[{entries}]}}"#
        ))
        .unwrap()
    }

    type Log = Arc<Mutex<Vec<(String, Phase, u64)>>>;

    fn notify() -> (Notify, Log) {
        let log: Log = Arc::default();
        let l2 = Arc::clone(&log);
        (
            Arc::new(move |id: &str, s: &JobSnap| {
                lock(&l2).push((id.to_string(), s.phase, s.done));
            }),
            log,
        )
    }

    fn supply(m: Manifest, dir: &Path) -> Arc<ModelSupply> {
        Arc::new(ModelSupply::new(
            m,
            dir.to_path_buf(),
            "aarch64",
            Arc::new(UnlimitedDisk),
        ))
    }

    fn phases(log: &Log, id: &str) -> Vec<Phase> {
        lock(log)
            .iter()
            .filter(|(i, _, _)| i == id)
            .map(|(_, p, _)| *p)
            .collect()
    }

    /// 一个单文件模型，下载地址指向不可连接的端口：任何联网都会失败。
    fn file_entry(data: &[u8]) -> String {
        format!(
            r#"{{"id":"v","name":"v.onnx","delivery":"required","tiers":["A"],"size_bytes":{},"sha256":"{}","urls":{{"github":"http://127.0.0.1:1/v.onnx"}}}}"#,
            data.len(),
            sha(data)
        )
    }

    #[tokio::test]
    async fn already_installed_and_verified_is_skipped_without_network_and_gets_marked() {
        let data = vec![1u8; 300];
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("v.onnx"), &data).unwrap();
        let s = supply(manifest(&file_entry(&data)), d.path());
        let (n, log) = notify();
        s.run(vec!["v".into()], CancellationToken::new(), n).await;
        assert_eq!(phases(&log, "v").last(), Some(&Phase::Done));
        assert!(!phases(&log, "v").contains(&Phase::Failed), "不应联网失败");
        assert!(s.job("v").is_none(), "完成后不留任务记录");
        assert_eq!(
            s.store().unwrap().state("v").unwrap(),
            ModelState::Ready,
            "补了安装标记"
        );
    }

    #[tokio::test]
    async fn bundled_file_is_copied_verified_and_no_download_attempted() {
        let data = vec![7u8; 5000];
        let res = tempfile::tempdir().unwrap();
        std::fs::write(res.path().join("v.onnx"), &data).unwrap();
        let d = tempfile::tempdir().unwrap();
        let s = supply(manifest(&file_entry(&data)), d.path());
        s.set_bundle_dir(res.path().to_path_buf());
        let e = s.manifest().get("v").unwrap().clone();
        assert_eq!(s.source_of(&e, ModelStatusDto::Missing), Source::Bundled);
        let (n, log) = notify();
        s.run(vec!["v".into()], CancellationToken::new(), n).await;
        assert_eq!(std::fs::read(d.path().join("v.onnx")).unwrap(), data);
        let ph = phases(&log, "v");
        assert!(
            ph.contains(&Phase::Copying) && ph.last() == Some(&Phase::Done),
            "{ph:?}"
        );
        assert!(!ph.contains(&Phase::Failed));
        assert_eq!(s.source_of(&e, ModelStatusDto::Ready), Source::Installed);
    }

    #[tokio::test]
    async fn corrupt_bundled_file_falls_back_to_download_and_fails_with_plain_words_offline() {
        let data = vec![7u8; 400];
        let res = tempfile::tempdir().unwrap();
        std::fs::write(res.path().join("v.onnx"), vec![9u8; 400]).unwrap(); // 哈希不符
        let d = tempfile::tempdir().unwrap();
        let s = supply(manifest(&file_entry(&data)), d.path());
        s.set_bundle_dir(res.path().to_path_buf());
        let (n, log) = notify();
        s.run(vec!["v".into()], CancellationToken::new(), n).await;
        assert_eq!(phases(&log, "v").last(), Some(&Phase::Failed));
        assert!(!d.path().join("v.onnx").exists(), "坏文件不得落到数据目录");
        let j = s.job("v").unwrap();
        let f = j.failure.unwrap();
        assert_eq!(f.kind, FailKind::Download);
        assert!(f.message.contains("重试") && !f.message.contains("E_"));
    }

    #[tokio::test]
    async fn missing_model_is_downloaded_verified_installed_with_progress_and_mirror_name() {
        let data = vec![5u8; 20_000];
        let url = serve_once(data.clone());
        let entry = format!(
            r#"{{"id":"v","name":"v.onnx","delivery":"required","tiers":["A"],"size_bytes":{},"sha256":"{}","urls":{{"modelscope":"{url}"}}}}"#,
            data.len(),
            sha(&data)
        );
        let d = tempfile::tempdir().unwrap();
        let s = supply(manifest(&entry), d.path());
        let names = Arc::new(Mutex::new(Vec::<String>::new()));
        let n2 = Arc::clone(&names);
        let log: Log = Arc::default();
        let l2 = Arc::clone(&log);
        let n: Notify = Arc::new(move |id: &str, j: &JobSnap| {
            lock(&l2).push((id.to_string(), j.phase, j.done));
            if !j.mirror.is_empty() {
                lock(&n2).push(j.mirror.clone());
            }
        });
        s.run(vec!["v".into()], CancellationToken::new(), n).await;
        assert_eq!(std::fs::read(d.path().join("v.onnx")).unwrap(), data);
        let ph = phases(&log, "v");
        assert_eq!(ph.last(), Some(&Phase::Done), "{ph:?}");
        assert!(ph.contains(&Phase::Running));
        assert!(lock(&names).iter().any(|m| m == "国内镜像（魔搭）"));
        // 重来一次：已装好，不再联网（把服务器地址换成不可达也成功）。
        let s2 = supply(manifest(&file_entry(&data)), d.path());
        let (n, log2) = notify();
        s2.run(vec!["v".into()], CancellationToken::new(), n).await;
        assert_eq!(phases(&log2, "v").last(), Some(&Phase::Done));
    }

    #[tokio::test]
    async fn bundled_directory_is_copied_whole_and_empty_dir_is_not_a_bundle() {
        let res = tempfile::tempdir().unwrap();
        let root = res.path().join("pkg");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("a.bin"), vec![1u8; 100]).unwrap();
        std::fs::write(root.join("sub/b.bin"), vec![2u8; 50]).unwrap();
        let d = tempfile::tempdir().unwrap();
        let entry = r#"{"id":"p","name":"pkg","tiers":["A"],"size_bytes":150,"sha256":"ab","urls":{"github":"http://127.0.0.1:1/pkg.tar.bz2"}}"#;
        let s = supply(manifest(entry), d.path());
        s.set_bundle_dir(res.path().to_path_buf());
        let (n, log) = notify();
        s.run(vec!["p".into()], CancellationToken::new(), n).await;
        assert_eq!(
            std::fs::read(d.path().join("pkg/sub/b.bin")).unwrap().len(),
            50
        );
        assert_eq!(phases(&log, "p").last(), Some(&Phase::Done));
        let e = s.manifest().get("p").unwrap();
        let empty = tempfile::tempdir().unwrap();
        std::fs::create_dir(empty.path().join("pkg")).unwrap();
        s.set_bundle_dir(empty.path().to_path_buf());
        assert!(s.bundle_path(e).is_none());
    }

    #[tokio::test]
    async fn bundled_directory_missing_a_marker_file_is_not_used_and_nothing_is_installed() {
        let res = tempfile::tempdir().unwrap();
        let root = res.path().join("pkg");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.bin"), b"1").unwrap(); // 缺 b.bin
        let d = tempfile::tempdir().unwrap();
        let entry = r#"{"id":"p","name":"pkg","tiers":["A"],"marker_files":["a.bin","b.bin"],"sha256":"ab","urls":{"github":"http://127.0.0.1:1/pkg.tar.bz2"}}"#;
        let s = supply(manifest(entry), d.path());
        s.set_bundle_dir(res.path().to_path_buf());
        assert!(s.bundle_path(s.manifest().get("p").unwrap()).is_none());
        let (n, log) = notify();
        s.run(vec!["p".into()], CancellationToken::new(), n).await;
        assert_eq!(
            phases(&log, "p").last(),
            Some(&Phase::Failed),
            "随包不完整→退到下载（离线失败）"
        );
        assert!(!d.path().join("pkg").exists());
    }

    /// P3-v2-06-3：目录型模型缺标志性文件（半解压）→ 重新备齐前先清掉残留，不留旧文件。
    #[tokio::test]
    async fn half_extracted_directory_is_cleared_before_reinstall() {
        let res = tempfile::tempdir().unwrap();
        let root = res.path().join("pkg");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.bin"), b"1").unwrap();
        std::fs::write(root.join("b.bin"), b"2").unwrap();
        let d = tempfile::tempdir().unwrap();
        let half = d.path().join("pkg");
        std::fs::create_dir_all(&half).unwrap();
        std::fs::write(half.join("a.bin"), b"old").unwrap();
        std::fs::write(half.join("stale.bin"), b"leftover").unwrap(); // 缺 b.bin → Corrupt
        let entry = r#"{"id":"p","name":"pkg","tiers":["A"],"marker_files":["a.bin","b.bin"],"sha256":"ab","urls":{"github":"http://127.0.0.1:1/pkg.tar.bz2"}}"#;
        let s = supply(manifest(entry), d.path());
        s.set_bundle_dir(res.path().to_path_buf());
        let (n, log) = notify();
        s.run(vec!["p".into()], CancellationToken::new(), n).await;
        assert_eq!(phases(&log, "p").last(), Some(&Phase::Done));
        assert_eq!(std::fs::read(half.join("a.bin")).unwrap(), b"1");
        assert!(half.join("b.bin").is_file());
        assert!(!half.join("stale.bin").exists(), "半解压残留必须清掉");
    }

    #[tokio::test]
    async fn cancelled_run_marks_queued_models_cancelled_and_installs_nothing() {
        let data = vec![7u8; 200];
        let res = tempfile::tempdir().unwrap();
        std::fs::write(res.path().join("v.onnx"), &data).unwrap();
        let d = tempfile::tempdir().unwrap();
        let s = supply(manifest(&file_entry(&data)), d.path());
        s.set_bundle_dir(res.path().to_path_buf());
        let tok = CancellationToken::new();
        tok.cancel();
        let (n, log) = notify();
        s.run(vec!["v".into()], tok, n).await;
        assert_eq!(phases(&log, "v").last(), Some(&Phase::Cancelled));
        assert!(!d.path().join("v.onnx").exists());
    }

    #[tokio::test]
    async fn start_skips_active_jobs_and_unknown_ids_and_switch_mirror_bumps_rotation() {
        let data = vec![7u8; 100];
        let d = tempfile::tempdir().unwrap();
        let s = supply(manifest(&file_entry(&data)), d.path());
        let (n, _log) = notify();
        let got = s.start(
            vec!["zzz".into(), "v".into(), "v".into()],
            true,
            Arc::clone(&n),
        );
        assert_eq!(got, vec!["v".to_string()]);
        assert_eq!(lock(&s.rotate).get("v"), Some(&1));
        // 排队/进行中再提交同一个：被跳过，也不再加轮换。
        let again = s.start(vec!["v".into()], true, n);
        if s.job("v").is_some_and(|j| j.phase.active()) {
            assert!(again.is_empty());
            assert_eq!(lock(&s.rotate).get("v"), Some(&1));
        }
    }

    #[test]
    fn plan_ids_follow_the_selection_tier_and_arch() {
        let m = Manifest::parse(crate::ipc_models::MANIFEST_JSON).expect("内嵌清单应可解析");
        let s = supply(m, Path::new("/nonexistent"));
        let recommended = ptt_models::PlanSelection::Profile(ptt_models::PlanName::Recommended);
        assert_eq!(
            s.plan_ids(&recommended, Some("A")),
            vec![
                "vad",
                "asr",
                "asr_stream",
                "punct",
                "spk_embed",
                "tts_melo",
                "tts_vctk"
            ]
        );
        let tier_c = s.plan_ids(&recommended, Some("C"));
        assert_eq!(tier_c.len(), 6, "档位 C 不支持 asr_stream");
        assert!(!tier_c.iter().any(|id| id == "asr_stream"));
        assert_eq!(s.plan_ids(&recommended, None).len(), 7, "未知档位取并集");
        assert_eq!(
            ModelSupply::expand_ids(&["a".into(), "x".into(), "a".into()]),
            vec!["a", "x"]
        );
    }

    /// T3：克隆优先——注入的“克隆”写入不同内容，证明走了克隆分支且只报一次进度。
    #[test]
    fn copy_file_prefers_clone_and_reports_once() {
        use std::path::Path;
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("src.bin");
        let dest = d.path().join("dest.bin");
        std::fs::write(&src, b"source-bytes").unwrap();
        let cloned = |_s: &Path, dd: &Path| -> std::io::Result<u64> {
            std::fs::write(dd, b"cloned-bytes")?;
            Ok(12)
        };
        let seen = Arc::new(Mutex::new(Vec::<u64>::new()));
        let rep = Arc::clone(&seen);
        let n = copy_file_with(
            &cloned,
            &src,
            &dest,
            &CancellationToken::new(),
            100,
            &move |b| lock(&rep).push(b),
        )
        .unwrap();
        assert_eq!(n, 112, "base + 克隆字节数");
        assert_eq!(std::fs::read(&dest).unwrap(), b"cloned-bytes", "走克隆分支");
        assert_eq!(lock(&seen).as_slice(), &[112], "克隆只报一次进度");
    }

    /// T3：克隆不支持（跨卷/文件系统不支持）→ 回落逐块复制，内容与源一致、进度到 base+len。
    #[test]
    fn copy_file_falls_back_when_clone_unsupported() {
        use std::path::Path;
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("src.bin");
        let dest = d.path().join("dest.bin");
        let data = vec![7u8; 4096];
        std::fs::write(&src, &data).unwrap();
        let unsupported = |_s: &Path, _d: &Path| -> std::io::Result<u64> {
            Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
        };
        let last = Arc::new(Mutex::new(0u64));
        let l2 = Arc::clone(&last);
        let n = copy_file_with(
            &unsupported,
            &src,
            &dest,
            &CancellationToken::new(),
            5,
            &move |b| *lock(&l2) = b,
        )
        .unwrap();
        assert_eq!(n, 5 + data.len() as u64);
        assert_eq!(std::fs::read(&dest).unwrap(), data, "回落普通复制仍完整");
        assert_eq!(*lock(&last), 5 + data.len() as u64);
    }

    /// T3：随包复制的终止性失败保留真实原因（磁盘不足/无权限），可区分“随包复制失败”与“下载失败”。
    #[test]
    fn bundle_copy_failures_keep_real_reason() {
        let disk = bundle_failure_of(&ModelError::DiskFull {
            needed: 300,
            available: 100,
            path: PathBuf::new(),
        })
        .unwrap();
        assert_eq!(disk.kind, FailKind::DiskFull);
        assert!(disk.message.contains("随包模型复制失败") && disk.message.contains("不是网络问题"));
        assert!(disk.message.contains("200 B") || disk.message.contains("MB"));

        let nospace =
            bundle_failure_of(&ModelError::Io(std::io::Error::from_raw_os_error(28))).unwrap();
        assert_eq!(nospace.kind, FailKind::DiskFull);
        assert!(nospace.message.contains("随包模型复制失败"));

        let denied = bundle_failure_of(&ModelError::Io(std::io::Error::from(
            std::io::ErrorKind::PermissionDenied,
        )))
        .unwrap();
        assert!(denied.message.contains("随包模型复制失败") && denied.message.contains("权限"));

        // 随包内容缺失/不符仍退到下载（不是终止性失败）。
        assert!(bundle_failure_of(&ModelError::Missing("x".into())).is_none());
        assert!(bundle_failure_of(&ModelError::HashMismatch {
            model_id: "x".into(),
            expected: "a".into(),
            actual: "b".into(),
        })
        .is_none());
    }

    #[test]
    fn failures_are_plain_language_and_cancel_is_not_a_failure() {
        assert!(failure_of(&ModelError::Cancelled).is_none());
        let d = failure_of(&ModelError::DiskFull {
            needed: 3_000_000_000,
            available: 1_000_000_000,
            path: PathBuf::new(),
        })
        .unwrap();
        assert_eq!(
            (d.kind, d.short_bytes),
            (FailKind::DiskFull, Some(2_000_000_000))
        );
        assert!(d.message.contains("2.0 GB") && d.message.contains("重试"));
        // 下载写入中途 ENOSPC：行必须转“空间不足”，不能落成普通下载失败。
        let enospc = failure_of(&ModelError::Io(std::io::Error::from_raw_os_error(28))).unwrap();
        assert_eq!(enospc.kind, FailKind::DiskFull);
        assert!(enospc.message.contains("空间不足") && enospc.message.contains("保留"));
        // 任务有 done/total 时补上“还差约 X”，行文案满足验收 38。
        let filled = with_remaining(Some(enospc), 40_000_000, 100_000_000).unwrap();
        assert_eq!(filled.short_bytes, Some(60_000_000));
        assert!(filled.message.contains("还差约 60 MB"));
        let h = failure_of(&ModelError::HashMismatch {
            model_id: "x".into(),
            expected: "a".into(),
            actual: "b".into(),
        })
        .unwrap();
        assert_eq!(h.kind, FailKind::Hash);
        assert!(h.message.contains("换镜像"));
        let n = failure_of(&ModelError::AllSourcesFailed("x".into())).unwrap();
        assert!(n.message.contains("网络") && !n.message.contains("x"));
        assert_eq!(mirror_label("modelscope"), "国内镜像（魔搭）");
    }

    // ───────────── 推荐包就地读（04） ─────────────

    /// 一个合法的 v2 清单：vad/asr 为核心，asr_stream 为 recommended 额外成员。
    /// `vad` 故意带一个与随包文件不符的 sha256：推荐包探测不哈希，仍算就绪。
    fn plan_manifest() -> Manifest {
        Manifest::parse(
            r#"{
                "schema_version": 2,
                "install_dir": "models",
                "models": [
                    { "id": "vad", "name": "vad.onnx", "delivery": "required", "purpose": "vad", "core": true, "license": { "id": "MIT", "notice": "vad" }, "size_bytes": 64, "sha256": "0000000000000000000000000000000000000000000000000000000000000000", "tiers": ["A", "B", "C"], "urls": { "github": "http://127.0.0.1:1/vad.onnx" } },
                    { "id": "asr", "name": "asr.onnx", "delivery": "required", "purpose": "asr", "core": true, "license": { "id": "MIT", "notice": "asr" }, "size_bytes": 64, "tiers": ["A", "B", "C"], "urls": { "github": "http://127.0.0.1:1/asr.onnx" } },
                    { "id": "asr_stream", "name": "asr_stream.onnx", "purpose": "asr_stream", "license": { "id": "MIT", "notice": "stream" }, "size_bytes": 64, "tiers": ["A", "B"], "urls": { "github": "http://127.0.0.1:1/asr_stream.onnx" } },
                    { "id": "extra", "name": "extra.onnx", "purpose": "punct", "license": { "id": "MIT", "notice": "extra" }, "size_bytes": 64, "tiers": ["A"], "urls": { "github": "http://127.0.0.1:1/extra.onnx" } }
                ],
                "profiles": {
                    "recommended": { "slots": { "vad": "vad", "asr": "asr", "asr_stream": "asr_stream" } },
                    "minimal": { "slots": { "vad": "vad", "asr": "asr" } }
                }
            }"#,
        )
        .expect("测试清单应可解析")
    }

    const MARKER: &str = r#"{ "pack": "recommended", "schema_version": 2 }"#;

    fn recommended_dir() -> tempfile::TempDir {
        let res = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(res.path().join("models")).unwrap();
        std::fs::write(res.path().join("model-pack.json"), MARKER).unwrap();
        res
    }

    fn rooted_supply(roots: &ModelRoots, user: &Path) -> Arc<ModelSupply> {
        let mut s = ModelSupply::new(
            plan_manifest(),
            user.to_path_buf(),
            "aarch64",
            Arc::new(UnlimitedDisk),
        );
        s.roots = Some(roots.clone());
        Arc::new(s)
    }

    /// 11：随包成员在用户根还留着一份时才算旧副本；只看实际文件，不看 `.installed`。
    #[test]
    fn leftovers_are_actual_user_copies_of_available_bundled_members() {
        let res = recommended_dir();
        for id in ["vad", "asr", "asr_stream"] {
            std::fs::write(
                res.path().join("models").join(format!("{id}.onnx")),
                vec![1u8; 64],
            )
            .unwrap();
        }
        let user = tempfile::tempdir().unwrap();
        // 旧副本：vad 32 字节；asr 只有 `.installed` 标记，没有实际副本。
        std::fs::write(user.path().join("vad.onnx"), vec![2u8; 32]).unwrap();
        std::fs::create_dir_all(user.path().join(".installed")).unwrap();
        std::fs::write(user.path().join(".installed/asr"), b"x").unwrap();
        // 非推荐成员的用户副本不算旧副本（extra 不在 recommended）。
        std::fs::write(user.path().join("extra.onnx"), vec![3u8; 8]).unwrap();
        let roots = ModelRoots::with_resource_dir(user.path(), Some(res.path()));
        let s = rooted_supply(&roots, user.path());

        let leftovers = s.leftover_copies();
        assert_eq!(leftovers.len(), 1, "{leftovers:?}");
        assert_eq!(leftovers[0].id, "vad");
        assert_eq!(leftovers[0].bytes, 32);

        // 删掉随包副本后 user 副本不再“可以回收”，不再列出。
        std::fs::remove_file(res.path().join("models/vad.onnx")).unwrap();
        assert!(s.leftover_copies().is_empty());
    }

    /// 11：注入 `ModelRoots` 后 bundled_available 仍按实际随包副本判断（旧实现恒 false）。
    #[test]
    fn bundled_available_uses_the_injected_bundle_root() {
        let res = recommended_dir();
        std::fs::write(res.path().join("models/vad.onnx"), vec![1u8; 64]).unwrap();
        let user = tempfile::tempdir().unwrap();
        let roots = ModelRoots::with_resource_dir(user.path(), Some(res.path()));
        let s = rooted_supply(&roots, user.path());
        assert!(s.bundled_available("vad"));
        assert!(!s.bundled_available("asr"), "随包没有 asr 不算可用");
        assert!(!s.bundled_available("extra"), "非推荐成员不读随包");
    }

    /// 11：`dev_override` 唯一可读，不把 bundled 当 duplicate。
    #[test]
    fn leftovers_are_empty_under_dev_override() {
        let res = recommended_dir();
        std::fs::write(res.path().join("models/vad.onnx"), vec![1u8; 64]).unwrap();
        let user = tempfile::tempdir().unwrap();
        std::fs::write(user.path().join("vad.onnx"), vec![2u8; 32]).unwrap();
        let dev = tempfile::tempdir().unwrap();
        let roots = ModelRoots {
            user_root: user.path().to_path_buf(),
            bundled_root: Some(res.path().join("models")),
            pack: ptt_models::Pack::Recommended,
            dev_override: Some(dev.path().to_path_buf()),
        };
        let s = rooted_supply(&roots, user.path());
        assert!(s.leftover_copies().is_empty());
    }

    #[tokio::test]
    async fn recommended_pack_reads_core_in_place_without_writing_user_root() {
        let res = recommended_dir();
        std::fs::write(res.path().join("models/vad.onnx"), vec![1u8; 64]).unwrap();
        let user = tempfile::tempdir().unwrap();
        let roots = ModelRoots::with_resource_dir(user.path(), Some(res.path()));
        let s = rooted_supply(&roots, user.path());
        let (n, log) = notify();
        s.run(vec!["vad".into()], CancellationToken::new(), n).await;

        let ph = phases(&log, "vad");
        assert_eq!(ph.last(), Some(&Phase::Done), "{ph:?}");
        assert!(!ph.contains(&Phase::Copying), "推荐包就地读，不复制");
        assert!(
            std::fs::read_dir(user.path()).unwrap().next().is_none(),
            "首启不往 user 目录写任何东西"
        );
        let e = s.manifest().get("vad").unwrap().clone();
        assert_eq!(s.source_of(&e, ModelStatusDto::Ready), Source::Bundled);
        assert_eq!(
            s.source_of(&e, ModelStatusDto::Missing),
            Source::Bundled,
            "文件缺失不改变来源"
        );
    }

    #[tokio::test]
    async fn missing_bundled_member_fails_with_reinstall_and_no_writes_or_download() {
        let res = recommended_dir(); // models/ 里没有 vad.onnx
        let user = tempfile::tempdir().unwrap();
        let roots = ModelRoots::with_resource_dir(user.path(), Some(res.path()));
        let s = rooted_supply(&roots, user.path());
        let (n, log) = notify();
        s.run(vec!["vad".into()], CancellationToken::new(), n).await;

        assert_eq!(phases(&log, "vad").last(), Some(&Phase::Failed));
        let j = s.job("vad").unwrap();
        let f = j.failure.unwrap();
        assert_eq!(f.kind, FailKind::Reinstall);
        assert!(f.message.contains("重新安装"), "{}", f.message);
        assert!(
            std::fs::read_dir(user.path()).unwrap().next().is_none(),
            "不得写入 user 目录"
        );
        assert!(!user.path().join(".partial").exists(), "不得留 .part");
        assert!(
            !phases(&log, "vad").contains(&Phase::Running),
            "不得退到下载"
        );
    }

    #[tokio::test]
    async fn broken_pack_refuses_supply_without_download() {
        let res = tempfile::tempdir().unwrap();
        std::fs::write(res.path().join("model-pack.json"), MARKER).unwrap(); // 缺 models/
        let user = tempfile::tempdir().unwrap();
        let roots = ModelRoots::with_resource_dir(user.path(), Some(res.path()));
        assert_eq!(roots.pack, ptt_models::Pack::Broken);
        let s = rooted_supply(&roots, user.path());
        let (n, log) = notify();
        s.run(vec!["vad".into()], CancellationToken::new(), n).await;

        assert_eq!(phases(&log, "vad").last(), Some(&Phase::Failed));
        let f = s.job("vad").unwrap().failure.unwrap();
        assert_eq!(f.kind, FailKind::Reinstall);
        assert!(f.message.contains("重新安装"), "{}", f.message);
        assert!(std::fs::read_dir(user.path()).unwrap().next().is_none());
        assert!(!user.path().join(".partial").exists());
        assert!(!phases(&log, "vad").contains(&Phase::Running));
    }

    #[tokio::test]
    async fn user_copy_never_shadows_the_bundled_member() {
        let res = recommended_dir();
        let good = vec![2u8; 64];
        std::fs::write(res.path().join("models/vad.onnx"), &good).unwrap();
        let user = tempfile::tempdir().unwrap();
        std::fs::write(user.path().join("vad.onnx"), vec![9u8; 64]).unwrap(); // 诱饵副本
        let roots = ModelRoots::with_resource_dir(user.path(), Some(res.path()));
        let s = rooted_supply(&roots, user.path());
        let e = s.manifest().get("vad").unwrap().clone();

        assert_eq!(
            roots.resolve_member(s.manifest(), "vad"),
            res.path().join("models"),
            "解析必须走 Resources"
        );
        assert_eq!(
            probe_model(user.path(), s.manifest(), &e, true),
            ModelStatusDto::Corrupt,
            "user 副本本身是坏的，证明后面不是用它"
        );
        assert_eq!(s.source_of(&e, ModelStatusDto::Missing), Source::Bundled);

        let (n, log) = notify();
        s.run(vec!["vad".into()], CancellationToken::new(), n).await;
        assert_eq!(phases(&log, "vad").last(), Some(&Phase::Done));
        assert_eq!(
            std::fs::read(user.path().join("vad.onnx")).unwrap(),
            vec![9u8; 64],
            "user 诱饵不被改写或删除"
        );
        assert!(!user.path().join(".partial").exists());
    }

    #[test]
    fn non_member_file_in_resources_is_not_bundled() {
        let res = recommended_dir();
        std::fs::write(res.path().join("models/extra.onnx"), vec![3u8; 64]).unwrap();
        let user = tempfile::tempdir().unwrap();
        let roots = ModelRoots::with_resource_dir(user.path(), Some(res.path()));
        let s = rooted_supply(&roots, user.path());
        // 就算有人把资源目录塞给旧复制路径，非成员也不得被当成 bundled。
        s.set_bundle_dir(res.path().join("models"));
        let e = s.manifest().get("extra").unwrap().clone();
        assert!(!s.sealed(&e.id), "extra 不在 profiles.recommended");
        assert_eq!(
            roots.resolve_member(s.manifest(), "extra"),
            user.path(),
            "非成员只读用户根"
        );
        assert_eq!(
            s.source_of(&e, ModelStatusDto::Missing),
            Source::Download,
            "非成员不得因 Resources 里有同名文件变成 bundled"
        );
        assert!(s.bundle_path(&e).is_none());
    }

    #[test]
    fn install_dir_differs_from_bundle_dir_in_recommended_pack() {
        let res = recommended_dir();
        let user = tempfile::tempdir().unwrap();
        let roots = ModelRoots::with_resource_dir(user.path(), Some(res.path()));
        let s = rooted_supply(&roots, user.path());
        assert_eq!(s.install_dir(), user.path());
        assert_ne!(s.install_dir(), roots.bundled_read_root());
        assert_eq!(roots.bundled_read_root(), res.path().join("models"));
    }
}
