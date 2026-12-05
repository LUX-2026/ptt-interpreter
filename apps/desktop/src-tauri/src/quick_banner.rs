//! 缺项横幅的生产触发源（T-0049 评审 B7）：麦克风权限 / 语音模型 / 虚拟麦克风缺失 → `QuickService::set_banner`。
//!
//! 横幅是菜单与字幕里一行可点的白话提示 + 一个动作（去授权 → `cmd.window.permissions`（向导权限步骤）；去下载 → `cmd.window.models`（设置→模型）；去安装 → `cmd.window.vmic`（向导虚拟麦步骤），
//! 且只在用户确实用发言时才报；“本次不保存历史”见 [`storage_banner`]）。
//! - 纯决策 [`derive_banner`]（优先级 权限 > 模型 > 虚拟麦；向导没做完时不报——向导会带用户走一遍）；
//! - 探测 [`SystemBannerProbe`]：读平台权限状态、`VirtualMicProvider::detect`、模型根目录是否有内容，结果交给 `derive_banner`；
//! - 触发时机（生产接线在 `composition/root.rs`）：启动后一次、权限变化、设备变化（装好 BlackHole 会新增设备）。
//!
//! 局限（见 git 历史）：模型检查只看“模型根目录是否为空”（精确校验需模型库的命令接线，尚未接入 app 层）；
//! 点击落点目前只到“设置”首页，细分落点待前端消费 `quick://open`。**真机未验证**。

use std::sync::Arc;

use ptt_models::roots::ModelRoots;
use ptt_platform::{PermKind, PermState, PermissionManager, VirtualMicProvider};

use crate::composition::Services;
use crate::quick::{Banner, BannerAction, BannerKind};
use crate::tray::text;

/// 探测结果（枚举/布尔，不含任何文本内容）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BannerInputs {
    /// 引导流程已走完（`onboarding.guided`）；流程进行中由向导引导，不叠加横幅。
    pub guided: bool,
    /// 麦克风权限未授予（拒绝 / 还没问过）。
    pub mic_missing: bool,
    /// 核心模型还没准备好（`core_ready=false`，不按目录非空判）。
    pub models_missing: bool,
    /// 虚拟麦克风驱动没装。
    pub vmic_missing: bool,
    /// 内嵌模型清单解析失败（安装包损坏，X-15）：不受 `guided` 限制，优先级最高——此时模型页是空的、向导会空转。
    pub manifest_broken: bool,
}

fn banner(kind: BannerKind, text_key: &str, action_key: &str, cmd: &str) -> Banner {
    Banner {
        kind,
        text: text(text_key),
        action: BannerAction {
            label: text(action_key),
            cmd: cmd.into(),
        },
    }
}

/// “本次不保存历史”的两种原因（前端同一条横幅，文案不同）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageNotice {
    /// 启动时会话库打不开（已回落内存库；损坏的旧库已改名保留，见 `E_DB`）。
    DbUnavailable,
    /// 运行中写库连续失败（多为磁盘满，见 `E_DISK_FULL`）：本场暂停保存，空间恢复后自动恢复。
    SaveFailing,
    /// 配置文件打不开（数据目录不可用），设置只在内存里：本次改的设置关闭后不保留（P3-v2-09-4）。
    ConfigUnsaved,
}

/// “本次不保存历史”横幅；下一步 = 打开 设置→历史（`cmd.window.data`：保留期、清除、占用都在那一页）。
pub fn storage_banner(n: StorageNotice) -> Banner {
    let key = match n {
        StorageNotice::DbUnavailable => "quick.banner.storage_db",
        StorageNotice::SaveFailing => "quick.banner.storage_full",
        StorageNotice::ConfigUnsaved => "quick.banner.config_unsaved",
    };
    banner(
        BannerKind::Storage,
        key,
        "quick.banner.storage_action",
        "cmd.window.data",
    )
}

