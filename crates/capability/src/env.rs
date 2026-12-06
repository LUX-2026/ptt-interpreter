//! 环境输入：硬件、模型就绪、权限、虚拟麦（BlackHole）。全部经 trait/结构体注入，便于纯测试。

use crate::tier::{BenchState, HardwareInfo};
use ptt_platform::{
    probe_system_audio, PermKind, PermState, PermissionManager, PlatformCaps, PlatformError,
    ProbeMode, SystemAudioPermProbe, VirtualMicProvider, VmicState,
};

/// 硬件与模型就绪探测（真实实现在 app 层：sysctl/系统版本/模型目录校验；capability 不含平台 API）。
pub trait HardwareProbe: Send + Sync {
    fn hardware(&self) -> HardwareInfo;
    /// 随包模型是否已校验就绪（自检基准依赖模型）。
    fn models_ready(&self) -> bool;
}

/// 固定值探测，供测试与 app 层把已读到的值直接注入。
#[derive(Debug, Clone, Copy)]
pub struct StaticProbe {
    pub hw: HardwareInfo,
    pub models_ready: bool,
}
impl HardwareProbe for StaticProbe {
    fn hardware(&self) -> HardwareInfo {
        self.hw
    }
    fn models_ready(&self) -> bool {
        self.models_ready
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VmicStatus {
    /// BlackHole 已存在
    Present,
    Missing,
    Installing,
    /// 该平台无虚拟麦概念（detect 返回 Unsupported）
    NotApplicable,
    /// 检测失败，状态未知
    Unknown,
}

impl VmicStatus {
    pub fn from_detect(r: Result<VmicState, PlatformError>) -> Self {
        match r {
            Ok(VmicState::Present { .. }) => Self::Present,
            Ok(VmicState::Missing) | Err(PlatformError::DriverMissing) => Self::Missing,
            Ok(VmicState::Installing) => Self::Installing,
            Err(PlatformError::Unsupported) => Self::NotApplicable,
            Err(_) => Self::Unknown,
        }
    }

    /// 平台四态（`vmic_guide`）→ 向导内部五态；只有平台实现知道“驱动在盘但不可见”。
    pub fn from_state(state: &ptt_platform::vmic_guide::VirtualMicState) -> Self {
        use ptt_platform::vmic_guide::VirtualMicState;
        match state {
            VirtualMicState::Ready { .. } => Self::Present,
            VirtualMicState::NotInstalled => Self::Missing,
            VirtualMicState::DriverOnDiskNotVisible => Self::Installing,
            VirtualMicState::ReadFailed => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PermEntry {
    pub kind: PermKind,
    pub state: PermState,
}

/// 一次检测所需的全部输入快照。
#[derive(Debug, Clone, PartialEq)]
pub struct Environment {
    pub hw: HardwareInfo,
    pub bench: BenchState,
    pub models_ready: bool,
    pub perms: Vec<PermEntry>,
    pub vmic: VmicStatus,
    /// 平台是否需要虚拟麦驱动（`PlatformCaps.needs_virtual_mic_driver`）
    pub needs_vmic_driver: bool,
}

pub struct Probes<'a> {
    pub hw: &'a dyn HardwareProbe,
    pub perms: &'a dyn PermissionManager,
    pub sys_audio: &'a dyn SystemAudioPermProbe,
    pub vmic: &'a dyn VirtualMicProvider,
    pub caps: &'a PlatformCaps,
}

/// 收集环境快照。系统音频录制权限走 `probe_system_audio`（TCCAccessPreflight 优先，
/// 失败回退尝试创建 tap；`mode` 决定回退时是否允许触发系统弹窗），其余权限走 `PermissionManager`。
pub fn collect_environment(p: &Probes<'_>, bench: BenchState, mode: ProbeMode) -> Environment {
    let perms = p
        .caps
        .permissions_required
        .iter()
        .map(|&kind| PermEntry {
            kind,
            state: if kind == PermKind::SystemAudio {
                probe_system_audio(p.sys_audio, mode)
            } else {
                p.perms.state(kind)
            },
        })
        .collect();
    Environment {
        hw: p.hw.hardware(),
        bench,
        models_ready: p.hw.models_ready(),
        perms,
        vmic: VmicStatus::from_state(&p.vmic.guide_state()),
        needs_vmic_driver: p.caps.needs_virtual_mic_driver,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tier::{Chip, OsVersion};
    use ptt_platform::mock;
    use ptt_platform::{DeviceId, TccPreflight};

    fn probe() -> StaticProbe {
        StaticProbe {
            hw: HardwareInfo {
                chip: Chip::AppleSilicon,
                cores: 8,
                ram_bytes: 16 << 30,
                os: OsVersion::new(15, 1, 0),
            },
            models_ready: true,
        }
    }

    fn collect(
        h: &mock::MockHandles,
        s: &ptt_platform::PlatformServices,
        sys: &mock::MockPermProbe,
        mode: ProbeMode,
    ) -> Environment {
        let hw = probe();
        collect_environment(
            &Probes {
                hw: &hw,
                perms: h.perms.as_ref(),
                sys_audio: sys,
                vmic: h.vmic.as_ref(),
                caps: &s.caps,
            },
            BenchState::NotRun,
            mode,
        )
    }

    #[test]
    fn collects_perms_vmic_and_models() {
        let (s, h) = mock::build();
        let sys = mock::MockPermProbe::default();
        sys.set_preflight(TccPreflight::Granted);
        h.perms.set_state(PermKind::Microphone, PermState::Denied);
        let env = collect(&h, &s, &sys, ProbeMode::Passive);
        assert!(env.models_ready);
        assert_eq!(env.vmic, VmicStatus::Missing);
        let get = |k| env.perms.iter().find(|e| e.kind == k).map(|e| e.state);
        assert_eq!(get(PermKind::Microphone), Some(PermState::Denied));
        assert_eq!(get(PermKind::SystemAudio), Some(PermState::Granted));
        assert_eq!(sys.tap_calls(), 0);
    }

    #[test]
    fn system_audio_falls_back_to_tap_only_when_active() {
        let (s, h) = mock::build();
        let sys = mock::MockPermProbe::default();
        sys.set_preflight(TccPreflight::Unavailable);
        sys.set_tap_result(Err(PlatformError::PermissionDenied(PermKind::SystemAudio)));
        let get = |env: &Environment| {
            env.perms
                .iter()
                .find(|e| e.kind == PermKind::SystemAudio)
                .map(|e| e.state)
        };
        let passive = collect(&h, &s, &sys, ProbeMode::Passive);
        assert_eq!(get(&passive), Some(PermState::NotDetermined));
        assert_eq!(sys.tap_calls(), 0);
        let active = collect(&h, &s, &sys, ProbeMode::Active);
        assert_eq!(get(&active), Some(PermState::Denied));
        assert_eq!(sys.tap_calls(), 1);
    }

    #[test]
    fn blackhole_present_detected() {
        let (s, h) = mock::build();
        h.vmic.set_state(VmicState::Present {
            device_id: DeviceId("BlackHole 2ch".into()),
        });
        let sys = mock::MockPermProbe::default();
        assert_eq!(
            collect(&h, &s, &sys, ProbeMode::Passive).vmic,
            VmicStatus::Present
        );
    }

    #[test]
    fn vmic_detect_errors_map() {
        assert_eq!(
            VmicStatus::from_detect(Err(PlatformError::Unsupported)),
            VmicStatus::NotApplicable
        );
        assert_eq!(
            VmicStatus::from_detect(Err(PlatformError::DriverMissing)),
            VmicStatus::Missing
        );
        assert_eq!(
            VmicStatus::from_detect(Err(PlatformError::Os("x".into()))),
            VmicStatus::Unknown
        );
        assert_eq!(
            VmicStatus::from_detect(Ok(VmicState::Installing)),
            VmicStatus::Installing
        );
    }
}
