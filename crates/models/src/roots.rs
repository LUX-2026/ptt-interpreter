//! 模型根：组合根构造一次并注入，所有模型解析路径只读这一份。
//!
//! 本模块只管「根从哪来」：`user_root` 是用户数据目录，`bundled_root` 是随包资源目录，
//! `pack` 是安装包类型，`dev_override` 是开发/测试用的唯一根覆盖（`PTT_MODELS_DIR` / `.cache/models`）。

use std::path::{Path, PathBuf};

use crate::manifest::Manifest;

/// 包标记文件名（推荐包 `<Resources>/model-pack.json`）。
pub const PACK_MARKER: &str = "model-pack.json";
/// 随包模型子目录（`<Resources>/models`）。
pub const BUNDLE_SUBDIR: &str = "models";
/// 当前支持的包标记版本。
pub const PACK_SCHEMA_VERSION: u32 = 2;

/// 安装包类型：无标记 = [`Pack::Minimal`]；有标记且资源目录可读 = [`Pack::Recommended`]；
/// 有标记但目录缺失/不可读 = [`Pack::Broken`]。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Pack {
    #[default]
    Minimal,
    Recommended,
    Broken,
}

impl Pack {
    /// IPC / 诊断里的稳定名称。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Minimal => "minimal",
            Self::Recommended => "recommended",
            Self::Broken => "broken",
        }
    }
}

/// 一次启动检测到的包型变化（用于一次性说明；不落新键）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackChange {
    /// 最小包 → 推荐包：模型随包提供，旧用户副本变成可回收的 duplicate。
    Upgraded,
    /// 推荐包 → 最小包：随包模型消失，计划仍引用推荐成员，进入 `Blocked`。
    Downgraded,
}

impl PackChange {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Upgraded => "upgraded",
            Self::Downgraded => "downgraded",
        }
    }
}

/// 比较上次已解释的包型（`ui.pack_notice`）与本次探测结果，只在真实换包时返回方向。
///
/// - 同包型、新装（旧值 `null`）、损坏包（`Pack::Broken`）→ `None`；
/// - `recommended → minimal` → [`PackChange::Downgraded`]；
/// - `minimal → recommended` → [`PackChange::Upgraded`]。
pub fn pack_change(previous_notice: Option<&str>, current: Pack) -> Option<PackChange> {
    match (previous_notice, current) {
        (Some("recommended"), Pack::Minimal) => Some(PackChange::Downgraded),
        (Some("minimal"), Pack::Recommended) => Some(PackChange::Upgraded),
        _ => None,
    }
}

/// 模型根。字段公开以便组合根构造；解析一律走 [`ModelRoots::resolve`]。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelRoots {
    /// 用户数据目录下的模型根（写入目标）。
    pub user_root: PathBuf,
    /// 随包资源目录下的模型根；没有随包模型时为 `None`。
    pub bundled_root: Option<PathBuf>,
    /// 安装包类型。
    pub pack: Pack,
    /// 开发/测试覆盖：置位时**只读且唯一**，解析不回退 `user_root` / `bundled_root`。
    pub dev_override: Option<PathBuf>,
}

impl ModelRoots {
    /// 最小包的默认根（无随包目录、无开发覆盖）。
    pub fn new(user_root: impl Into<PathBuf>) -> Self {
        Self {
            user_root: user_root.into(),
            bundled_root: None,
            pack: Pack::Minimal,
            dev_override: None,
        }
    }

    /// 本次查询唯一使用的目录：`dev_override` 优先，否则 `user_root`。
    ///
    /// `dev_override` 置位时不看 `bundled_root`、也不回退 `user_root`。
    pub fn resolve(&self) -> &Path {
        self.dev_override
            .as_deref()
            .unwrap_or(self.user_root.as_path())
    }

    /// 按资源目录探测包型并构造根（组合根启动时调用一次）。
    pub fn with_resource_dir(user_root: impl Into<PathBuf>, resource_dir: Option<&Path>) -> Self {
        let det = detect_pack(resource_dir);
        Self {
            user_root: user_root.into(),
            bundled_root: det.bundled_root,
            pack: det.pack,
            dev_override: None,
        }
    }

    /// 该 id 是否是随包提供、只读解析的成员：`pack == Recommended` 且 `id ∈ profiles.recommended`。
    ///
    /// `dev_override` 置位时不产生 bundled 来源。
    pub fn sealed_member(&self, manifest: &Manifest, id: &str) -> bool {
        self.dev_override.is_none()
            && self.pack == Pack::Recommended
            && recommended_contains(manifest, id)
    }

