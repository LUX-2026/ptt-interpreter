//! 缺项横幅的生产触发源（T-0049 评审 B7）：麦克风/系统声音权限、模型、安装包、虚拟麦克风缺失 → `QuickService::set_banner`。
//!
//! 横幅是菜单与字幕里一行可点的白话提示 + 一个动作（去授权 → `cmd.window.permissions`（向导权限步骤）；去下载 → `cmd.window.models`（设置→模型）；去安装 → `cmd.window.vmic`（向导虚拟麦步骤），
//! 且只在用户确实用发言时才报；“本次不保存历史”见 [`storage_banner`]）。
//! - 唯一判定源 [`crate::onboarding_entry::entry_state`]：优先级 权限 > 模型 > 虚拟麦；向导没做完时不报
//!   （包损坏例外——向导会空转）；换包降级（C4）命中时不返回模型卡，该次启动不显示常驻阻断；
//! - 探测 [`SystemBannerProbe`]：读平台权限状态、`VirtualMicProvider::guide_state`、模型根目录与后端重算的
//!   `onboarding.pending`，交给同一份入口判定；
//! - 触发时机（生产接线在 `composition/root.rs` 与 `lib::refresh_entry`）：启动后一次、模型批次完成、
//!   权限变化、设备变化（装好 BlackHole 会新增设备）。
//!
//! 局限（见 git 历史）：模型检查跟 `onboarding.pending`（后端按 `core_ready` 重算），不按目录非空判。
//! 动作已按卡面落到 `cmd.window.permissions|models|vmic|settings`；**真机未验证**。

use std::sync::Arc;

use ptt_models::roots::{ModelRoots, Pack};
use ptt_platform::{PermissionManager, VirtualMicProvider};

use crate::composition::Services;
use crate::onboarding_entry::{EntryCard, EntryInputs, EntryVmicState};
use crate::quick::{Banner, BannerAction, BannerKind};
use crate::tray::text;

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

/// 用户是否在用发言（虚拟麦）功能：旧步骤标记里有 `vmic`，或运行期 `speak.mode` 不是 `off`
/// （`hold`/`auto` 都是用户主动选了发言），都算“用发言”。默认 `off` 的只看字幕用户仍不打扰
/// （发言动作真失败时另有 `E_DRIVER_*` 错误提示）。
pub fn speak_intended(cfg: &ptt_core::Config) -> bool {
    let listed = |path: &str| {
        cfg.get(path)
            .and_then(|v| v.as_array())
            .is_some_and(|a| a.iter().any(|s| s.as_str() == Some("vmic")))
    };
    listed("onboarding.done_steps")
        || listed("onboarding.later_steps")
        || !matches!(cfg.speak_mode(), ptt_core::speak_mode::SpeakMode::Off)
}

