//! 组合根里的模型根构造：保持既有优先级，产出唯一一份 [`ModelRoots`]。
//!
//! 优先级（沿用改造前的解析顺序）：
//! `PTT_MODELS_DIR` > `<数据目录>/models`（存在时）> 仓库 `.cache/models`（存在时）> `<数据目录>/models` 或仓库路径。
//! 前两者是开发覆盖，`resolve()` 时只查覆盖目录、不回退。

use std::path::{Path, PathBuf};

use ptt_models::manifest::Manifest;
use ptt_models::roots::ModelRoots;

/// 清单成员 `id` 的落盘路径：`<该成员读取根>/<artifact.name>`。
///
/// 读取根由 [`ModelRoots::resolve_member`] 决定（推荐包成员 = `Resources/models`，其余 = user/覆盖根）；
/// 名字只来自 [`crate::ipc_models::artifact`]（清单契约的唯一落盘名），不扫目录、不按 URL 另推一套。
pub fn member_path(roots: &ModelRoots, id: &str) -> Option<PathBuf> {
    let manifest = Manifest::parse(crate::ipc_models::MANIFEST_JSON).ok()?;
    member_path_in(roots, &manifest, id)
}

/// 同 [`member_path`]，复用已解析的清单。
pub fn member_path_in(roots: &ModelRoots, manifest: &Manifest, id: &str) -> Option<PathBuf> {
    let entry = manifest.get(id).ok()?;
    let (name, _) = crate::ipc_models::artifact(manifest, entry);
    if name.is_empty() || name.contains(['/', '\\']) || name == "." || name == ".." {
        return None;
    }
    Some(roots.resolve_member(manifest, id).join(name))
}

/// 本进程的模型根。生产只经 [`Services`](super::Services) 消费，测试可用
/// [`Services::with_model_roots`](super::Services::with_model_roots) 直接注入。
///
/// `resource_dir` 是安装包资源目录（`<Resources>`）：带 `model-pack.json` 时为推荐包。
pub fn for_app(data_dir: Option<&Path>, resource_dir: Option<&Path>) -> ModelRoots {
    for_app_with_sources(
        data_dir,
        resource_dir,
        std::env::var_os("PTT_MODELS_DIR").map(PathBuf::from),
        dev_cache_dir(),
    )
}

/// 仓库开发缓存（与改造前 `model_root` 的回落路径一致）。
fn dev_cache_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../.cache/models")
}