    /// 该 id 的读取根：sealed 成员在 `bundled_root`，其余在 [`Self::resolve`]。
    pub fn resolve_member(&self, manifest: &Manifest, id: &str) -> &Path {
        if self.sealed_member(manifest, id) {
            if let Some(root) = self.bundled_root.as_deref() {
                return root;
            }
        }
        self.resolve()
    }

    /// 引擎工厂的读取根：推荐包 = `bundled_root`；其余（含 `dev_override`）= [`Self::resolve`]。
    pub fn bundled_read_root(&self) -> &Path {
        if self.dev_override.is_none() && self.pack == Pack::Recommended {
            if let Some(root) = self.bundled_root.as_deref() {
                return root;
            }
        }
        self.resolve()
    }
}

/// 包标记探测结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackDetection {
    pub pack: Pack,
    /// 只在 [`Pack::Recommended`] 时为 `Some(<Resources>/models)`。
    pub bundled_root: Option<PathBuf>,
}

/// `id` 是否在 `profiles.recommended` 的成员里。
fn recommended_contains(manifest: &Manifest, id: &str) -> bool {
    manifest
        .profiles
        .as_ref()
        .is_some_and(|p| p.recommended.slots.iter().any(|(_, member)| member == id))
}

#[derive(serde::Deserialize)]
struct PackMarker {
    pack: String,
    schema_version: u32,
}

