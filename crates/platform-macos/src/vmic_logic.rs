//! 虚拟麦克风写入的纯逻辑：格式校验、24kHz 单声道 s16 → 设备格式 f32 转换、热插拔事件映射。
//! 目标识别与状态机在 `ptt_platform::vmic_guide`（全仓唯一一套）；这里只保留与 macOS 写入端相关的部分。
//! 无系统调用，全部可单测。

use ptt_platform::vmic_guide::VirtualMicState;
use ptt_platform::{AudioDevice, DeviceEvent, InstallGuide, OutFormat};

pub const BLACKHOLE_DRIVER_PATH: &str = "/Library/Audio/Plug-Ins/HAL/BlackHole2ch.driver";

/// 安装引导（界面层按状态显示；已就绪不需要步骤）。
pub fn install_guide_for(state: &VirtualMicState, display_name: &str) -> InstallGuide {
    match state {
        VirtualMicState::NotInstalled => InstallGuide {
            steps: vec![
                format!("点「安装」下载并安装「{display_name}」（需要管理员密码）"),
                "安装时系统音频会中断 1-2 秒，请先暂停会议发言".into(),
                format!("安装后在会议软件中把麦克风选为「{display_name}」"),
                "Zoom：设置 > 音频 > 背景噪音消除，选 “原始声音（Original sound）”".into(),
            ],
            needs_admin: true,
        },
        VirtualMicState::DriverOnDiskNotVisible => InstallGuide {
            steps: vec![
                "驱动已安装但系统尚未识别：点「修复」重启系统音频服务（coreaudiod，需要输入一次电脑密码）".into(),
                "重启音频服务时声音会中断 1-2 秒，请先暂停会议发言".into(),
            ],
            needs_admin: true,
        },
        VirtualMicState::Ready { .. } => InstallGuide {
            steps: Vec::new(),
            needs_admin: false,
        },
        VirtualMicState::ReadFailed => InstallGuide {
            steps: vec![
                "无法读取系统的声音设备，暂时无法判断虚拟麦克风是否就绪".into(),
                "请重试；持续失败请检查系统音频服务（coreaudiod）".into(),
            ],
            needs_admin: false,
        },
    }
}

/// 输出流格式（由 coreaudio_vmic 从 ASBD 提取，便于纯逻辑校验）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StreamFmt {
    pub sample_rate: f64,
    pub is_linear_pcm: bool,
    pub is_float: bool,
    pub bits_per_channel: u32,
    pub interleaved: bool,
    pub channels: u32,
}

/// 校验虚拟麦输出格式：线性 PCM、交错 f32、至少 2 声道；通过时返回采样率与声道数。
/// 写入端只把单声道信号送进前两路，其余声道补零（BlackHole 16ch 也可以作目标）。
pub fn check_output_format(f: &StreamFmt) -> Result<OutFormat, String> {
    if !f.is_linear_pcm || !f.is_float || f.bits_per_channel != 32 {
        return Err(format!(
            "不支持的 vmic 输出格式（需要 f32 线性 PCM）：pcm={} float={} bits={}",
            f.is_linear_pcm, f.is_float, f.bits_per_channel
        ));
    }
    if !f.interleaved {
        return Err("不支持的 vmic 输出格式：需要交错（interleaved）布局".into());
    }
    if f.channels < 2 {
        return Err(format!(
            "不支持的 vmic 输出格式：至少需要 2 声道，实际 {}",
            f.channels
        ));
    }
    if !(f.sample_rate >= 8_000.0 && f.sample_rate <= 384_000.0) {
        return Err(format!("vmic 采样率异常：{}", f.sample_rate));
    }
    let channels = u16::try_from(f.channels)
        .map_err(|_| format!("不支持的 vmic 输出声道数：{}", f.channels))?;
    Ok(OutFormat {
        sample_rate: f.sample_rate.round() as u32,
        channels,
    })
}

/// 占用判定：设备在被某处使用，且不是我们自己在写时，才算“被会议软件占用”。
/// 限制：我们自己正在写入时无法区分他人，返回 false（见 README.md「已知限制」）。
pub fn in_use(running_somewhere: bool, self_streaming: bool) -> bool {
    running_somewhere && !self_streaming
}

/// 设备表前后快照 → 热插拔事件（按 DeviceId 集合差）。
pub fn diff_events(old: &[AudioDevice], new: &[AudioDevice]) -> Vec<DeviceEvent> {
    let mut ev = Vec::new();
    for d in new {
        if !old.iter().any(|o| o.id == d.id) {
            ev.push(DeviceEvent::Added(d.id.clone()));
        }
    }
    for o in old {
        if !new.iter().any(|d| d.id == o.id) {
            ev.push(DeviceEvent::Removed(o.id.clone()));
        }
    }
    ev
}

#[cfg(test)]
mod tests {
    use super::*;
    use ptt_platform::{DeviceId, Transport};

    fn dev(id: &str, uid: &str, name: &str) -> AudioDevice {
        AudioDevice {
            id: DeviceId(id.into()),
            uid: uid.into(),
            name: name.into(),
            is_input: true,
            is_output: true,
            transport: Transport::Virtual,
        }
    }