/// 纯函数版本，便于不改进程环境的单测：`env_override` 与 `dev_cache` 由调用方给出。
fn for_app_with_sources(
    data_dir: Option<&Path>,
    resource_dir: Option<&Path>,
    env_override: Option<PathBuf>,
    dev_cache: PathBuf,
) -> ModelRoots {
    let user_root = data_dir
        .map(|d| d.join("models"))
        .unwrap_or_else(|| dev_cache.clone());
    let mut roots = ModelRoots::with_resource_dir(user_root, resource_dir);
    if let Some(root) = env_override {
        roots.dev_override = Some(root);
        return roots;
    }
    if roots.user_root.is_dir() {
        return roots;
    }
    if dev_cache.is_dir() {
        roots.dev_override = Some(dev_cache);
    }
    roots
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn write_recommended_marker(res: &Path) {
        use ptt_models::roots::{BUNDLE_SUBDIR, PACK_MARKER};
        std::fs::create_dir_all(res.join(BUNDLE_SUBDIR)).unwrap();
        std::fs::write(
            res.join(PACK_MARKER),
            r#"{ "pack": "recommended", "schema_version": 2 }"#,
        )
        .unwrap();
    }

    /// 用户数据目录下的 `models/` 已存在：它就是要用的根，不带开发覆盖。
    #[test]
    fn existing_user_root_wins_over_dev_cache() {
        let data = tempfile::tempdir().unwrap();
        let user = data.path().join("models");
        std::fs::create_dir_all(&user).unwrap();
        let missing_dev = data.path().join("missing-cache");
        let roots = for_app_with_sources(Some(data.path()), None, None, missing_dev);
        assert_eq!(roots.resolve(), user);
        assert!(roots.dev_override.is_none());
    }

    /// `PTT_MODELS_DIR` 置位时唯一生效，即使数据目录里的模型根存在。
    #[test]
    fn env_override_is_unique_even_when_user_root_exists() {
        let data = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(data.path().join("models")).unwrap();
        let env = data.path().join("env-models");
        let roots = for_app_with_sources(
            Some(data.path()),
            None,
            Some(env.clone()),
            data.path().join("dev"),
        );
        assert_eq!(roots.resolve(), env);
        assert!(roots.dev_override.is_some());
    }

    /// 用户根不存在、开发缓存存在：解析回落到开发缓存并标记为覆盖；
    /// 写入目标 `user_root` 仍是数据目录下的模型根。
    #[test]
    fn dev_cache_is_used_only_when_user_root_is_missing() {
        let data = tempfile::tempdir().unwrap();
        let dev = tempfile::tempdir().unwrap();
        let roots = for_app_with_sources(Some(data.path()), None, None, dev.path().to_path_buf());
        assert_eq!(roots.resolve(), dev.path());
        assert_eq!(roots.user_root, data.path().join("models"));
        assert!(roots.dev_override.is_some());
    }

    /// 都不存在：给出数据目录下的模型根路径（不提前创建）。
    #[test]
    fn fallback_is_the_user_root_path_when_nothing_exists() {
        let data = tempfile::tempdir().unwrap();
        let roots = for_app_with_sources(
            Some(data.path()),
            None,
            None,
            data.path().join("missing-cache"),
        );
        assert_eq!(roots.resolve(), data.path().join("models"));
        assert!(roots.dev_override.is_none());
    }

    /// 资源目录带推荐包标记：包型与 `bundled_root` 进注入的根，`user_root` 仍是写入目标。
    #[test]
    fn recommended_pack_marker_is_detected_from_the_resource_dir() {
        use ptt_models::roots::{Pack, BUNDLE_SUBDIR, PACK_MARKER};
        let data = tempfile::tempdir().unwrap();
        let res = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(res.path().join(BUNDLE_SUBDIR)).unwrap();
        std::fs::write(
            res.path().join(PACK_MARKER),
            r#"{ "pack": "recommended", "schema_version": 2 }"#,
        )
        .unwrap();
        let roots = for_app_with_sources(
            Some(data.path()),
            Some(res.path()),
            None,
            data.path().join("missing-cache"),
        );
        assert_eq!(roots.pack, Pack::Recommended);
        assert_eq!(roots.bundled_root, Some(res.path().join(BUNDLE_SUBDIR)));
        assert_eq!(roots.resolve(), data.path().join("models"));
    }

    /// 05：成员路径 = 该成员的读取根 + 清单 `artifact.name`；推荐成员走 Resources，非成员仍走 user 根。
    #[test]
    fn member_path_uses_each_members_read_root_and_artifact_name() {
        use ptt_models::roots::{Pack, BUNDLE_SUBDIR};
        let data = tempfile::tempdir().unwrap();
        let res = tempfile::tempdir().unwrap();
        write_recommended_marker(res.path());
        let roots = for_app_with_sources(
            Some(data.path()),
            Some(res.path()),
            None,
            data.path().join("missing-cache"),
        );
        assert_eq!(roots.pack, Pack::Recommended);
        let bundled = res.path().join(BUNDLE_SUBDIR);
        assert_eq!(
            member_path(&roots, "vad"),
            Some(bundled.join("silero_vad.onnx"))
        );
        assert_eq!(
            member_path(&roots, "asr"),
            Some(bundled.join("sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17"))
        );
        assert_eq!(
            member_path(&roots, "asr_stream"),
            Some(bundled.join(
                "sherpa-onnx-x-asr-480ms-streaming-zipformer-transducer-zh-en-punct-int8-2026-06-05"
            ))
        );
        assert_eq!(
            member_path(&roots, "punct"),
            Some(
                bundled.join("sherpa-onnx-punct-ct-transformer-zh-en-vocab272727-2024-04-12-int8")
            )
        );
        assert_eq!(
            member_path(&roots, "spk_embed"),
            Some(bundled.join("3dspeaker_speech_campplus_sv_zh_en_16k-common_advanced.onnx"))
        );
        assert_eq!(
            member_path(&roots, "tts_melo"),
            Some(bundled.join("vits-melo-tts-zh_en"))
        );
        assert_eq!(
            member_path(&roots, "tts_vctk"),
            Some(bundled.join("vits-vctk"))
        );
        // 非推荐成员（Kokoro）不随包：解析仍在 user 根。
        assert_eq!(
            member_path(&roots, "tts_fixed"),
            Some(data.path().join("models/kokoro-int8-multi-lang-v1_1"))
        );
        assert_eq!(member_path(&roots, "no_such_model"), None);
    }

    /// 开发覆盖下成员路径只查覆盖根，不回退 Resources。
    #[test]
    fn member_path_follows_dev_override_only() {
        let data = tempfile::tempdir().unwrap();
        let res = tempfile::tempdir().unwrap();
        write_recommended_marker(res.path());
        let env = data.path().join("env-models");
        let roots = for_app_with_sources(
            Some(data.path()),
            Some(res.path()),
            Some(env.clone()),
            data.path().join("dev"),
        );
        assert_eq!(
            member_path(&roots, "tts_melo"),
            Some(env.join("vits-melo-tts-zh_en"))
        );
    }

    /// 开发覆盖不产生 bundled 来源，但包探测照常（用于 UI）。
    #[test]
    fn env_override_keeps_pack_detection_without_bundled_source() {
        use ptt_models::roots::{Pack, BUNDLE_SUBDIR, PACK_MARKER};
        let data = tempfile::tempdir().unwrap();
        let res = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(res.path().join(BUNDLE_SUBDIR)).unwrap();
        std::fs::write(
            res.path().join(PACK_MARKER),
            r#"{ "pack": "recommended", "schema_version": 2 }"#,
        )
        .unwrap();
        let env = data.path().join("env-models");
        let roots = for_app_with_sources(
            Some(data.path()),
            Some(res.path()),
            Some(env.clone()),
            data.path().join("dev"),
        );
        assert_eq!(roots.pack, Pack::Recommended);
        assert_eq!(roots.resolve(), env);
        assert!(roots.dev_override.is_some());
    }
}
