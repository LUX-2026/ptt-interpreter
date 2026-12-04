//! 正在出声的应用（v1 卡 06，A6）：只读「此刻有输出流的应用」事实，以及按应用采集的纯解析逻辑。
//!
//! 平台无关部分都在这里：macOS 的 CoreAudio 进程对象枚举只负责收集 `OutputReader` /
//! `RunningApp`，再调用 [`merge`]；采集侧把 bundle id 过滤列表交给 [`resolve_selected`] 解析成
//! 进程对象 id。规则（参考 Sokuji 的做法，跨语言重实现，不抄代码）：
//! - helper / 子进程按 bundle id 前缀归并到正在运行的宿主应用（WebKit 归 Safari）；
//! - 本应用自身永不列出、永不进入采集包含列表；
//! - 只列出「有输出流」的应用（输入流不算出声）；同名同 bundle 去重；
//! - 排序：名称小写升序，再按 bundle id。

use std::collections::{HashMap, HashSet};

use crate::mic_routes::{owner_of, RunningApp};
use crate::types::PResult;

/// 此刻正在出声的一个应用（名称 + bundle id，供设置页多选）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudibleApp {
    pub bundle_id: String,
    pub name: String,
}

/// 一条 CoreAudio 进程对象读数（只关心是否在输出）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputReader {
    pub bundle_id: String,
    pub running_output: bool,
}

/// 一个 CoreAudio 进程对象（采集侧解析 bundle id 过滤用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessObject {
    /// CoreAudio `AudioObjectID`（macOS 上为 u32）。
    pub object_id: u32,
    pub bundle_id: String,
}

/// 平台能力：只读列出此刻正在出声的应用。系统级读不到返回 `Err`；
/// `Ok(vec![])` = 读到了且没有应用在出声。blocking（CoreAudio / NSWorkspace 查询）。
pub trait AudioAppFacts: Send + Sync {
    fn audible_apps(&self) -> PResult<Vec<AudibleApp>>;
}

/// 纯归并：进程对象读数 + 运行应用 → 正在出声的应用列表。
pub fn merge(
    readers: &[OutputReader],
    running: &[RunningApp],
    own_bundle_id: &str,
) -> Vec<AudibleApp> {
    let names: HashMap<&str, &str> = running
        .iter()
        .map(|a| (a.bundle_id.as_str(), a.name.as_str()))
        .collect();
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<AudibleApp> = Vec::new();
    for r in readers {
        if !r.running_output || r.bundle_id.is_empty() {
            continue;
        }
        let owner = owner_of(&r.bundle_id, &names).unwrap_or(r.bundle_id.as_str());
        if owner == own_bundle_id {
            continue;
        }
        if !seen.insert(owner.to_string()) {
            continue;
        }
        let name = names
            .get(owner)
            .copied()
            .map(str::to_owned)
            .unwrap_or_else(|| owner.to_string());
        out.push(AudibleApp {
            bundle_id: owner.to_string(),
            name,
        });
    }
    out.sort_by(|a, b| {
        (a.name.to_lowercase(), &a.bundle_id).cmp(&(b.name.to_lowercase(), &b.bundle_id))
    });
    out
}

