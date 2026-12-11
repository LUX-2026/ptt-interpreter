//! 可选自动切换系统默认输入（票 16，A7）：纯决策逻辑，平台无关。
//!
//! 只决定「何时记原麦、何时切、何时还原、何时放弃」；真正的读写由 [`crate::DefaultInputControl`] 平台端口完成，
//! 落盘由 [`SavedDefaultInputStore`] 注入（app 层实现为 `state.json`）。
//!
//! 规则（spec/state-machine/01-states-chains.md「系统默认输入跟随」）：
//! - 进入：开关开 && 听源=system && 发言进入录音；当前默认输入为空或已是虚拟麦 → 不接管（**绝不把虚拟麦记成原麦**）；
//! - 退出：发言停止 / 听源切 room|both / 关闭开关 / 应用退出 → 按原麦 UID 还原，UID 失效按名称；
//! - 用户接管期间自己改默认输入 → 放弃接管、清记录，不再切回（不和用户抢）；
//! - 还原失败保留记录，下次启动继续尝试；启动时默认输入已不是虚拟麦 → 只清记录。

use crate::types::{AudioDevice, DeviceId};

/// 接管前记下的真实麦克风（UID 优先，名称为名称回落）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SavedDefaultInput {
    pub uid: String,
    pub name: String,
}

/// 原麦记录的落盘口（app 层实现；读不到/写失败按无记录处理，不阻断发言）。
pub trait SavedDefaultInputStore: Send + Sync {
    fn load(&self) -> Option<SavedDefaultInput>;
    fn save(&self, saved: Option<&SavedDefaultInput>);
}

/// 接管期间观察系统默认输入的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefaultObserved {
    /// 仍是本应用切过去的虚拟麦：继续接管。
    StillOwned,
    /// 变成了别的设备（用户手动改的）：放弃接管，本次退出不还原。
    Abandoned,
    /// 未接管：无动作。
    NotEngaged,
}

#[derive(Debug, Default)]
pub struct AutoDefaultInput {
    engaged: bool,
    saved: Option<SavedDefaultInput>,
}

impl AutoDefaultInput {
    /// 从落盘记录恢复（尚未接管；用于崩溃恢复判定）。
    pub fn from_saved(saved: Option<SavedDefaultInput>) -> Self {
        Self {
            engaged: false,
            saved,
        }
    }

    pub fn is_engaged(&self) -> bool {
        self.engaged
    }
    pub fn saved(&self) -> Option<&SavedDefaultInput> {
        self.saved.as_ref()
    }
    pub fn clear_saved(&mut self) {
        self.saved = None;
    }

    /// 发言开始：需要接管时返回要落盘的原麦（调用方先落盘再切默认输入）。
    /// 当前默认输入为空、已经是虚拟麦、或已在接管中 → `None`（不记录、不重复切）。
    pub fn engage(
        &mut self,
        current: Option<&AudioDevice>,
        virtual_id: &DeviceId,
    ) -> Option<SavedDefaultInput> {
        if self.engaged {
            return None;
        }
        let cur = current?;
        if cur.id == *virtual_id {
            return None;
        }
        let saved = SavedDefaultInput {
            uid: cur.uid.clone(),
            name: cur.name.clone(),
        };
        self.saved = Some(saved.clone());
        self.engaged = true;
        Some(saved)
    }

    /// 切换失败：撤销接管状态并清记录（不能留下“以为接管了”的状态）。
    pub fn abort_engage(&mut self) {
        self.engaged = false;
        self.saved = None;
    }

    /// 观察一次系统默认输入（接管期间）。
    pub fn observe(
        &mut self,
        current: Option<&AudioDevice>,
        virtual_id: &DeviceId,
    ) -> DefaultObserved {
        if !self.engaged {
            return DefaultObserved::NotEngaged;
        }
        match current {
            Some(d) if d.id == *virtual_id => DefaultObserved::StillOwned,
            // 用户改成别的设备（或系统把默认输入清空）：放弃接管，不强行切回。
            _ => {
                self.engaged = false;
                self.saved = None;
                DefaultObserved::Abandoned
            }
        }
    }

    /// 退出接管：返回需要还原的原麦（未接管/已放弃 → `None`）。
    pub fn disengage(&mut self) -> Option<SavedDefaultInput> {
        let was = self.engaged;
        self.engaged = false;
        if was {
            self.saved.take()
        } else {
            None
        }
    }

    /// 用户从「恢复原输入」提醒里还原（票 133）：结束接管并取回原麦记录；
    /// 未接管但留有上次失败记录时同样取回，让恢复只有一条实现。
    pub fn take_for_restore(&mut self) -> Option<SavedDefaultInput> {
        self.engaged = false;
        self.saved.take()
    }

    /// 还原失败：保留记录（不接管），供下次启动重试。
    pub fn keep_saved(&mut self, saved: SavedDefaultInput) {
        self.engaged = false;
        self.saved = Some(saved);
    }
}

/// 按 UID 优先、名称回落找原麦；都找不到 → `None`（不猜、不换成别的设备）。
pub fn resolve_saved(saved: &SavedDefaultInput, devices: &[AudioDevice]) -> Option<DeviceId> {
    devices
        .iter()
        .find(|d| d.is_input && !saved.uid.is_empty() && d.uid == saved.uid)
        .or_else(|| {
            devices
                .iter()
                .find(|d| d.is_input && d.name.eq_ignore_ascii_case(&saved.name))
        })
        .map(|d| d.id.clone())
}

