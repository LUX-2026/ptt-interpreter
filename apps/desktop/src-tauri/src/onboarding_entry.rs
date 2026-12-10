//! 首启入口判定（工单 07 / 19 / `spec/ipc/05-wizard-auto.md`）。
//!
//! 本模块分两层：
//! - [`entry_state`]：纯判定层（无 IO / Tauri / 时钟），由包型、四项地基、`guided`、`read_only` 与虚拟麦实况
//!   决定是否开向导、开哪一步、重算 `done/pending`、是否写 `pack_notice`、显示哪张卡。生产消费点：
//!   `quick_banner::SystemBannerProbe` 用同一份判定选唯一横幅（启动、模型批次、权限/设备变化后刷新）。
//! - [`refresh`]：启动、模型批次与权限/设备事件后的合并写（由四项地基重算 `onboarding.pending` / `done`）。
//!
//! `guided`（流程层）与 `done`（地基层）不互相冒充：
//! - 自动开向导只看 `guided`（`ConfigService::onboarding_guided`）。
//! - `done` 每次重算后写回；环境退化会如实反映，不依赖用户重走向导。

use ptt_capability::wizard_steps::{Foundations, ONBOARDING_STEP_COUNT};
use ptt_core::AppError;
use ptt_models::roots::{Pack, PackChange};

use crate::composition::config_svc::ConfigService;

/// 四项地基 → `pending` 枚举（固定顺序，未知值不在此产生）。
/// `speak_required` = 有效发言模式为 hold/auto；只听时麦克风不进 `pending`（票 132 PERM-7）。
pub fn pending_of(f: Foundations, speak_required: bool) -> Vec<String> {
    f.missing(speak_required)
        .into_iter()
        .map(|m| m.as_str().to_string())
        .collect()
}

/// 入口层看到的虚拟麦实况（只用于决定要不要给入口，不复制 #18 的状态机）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EntryVmicState {
    /// 设备已被系统枚举到。
    Ready,
    /// 没找到目标设备，也没有驱动在盘的证据。
    #[default]
    NotInstalled,
    /// 驱动在盘，系统还没加载；只给重启，不给“去安装”。
    DriverOnDiskNotVisible,
    /// 读设备清单失败：状态未知，不伪装成未安装。
    ReadFailed,
}

/// 判定层给出的唯一主卡（同一时刻只显示一张；向导期间为空）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryCard {
    /// 配置只读（更新版本 / 迁移失败），不写任何键。
    ConfigReadOnly,
    /// 已引导但系统声音或麦克风权限未授予。
    Permissions,
    /// 安装包不完整 / 损坏，只给重装引导。
    PackBroken,
    /// 推荐→最小的一次性说明；显示期间不显示“模型未就绪”卡。
    PackDowngraded,
    /// 模型未就绪（阻断）。
    Models,
    /// 虚拟麦缺失；仅用户按下「说话」时出现，启动不弹。
    Vmic,
}

/// 入口判定的全部输入。全部是枚举/布尔/字符串快照，不含 IO 句柄。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryInputs {
    /// 探测到的包型。
    pub pack: Pack,
    /// `ui.pack_notice` 旧值；新装为 `None`，只用于判断是否还要写新值。
    pub pack_notice: Option<String>,
    /// 本次启动捕获的换包方向（在写 `ui.pack_notice` 之前由 `roots::pack_change` 算出）。
    /// C4 用它而不是再比较 `pack_notice`：启动时通知已先写新值，事后再比较永远不会不同。
    pub pack_change: Option<PackChange>,
    /// 配置只读（更新版本 / 迁移失败）：不写任何键。
    pub read_only: bool,
    /// `onboarding.guided`：流程层是否已走完。
    pub guided: bool,
    /// `onboarding.step`：下次续走；越界收敛到 1..=4。
    pub step: u8,
    /// 持久化的 `onboarding.pending`（可能含未知值或乱序）。
    pub persisted_pending: Vec<String>,
    /// 持久化的 `onboarding.done`。
    pub persisted_done: bool,
    /// 四项地基实况；`models` 即 `core_ready`。
    pub foundations: Foundations,
    /// 虚拟麦实况。
    pub vmic: EntryVmicState,
    /// 用户是否刚按下「说话」；启动/轮询为 false。
    pub speak_requested: bool,
    /// 有效发言模式为 hold/auto（麦克风是必需权限）；只听（off）时麦克风地基不参与 `done`（票 132 PERM-7）。
    pub speak_required: bool,
}