/// 把 bundle id 过滤列表解析成要加入 mixdown tap 的进程对象 id。
///
/// 命中规则：进程对象的 bundle id 与所选应用**完全相等**或形如 `{所选}.` 前缀（helper / 子进程）。
/// 本应用自身的对象永不入选。`apps` 为空时返回空列表（调用方走全局 tap，不用本函数）。
/// 结果保序去重。
pub fn resolve_selected(
    objects: &[ProcessObject],
    apps: &[String],
    own_bundle_id: &str,
) -> Vec<u32> {
    if apps.is_empty() {
        return Vec::new();
    }
    let mut seen: HashSet<u32> = HashSet::new();
    let mut out = Vec::new();
    for o in objects {
        if o.bundle_id.is_empty() || o.bundle_id == own_bundle_id {
            continue;
        }
        let hit = apps.iter().any(|a| {
            let a = a.trim();
            !a.is_empty() && (o.bundle_id == a || o.bundle_id.starts_with(&format!("{a}.")))
        });
        if hit && seen.insert(o.object_id) {
            out.push(o.object_id);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(bundle: &str, output: bool) -> OutputReader {
        OutputReader {
            bundle_id: bundle.to_string(),
            running_output: output,
        }
    }
    fn app(bundle: &str, name: &str) -> RunningApp {
        RunningApp {
            bundle_id: bundle.to_string(),
            name: name.to_string(),
        }
    }
    fn obj(id: u32, bundle: &str) -> ProcessObject {
        ProcessObject {
            object_id: id,
            bundle_id: bundle.to_string(),
        }
    }
    const OW: &str = "com.local.tongchuanxiang";

    #[test]
    fn audible_lists_only_output_apps_and_merges_helpers() {
        let out = merge(
            &[
                r("com.google.Chrome", true),
                r("com.google.Chrome.helper", true),
                r("us.zoom.xos", false),
                r("com.example.silent", false),
            ],
            &[app("com.google.Chrome", "Google Chrome")],
            OW,
        );
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].name, "Google Chrome");
        assert_eq!(out[0].bundle_id, "com.google.Chrome");
    }

    #[test]
    fn own_app_is_never_listed() {
        let out = merge(
            &[r(OW, true), r("us.zoom.xos", true)],
            &[app(OW, "同传箱"), app("us.zoom.xos", "Zoom")],
            OW,
        );
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].bundle_id, "us.zoom.xos");
    }

    #[test]
    fn unknown_owner_uses_bundle_id_as_name_and_dedups() {
        let out = merge(
            &[r("com.example.player", true), r("com.example.player", true)],
            &[],
            OW,
        );
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].name, "com.example.player");
    }

    #[test]
    fn sorted_by_name() {
        let out = merge(
            &[
                r("us.zoom.xos", true),
                r("com.apple.Music", true),
                r("com.google.Chrome", true),
            ],
            &[
                app("us.zoom.xos", "Zoom"),
                app("com.apple.Music", "Music"),
                app("com.google.Chrome", "Google Chrome"),
            ],
            OW,
        );
        let names: Vec<&str> = out.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["Google Chrome", "Music", "Zoom"]);
    }

    #[test]
    fn empty_means_nothing_playing() {
        assert!(merge(&[], &[], OW).is_empty());
        assert!(merge(
            &[r("us.zoom.xos", false)],
            &[app("us.zoom.xos", "Zoom")],
            OW
        )
        .is_empty());
    }

    #[test]
    fn resolve_matches_exact_prefix_and_helpers() {
        let objects = [
            obj(1, "us.zoom.xos"),
            obj(2, "us.zoom.xos.helper"),
            obj(3, "com.google.Chrome.helper"),
            obj(4, "us.zoom.cph"),
            obj(5, OW),
        ];
        let apps = vec!["us.zoom.xos".to_string(), "com.google.Chrome".to_string()];
        assert_eq!(resolve_selected(&objects, &apps, OW), vec![1, 2, 3]);
    }

    #[test]
    fn resolve_never_includes_self_even_if_selected() {
        let objects = [obj(1, OW)];
        let apps = vec![OW.to_string()];
        assert!(resolve_selected(&objects, &apps, OW).is_empty());
    }

    #[test]
    fn resolve_empty_filter_returns_empty_not_all() {
        let objects = [obj(1, "us.zoom.xos"), obj(2, "com.google.Chrome")];
        assert!(resolve_selected(&objects, &[], OW).is_empty());
    }

    #[test]
    fn resolve_no_match_is_empty_not_all() {
        let objects = [obj(1, "us.zoom.xos")];
        let apps = vec!["com.microsoft.teams2".to_string()];
        assert!(resolve_selected(&objects, &apps, OW).is_empty());
    }
}
