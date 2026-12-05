//! 模型根：组合根构造一次并注入，所有模型解析路径只读这一份。
//!
//! 本模块只管「根从哪来」：`user_root` 是用户数据目录，`bundled_root` 是随包资源目录，
//! `pack` 是安装包类型，`dev_override` 是开发/测试用的唯一根覆盖（`PTT_MODELS_DIR` / `.cache/models`）。

use std::path::{Path, PathBuf};

/// 安装包类型：无标记 = [`Pack::Minimal`]；有标记且资源目录可读 = [`Pack::Recommended`]；
/// 有标记但目录缺失/不可读 = [`Pack::Broken`]。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Pack {
    #[default]
    Minimal,
    Recommended,
    Broken,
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
}