/// 在设备清单里解析同传箱麦克风：UID 非空时只按 UID（不存在即 None，不按名称冒充）；UID 为空时按名称（大小写不敏感），都为空时按 BlackHole 特征。
pub fn virtual_device(inv: &[AudioDevice], uid: &str, name: &str) -> Option<DeviceId> {
    let target = crate::vmic_guide::VirtualMicTarget {
        uid: uid.into(),
        name: name.into(),
    };
    crate::vmic_guide::find_target(&target, inv, crate::vmic_guide::DeviceSide::Input)
        .map(|d| d.id.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Transport;

    fn dev(id: &str, uid: &str, name: &str, t: Transport) -> AudioDevice {
        AudioDevice {
            id: DeviceId(id.into()),
            uid: uid.into(),
            name: name.into(),
            is_input: true,
            is_output: false,
            transport: t,
        }
    }

    fn real() -> AudioDevice {
        dev("mic", "uid-mic", "内置麦克风", Transport::BuiltIn)
    }
    fn usb() -> AudioDevice {
        dev("usb", "uid-usb", "USB 麦克风", Transport::Usb)
    }
    fn vmic() -> AudioDevice {
        dev("bh", "uid-bh", "BlackHole 2ch", Transport::Virtual)
    }
    fn vid() -> DeviceId {
        DeviceId("bh".into())
    }

    #[test]
    fn engage_saves_real_mic_and_never_saves_the_virtual_one() {
        let mut a = AutoDefaultInput::default();
        assert_eq!(
            a.engage(Some(&real()), &vid()),
            Some(SavedDefaultInput {
                uid: "uid-mic".into(),
                name: "内置麦克风".into()
            })
        );
        assert!(a.is_engaged());

        // 已经是虚拟麦：不接管、不记录。
        let mut b = AutoDefaultInput::default();
        assert_eq!(b.engage(Some(&vmic()), &vid()), None);
        assert!(!b.is_engaged());
        assert_eq!(b.saved(), None, "绝不把虚拟麦保存为原麦");
    }

    #[test]
    fn engage_without_default_does_nothing() {
        let mut a = AutoDefaultInput::default();
        assert_eq!(a.engage(None, &vid()), None);
        assert!(!a.is_engaged());
    }

    #[test]
    fn user_switch_abandons_and_never_fights_back() {
        let mut a = AutoDefaultInput::default();
        a.engage(Some(&real()), &vid()).expect("engage");
        assert_eq!(
            a.observe(Some(&vmic()), &vid()),
            DefaultObserved::StillOwned
        );
        assert_eq!(a.observe(Some(&usb()), &vid()), DefaultObserved::Abandoned);
        assert!(!a.is_engaged());
        assert_eq!(a.disengage(), None, "放弃后退出不再还原");
    }

    #[test]
    fn disengage_returns_saved_exactly_once() {
        let mut a = AutoDefaultInput::default();
        a.engage(Some(&real()), &vid()).expect("engage");
        assert_eq!(
            a.disengage(),
            Some(SavedDefaultInput {
                uid: "uid-mic".into(),
                name: "内置麦克风".into()
            })
        );
        assert_eq!(a.disengage(), None);
    }

    #[test]
    fn restore_prefers_uid_then_name_fallback() {
        let saved = SavedDefaultInput {
            uid: "uid-old".into(),
            name: "USB 麦克风".into(),
        };
        // UID 失效 → 名称回落（大小写不敏感）。
        assert_eq!(
            resolve_saved(&saved, &[real(), usb(), vmic()]),
            Some(usb().id)
        );
        // UID 命中优先于同名设备。
        let saved = SavedDefaultInput {
            uid: "uid-mic".into(),
            name: "USB 麦克风".into(),
        };
        assert_eq!(resolve_saved(&saved, &[usb(), real()]), Some(real().id));
        // 都找不到 → None（不猜别的设备）。
        let saved = SavedDefaultInput {
            uid: "gone".into(),
            name: "不存在的麦".into(),
        };
        assert_eq!(resolve_saved(&saved, &[real(), vmic()]), None);
    }

    #[test]
    fn virtual_device_resolves_by_uid_then_name_then_blackhole() {
        let devices = [real(), vmic()];
        assert_eq!(
            virtual_device(&devices, "uid-bh", "别的名字"),
            Some(vmic().id)
        );
        assert_eq!(
            virtual_device(&devices, "", "blackhole 2CH"),
            Some(vmic().id)
        );
        // uid 配置了但不存在：不按同名设备冒充。
        assert_eq!(virtual_device(&devices, "uid-gone", "blackhole 2CH"), None);
        assert_eq!(virtual_device(&devices, "", ""), Some(vmic().id));
        assert_eq!(virtual_device(&[real()], "", ""), None);
    }

    #[test]
    fn keep_saved_after_failure_allows_recovery_without_engagement() {
        let mut a = AutoDefaultInput::default();
        a.engage(Some(&real()), &vid()).expect("engage");
        let saved = a.disengage().expect("saved");
        a.keep_saved(saved.clone());
        assert!(!a.is_engaged());
        assert_eq!(a.saved(), Some(&saved));
        a.clear_saved();
        assert_eq!(a.saved(), None);
    }

    /// 票 133：用户从提醒里恢复 —— 接管中取走记录并结束接管；遗留记录（上次还原失败）也能取走。
    #[test]
    fn take_for_restore_ends_engagement_and_returns_the_record() {
        let mut a = AutoDefaultInput::default();
        a.engage(Some(&real()), &vid()).expect("engage");
        let saved = a.take_for_restore().expect("record");
        assert!(!a.is_engaged(), "恢复后不再处于接管状态");
        assert_eq!(a.saved(), None);
        assert_eq!(a.take_for_restore(), None, "只取一次");

        let mut b = AutoDefaultInput::default();
        b.keep_saved(saved.clone());
        assert!(!b.is_engaged());
        assert_eq!(b.take_for_restore(), Some(saved), "遗留记录也能恢复");
    }
}
