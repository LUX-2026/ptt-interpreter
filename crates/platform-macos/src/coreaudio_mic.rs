//! 麦克风的 CoreAudio 系统调用：在输入设备上直接挂 IOProc（不经 AVAudioEngine/cpal，与旁听 tap 同一套环形缓冲）。
//!
//! 只保证编译；真机验收（真实麦克风、系统权限弹窗只能用户点）见 README.md「已知限制」。
//! 设备 id 约定与 `devices`/`vmic` 一致：`DeviceId` 的字符串是 `AudioObjectID` 的十进制。
#![allow(unsafe_code)]

use crate::capture::{OpenedTap, TapBackend};
use crate::coreaudio::{addr, get_prop, io_proc, os_err, system_object, CbCtx, MAX_PLANES};
use crate::mic::DeviceSlot;
use crate::ring::ring;
use objc2_core_audio::*;
use objc2_core_audio_types::*;
use ptt_platform::{CaptureOpts, DeviceId, PResult, PlatformError};
use std::ffi::c_void;
use std::ptr::{null, NonNull};
use std::sync::atomic::AtomicU64;
use std::sync::Arc;

pub struct MicSession {
    dev: AudioObjectID,
    proc_id: AudioDeviceIOProcID,
    ctx: *mut CbCtx,
}
// 裸指针仅由创建它的 backend 在 close() 中释放；回调线程只读。
unsafe impl Send for MicSession {}

pub struct MacMicBackend {
    device: DeviceSlot,
}

impl MacMicBackend {
    pub fn new(device: DeviceSlot) -> Self {
        Self { device }
    }
}

fn default_input_device() -> PResult<AudioObjectID> {
    let mut dev: AudioObjectID = kAudioObjectUnknown;
    let st = unsafe {
        get_prop(
            system_object(),
            kAudioHardwarePropertyDefaultInputDevice,
            None,
            &mut dev,
        )
    };
    if st != 0 {
        return Err(os_err("get default input device", st));
    }
    if dev == kAudioObjectUnknown {
        return Err(PlatformError::DeviceNotFound("default input".into()));
    }
    Ok(dev)
}

fn resolve(id: Option<&DeviceId>) -> PResult<AudioObjectID> {
    match id {
        None => default_input_device(),
        Some(d) => {
            d.0.parse::<AudioObjectID>()
                .ok()
                .filter(|v| *v != kAudioObjectUnknown)
                .ok_or_else(|| PlatformError::DeviceNotFound(d.0.clone()))
        }
    }
}

/// 读输入流格式；无输入流（声道 0）视为设备不存在/已拔出。
fn read_input_format(dev: AudioObjectID) -> PResult<AudioStreamBasicDescription> {
    let mut asbd = AudioStreamBasicDescription {
        mSampleRate: 0.0,
        mFormatID: 0,
        mFormatFlags: 0,
        mBytesPerPacket: 0,
        mFramesPerPacket: 0,
        mBytesPerFrame: 0,
        mChannelsPerFrame: 0,
        mBitsPerChannel: 0,
        mReserved: 0,
    };
    let mut a = addr(kAudioDevicePropertyStreamFormat);
    a.mScope = kAudioObjectPropertyScopeInput;
    let mut size = std::mem::size_of::<AudioStreamBasicDescription>() as u32;
    let st = unsafe {
        AudioObjectGetPropertyData(
            dev,
            NonNull::from(&a),
            0,
            null(),
            NonNull::from(&mut size),
            NonNull::from(&mut asbd).cast(),
        )
    };
    if st != 0 {
        // 设备刚被拔出时属性读取会失败：按设备丢失处理，上层走 DeviceAction 切麦。
        return Err(PlatformError::DeviceLost);
    }
    if asbd.mChannelsPerFrame == 0 || asbd.mSampleRate < 1.0 {
        return Err(PlatformError::DeviceNotFound(format!("input device {dev}")));
    }
    Ok(asbd)
}