impl Default for EntryInputs {
    fn default() -> Self {
        Self {
            pack: Pack::default(),
            pack_notice: None,
            pack_change: None,
            read_only: false,
            guided: false,
            step: 0,
            persisted_pending: Vec::new(),
            persisted_done: false,
            foundations: Foundations::default(),
            vmic: EntryVmicState::default(),
            speak_requested: false,
            // 未声明时按含发言处理：宁可多要麦克风，也不让发言用户漏掉权限（与前端 null 同口径）。
            speak_required: true,
        }
    }
}

/// 本次要写回的键；`None` 表示不写。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EntryWrites {
    pub pending: Option<Vec<String>>,
    pub done: Option<bool>,
    /// 只在可写、当前包不是 `Broken`、且与旧值不同时给出。
    pub pack_notice: Option<Pack>,
}

/// 入口判定的全部输出。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryActions {
    pub open_wizard: bool,
    /// 开向导时落在哪一步（已收敛到 1..=4）。
    pub wizard_step: u8,
    pub card: Option<EntryCard>,
    /// 本次真实换包方向；新装/同包型/损坏包/只读为 `None`。
    pub pack_change: Option<PackChange>,
    pub writes: EntryWrites,
}

fn vmic_needs_entry(state: EntryVmicState) -> bool {
    matches!(
        state,
        EntryVmicState::NotInstalled | EntryVmicState::DriverOnDiskNotVisible
    )
}

fn pack_notice_write(previous: Option<&str>, current: Pack) -> Option<Pack> {
    // 损坏包不是合法的 `ui.pack_notice` 值；保留旧值，等重装后再说明。
    if current == Pack::Broken {
        return None;
    }
    (previous != Some(current.as_str())).then_some(current)
}

/// 纯入口判定：同一输入重复调用结果一致，不读时钟、不碰文件、不依赖 Tauri。
///
/// 卡面优先级：只读 → 包损坏（向导期间仍报）→ 权限 → 包损坏 → 换包降级 → 模型 → 虚拟麦。
/// `!guided` 时只保留包损坏（向导期间不叠加一次性说明）；换包降级卡命中时不再返回模型卡。
pub fn entry_state(i: EntryInputs) -> EntryActions {
    let open_wizard = !i.read_only && !i.guided;
    // spec：非法 step（<1/>4）一律回落 1（欢迎），不是夹到 4。
    let wizard_step = if (1..=ONBOARDING_STEP_COUNT).contains(&i.step) {
        i.step
    } else {
        1
    };
    let pending = pending_of(i.foundations, i.speak_required);
    let done = i.foundations.all_ok(i.speak_required);
    let change = if i.read_only { None } else { i.pack_change };
    let writes = if i.read_only {
        EntryWrites::default()
    } else {
        EntryWrites {
            pending: (i.persisted_pending != pending).then(|| pending.clone()),
            done: (i.persisted_done != done).then_some(done),
            pack_notice: pack_notice_write(i.pack_notice.as_deref(), i.pack),
        }
    };
    let card = if i.read_only {
        Some(EntryCard::ConfigReadOnly)
    } else if !i.guided {
        // 向导负责权限/模型/虚拟麦；只有安装包损坏例外，不能让向导空转。
        (i.pack == Pack::Broken).then_some(EntryCard::PackBroken)
    } else if !i.foundations.system_audio || (i.speak_required && !i.foundations.microphone) {
        Some(EntryCard::Permissions)
    } else if i.pack == Pack::Broken {
        Some(EntryCard::PackBroken)
    } else if change == Some(PackChange::Downgraded)
        && i.pack == Pack::Minimal
        && !i.foundations.models
    {
        Some(EntryCard::PackDowngraded)
    } else if !i.foundations.models {
        Some(EntryCard::Models)
    } else if i.speak_requested && vmic_needs_entry(i.vmic) {
        Some(EntryCard::Vmic)
    } else {
        None
    };
    EntryActions {
        open_wizard,
        wizard_step,
        card,
        pack_change: change,
        writes,
    }
}