/// 用户是否在用发言（克隆/虚拟麦）功能：向导的虚拟麦步骤只在“包含发言”的用法下出现，
/// 所以 `onboarding.done_steps` / `later_steps` 里有 `vmic`，或已选了克隆声音包，都算“用发言”。
/// 只看字幕的用户两者都没有，就不该被虚拟麦横幅常驻打扰（发言动作真失败时另有 `E_DRIVER_*` 错误提示）。
pub fn speak_intended(cfg: &ptt_core::Config) -> bool {
    let listed = |path: &str| {
        cfg.get(path)
            .and_then(|v| v.as_array())
            .is_some_and(|a| a.iter().any(|s| s.as_str() == Some("vmic")))
    };
    listed("onboarding.done_steps") || listed("onboarding.later_steps")
}

/// 同一时刻只报一条，优先级：权限 > 模型 > 虚拟麦。
pub fn derive_banner(i: &BannerInputs) -> Option<Banner> {
    if i.manifest_broken {
        return Some(banner(
            BannerKind::Model,
            "quick.banner.manifest_broken",
            "quick.banner.manifest_broken_action",
            "cmd.window.settings",
        ));
    }
    if !i.guided {
        return None;
    }
    if i.mic_missing {
        return Some(banner(
            BannerKind::Perm,
            "quick.banner.perm_mic",
            "quick.banner.perm_mic_action",
            "cmd.window.permissions",
        ));
    }
    if i.models_missing {
        return Some(banner(
            BannerKind::Model,
            "quick.banner.model",
            "quick.banner.model_action",
            "cmd.window.models",
        ));
    }
    if i.vmic_missing {
        return Some(banner(
            BannerKind::Vmic,
            "quick.banner.vmic",
            "quick.banner.vmic_action",
            "cmd.window.vmic",
        ));
    }
    None
}

/// 模型根目录是否“没东西”（不存在或为空）。仅在拿不到模型计划时兜底。
pub fn models_missing(root: &std::path::Path) -> bool {
    std::fs::read_dir(root).map_or(true, |mut d| d.next().is_none())
}

/// 读平台与磁盘现状的探测器。
pub struct SystemBannerProbe {
    pub perms: Arc<dyn PermissionManager>,
    pub vmic: Arc<dyn VirtualMicProvider>,
    pub model_roots: ModelRoots,
}

impl SystemBannerProbe {
    /// `speak_intended`：用户确实用发言功能（见 [`speak_intended`]）；否则虚拟麦缺失不报。
    pub fn inputs(&self, guided: bool, speak_intended: bool) -> BannerInputs {
        BannerInputs {
            guided,
            mic_missing: matches!(
                self.perms.state(PermKind::Microphone),
                PermState::Denied | PermState::NotDetermined | PermState::NeedsSystemSettings
            ),
            models_missing: models_missing(self.model_roots.bundled_read_root()),
            manifest_broken: crate::composition::models_svc::manifest_broken_of(
                crate::ipc_models::MANIFEST_JSON,
            ),
            // 探测出错/平台不支持：不下结论，不报。四态来自 `vmic_guide`。
            vmic_missing: speak_intended
                && matches!(
                    self.vmic.guide_state(),
                    ptt_platform::vmic_guide::VirtualMicState::NotInstalled
                        | ptt_platform::vmic_guide::VirtualMicState::DriverOnDiskNotVisible
                ),
        }
    }