impl TapBackend for MacMicBackend {
    type Session = MicSession;

    fn open(&mut self, _opts: &CaptureOpts) -> PResult<OpenedTap<MicSession>> {
        let want = self
            .device
            .lock()
            .map_err(|_| PlatformError::Os("internal lock poisoned".into()))?
            .clone();
        let dev = resolve(want.as_ref())?;
        let asbd = read_input_format(dev)?;
        let is_f32 = asbd.mFormatFlags & kAudioFormatFlagIsFloat != 0 && asbd.mBitsPerChannel == 32;
        if !is_f32 {
            return Err(PlatformError::Os(format!(
                "unsupported mic format (need f32): flags={} bits={}",
                asbd.mFormatFlags, asbd.mBitsPerChannel
            )));
        }
        let sample_rate = asbd.mSampleRate as u32;
        let channels = asbd.mChannelsPerFrame.min(u32::from(u16::MAX)) as u16;
        let noninterleaved = asbd.mFormatFlags & kAudioFormatFlagIsNonInterleaved != 0;
        tracing::info!(
            target: "ptt::app",
            device = dev,
            rate = sample_rate,
            count = channels,
            state = if noninterleaved { "noninterleaved" } else { "interleaved" },
            "mic device opened"
        );
        if noninterleaved && usize::from(channels) > MAX_PLANES {
            return Err(PlatformError::Os(format!(
                "non-interleaved mic with {channels} channels exceeds {MAX_PLANES}"
            )));
        }

        // 环容量 1 秒；IOProc 只写生产端，worker 线程取走。
        let (producer, consumer) = ring(sample_rate as usize * usize::from(channels));
        let callbacks = Arc::new(AtomicU64::new(0));
        let ctx = Box::into_raw(Box::new(CbCtx {
            ring: producer,
            callbacks: callbacks.clone(),
            noninterleaved,
            channels: usize::from(channels),
        }));
        let mut proc_id: AudioDeviceIOProcID = None;
        let st = unsafe {
            AudioDeviceCreateIOProcID(
                dev,
                Some(io_proc),
                ctx as *mut c_void,
                NonNull::from(&mut proc_id),
            )
        };
        if st != 0 {
            drop(unsafe { Box::from_raw(ctx) });
            return Err(os_err("AudioDeviceCreateIOProcID (mic)", st));
        }
        // 首次开输入设备时系统弹麦克风权限框（只能用户点）；被拒时回调给全零，由 MacMic 的权限预检与全零检测区分。
        let st = unsafe { AudioDeviceStart(dev, proc_id) };
        if st != 0 {
            unsafe { AudioDeviceDestroyIOProcID(dev, proc_id) };
            drop(unsafe { Box::from_raw(ctx) });
            return Err(os_err("AudioDeviceStart (mic)", st));
        }
        Ok(OpenedTap {
            session: MicSession { dev, proc_id, ctx },
            sample_rate,
            channels,
            tap_channels: channels,
            mic_channels: 0,
            probe_ok: false,
            ring: consumer,
            callbacks,
        })
    }

    fn close(&mut self, s: MicSession) {
        // 顺序：Stop → DestroyIOProc；destroy 失败时 IOProc 可能仍在跑，故意泄漏 ctx 避免回调 use-after-free。
        let _ = unsafe { AudioDeviceStop(s.dev, s.proc_id) };
        let destroy = unsafe { AudioDeviceDestroyIOProcID(s.dev, s.proc_id) };
        if destroy == 0 {
            drop(unsafe { Box::from_raw(s.ctx) });
        }
    }

    /// 麦克风切换由 app 层的 `DeviceManager` 决策（`DeviceAction::SwitchMic` → 停开采集），后端不自己监听默认输入变化，
    /// 避免与 app 的切换重复重建；设备中途消失由监督层的 5s 无数据兜底。
    fn take_device_changed(&mut self) -> bool {
        false
    }
}