/// 重算并写回 `onboarding.pending` / `onboarding.done`。只读配置不写；返回是否有变化。
///
/// `allow_done_downgrade=false` 用于**发言模式变化**触发的重算：换模式不是环境变化，权限/模型退化由
/// 权限、设备、模型事件负责写回；这里只让 `done` 由 false→true（切到 `off` 后麦克风不再是必需项要能补齐），
/// 不拿同一批地基快照把已完成的 `done` 撤成 false——否则一次 ⌃⌥M 就会把直通与采集闸一起关掉。
pub fn refresh(
    config: &ConfigService,
    facts: Foundations,
    speak_required: bool,
    allow_done_downgrade: bool,
) -> Result<bool, AppError> {
    if config.notes().read_only.is_some() {
        return Ok(false);
    }
    let pending = pending_of(facts, speak_required);
    let done = facts.all_ok(speak_required);
    let before_pending = config.onboarding_pending();
    let before_done = config.get().get_bool("onboarding.done").unwrap_or(false);
    let done_write = (before_done != done && (allow_done_downgrade || done)).then_some(done);
    if before_pending == pending && done_write.is_none() {
        return Ok(false);
    }
    let mut patch = serde_json::json!({ "onboarding": { "pending": pending } });
    if let Some(d) = done_write {
        patch["onboarding"]["done"] = serde_json::Value::Bool(d);
    }
    config.set_patch(&patch)?;
    Ok(true)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use std::fs;

    fn all_ok() -> Foundations {
        Foundations {
            system_audio: true,
            microphone: true,
            translate: true,
            models: true,
        }
    }

    fn open(contents: &[u8]) -> (tempfile::TempDir, ConfigService) {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("config.json"), contents).unwrap();
        let s = ConfigService::open(d.path()).unwrap();
        (d, s)
    }

    /// 验收 13/25/32：`pending` 固定顺序，未知/乱序输入不改变顺序。
    #[test]
    fn pending_uses_fixed_order() {
        let f = Foundations {
            system_audio: false,
            microphone: true,
            translate: false,
            models: false,
        };
        assert_eq!(
            pending_of(f, true),
            vec!["system_audio", "translate", "models"]
        );
        assert!(pending_of(all_ok(), true).is_empty());
    }

    /// 验收 25/36：模型补齐后重算 → pending 清空、done 写回；重复调用无副作用。
    #[test]
    fn refresh_writes_pending_and_done_idempotently() {
        let (_d, s) = open(br#"{"schema_version": 6}"#);
        let missing_models = Foundations {
            models: false,
            ..all_ok()
        };
        assert!(refresh(&s, missing_models, true, true).unwrap());
        assert_eq!(s.onboarding_pending(), vec!["models".to_string()]);
        assert!(!s.onboarding_done());
        assert!(
            !refresh(&s, missing_models, true, true).unwrap(),
            "重复调用不重复写"
        );

        assert!(refresh(&s, all_ok(), true, true).unwrap());
        assert!(s.onboarding_pending().is_empty());
        assert!(s.onboarding_done(), "四项全通 → done=true");
        assert!(!refresh(&s, all_ok(), true, true).unwrap());
    }

    /// 只读配置：不写 pending/done，也不改原文件。
    #[test]
    fn refresh_never_writes_read_only() {
        let (d, s) = open(br#"{"schema_version": 99}"#);
        let original = fs::read(d.path().join("config.json")).unwrap();
        assert!(!refresh(&s, Foundations::default(), true, true).unwrap());
        assert_eq!(fs::read(d.path().join("config.json")).unwrap(), original);
    }

    /// 模式变化（`allow_done_downgrade=false`）：切到 `off` 后麦克风不再是必需项，`done` 允许 false→true。
    #[test]
    fn mode_change_refresh_upgrades_done_when_mic_is_no_longer_required() {
        let (_d, s) = open(br#"{"schema_version": 6}"#);
        let mic_missing = Foundations {
            microphone: false,
            ..all_ok()
        };
        assert!(refresh(&s, mic_missing, true, false).unwrap());
        assert_eq!(s.onboarding_pending(), vec!["microphone".to_string()]);
        assert!(!s.onboarding_done());
        assert!(refresh(&s, mic_missing, false, false).unwrap());
        assert!(s.onboarding_pending().is_empty());
        assert!(
            s.onboarding_done(),
            "切到 off 后麦克风不再是必需项 → done 补齐"
        );
    }

    /// 模式变化不拿同一批地基快照把已完成的 `done` 撤掉（换模式不是环境变化）；
    /// 同一份事实走权限/设备事件路径（`allow_done_downgrade=true`）才如实降级。
    #[test]
    fn mode_change_refresh_never_downgrades_done() {
        let (_d, s) = open(br#"{"schema_version": 6}"#);
        assert!(refresh(&s, all_ok(), true, true).unwrap());
        assert!(s.onboarding_done(), "前置：已完成");
        let sys_missing = Foundations {
            system_audio: false,
            ..all_ok()
        };
        assert!(refresh(&s, sys_missing, false, false).unwrap());
        assert_eq!(s.onboarding_pending(), vec!["system_audio".to_string()]);
        assert!(
            s.onboarding_done(),
            "模式变化不得把已完成的 done 撤成 false"
        );
        assert!(refresh(&s, sys_missing, false, true).unwrap());
        assert!(!s.onboarding_done(), "权限/设备事件路径照常如实降级");
    }

    // ───────── entry_state：17 个入口场景（首启 / 升级 / 换包 / 降级 / 换机 / 重装 / 虚拟麦） ─────────

    fn facts(system_audio: bool, microphone: bool, translate: bool, models: bool) -> Foundations {
        Foundations {
            system_audio,
            microphone,
            translate,
            models,
        }
    }

    /// 老用户：流程层已走完，同包型。
    fn old_user(pack: Pack) -> EntryInputs {
        EntryInputs {
            pack,
            pack_notice: Some(pack.as_str().to_string()),
            guided: true,
            step: 4,
            persisted_done: true,
            foundations: all_ok(),
            vmic: EntryVmicState::Ready,
            ..EntryInputs::default()
        }
    }

    /// #1 全新安装 · 推荐包：开向导，不叠加卡。
    #[test]
    fn entry_matrix_01_new_install_recommended_opens_wizard() {
        let a = entry_state(EntryInputs {
            pack: Pack::Recommended,
            guided: false,
            step: 2,
            foundations: facts(false, false, false, true),
            vmic: EntryVmicState::NotInstalled,
            ..EntryInputs::default()
        });
        assert!(a.open_wizard);
        assert_eq!(a.wizard_step, 2);
        assert_eq!(a.card, None);
        assert_eq!(a.pack_change, None, "新装不是换包");
        assert_eq!(a.writes.pack_notice, Some(Pack::Recommended));
    }

    /// #2 全新安装 · 推荐包，机器已装 BlackHole：仍开向导，虚拟麦就绪不改变开窗。
    #[test]
    fn entry_matrix_02_new_install_recommended_with_blackhole_opens_wizard() {
        let a = entry_state(EntryInputs {
            pack: Pack::Recommended,
            guided: false,
            step: 2,
            foundations: facts(false, false, false, true),
            vmic: EntryVmicState::Ready,
            speak_requested: true,
            ..EntryInputs::default()
        });
        assert!(a.open_wizard);
        assert_eq!(a.card, None);
        assert_eq!(a.writes.pack_notice, Some(Pack::Recommended));
    }

    /// #4 全新安装 · 最小包：包型只决定模型从哪来，不决定是否开向导。
    #[test]
    fn entry_matrix_04_new_install_minimal_opens_wizard() {
        let a = entry_state(EntryInputs {
            pack: Pack::Minimal,
            guided: false,
            step: 2,
            foundations: facts(false, false, false, false),
            vmic: EntryVmicState::NotInstalled,
            speak_requested: true,
            ..EntryInputs::default()
        });
        assert!(a.open_wizard);
        assert_eq!(a.card, None);
        assert_eq!(a.writes.pack_notice, Some(Pack::Minimal));
    }

    /// #5 老用户升级 · 推荐→推荐：不向导、无卡、无写。
    #[test]
    fn entry_matrix_05_upgrade_same_recommended_pack_is_silent() {
        let a = entry_state(old_user(Pack::Recommended));
        assert!(!a.open_wizard);
        assert_eq!(a.card, None);
        assert_eq!(a.pack_change, None);
        assert_eq!(a.writes.pending, None);
        assert_eq!(a.writes.done, None);
        assert_eq!(a.writes.pack_notice, None);
    }

    /// #6 老用户升级 · 最小→最小：新增可选成员只标“可追加”，不弹卡。
    #[test]
    fn entry_matrix_06_upgrade_same_minimal_pack_is_silent() {
        let a = entry_state(old_user(Pack::Minimal));
        assert!(!a.open_wizard);
        assert_eq!(a.card, None, "同包型升级不弹卡");
        assert_eq!(a.pack_change, None);
    }

    /// #7 覆盖安装 / 重装 App：配置还在，不重开向导。
    #[test]
    fn entry_matrix_07_reinstall_with_config_is_silent() {
        let a = entry_state(old_user(Pack::Recommended));
        assert!(!a.open_wizard);
        assert_eq!(a.card, None);
        assert_eq!(a.writes.pack_notice, None);
    }

    /// #8 推荐 → 最小：一次性 C4，写 minimal；C4 期间不给 C2a。
    #[test]
    fn entry_matrix_08_recommended_to_minimal_shows_c4_not_c2a() {
        let a = entry_state(EntryInputs {
            pack: Pack::Minimal,
            pack_notice: Some("recommended".into()),
            pack_change: Some(PackChange::Downgraded),
            guided: true,
            step: 4,
            persisted_pending: vec!["models".into()],
            persisted_done: false,
            foundations: facts(true, true, true, false),
            vmic: EntryVmicState::Ready,
            ..EntryInputs::default()
        });
        assert!(!a.open_wizard);
        assert_eq!(a.card, Some(EntryCard::PackDowngraded));
        assert_ne!(a.card, Some(EntryCard::Models), "C4 期间不显示 C2a");
        assert_eq!(a.pack_change, Some(PackChange::Downgraded));
        assert_eq!(a.writes.pack_notice, Some(Pack::Minimal));
    }

    /// #9 最小 → 推荐：不弹主窗卡；方向是 upgraded；写新通知。
    #[test]
    fn entry_matrix_09_minimal_to_recommended_has_no_main_card() {
        let a = entry_state(EntryInputs {
            pack: Pack::Recommended,
            pack_notice: Some("minimal".into()),
            pack_change: Some(PackChange::Upgraded),
            guided: true,
            step: 4,
            persisted_done: true,
            foundations: all_ok(),
            vmic: EntryVmicState::Ready,
            ..EntryInputs::default()
        });
        assert!(!a.open_wizard);
        assert_eq!(a.card, None);
        assert_eq!(a.pack_change, Some(PackChange::Upgraded));
        assert_eq!(a.writes.pack_notice, Some(Pack::Recommended));
    }

    /// #10 降级 / 只读：不向导、不写任何键、只给 C10。
    #[test]
    fn entry_matrix_10_read_only_downgrade_writes_nothing() {
        let a = entry_state(EntryInputs {
            pack: Pack::Recommended,
            pack_notice: Some("minimal".into()),
            pack_change: Some(PackChange::Upgraded),
            read_only: true,
            guided: false,
            step: 3,
            persisted_pending: vec!["translate".into()],
            persisted_done: false,
            foundations: facts(true, true, false, false),
            vmic: EntryVmicState::NotInstalled,
            ..EntryInputs::default()
        });
        assert!(!a.open_wizard);
        assert_eq!(a.card, Some(EntryCard::ConfigReadOnly));
        assert_eq!(a.pack_change, None, "只读不产生一次性换包说明");
        assert_eq!(a.writes.pending, None);
        assert_eq!(a.writes.done, None);
        assert_eq!(a.writes.pack_notice, None);
    }

    /// #11 换机 / 迁移：不向导，缺什么补什么；权限优先于模型。
    #[test]
    fn entry_matrix_11_migration_shows_missing_permission_before_models() {
        let a = entry_state(EntryInputs {
            pack: Pack::Recommended,
            pack_notice: Some("recommended".into()),
            guided: true,
            step: 4,
            persisted_done: false,
            foundations: facts(true, false, true, false),
            vmic: EntryVmicState::NotInstalled,
            ..EntryInputs::default()
        });
        assert!(!a.open_wizard);
        assert_eq!(a.card, Some(EntryCard::Permissions));
        assert_eq!(
            entry_state(EntryInputs {
                foundations: facts(true, true, true, false),
                ..EntryInputs {
                    pack: Pack::Recommended,
                    pack_notice: Some("recommended".into()),
                    guided: true,
                    step: 4,
                    persisted_done: false,
                    vmic: EntryVmicState::NotInstalled,
                    ..EntryInputs::default()
                }
            })
            .card,
            Some(EntryCard::Models)
        );
    }

    /// #12 删配置 / 配置损坏重建：视同首启，开向导；已满足项只是更快。
    #[test]
    fn entry_matrix_12_config_rebuilt_opens_wizard() {
        let a = entry_state(EntryInputs {
            pack: Pack::Recommended,
            guided: false,
            step: 1,
            foundations: all_ok(),
            vmic: EntryVmicState::Ready,
            ..EntryInputs::default()
        });
        assert!(a.open_wizard);
        assert_eq!(a.card, None);
    }

    /// #13 删配置但模型还在：仍开向导；模型已就绪时 pending 不含 models。
    #[test]
    fn entry_matrix_13_config_rebuilt_with_models_has_no_models_pending() {
        let a = entry_state(EntryInputs {
            pack: Pack::Minimal,
            guided: false,
            step: 2,
            persisted_pending: vec!["models".into()],
            persisted_done: false,
            foundations: facts(false, false, false, true),
            vmic: EntryVmicState::Ready,
            ..EntryInputs::default()
        });
        assert!(a.open_wizard);
        assert_eq!(
            a.writes.pending,
            Some(vec![
                "system_audio".into(),
                "microphone".into(),
                "translate".into()
            ])
        );
        assert_eq!(a.writes.done, None, "done 仍为 false，无需改写");
    }

    /// #14 升级后驱动被系统更新踢掉：启动无卡；同一行有权限/模型失败时按优先级给入口。
    #[test]
    fn entry_matrix_14_driver_on_disk_not_visible_has_no_startup_card() {
        let mut i = old_user(Pack::Recommended);
        i.vmic = EntryVmicState::DriverOnDiskNotVisible;
        assert_eq!(entry_state(i).card, None, "C8 是状态行，不是启动卡");

        let mut perm = old_user(Pack::Recommended);
        perm.vmic = EntryVmicState::DriverOnDiskNotVisible;
        perm.foundations = facts(true, false, true, true);
        assert_eq!(entry_state(perm).card, Some(EntryCard::Permissions));

        let mut models = old_user(Pack::Recommended);
        models.vmic = EntryVmicState::DriverOnDiskNotVisible;
        models.foundations = facts(true, true, true, false);
        assert_eq!(entry_state(models).card, Some(EntryCard::Models));
    }

    /// #15 从没装麦的老用户：启动不弹；首次按「说话」才给同一入口。
    #[test]
    fn entry_matrix_15_old_user_without_vmic_waits_for_speak() {
        let mut i = old_user(Pack::Recommended);
        i.vmic = EntryVmicState::NotInstalled;
        assert_eq!(entry_state(i.clone()).card, None, "启动不弹");
        i.speak_requested = true;
        assert_eq!(entry_state(i).card, Some(EntryCard::Vmic), "首次发言给入口");
    }

    /// #16 向导后装麦、重启：入口层不再出缺失卡；首次发言的一次性确认由 #21 的 ack 承担。
    #[test]
    fn entry_matrix_16_ready_vmic_needs_no_missing_entry() {
        let mut i = old_user(Pack::Recommended);
        i.vmic = EntryVmicState::Ready;
        i.speak_requested = true;
        let a = entry_state(i);
        assert!(!a.open_wizard);
        assert_eq!(a.card, None);
    }

    // ───────── entry_state：规则 ─────────

    /// 同一输入重复调用结果一致（无 IO / 无时钟 / 无随机）。
    #[test]
    fn entry_state_is_pure_and_repeatable() {
        let i = old_user(Pack::Minimal);
        assert_eq!(entry_state(i.clone()), entry_state(i));
    }

    /// pending 固定顺序；未知持久值被忽略并触发重写。
    #[test]
    fn entry_state_pending_is_fixed_order_and_ignores_unknown() {
        let a = entry_state(EntryInputs {
            persisted_pending: vec!["bogus".into(), "models".into()],
            persisted_done: false,
            foundations: facts(false, true, false, false),
            ..EntryInputs::default()
        });
        assert_eq!(
            a.writes.pending,
            Some(vec![
                "system_audio".into(),
                "translate".into(),
                "models".into()
            ])
        );
    }

    /// done 由四项地基重算，不沿用持久值；环境退化会写回 false。
    #[test]
    fn entry_state_done_is_recomputed_from_foundations() {
        let a = entry_state(EntryInputs {
            persisted_pending: vec![],
            persisted_done: true,
            foundations: facts(true, true, true, false),
            ..EntryInputs::default()
        });
        assert_eq!(a.writes.done, Some(false));
        assert_eq!(a.writes.pending, Some(vec!["models".into()]));
    }

    /// 自动开向导只看 !read_only && !guided；非法 step 回落 1（不是夹到 4）。
    #[test]
    fn entry_state_wizard_rule_and_step_clamp() {
        for (read_only, guided, want, step, want_step) in [
            (false, false, true, 0, 1),
            (false, false, true, 9, 1),
            (false, true, false, 3, 3),
            (true, false, false, 2, 2),
            (true, true, false, 1, 1),
        ] {
            let a = entry_state(EntryInputs {
                read_only,
                guided,
                step,
                ..EntryInputs::default()
            });
            assert_eq!(a.open_wizard, want, "read_only={read_only} guided={guided}");
            assert_eq!(a.wizard_step, want_step);
        }
    }

    /// 包损坏只给重装引导，不写 pack_notice；权限仍优先。
    #[test]
    fn entry_state_broken_pack_guides_reinstall_and_never_writes_notice() {
        let a = entry_state(EntryInputs {
            pack: Pack::Broken,
            pack_notice: Some("recommended".into()),
            guided: true,
            step: 4,
            persisted_done: true,
            foundations: all_ok(),
            ..EntryInputs::default()
        });
        assert_eq!(a.card, Some(EntryCard::PackBroken));
        assert_eq!(a.writes.pack_notice, None);
        assert_eq!(a.pack_change, None);

        let perm = entry_state(EntryInputs {
            pack: Pack::Broken,
            guided: true,
            foundations: facts(true, false, true, true),
            ..EntryInputs::default()
        });
        assert_eq!(perm.card, Some(EntryCard::Permissions));
    }

    /// 安装包损坏在向导期间仍要报，否则向导会空转。
    #[test]
    fn entry_state_broken_pack_surfaces_during_wizard() {
        let a = entry_state(EntryInputs {
            pack: Pack::Broken,
            guided: false,
            step: 1,
            foundations: facts(false, false, false, false),
            ..EntryInputs::default()
        });
        assert!(a.open_wizard);
        assert_eq!(a.card, Some(EntryCard::PackBroken));
    }

    /// C4 用启动时捕获的方向：pack_notice 已写新值时仍能出卡（生产顺序）。
    #[test]
    fn entry_state_c4_uses_captured_change_after_notice_write() {
        let a = entry_state(EntryInputs {
            pack: Pack::Minimal,
            pack_notice: Some("minimal".into()),
            pack_change: Some(PackChange::Downgraded),
            guided: true,
            step: 4,
            persisted_pending: vec!["models".into()],
            persisted_done: false,
            foundations: facts(true, true, true, false),
            ..EntryInputs::default()
        });
        assert_eq!(a.card, Some(EntryCard::PackDowngraded));
        assert_eq!(a.writes.pack_notice, None, "已写过的通知不重复写");
    }

    /// 向导期间不显示 C4，即使发生降级。
    #[test]
    fn entry_state_wizard_period_suppresses_c4() {
        let a = entry_state(EntryInputs {
            pack: Pack::Minimal,
            pack_notice: Some("recommended".into()),
            pack_change: Some(PackChange::Downgraded),
            guided: false,
            step: 1,
            foundations: facts(false, false, false, false),
            ..EntryInputs::default()
        });
        assert!(a.open_wizard);
        assert_eq!(a.card, None);
        assert_eq!(a.pack_change, Some(PackChange::Downgraded));
    }

    /// 虚拟麦读失败不伪装成未安装，也不出卡。
    #[test]
    fn entry_state_vmic_read_failed_does_not_fake_missing() {
        let mut i = old_user(Pack::Recommended);
        i.vmic = EntryVmicState::ReadFailed;
        i.speak_requested = true;
        assert_eq!(entry_state(i).card, None);
    }

    /// 换包卡面优先级：权限 > C4 > 模型 > 虚拟麦。
    #[test]
    fn entry_state_card_priority_permission_then_c4_then_models_then_vmic() {
        let base = EntryInputs {
            pack: Pack::Minimal,
            pack_notice: Some("recommended".into()),
            pack_change: Some(PackChange::Downgraded),
            guided: true,
            step: 4,
            persisted_done: false,
            vmic: EntryVmicState::NotInstalled,
            speak_requested: true,
            ..EntryInputs::default()
        };
        assert_eq!(
            entry_state(EntryInputs {
                foundations: facts(true, false, false, false),
                ..base.clone()
            })
            .card,
            Some(EntryCard::Permissions)
        );
        assert_eq!(
            entry_state(EntryInputs {
                foundations: facts(true, true, true, false),
                ..base.clone()
            })
            .card,
            Some(EntryCard::PackDowngraded)
        );
        assert_eq!(
            entry_state(EntryInputs {
                pack: Pack::Recommended,
                pack_notice: Some("recommended".into()),
                foundations: facts(true, true, true, false),
                ..base.clone()
            })
            .card,
            Some(EntryCard::Models)
        );
        assert_eq!(
            entry_state(EntryInputs {
                pack: Pack::Recommended,
                pack_notice: Some("recommended".into()),
                foundations: all_ok(),
                ..base
            })
            .card,
            Some(EntryCard::Vmic)
        );
    }

    /// PERM-7：只听用户不欠麦克风，不会被 `resume_step` 永久送回修不好的权限步。
    #[test]
    fn perm7_listen_only_user_is_not_stuck_on_the_permission_step() {
        let listen_only = EntryInputs {
            pack: Pack::Recommended,
            guided: true,
            step: 2,
            foundations: facts(true, false, true, true),
            speak_required: false,
            ..EntryInputs::default()
        };
        let a = entry_state(listen_only.clone());
        assert_eq!(a.card, None, "只听用户不该被麦克风权限卡住");
        assert_eq!(a.writes.done, Some(true), "麦克风不算缺口，done 要写 true");
        assert_eq!(
            a.writes.pending, None,
            "pending 里不该出现 microphone（持久值本来就是空）"
        );

        // 同一份地基，含发言时麦克风仍是缺口。
        let speak = EntryInputs {
            speak_required: true,
            ..listen_only
        };
        let a = entry_state(speak);
        assert_eq!(a.card, Some(EntryCard::Permissions));
        assert_eq!(a.writes.pending, Some(vec!["microphone".into()]));
        assert_eq!(a.writes.done, None, "持久 done 已是 false，不需要重写");
    }
}