    /// 重新探测并更新横幅（有变化时服务会触发 `tray_state` 发布与菜单重建）。会做少量阻塞 IO，别在 UI 线程调。
    pub fn refresh(&self, svc: &Services) -> bool {
        let guided = svc.config.onboarding_guided();
        let cfg = svc.config.get();
        let mut i = self.inputs(guided, speak_intended(&cfg));
        // `pending` 由后端从 `core_ready` 重算写回；部分下载/部分失败仍留 `models`，横幅不得按目录非空提前消失。
        i.models_missing = svc
            .config
            .onboarding_pending()
            .iter()
            .any(|p| p == "models");
        svc.quick.set_banner(derive_banner(&i))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use ptt_platform::mock;
    use ptt_platform::VmicState;

    fn all_missing() -> BannerInputs {
        BannerInputs {
            guided: true,
            mic_missing: true,
            models_missing: true,
            vmic_missing: true,
            manifest_broken: false,
        }
    }

    /// 验收 32：模型横幅跟后端重算的 `pending`（源自 `core_ready`）走，不按目录非空提前消失。
    #[test]
    fn quick_banner_models_missing_follows_pending_until_core_ready() {
        let d = tempfile::tempdir().unwrap();
        let (p, h) = probe(d.path().to_path_buf());
        h.perms.set_state(PermKind::Microphone, PermState::Granted);
        h.vmic.set_state(VmicState::Present {
            device_id: ptt_platform::DeviceId("bh".into()),
        });
        let svc = Services::in_memory();
        svc.config
            .set_patch(&serde_json::json!({"onboarding": {"guided": true, "pending": ["models"]}}))
            .unwrap();
        assert!(p.refresh(&svc));
        assert_eq!(svc.quick.banner().map(|b| b.kind), Some(BannerKind::Model));
        // 目录里已有部分文件但 pending 未清 → 仍不可关；核心就绪后 pending 清空 → 横幅消失。
        std::fs::write(d.path().join("partial.bin"), b"x").unwrap();
        assert!(!p.refresh(&svc), "pending 未变不重复通知");
        assert_eq!(svc.quick.banner().map(|b| b.kind), Some(BannerKind::Model));
        svc.config
            .set_patch(&serde_json::json!({"onboarding": {"pending": []}}))
            .unwrap();
        assert!(p.refresh(&svc));
        assert!(svc.quick.banner().is_none());
    }

    /// X-15：内嵌清单损坏 → 最高优先级横幅，且向导没做完也要报；解析失败的判定来自真实 `Manifest::parse`。
    #[test]
    fn quick_banner_broken_manifest_wins_and_ignores_onboarding() {
        assert!(!crate::composition::models_svc::manifest_broken_of(
            crate::ipc_models::MANIFEST_JSON
        ));
        assert!(crate::composition::models_svc::manifest_broken_of(
            "{not json"
        ));
        let mut i = all_missing();
        i.guided = false;
        i.manifest_broken = true;
        let b = derive_banner(&i).unwrap();
        assert_eq!(b.kind, BannerKind::Model);
        assert!(!b.text.starts_with("quick."), "缺文案：{}", b.text);
        assert!(b.text.contains("重新安装"));
        assert!(!b.action.label.starts_with("quick."));
    }

    fn kind(i: &BannerInputs) -> Option<BannerKind> {
        derive_banner(i).map(|b| b.kind)
    }

    #[test]
    fn quick_banner_priority_perm_then_model_then_vmic() {
        let mut i = all_missing();
        assert_eq!(kind(&i), Some(BannerKind::Perm));
        i.mic_missing = false;
        assert_eq!(kind(&i), Some(BannerKind::Model));
        i.models_missing = false;
        assert_eq!(kind(&i), Some(BannerKind::Vmic));
        i.vmic_missing = false;
        assert_eq!(kind(&i), None);
    }

    #[test]
    fn quick_banner_silent_until_wizard_done() {
        let mut i = all_missing();
        i.guided = false;
        assert_eq!(kind(&i), None);
    }

    #[test]
    fn quick_banner_each_kind_has_plain_text_and_a_way_out() {
        for (flag, want_label, want_cmd) in [
            (0, "去授权", "cmd.window.permissions"),
            (1, "去下载", "cmd.window.models"),
            (2, "去安装", "cmd.window.vmic"),
        ] {
            let i = BannerInputs {
                guided: true,
                mic_missing: flag == 0,
                models_missing: flag == 1,
                vmic_missing: flag == 2,
                manifest_broken: false,
            };
            let b = derive_banner(&i).unwrap();
            assert_eq!(b.action.label, want_label);
            assert_eq!(b.action.cmd, want_cmd);
            assert!(!b.text.starts_with("quick."), "缺文案：{}", b.text);
        }
    }

    fn probe(dir: std::path::PathBuf) -> (SystemBannerProbe, mock::MockHandles) {
        probe_roots(ModelRoots::new(dir))
    }

    fn probe_roots(roots: ModelRoots) -> (SystemBannerProbe, mock::MockHandles) {
        let (svc, h) = mock::build();
        (
            SystemBannerProbe {
                perms: svc.perms.clone(),
                vmic: svc.vmic.clone(),
                model_roots: roots,
            },
            h,
        )
    }

    #[test]
    fn quick_banner_probe_reads_platform_state_and_model_dir() {
        let d = tempfile::tempdir().unwrap();
        let (p, h) = probe(d.path().to_path_buf());
        h.perms.set_state(PermKind::Microphone, PermState::Granted);
        h.vmic.set_state(VmicState::Present {
            device_id: ptt_platform::DeviceId("bh".into()),
        });
        // 模型目录是空的 → 缺模型
        assert_eq!(kind(&p.inputs(true, true)), Some(BannerKind::Model));
        std::fs::write(d.path().join("sense-voice.onnx"), b"x").unwrap();
        assert_eq!(kind(&p.inputs(true, true)), None);
        // 拒绝麦克风 → 权限横幅；装了虚拟麦也不影响
        h.perms.set_state(PermKind::Microphone, PermState::Denied);
        assert_eq!(kind(&p.inputs(true, true)), Some(BannerKind::Perm));
        h.perms.set_state(PermKind::Microphone, PermState::Granted);
        // 虚拟麦缺失 → 虚拟麦横幅；探测出错不下结论
        h.vmic.set_state(VmicState::Missing);
        assert_eq!(kind(&p.inputs(true, true)), Some(BannerKind::Vmic));
        // 只看字幕的用户（没用发言）不报
        assert_eq!(kind(&p.inputs(true, false)), None);
        h.vmic.set_state(VmicState::Installing);
        // 驱动在盘但系统没枚举到（装完未重启）：同样要引导，不能当作已就绪。
        assert_eq!(kind(&p.inputs(true, true)), Some(BannerKind::Vmic));
    }

    /// `dev_override` 置位时只查覆盖目录；用户根有内容也不回退。
    #[test]
    fn quick_banner_models_missing_reads_only_the_injected_root() {
        let user = tempfile::tempdir().unwrap();
        std::fs::write(user.path().join("sense-voice.onnx"), b"x").unwrap();
        let dev = tempfile::tempdir().unwrap();
        let roots = ModelRoots {
            user_root: user.path().to_path_buf(),
            bundled_root: None,
            pack: ptt_models::roots::Pack::Minimal,
            dev_override: Some(dev.path().to_path_buf()),
        };
        let (p, h) = probe_roots(roots);
        h.perms.set_state(PermKind::Microphone, PermState::Granted);
        h.vmic.set_state(VmicState::Present {
            device_id: ptt_platform::DeviceId("bh".into()),
        });
        assert_eq!(
            kind(&p.inputs(true, true)),
            Some(BannerKind::Model),
            "覆盖目录为空时不得回退用户根"
        );
        std::fs::write(dev.path().join("sense-voice.onnx"), b"x").unwrap();
        assert_eq!(kind(&p.inputs(true, true)), None);
    }

    #[test]
    fn quick_banner_models_missing_reads_bundled_root_when_pack_is_recommended() {
        let user = tempfile::tempdir().unwrap(); // 首启 user 目录为空
        let bundled = tempfile::tempdir().unwrap();
        std::fs::write(bundled.path().join("vad.onnx"), b"x").unwrap();
        let roots = ModelRoots {
            user_root: user.path().to_path_buf(),
            bundled_root: Some(bundled.path().to_path_buf()),
            pack: ptt_models::roots::Pack::Recommended,
            dev_override: None,
        };
        let (p, h) = probe_roots(roots);
        h.perms.set_state(PermKind::Microphone, PermState::Granted);
        h.vmic.set_state(VmicState::Present {
            device_id: ptt_platform::DeviceId("bh".into()),
        });
        assert_eq!(
            kind(&p.inputs(true, true)),
            None,
            "推荐包有随包模型，不得因 user 目录为空报缺模型"
        );
    }

    #[test]
    fn quick_banner_speak_intended_reads_wizard_steps() {
        let svc = Services::in_memory();
        assert!(
            !speak_intended(&svc.config.get()),
            "默认（只看字幕）不算用发言"
        );
        svc.config
            .set_patch(&serde_json::json!({"onboarding": {"later_steps": ["vmic"]}}))
            .unwrap();
        assert!(speak_intended(&svc.config.get()));
        svc.config
            .set_patch(
                &serde_json::json!({"onboarding": {"later_steps": [], "done_steps": ["vmic"]}}),
            )
            .unwrap();
        assert!(speak_intended(&svc.config.get()));
    }

    /// G06（只增不改）：新值（perms|ai|mode）与旧值混写时，`vmic` 判定行为不变；单有新值不算“用发言”。
    #[test]
    fn quick_banner_vmic_judgement_unchanged_by_new_onboarding_values() {
        let svc = Services::in_memory();
        svc.config
            .set_patch(&serde_json::json!({"onboarding": {"done_steps": ["perms", "ai", "mode"]}}))
            .unwrap();
        assert!(!speak_intended(&svc.config.get()), "只有新值：不算用发言");
        svc.config
            .set_patch(&serde_json::json!({"onboarding": {"done_steps": ["perms", "vmic"]}}))
            .unwrap();
        assert!(speak_intended(&svc.config.get()), "旧值 vmic 仍然有效");
    }

    #[test]
    fn quick_banner_storage_banner_has_plain_text_and_data_page_exit() {
        for n in [StorageNotice::DbUnavailable, StorageNotice::SaveFailing] {
            let b = storage_banner(n);
            assert_eq!(b.kind, BannerKind::Storage);
            assert_eq!(b.action.cmd, "cmd.window.data");
            assert!(!b.text.starts_with("quick."), "缺文案：{}", b.text);
            assert!(!b.action.label.starts_with("quick."));
        }
    }

    #[test]
    fn quick_banner_refresh_sets_and_clears_service_banner_and_reports_change() {
        let d = tempfile::tempdir().unwrap();
        let (p, h) = probe(d.path().to_path_buf());
        h.perms.set_state(PermKind::Microphone, PermState::Granted);
        h.vmic.set_state(VmicState::Missing);
        std::fs::write(d.path().join("m.onnx"), b"x").unwrap();
        let svc = Services::in_memory();
        // in_memory 配置里向导没完成 → 不报
        assert!(!p.refresh(&svc));
        assert!(svc.quick.banner().is_none());
        svc.config
            .set_patch(&serde_json::json!({"onboarding": {"guided": true}}))
            .unwrap();
        // 向导完成但没用发言：虚拟麦缺失也不报
        assert!(!p.refresh(&svc));
        svc.config
            .set_patch(&serde_json::json!({"onboarding": {"later_steps": ["vmic"]}}))
            .unwrap();
        assert!(p.refresh(&svc));
        assert_eq!(svc.quick.banner().map(|b| b.kind), Some(BannerKind::Vmic));
        assert!(!p.refresh(&svc), "没变化不重复通知");
        h.vmic.set_state(VmicState::Present {
            device_id: ptt_platform::DeviceId("bh".into()),
        });
        assert!(p.refresh(&svc));
        assert!(svc.quick.banner().is_none());
    }
}