    #[test]
    fn install_guide_states_use_target_name_and_separate_restarts() {
        let state = VirtualMicState::NotInstalled;
        let guide = install_guide_for(&state, "My Virtual Mic");
        assert!(guide.needs_admin);
        assert!(guide.steps[0].contains("My Virtual Mic"));
        assert!(guide.steps[0].contains("安装"));
        let state = VirtualMicState::DriverOnDiskNotVisible;
        let guide = install_guide_for(&state, "BlackHole 2ch");
        assert!(guide.steps[0].contains("coreaudiod"));
        assert!(guide.steps[0].contains("修复"));
        let state = VirtualMicState::Ready {
            device_id: ptt_platform::DeviceId("1".into()),
            display_name: "BlackHole 2ch".into(),
        };
        let guide = install_guide_for(&state, "BlackHole 2ch");
        assert!(!guide.needs_admin);
        assert!(guide.steps.is_empty(), "已就绪不给安装步骤");
        assert!(!install_guide_for(&VirtualMicState::ReadFailed, "x").needs_admin);
    }

    /// 2c：只有「驱动在盘但没加载」给「修复」；其余三态一个「修复」都不能出现。
    #[test]
    fn install_guide_only_driver_on_disk_offers_repair() {
        let visible = install_guide_for(&VirtualMicState::DriverOnDiskNotVisible, "BlackHole 2ch");
        assert!(visible.needs_admin);
        let text = visible.steps.join("\n");
        assert_eq!(text.matches("修复").count(), 1, "只有一个修复入口：{text}");
        assert!(text.contains("系统音频服务"), "{text}");
        assert!(text.contains("1-2 秒"), "修复前先说明声音会中断：{text}");
        let ready = VirtualMicState::Ready {
            device_id: ptt_platform::DeviceId("1".into()),
            display_name: "BlackHole 2ch".into(),
        };
        for state in [
            VirtualMicState::NotInstalled,
            ready,
            VirtualMicState::ReadFailed,
        ] {
            let guide = install_guide_for(&state, "BlackHole 2ch");
            assert!(
                !guide.steps.join("\n").contains("修复"),
                "{state:?} 不得出现「修复」"
            );
        }
    }

    fn fmt() -> StreamFmt {
        StreamFmt {
            sample_rate: 48_000.0,
            is_linear_pcm: true,
            is_float: true,
            bits_per_channel: 32,
            interleaved: true,
            channels: 2,
        }
    }

    #[test]
    fn output_format_validation_allows_two_or_more_channels() {
        assert_eq!(
            check_output_format(&fmt()),
            Ok(OutFormat {
                sample_rate: 48_000,
                channels: 2
            })
        );
        assert_eq!(
            check_output_format(&StreamFmt {
                sample_rate: 44_100.0,
                ..fmt()
            }),
            Ok(OutFormat {
                sample_rate: 44_100,
                channels: 2
            })
        );
        assert_eq!(
            check_output_format(&StreamFmt {
                channels: 16,
                ..fmt()
            }),
            Ok(OutFormat {
                sample_rate: 48_000,
                channels: 16
            }),
            "BlackHole 16ch 可作目标"
        );
        for bad in [
            StreamFmt {
                is_float: false,
                ..fmt()
            },
            StreamFmt {
                is_linear_pcm: false,
                ..fmt()
            },
            StreamFmt {
                bits_per_channel: 16,
                ..fmt()
            },
            StreamFmt {
                interleaved: false,
                ..fmt()
            },
            StreamFmt {
                channels: 1,
                ..fmt()
            },
            StreamFmt {
                channels: 0,
                ..fmt()
            },
            StreamFmt {
                sample_rate: 0.0,
                ..fmt()
            },
        ] {
            assert!(check_output_format(&bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn in_use_excludes_self() {
        assert!(in_use(true, false));
        assert!(!in_use(true, true));
        assert!(!in_use(false, false));
    }

    #[test]
    fn hotplug_diff() {
        let a = dev("1", "a", "A");
        let b = dev("2", "b", "B");
        let ev = diff_events(std::slice::from_ref(&a), std::slice::from_ref(&b));
        assert_eq!(
            ev,
            vec![DeviceEvent::Added(b.id), DeviceEvent::Removed(a.id)]
        );
        assert!(diff_events(&[], &[]).is_empty());
    }
    #[test]
    fn flush_empties_tail_and_writer_reuses_state() {
        use crate::vmic::VmicWriter;
        let w = VmicWriter::with_capacity(48_000, 2, 48_000 * 2);
        let pcm = vec![8000i16; 2400];
        assert_eq!(w.push_pcm24k(&pcm), 0);
        assert_eq!(w.flush(), 0);
        let mut out = vec![9.0f32; 2400 * 2 * 2 + 8];
        w.render(&mut out);
        // 一句话 100ms@24k → 4800 帧立体声，之后补零：flush 后总长恰好，不残留到下一句。
        let nonzero = out
            .iter()
            .rposition(|v| v.abs() > 1e-6)
            .map_or(0, |i| i + 1);
        assert!(
            nonzero <= 2400 * 2 * 2 && nonzero > 2400 * 2 * 2 - 16,
            "nonzero={nonzero}"
        );
        assert_eq!(w.dropped_samples(), 0);
        // 非法设备采样率：写入全部丢弃并如实上报，不 panic
        let bad = VmicWriter::with_capacity(0, 2, 1024);
        assert_eq!(bad.push_pcm24k(&pcm), pcm.len());
    }
}