/// 入口卡面 → 唯一横幅。优先级由 [`crate::onboarding_entry::entry_state`] 决定，这里只选文案与落点。
/// `manifest_broken` 只影响包损坏时的文案（清单解析失败 vs 安装包缺成员），不参与优先级。
pub fn banner_for(
    i: &EntryInputs,
    card: Option<EntryCard>,
    manifest_broken: bool,
) -> Option<Banner> {
    Some(match card? {
        // 只读有主窗顶部自己的横幅（`ReadOnlyBanner`），不占缺项横幅槽。
        EntryCard::ConfigReadOnly => return None,
        EntryCard::Permissions => {
            // `entry_state` 的权限卡同时覆盖系统声音与麦克风；文案按实际缺的那项选，不把系统声音说成麦克风。
            let (text_key, action_key) = if !i.foundations.microphone {
                ("quick.banner.perm_mic", "quick.banner.perm_mic_action")
            } else {
                (
                    "quick.banner.perm_system_audio",
                    "quick.banner.perm_mic_action",
                )
            };
            banner(
                BannerKind::Perm,
                text_key,
                action_key,
                "cmd.window.permissions",
            )
        }
        EntryCard::PackBroken => {
            let (text_key, action_key, cmd) = if manifest_broken {
                (
                    "quick.banner.manifest_broken",
                    "quick.banner.manifest_broken_action",
                    "cmd.window.settings",
                )
            } else {
                (
                    "quick.banner.pack_broken",
                    "quick.banner.pack_broken_action",
                    "cmd.window.models",
                )
            };
            banner(BannerKind::Model, text_key, action_key, cmd)
        }
        // C4：换包降级后的首次启动一次性说明。`entry_state` 此时不返回模型卡，因此 C2a 不会同时出现。
        EntryCard::PackDowngraded => banner(
            BannerKind::Model,
            "quick.banner.pack_downgraded",
            "quick.banner.model_action",
            "cmd.window.models",
        ),
        EntryCard::Models => banner(
            BannerKind::Model,
            "quick.banner.model",
            "quick.banner.model_action",
            "cmd.window.models",
        ),
        EntryCard::Vmic => banner(
            BannerKind::Vmic,
            "quick.banner.vmic",
            "quick.banner.vmic_action",
            "cmd.window.vmic",
        ),
    })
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
    /// 入口判定的全部输入：平台权限/虚拟麦、配置、后端重算的 `pending` 与启动捕获的 `pack_change`。
    /// 纯快照，不做写入；`speak_requested` 只在用户确实用发言时为 true。
    fn inputs(&self, svc: &Services, manifest_broken: bool) -> EntryInputs {
        let cfg = svc.config.get();
        let guided = svc.config.onboarding_guided();
        let pending = svc.config.onboarding_pending();
        let mut foundations =
            crate::entry_foundations(Some(self.perms.as_ref()), &cfg, &self.model_roots);
        // 模型就绪跟后端重算的 `pending` 走（部分下载/部分失败仍留 `models`），不按目录非空提前消失。
        foundations.models = !pending.iter().any(|p| p == "models");
        EntryInputs {
            // 清单损坏按“安装包损坏”处理：向导期间也要报，不能让向导拿着空清单空转。
            pack: if manifest_broken {
                Pack::Broken
            } else {
                self.model_roots.pack
            },
            pack_notice: cfg.get_str("ui.pack_notice").map(str::to_owned),
            pack_change: svc.pack_change(),
            read_only: svc.config.notes().read_only.is_some(),
            guided,
            step: u8::try_from(cfg.get_i64("onboarding.step").unwrap_or(1)).unwrap_or(1),
            persisted_pending: pending,
            persisted_done: cfg.get_bool("onboarding.done").unwrap_or(false),
            foundations,
            vmic: match self.vmic.guide_state() {
                ptt_platform::vmic_guide::VirtualMicState::Ready { .. } => EntryVmicState::Ready,
                ptt_platform::vmic_guide::VirtualMicState::DriverOnDiskNotVisible => {
                    EntryVmicState::DriverOnDiskNotVisible
                }
                ptt_platform::vmic_guide::VirtualMicState::NotInstalled => {
                    EntryVmicState::NotInstalled
                }
                ptt_platform::vmic_guide::VirtualMicState::ReadFailed => EntryVmicState::ReadFailed,
            },
            speak_requested: speak_intended(&cfg),
        }
    }

    /// 重新探测并更新横幅（有变化时服务会触发 `tray_state` 发布与菜单重建）。会做少量阻塞 IO，别在 UI 线程调。
    pub fn refresh(&self, svc: &Services) -> bool {
        let manifest_broken =
            crate::composition::models_svc::manifest_broken_of(crate::ipc_models::MANIFEST_JSON);
        let i = self.inputs(svc, manifest_broken);
        let mut card = crate::onboarding_entry::entry_state(i.clone()).card;
        // C4 本次启动只展示一次：实际选中后记已展示，后续重算回到常规卡片（C2a 等）。
        if card == Some(EntryCard::PackDowngraded) && !svc.mark_pack_notice_shown() {
            let mut without_change = i.clone();
            without_change.pack_change = None;
            card = crate::onboarding_entry::entry_state(without_change).card;
        }
        svc.quick.set_banner(banner_for(&i, card, manifest_broken))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use ptt_platform::mock;
    use ptt_platform::{PermKind, PermState, VmicState};

    /// 验收 32：模型横幅跟后端重算的 `pending`（源自 `core_ready`）走，不按目录非空提前消失。
    #[test]
    fn quick_banner_models_missing_follows_pending_until_core_ready() {
        let d = tempfile::tempdir().unwrap();
        let (p, h) = probe(d.path().to_path_buf());
        h.perms.set_state(PermKind::Microphone, PermState::Granted);
        h.perms.set_state(PermKind::SystemAudio, PermState::Granted);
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

    /// C4 换包说明：引导未完成不展示；引导完成后本次启动只展示一次，之后回到模型卡。
    #[test]
    fn pack_downgrade_card_shows_once_per_boot_and_only_after_guided() {
        let d = tempfile::tempdir().unwrap();
        let (p, h) = probe(d.path().to_path_buf());
        h.perms.set_state(PermKind::Microphone, PermState::Granted);
        h.perms.set_state(PermKind::SystemAudio, PermState::Granted);
        h.vmic.set_state(VmicState::Present {
            device_id: ptt_platform::DeviceId("bh".into()),
        });
        let svc = Services::in_memory();
        svc.config
            .set_patch(&serde_json::json!({"onboarding": {"guided": false, "pending": ["models"]}}))
            .unwrap();
        svc.set_pack_change(ptt_models::roots::PackChange::Downgraded);
        let c4 = text("quick.banner.pack_downgraded");

        let _ = p.refresh(&svc);
        assert!(
            svc.quick.banner().is_none(),
            "guided=false 不展示 C4（向导不空转）"
        );

        svc.config
            .set_patch(&serde_json::json!({"onboarding": {"guided": true}}))
            .unwrap();
        assert!(p.refresh(&svc));
        assert_eq!(
            svc.quick.banner().map(|b| b.text),
            Some(c4.clone()),
            "引导完成后首次展示 C4"
        );
        assert!(p.refresh(&svc));
        let second = svc.quick.banner();
        assert_ne!(second.as_ref().map(|b| b.text.as_str()), Some(c4.as_str()));
        assert_eq!(
            second.map(|b| b.kind),
            Some(BannerKind::Model),
            "C4 展示过一次后回到模型卡"
        );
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
        let i = EntryInputs {
            pack: Pack::Broken,
            guided: false,
            ..EntryInputs::default()
        };
        let card = crate::onboarding_entry::entry_state(i.clone()).card;
        assert_eq!(card, Some(EntryCard::PackBroken));
        let b = banner_for(&i, card, true).unwrap();
        assert_eq!(b.kind, BannerKind::Model);
        assert!(!b.text.starts_with("quick."), "缺文案：{}", b.text);
        assert!(b.text.contains("重新安装"));
        assert!(!b.action.label.starts_with("quick."));
    }

    #[test]
    fn quick_banner_priority_perm_then_model_then_vmic() {
        let base = EntryInputs {
            pack: Pack::Recommended,
            guided: true,
            step: 4,
            foundations: facts(true, false, true, false),
            vmic: EntryVmicState::NotInstalled,
            speak_requested: true,
            ..EntryInputs::default()
        };
        let kind = |i: EntryInputs| {
            let card = crate::onboarding_entry::entry_state(i.clone()).card;
            banner_for(&i, card, false).map(|b| b.kind)
        };
        assert_eq!(kind(base.clone()), Some(BannerKind::Perm));
        assert_eq!(
            kind(EntryInputs {
                foundations: facts(true, true, true, false),
                ..base.clone()
            }),
            Some(BannerKind::Model)
        );
        assert_eq!(
            kind(EntryInputs {
                foundations: all_ok(),
                ..base.clone()
            }),
            Some(BannerKind::Vmic)
        );
        assert_eq!(
            kind(EntryInputs {
                foundations: all_ok(),
                vmic: EntryVmicState::Ready,
                ..base
            }),
            None
        );
    }

    #[test]
    fn quick_banner_silent_until_wizard_done() {
        let i = EntryInputs {
            pack: Pack::Recommended,
            guided: false,
            foundations: facts(false, false, false, false),
            vmic: EntryVmicState::NotInstalled,
            speak_requested: true,
            ..EntryInputs::default()
        };
        let card = crate::onboarding_entry::entry_state(i.clone()).card;
        assert_eq!(card, None);
        assert_eq!(banner_for(&i, card, false).map(|b| b.kind), None);
    }

    #[test]
    fn quick_banner_each_kind_has_plain_text_and_a_way_out() {
        let cases = [
            (
                EntryInputs {
                    pack: Pack::Recommended,
                    guided: true,
                    foundations: facts(true, false, true, true),
                    vmic: EntryVmicState::Ready,
                    ..EntryInputs::default()
                },
                "去授权",
                "cmd.window.permissions",
            ),
            (
                EntryInputs {
                    pack: Pack::Recommended,
                    guided: true,
                    foundations: facts(true, true, true, false),
                    vmic: EntryVmicState::Ready,
                    ..EntryInputs::default()
                },
                "去下载",
                "cmd.window.models",
            ),
            (
                EntryInputs {
                    pack: Pack::Recommended,
                    guided: true,
                    foundations: all_ok(),
                    vmic: EntryVmicState::NotInstalled,
                    speak_requested: true,
                    ..EntryInputs::default()
                },
                "去安装",
                "cmd.window.vmic",
            ),
        ];
        for (i, want_label, want_cmd) in cases {
            let card = crate::onboarding_entry::entry_state(i.clone()).card;
            let b = banner_for(&i, card, false).unwrap();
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
    fn quick_banner_probe_reads_platform_state_and_pending() {
        let d = tempfile::tempdir().unwrap();
        let (p, h) = probe(d.path().to_path_buf());
        h.perms.set_state(PermKind::Microphone, PermState::Granted);
        h.perms.set_state(PermKind::SystemAudio, PermState::Granted);
        h.vmic.set_state(VmicState::Present {
            device_id: ptt_platform::DeviceId("bh".into()),
        });
        let svc = Services::in_memory();
        svc.config
            .set_patch(&serde_json::json!({"onboarding": {"guided": true, "pending": ["models"]}}))
            .unwrap();
        assert_eq!(svc.quick.banner().map(|b| b.kind), None);
        assert!(p.refresh(&svc));
        assert_eq!(svc.quick.banner().map(|b| b.kind), Some(BannerKind::Model));

        // 拒绝麦克风 → 权限横幅优先于模型；装了虚拟麦也不影响。
        h.perms.set_state(PermKind::Microphone, PermState::Denied);
        assert!(p.refresh(&svc));
        assert_eq!(svc.quick.banner().map(|b| b.kind), Some(BannerKind::Perm));
        h.perms.set_state(PermKind::Microphone, PermState::Granted);

        // 模型就绪后，用发言的用户看到虚拟麦横幅；只看字幕的用户不报。
        svc.config
            .set_patch(&serde_json::json!({"onboarding": {"pending": [], "later_steps": ["vmic"]}}))
            .unwrap();
        h.vmic.set_state(VmicState::Missing);
        assert!(p.refresh(&svc));
        assert_eq!(svc.quick.banner().map(|b| b.kind), Some(BannerKind::Vmic));
        h.vmic.set_state(VmicState::Installing);
        // 驱动在盘但系统没枚举到（装完未重启）：同样要引导，不能当作已就绪。
        assert!(!p.refresh(&svc), "同一种缺项不重复通知");
        assert_eq!(svc.quick.banner().map(|b| b.kind), Some(BannerKind::Vmic));
        svc.config
            .set_patch(&serde_json::json!({"onboarding": {"later_steps": []}}))
            .unwrap();
        assert!(p.refresh(&svc));
        assert!(svc.quick.banner().is_none(), "只看字幕的用户不报虚拟麦");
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

    /// 新向导只写 perms/ai，用户选了「按住说话/一直说」时靠运行期 `speak.mode` 判定为在用发言。
    #[test]
    fn quick_banner_speak_intended_reads_runtime_mode() {
        let svc = Services::in_memory();
        svc.config
            .set_patch(&serde_json::json!({"speak": {"mode": "hold"}}))
            .unwrap();
        assert!(
            speak_intended(&svc.config.get()),
            "mode=hold 且无步骤标记 → 用发言"
        );
        svc.config
            .set_patch(&serde_json::json!({
                "speak": {"mode": "off"},
                "onboarding": {"done_steps": [], "later_steps": []}
            }))
            .unwrap();
        assert!(
            !speak_intended(&svc.config.get()),
            "mode=off 且无步骤标记 → 不算用发言"
        );
        svc.config
            .set_patch(&serde_json::json!({"onboarding": {"done_steps": ["vmic"]}}))
            .unwrap();
        assert!(
            speak_intended(&svc.config.get()),
            "旧步骤标记 vmic 仍然有效"
        );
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

    // ───────── 工单 22：入口判定 → 唯一横幅（消费点） ─────────

    use crate::onboarding_entry::{EntryCard, EntryInputs, EntryVmicState};
    use ptt_capability::wizard_steps::Foundations;
    use ptt_models::roots::{Pack, PackChange};

    fn facts(system_audio: bool, microphone: bool, translate: bool, models: bool) -> Foundations {
        Foundations {
            system_audio,
            microphone,
            translate,
            models,
        }
    }

    fn all_ok() -> Foundations {
        facts(true, true, true, true)
    }

    fn entry(i: EntryInputs) -> (EntryInputs, Option<EntryCard>) {
        let card = crate::onboarding_entry::entry_state(i.clone()).card;
        (i, card)
    }

    /// 验收 37：模型缺失横幅跟 `guided`（不是 `done`）走，已完成引导仍可见。
    #[test]
    fn quick_banner_uses_entry_state_and_keeps_model_visible_after_onboarding() {
        let (i, card) = entry(EntryInputs {
            pack: Pack::Minimal,
            guided: true,
            step: 4,
            persisted_done: false,
            foundations: facts(true, true, true, false),
            vmic: EntryVmicState::Ready,
            ..EntryInputs::default()
        });
        assert_eq!(card, Some(EntryCard::Models));
        let b = banner_for(&i, card, false).expect("模型缺失要可见");
        assert_eq!(b.kind, BannerKind::Model);
        assert_eq!(b.text, text("quick.banner.model"));

        // 向导没走完：由向导承载，不叠横幅。
        let (i, card) = entry(EntryInputs {
            pack: Pack::Minimal,
            guided: false,
            step: 2,
            foundations: facts(false, false, false, false),
            ..EntryInputs::default()
        });
        assert_eq!(card, None);
        assert!(banner_for(&i, card, false).is_none());
    }

    /// C4 命中时不返回模型卡，因此该次启动不显示 C2a 常驻横幅。
    #[test]
    fn quick_banner_c4_suppresses_model_blocking_banner() {
        let (i, card) = entry(EntryInputs {
            pack: Pack::Minimal,
            pack_notice: Some("recommended".into()),
            pack_change: Some(PackChange::Downgraded),
            guided: true,
            step: 4,
            persisted_done: false,
            foundations: facts(true, true, true, false),
            vmic: EntryVmicState::Ready,
            ..EntryInputs::default()
        });
        assert_eq!(card, Some(EntryCard::PackDowngraded));
        let b = banner_for(&i, card, false).expect("C4 要有一次说明");
        assert_eq!(b.kind, BannerKind::Model);
        assert_eq!(b.text, text("quick.banner.pack_downgraded"));
        assert_ne!(b.text, text("quick.banner.model"), "C4 不冒充 C2a");

        // 下次启动：pack_change 已清空 → 回到常驻 C2a。
        let (i, card) = entry(EntryInputs {
            pack: Pack::Minimal,
            pack_notice: Some("minimal".into()),
            guided: true,
            step: 4,
            persisted_done: false,
            foundations: facts(true, true, true, false),
            vmic: EntryVmicState::Ready,
            ..EntryInputs::default()
        });
        assert_eq!(card, Some(EntryCard::Models));
        assert_eq!(
            banner_for(&i, card, false).map(|b| b.text),
            Some(text("quick.banner.model"))
        );
    }

    /// 权限卡同时覆盖系统声音与麦克风，不能把系统声音缺失说成麦克风。
    #[test]
    fn quick_banner_permission_covers_system_audio_and_microphone() {
        let (i, card) = entry(EntryInputs {
            pack: Pack::Recommended,
            guided: true,
            foundations: facts(true, false, true, true),
            ..EntryInputs::default()
        });
        let b = banner_for(&i, card, false).unwrap();
        assert_eq!(b.text, text("quick.banner.perm_mic"));

        let (i, card) = entry(EntryInputs {
            pack: Pack::Recommended,
            guided: true,
            foundations: facts(false, true, true, true),
            ..EntryInputs::default()
        });
        let b = banner_for(&i, card, false).unwrap();
        assert_eq!(b.text, text("quick.banner.perm_system_audio"));
        assert_eq!(b.action.cmd, "cmd.window.permissions");
    }

    /// 包损坏/清单损坏用同一张 model 槽，但文案不同；向导期间仍报。
    #[test]
    fn quick_banner_broken_pack_has_reinstall_copy_even_during_wizard() {
        let (i, card) = entry(EntryInputs {
            pack: Pack::Broken,
            guided: false,
            foundations: facts(false, false, false, false),
            ..EntryInputs::default()
        });
        assert_eq!(card, Some(EntryCard::PackBroken));
        let b = banner_for(&i, card, false).unwrap();
        assert_eq!(b.kind, BannerKind::Model);
        assert_eq!(b.text, text("quick.banner.pack_broken"));
        assert!(!b.text.starts_with("quick."), "缺文案：{}", b.text);

        let b = banner_for(&i, card, true).unwrap();
        assert_eq!(b.text, text("quick.banner.manifest_broken"));
    }

    /// 17 个入口场景的消费点：开窗只看 guided，横幅只由 entry_state 的卡面决定。
    #[test]
    fn quick_banner_17_entry_scenarios_have_expected_banner_and_startup_window() {
        struct Case {
            name: &'static str,
            inputs: EntryInputs,
            want_wizard: bool,
            want_banner: Option<BannerKind>,
        }
        let old = |pack: Pack| EntryInputs {
            pack,
            pack_notice: Some(pack.as_str().to_string()),
            guided: true,
            step: 4,
            persisted_done: true,
            foundations: all_ok(),
            vmic: EntryVmicState::Ready,
            ..EntryInputs::default()
        };
        let cases = vec![
            Case {
                name: "1 new install recommended",
                inputs: EntryInputs {
                    pack: Pack::Recommended,
                    guided: false,
                    step: 2,
                    foundations: facts(false, false, false, true),
                    vmic: EntryVmicState::NotInstalled,
                    ..EntryInputs::default()
                },
                want_wizard: true,
                want_banner: None,
            },
            Case {
                name: "2 new install with blackhole",
                inputs: EntryInputs {
                    pack: Pack::Recommended,
                    guided: false,
                    step: 2,
                    foundations: facts(false, false, false, true),
                    vmic: EntryVmicState::Ready,
                    ..EntryInputs::default()
                },
                want_wizard: true,
                want_banner: None,
            },
            Case {
                name: "3 new install other vmic",
                inputs: EntryInputs {
                    pack: Pack::Recommended,
                    guided: false,
                    step: 2,
                    foundations: facts(false, false, false, true),
                    vmic: EntryVmicState::OtherDeviceDetected,
                    ..EntryInputs::default()
                },
                want_wizard: true,
                want_banner: None,
            },
            Case {
                name: "4 new install minimal",
                inputs: EntryInputs {
                    pack: Pack::Minimal,
                    guided: false,
                    step: 2,
                    foundations: facts(false, false, false, false),
                    vmic: EntryVmicState::NotInstalled,
                    ..EntryInputs::default()
                },
                want_wizard: true,
                want_banner: None,
            },
            Case {
                name: "5 upgrade same recommended",
                inputs: old(Pack::Recommended),
                want_wizard: false,
                want_banner: None,
            },
            Case {
                name: "6 upgrade same minimal",
                inputs: old(Pack::Minimal),
                want_wizard: false,
                want_banner: None,
            },
            Case {
                name: "7 reinstall app",
                inputs: old(Pack::Recommended),
                want_wizard: false,
                want_banner: None,
            },
            Case {
                name: "8 recommended to minimal",
                inputs: EntryInputs {
                    pack: Pack::Minimal,
                    pack_notice: Some("recommended".into()),
                    pack_change: Some(PackChange::Downgraded),
                    guided: true,
                    step: 4,
                    persisted_done: false,
                    foundations: facts(true, true, true, false),
                    vmic: EntryVmicState::Ready,
                    ..EntryInputs::default()
                },
                want_wizard: false,
                want_banner: Some(BannerKind::Model),
            },
            Case {
                name: "9 minimal to recommended",
                inputs: EntryInputs {
                    pack: Pack::Recommended,
                    pack_notice: Some("minimal".into()),
                    pack_change: Some(PackChange::Upgraded),
                    guided: true,
                    step: 4,
                    persisted_done: true,
                    foundations: all_ok(),
                    vmic: EntryVmicState::Ready,
                    ..EntryInputs::default()
                },
                want_wizard: false,
                want_banner: None,
            },
            Case {
                name: "10 read only downgrade",
                inputs: EntryInputs {
                    pack: Pack::Recommended,
                    read_only: true,
                    guided: false,
                    step: 3,
                    foundations: facts(true, true, false, false),
                    vmic: EntryVmicState::NotInstalled,
                    ..EntryInputs::default()
                },
                want_wizard: false,
                want_banner: None,
            },
            Case {
                name: "11 migration missing permission",
                inputs: EntryInputs {
                    pack: Pack::Recommended,
                    pack_notice: Some("recommended".into()),
                    guided: true,
                    step: 4,
                    persisted_done: false,
                    foundations: facts(true, false, true, false),
                    vmic: EntryVmicState::NotInstalled,
                    ..EntryInputs::default()
                },
                want_wizard: false,
                want_banner: Some(BannerKind::Perm),
            },
            Case {
                name: "12 config rebuilt",
                inputs: EntryInputs {
                    pack: Pack::Recommended,
                    guided: false,
                    step: 1,
                    foundations: all_ok(),
                    vmic: EntryVmicState::Ready,
                    ..EntryInputs::default()
                },
                want_wizard: true,
                want_banner: None,
            },
            Case {
                name: "13 config rebuilt models present",
                inputs: EntryInputs {
                    pack: Pack::Minimal,
                    guided: false,
                    step: 2,
                    foundations: facts(false, false, false, true),
                    vmic: EntryVmicState::Ready,
                    ..EntryInputs::default()
                },
                want_wizard: true,
                want_banner: None,
            },
            Case {
                name: "14 driver on disk not visible",
                inputs: EntryInputs {
                    vmic: EntryVmicState::DriverOnDiskNotVisible,
                    ..old(Pack::Recommended)
                },
                want_wizard: false,
                want_banner: None,
            },
            Case {
                name: "15 old user without vmic",
                inputs: EntryInputs {
                    vmic: EntryVmicState::NotInstalled,
                    ..old(Pack::Recommended)
                },
                want_wizard: false,
                want_banner: None,
            },
            Case {
                name: "16 ready vmic after wizard",
                inputs: EntryInputs {
                    vmic: EntryVmicState::Ready,
                    ..old(Pack::Recommended)
                },
                want_wizard: false,
                want_banner: None,
            },
            Case {
                name: "17 selected vmic missing",
                inputs: EntryInputs {
                    vmic: EntryVmicState::SelectedDeviceMissing,
                    ..old(Pack::Recommended)
                },
                want_wizard: false,
                want_banner: None,
            },
        ];
        assert_eq!(cases.len(), 17);
        for c in cases {
            let actions = crate::onboarding_entry::entry_state(c.inputs.clone());
            assert_eq!(actions.open_wizard, c.want_wizard, "{}", c.name);
            // 启动窗走生产判定 `ConfigService::onboarding_guided()`：只读访问视为流程已结束。
            let effective_guided = c.inputs.read_only || c.inputs.guided;
            assert_eq!(
                crate::tray::startup_windows_for(effective_guided)
                    .contains(&crate::windows::WindowKind::Wizard),
                c.want_wizard,
                "{} 启动窗",
                c.name
            );
            assert_eq!(
                banner_for(&c.inputs, actions.card, false).map(|b| b.kind),
                c.want_banner,
                "{} 横幅",
                c.name
            );
        }
    }

    #[test]
    fn quick_banner_refresh_sets_and_clears_service_banner_and_reports_change() {
        let d = tempfile::tempdir().unwrap();
        let (p, h) = probe(d.path().to_path_buf());
        h.perms.set_state(PermKind::Microphone, PermState::Granted);
        h.perms.set_state(PermKind::SystemAudio, PermState::Granted);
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