/// 读 `<resource_dir>/model-pack.json` 并确认 `<resource_dir>/models` 可读。
///
/// 不哈希任何文件：包完整性由代码签名与构建期清单保证。
pub fn detect_pack(resource_dir: Option<&Path>) -> PackDetection {
    let broken = PackDetection {
        pack: Pack::Broken,
        bundled_root: None,
    };
    let minimal = PackDetection {
        pack: Pack::Minimal,
        bundled_root: None,
    };
    let Some(dir) = resource_dir else {
        return minimal;
    };
    let raw = match std::fs::read_to_string(dir.join(PACK_MARKER)) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return minimal,
        Err(_) => return broken,
    };
    let Ok(marker) = serde_json::from_str::<PackMarker>(&raw) else {
        return broken;
    };
    if marker.schema_version != PACK_SCHEMA_VERSION || marker.pack != "recommended" {
        return broken;
    }
    let models = dir.join(BUNDLE_SUBDIR);
    if std::fs::read_dir(&models).is_err() {
        return broken;
    }
    PackDetection {
        pack: Pack::Recommended,
        bundled_root: Some(models),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_uses_user_root_when_there_is_no_dev_override() {
        let roots = ModelRoots::new("/data/models");
        assert_eq!(roots.resolve(), Path::new("/data/models"));
        assert!(roots.dev_override.is_none());
    }

    #[test]
    fn dev_override_is_unique_and_never_falls_back() {
        let roots = ModelRoots {
            user_root: PathBuf::from("/data/models"),
            bundled_root: Some(PathBuf::from("/app/Resources/models")),
            pack: Pack::Recommended,
            dev_override: Some(PathBuf::from("/dev/models")),
        };
        assert_eq!(roots.resolve(), Path::new("/dev/models"));
        assert!(roots.dev_override.is_some());
    }

    #[test]
    fn new_defaults_to_minimal_pack_without_bundled_or_override() {
        let roots = ModelRoots::new("/data/models");
        assert_eq!(roots.pack, Pack::Minimal);
        assert!(roots.bundled_root.is_none());
        assert!(roots.dev_override.is_none());
    }

    // ───────────── 包标记探测与成员解析（04） ─────────────

    const TEST_PROFILES: &str = r#"{
        "recommended": { "slots": { "vad": "vad", "asr": "asr", "asr_stream": "asr_stream" } },
        "minimal": { "slots": { "vad": "vad", "asr": "asr" } }
    }"#;

    fn test_manifest() -> Manifest {
        let json = format!(
            r#"{{
                "schema_version": 2,
                "install_dir": "models",
                "models": [
                    {{ "id": "vad", "name": "vad.onnx", "delivery": "required", "purpose": "vad", "core": true, "license": {{ "id": "MIT", "notice": "vad" }}, "tiers": ["A", "B", "C"], "urls": {{ "github": "http://127.0.0.1:1/vad.onnx" }} }},
                    {{ "id": "asr", "name": "asr.onnx", "delivery": "required", "purpose": "asr", "core": true, "license": {{ "id": "MIT", "notice": "asr" }}, "tiers": ["A", "B", "C"], "urls": {{ "github": "http://127.0.0.1:1/asr.onnx" }} }},
                    {{ "id": "asr_stream", "name": "asr_stream.onnx", "purpose": "asr_stream", "license": {{ "id": "MIT", "notice": "stream" }}, "tiers": ["A", "B"], "urls": {{ "github": "http://127.0.0.1:1/asr_stream.onnx" }} }},
                    {{ "id": "extra", "name": "extra.onnx", "purpose": "punct", "license": {{ "id": "MIT", "notice": "extra" }}, "tiers": ["A"], "urls": {{ "github": "http://127.0.0.1:1/extra.onnx" }} }}
                ],
                "profiles": {TEST_PROFILES}
            }}"#
        );
        Manifest::parse(&json).expect("测试清单应可解析")
    }

    fn write_marker(dir: &Path, body: &str) {
        std::fs::write(dir.join(PACK_MARKER), body).expect("写标记");
    }

    const RECOMMENDED_MARKER: &str = r#"{ "pack": "recommended", "schema_version": 2 }"#;

    /// 建一个带标记与可读 `models/` 的资源目录。
    fn recommended_resource_dir(marker: &str) -> tempfile::TempDir {
        let d = tempfile::tempdir().expect("临时目录");
        std::fs::create_dir_all(d.path().join(BUNDLE_SUBDIR)).expect("建 models");
        write_marker(d.path(), marker);
        d
    }

    #[test]
    fn pack_change_reports_only_real_switches() {
        assert_eq!(
            pack_change(Some("recommended"), Pack::Minimal),
            Some(PackChange::Downgraded)
        );
        assert_eq!(
            pack_change(Some("minimal"), Pack::Recommended),
            Some(PackChange::Upgraded)
        );
        assert_eq!(
            pack_change(Some("recommended"), Pack::Recommended),
            None,
            "同包型无一次性说明"
        );
        assert_eq!(pack_change(Some("minimal"), Pack::Minimal), None);
        assert_eq!(pack_change(None, Pack::Recommended), None, "新装不产生换包");
        assert_eq!(
            pack_change(Some("minimal"), Pack::Broken),
            None,
            "损坏包不解释换包"
        );
        assert_eq!(pack_change(Some("bogus"), Pack::Recommended), None);
    }

    #[test]
    fn pack_change_strings_are_stable_for_ipc() {
        assert_eq!(PackChange::Upgraded.as_str(), "upgraded");
        assert_eq!(PackChange::Downgraded.as_str(), "downgraded");
    }

    #[test]
    fn pack_names_are_stable_for_ipc() {
        assert_eq!(Pack::Recommended.as_str(), "recommended");
        assert_eq!(Pack::Minimal.as_str(), "minimal");
        assert_eq!(Pack::Broken.as_str(), "broken");
    }

    #[test]
    fn no_marker_means_minimal_pack() {
        let d = tempfile::tempdir().expect("临时目录");
        std::fs::create_dir_all(d.path().join(BUNDLE_SUBDIR)).expect("建 models");
        let det = detect_pack(Some(d.path()));
        assert_eq!(det.pack, Pack::Minimal);
        assert!(det.bundled_root.is_none());
    }

    #[test]
    fn missing_resource_dir_is_minimal() {
        let det = detect_pack(None);
        assert_eq!(det.pack, Pack::Minimal);
        assert!(det.bundled_root.is_none());
    }

    #[test]
    fn marker_with_readable_models_dir_means_recommended() {
        let d = recommended_resource_dir(RECOMMENDED_MARKER);
        let det = detect_pack(Some(d.path()));
        assert_eq!(det.pack, Pack::Recommended);
        assert_eq!(
            det.bundled_root.as_deref(),
            Some(d.path().join(BUNDLE_SUBDIR).as_path())
        );
    }

    #[test]
    fn marker_without_models_dir_is_broken() {
        let d = tempfile::tempdir().expect("临时目录");
        write_marker(d.path(), RECOMMENDED_MARKER);
        let det = detect_pack(Some(d.path()));
        assert_eq!(det.pack, Pack::Broken);
        assert!(det.bundled_root.is_none());
    }

    #[test]
    fn marker_with_models_file_instead_of_dir_is_broken() {
        let d = tempfile::tempdir().expect("临时目录");
        write_marker(d.path(), RECOMMENDED_MARKER);
        std::fs::write(d.path().join(BUNDLE_SUBDIR), b"not a dir").expect("写文件");
        let det = detect_pack(Some(d.path()));
        assert_eq!(det.pack, Pack::Broken);
        assert!(det.bundled_root.is_none());
    }

    #[test]
    fn marker_that_is_not_json_is_broken() {
        let d = recommended_resource_dir("{ not json");
        let det = detect_pack(Some(d.path()));
        assert_eq!(det.pack, Pack::Broken);
        assert!(det.bundled_root.is_none());
    }

    #[test]
    fn marker_with_unknown_pack_is_broken() {
        let d = recommended_resource_dir(r#"{ "pack": "enterprise", "schema_version": 2 }"#);
        let det = detect_pack(Some(d.path()));
        assert_eq!(det.pack, Pack::Broken);
    }

    #[test]
    fn marker_with_wrong_schema_is_broken() {
        let d = recommended_resource_dir(r#"{ "pack": "recommended", "schema_version": 1 }"#);
        let det = detect_pack(Some(d.path()));
        assert_eq!(det.pack, Pack::Broken);
    }

    #[test]
    fn recommended_members_resolve_to_bundled_root_but_others_stay_user() {
        let d = recommended_resource_dir(RECOMMENDED_MARKER);
        let roots = ModelRoots::with_resource_dir(d.path().join("user"), Some(d.path()));
        let m = test_manifest();
        assert_eq!(roots.pack, Pack::Recommended);

        assert!(roots.sealed_member(&m, "vad"));
        assert!(roots.sealed_member(&m, "asr"));
        assert!(!roots.sealed_member(&m, "extra"), "不在 recommended 内");

        let bundled = d.path().join(BUNDLE_SUBDIR);
        assert_eq!(roots.resolve_member(&m, "vad"), bundled);
        assert_eq!(roots.resolve_member(&m, "asr"), bundled);
        assert_eq!(roots.resolve_member(&m, "extra"), d.path().join("user"));
        assert_eq!(roots.bundled_read_root(), bundled);
    }

    #[test]
    fn minimal_pack_never_seals_members() {
        let d = tempfile::tempdir().expect("临时目录");
        let roots = ModelRoots::with_resource_dir(d.path().join("user"), Some(d.path()));
        let m = test_manifest();
        assert_eq!(roots.pack, Pack::Minimal);
        assert!(!roots.sealed_member(&m, "vad"));
        assert_eq!(roots.resolve_member(&m, "vad"), d.path().join("user"));
        assert_eq!(roots.bundled_read_root(), d.path().join("user"));
    }

    #[test]
    fn broken_pack_seals_nothing_and_reads_user_root() {
        let d = tempfile::tempdir().expect("临时目录");
        write_marker(d.path(), RECOMMENDED_MARKER); // 缺 models/
        let roots = ModelRoots::with_resource_dir(d.path().join("user"), Some(d.path()));
        let m = test_manifest();
        assert_eq!(roots.pack, Pack::Broken);
        assert!(!roots.sealed_member(&m, "vad"));
        assert_eq!(roots.resolve_member(&m, "vad"), d.path().join("user"));
    }

    #[test]
    fn dev_override_is_unique_and_produces_no_bundled_source() {
        let d = recommended_resource_dir(RECOMMENDED_MARKER);
        let mut roots = ModelRoots::with_resource_dir(d.path().join("user"), Some(d.path()));
        roots.dev_override = Some(d.path().join("dev"));
        let m = test_manifest();
        assert_eq!(roots.pack, Pack::Recommended, "包探测照常");
        assert!(!roots.sealed_member(&m, "vad"));
        assert_eq!(roots.resolve_member(&m, "vad"), d.path().join("dev"));
        assert_eq!(roots.bundled_read_root(), d.path().join("dev"));
    }

    /// 冷启动测量（手动跑）：推荐包探测 = 标记读取 + 每成员一次 `stat`，不哈希。
    /// 不对耗时设门禁，只记录 10 次中位数供报告。
    #[test]
    #[ignore = "冷启动测量：手动跑并记录中位数"]
    fn recommended_probe_cold_start_median() {
        use std::time::Instant;
        let m = Manifest::parse(include_str!("../../../spec/models-manifest.json"))
            .expect("内嵌推荐清单应可解析");
        let ids: Vec<String> = m
            .profiles
            .as_ref()
            .expect("v2 清单有 profiles")
            .recommended
            .slots
            .iter()
            .map(|(_, id)| id.to_string())
            .collect();
        assert_eq!(ids.len(), 7, "推荐包 7 个成员");
        let d = recommended_resource_dir(RECOMMENDED_MARKER);
        let roots = ModelRoots::with_resource_dir(d.path().join("user"), Some(d.path()));
        let mut samples = Vec::new();
        for _ in 0..10 {
            let t = Instant::now();
            let det = detect_pack(Some(d.path()));
            std::hint::black_box(&det);
            for id in &ids {
                let e = m.get(id).expect("成员存在");
                // 允许丢弃：性能探针只测解析路径的读取耗时，不校验成员元数据结果。
                let _ = std::fs::metadata(roots.resolve_member(&m, id).join(&e.name));
            }
            samples.push(t.elapsed());
        }
        samples.sort_unstable();
        let median = samples[samples.len() / 2];
        println!(
            "recommended-probe cold-start median = {median:?} (n=10, {:?})",
            samples
        );
        assert!(
            median < std::time::Duration::from_secs(2),
            "明显异常（不是 100ms 门禁，只是防卡死）"
        );
    }
}
