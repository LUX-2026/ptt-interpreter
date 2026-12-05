//! 虚拟麦克风的 CoreAudio 系统调用：设备枚举与 BlackHole 2ch 输出 IOProc。
//! 只保证编译，真机验收见 README.md「已知限制」。
#![allow(unsafe_code)]

use crate::coreaudio::{addr, device_uid, get_prop, os_err, system_object};
use crate::vmic::{DeviceTable, VmicWriter};
use crate::vmic_logic::{check_output_format, StreamFmt, BLACKHOLE_DRIVER_PATH};
use objc2_core_audio::*;
use objc2_core_audio_types::*;
use objc2_core_foundation::{CFRetained, CFString};
use ptt_platform::{AudioDevice, DeviceId, OutFormat, PResult, PlatformError, Transport};
use std::ffi::c_void;
use std::ptr::{null, null_mut, NonNull};
use std::sync::Arc;

/// BlackHole 官方安装器可能留下的驱动（2ch 是推荐目标；16ch/64ch 也算“驱动在盘”）。
const BLACKHOLE_DRIVER_PATHS: [&str; 3] = [
    BLACKHOLE_DRIVER_PATH,
    "/Library/Audio/Plug-Ins/HAL/BlackHole16ch.driver",
    "/Library/Audio/Plug-Ins/HAL/BlackHole64ch.driver",
];

fn device_name(dev: AudioObjectID) -> PResult<String> {
    let mut s: *mut CFString = null_mut();
    let st = unsafe { get_prop(dev, kAudioObjectPropertyName, None, &mut s) };
    if st != 0 {
        return Err(os_err("get device name", st));
    }
    let nn = NonNull::new(s).ok_or_else(|| PlatformError::Os("device name is null".into()))?;
    Ok(unsafe { CFRetained::from_raw(nn) }.to_string())
}

fn has_input_streams(dev: AudioObjectID) -> bool {
    let mut a = addr(kAudioDevicePropertyStreams);
    a.mScope = kAudioObjectPropertyScopeInput;
    let mut size = 0u32;
    let st = unsafe {
        AudioObjectGetPropertyDataSize(dev, NonNull::from(&a), 0, null(), NonNull::from(&mut size))
    };
    st == 0 && size > 0
}

/// 与 [`has_input_streams`] 完全对称：有输出流 ≠ 没有输入流（双工设备两者都有）。
fn has_output_streams(dev: AudioObjectID) -> bool {
    let mut a = addr(kAudioDevicePropertyStreams);
    a.mScope = kAudioObjectPropertyScopeOutput;
    let mut size = 0u32;
    let st = unsafe {
        AudioObjectGetPropertyDataSize(dev, NonNull::from(&a), 0, null(), NonNull::from(&mut size))
    };
    st == 0 && size > 0
}

fn transport(dev: AudioObjectID) -> Transport {
    let mut t = 0u32;
    let st = unsafe { get_prop(dev, kAudioDevicePropertyTransportType, None, &mut t) };
    if st != 0 {
        return Transport::Other;
    }
    match t {
        x if x == kAudioDeviceTransportTypeBuiltIn => Transport::BuiltIn,
        x if x == kAudioDeviceTransportTypeUSB => Transport::Usb,
        x if x == kAudioDeviceTransportTypeBluetooth
            || x == kAudioDeviceTransportTypeBluetoothLE =>
        {
            Transport::Bluetooth
        }
        x if x == kAudioDeviceTransportTypeVirtual => Transport::Virtual,
        x if x == kAudioDeviceTransportTypeAggregate => Transport::Aggregate,
        _ => Transport::Other,
    }
}

pub struct MacDeviceTable;

impl DeviceTable for MacDeviceTable {
    fn devices(&self) -> PResult<Vec<AudioDevice>> {
        let a = addr(kAudioHardwarePropertyDevices);
        let mut size = 0u32;
        let st = unsafe {
            AudioObjectGetPropertyDataSize(
                system_object(),
                NonNull::from(&a),
                0,
                null(),
                NonNull::from(&mut size),
            )
        };
        if st != 0 {
            return Err(os_err("get devices size", st));
        }
        let mut ids =
            vec![0 as AudioObjectID; size as usize / std::mem::size_of::<AudioObjectID>()];
        let st = unsafe {
            AudioObjectGetPropertyData(
                system_object(),
                NonNull::from(&a),
                0,
                null(),
                NonNull::from(&mut size),
                NonNull::new(ids.as_mut_ptr() as *mut c_void).unwrap_or(NonNull::dangling()),
            )
        };
        if st != 0 {
            return Err(os_err("get devices", st));
        }
        ids.truncate(size as usize / std::mem::size_of::<AudioObjectID>());
        Ok(ids
            .into_iter()
            .filter_map(|id| {
                Some(AudioDevice {
                    id: DeviceId(id.to_string()),
                    uid: device_uid(id).ok()?,
                    name: device_name(id).ok()?,
                    is_input: has_input_streams(id),
                    is_output: has_output_streams(id),
                    transport: transport(id),
                })
            })
            .collect())
    }

    fn driver_on_disk(&self) -> bool {
        BLACKHOLE_DRIVER_PATHS
            .iter()
            .any(|p| std::path::Path::new(p).exists())
    }

    fn running_somewhere(&self, id: &DeviceId) -> PResult<bool> {
        let dev: AudioObjectID =
            id.0.parse()
                .map_err(|_| PlatformError::DeviceNotFound(id.0.clone()))?;
        let mut v = 0u32;
        let st = unsafe {
            get_prop(
                dev,
                kAudioDevicePropertyDeviceIsRunningSomewhere,
                None,
                &mut v,
            )
        };
        if st != 0 {
            return Err(os_err("get is-running-somewhere", st));
        }
        Ok(v != 0)
    }
}

/// 格式检查节流窗口（P2-27）：写端（底噪 20ms 一块）每次写都问 CoreAudio 属性太贵，
/// TTL 内复用上次“未变化”的结论；设备/采样率变化最迟一个 TTL 后被检出（上层随即丢弃重开）。
pub(crate) const FORMAT_CHECK_TTL_MS: u64 = 1_000;

/// 纯逻辑节流器（可单测）：返回 true = 本次可跳过系统查询。
/// 只有**成功**的检查才起 TTL；失败/变化后清掉缓存，下一次调用立即重查。
#[derive(Debug)]
struct CheckGate {
    ttl_ms: u64,
    last_ok_ms: Option<u64>,
}

impl CheckGate {
    fn new(ttl_ms: u64) -> Self {
        Self {
            ttl_ms,
            last_ok_ms: None,
        }
    }

    fn should_skip(&mut self, now_ms: u64) -> bool {
        match self.last_ok_ms {
            Some(t) if now_ms.saturating_sub(t) < self.ttl_ms => true,
            _ => {
                self.last_ok_ms = Some(now_ms);
                false
            }
        }
    }

    fn note_failure(&mut self) {
        self.last_ok_ms = None;
    }
}

/// 进程内单调毫秒（节流用，不受系统时钟调整影响）。
fn mono_ms() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX)
}

/// 读取设备输出流格式并校验（交错 f32、至少 2 声道）；返回采样率与声道数。
fn read_output_format(dev: AudioObjectID) -> PResult<OutFormat> {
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
    a.mScope = kAudioObjectPropertyScopeOutput;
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
        return Err(os_err("get vmic output stream format", st));
    }
    let f = StreamFmt {
        sample_rate: asbd.mSampleRate,
        is_linear_pcm: asbd.mFormatID == kAudioFormatLinearPCM,
        is_float: asbd.mFormatFlags & kAudioFormatFlagIsFloat != 0,
        bits_per_channel: asbd.mBitsPerChannel,
        interleaved: asbd.mFormatFlags & kAudioFormatFlagIsNonInterleaved == 0,
        channels: asbd.mChannelsPerFrame,
    };
    check_output_format(&f).map_err(PlatformError::Os)
}

unsafe extern "C-unwind" fn out_proc(
    _dev: AudioObjectID,
    _now: NonNull<AudioTimeStamp>,
    _input: NonNull<AudioBufferList>,
    _input_time: NonNull<AudioTimeStamp>,
    output: NonNull<AudioBufferList>,
    _output_time: NonNull<AudioTimeStamp>,
    client: *mut c_void,
) -> i32 {
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let w = &*(client as *const VmicWriter);
        let list = output.as_ref();
        let bufs = std::slice::from_raw_parts(list.mBuffers.as_ptr(), list.mNumberBuffers as usize);
        for (i, b) in bufs.iter().enumerate() {
            if b.mData.is_null() {
                continue;
            }
            let s = std::slice::from_raw_parts_mut(
                b.mData as *mut f32,
                b.mDataByteSize as usize / std::mem::size_of::<f32>(),
            );
            if i == 0 {
                w.render(s); // 假定交错 f32（BlackHole 默认）
            } else {
                s.fill(0.0);
            }
        }
    }));
    if r.is_err() {
        -1
    } else {
        0
    }
}

/// 向虚拟麦设备输出的流；drop 时停止并销毁 IOProc。
pub struct VmicOutput {
    dev: AudioObjectID,
    proc_id: AudioDeviceIOProcID,
    writer: Arc<VmicWriter>,
    ctx: *const VmicWriter,
    format: OutFormat,
    /// 格式检查节流（P2-27）：`check_format_unchanged` 每写都调，TTL 内不重复问系统。
    check_gate: std::sync::Mutex<CheckGate>,
}
unsafe impl Send for VmicOutput {}
unsafe impl Sync for VmicOutput {}

impl VmicOutput {
    pub fn open(device: &DeviceId) -> PResult<Self> {
        let dev: AudioObjectID = device
            .0
            .parse()
            .map_err(|_| PlatformError::DeviceNotFound(device.0.clone()))?;
        let format = read_output_format(dev)?; // 校验格式并取采样率/声道数，用于重采样与写入
        let writer = Arc::new(VmicWriter::new(
            format.sample_rate,
            usize::from(format.channels),
        ));
        let ctx = Arc::into_raw(writer.clone());
        let mut proc_id: AudioDeviceIOProcID = None;
        let st = unsafe {
            AudioDeviceCreateIOProcID(
                dev,
                Some(out_proc),
                ctx as *mut c_void,
                NonNull::from(&mut proc_id),
            )
        };
        if st != 0 {
            drop(unsafe { Arc::from_raw(ctx) });
            return Err(os_err("create vmic io proc", st));
        }
        let st = unsafe { AudioDeviceStart(dev, proc_id) };
        if st != 0 {
            unsafe { AudioDeviceDestroyIOProcID(dev, proc_id) };
            drop(unsafe { Arc::from_raw(ctx) });
            return Err(os_err("start vmic io proc", st));
        }
        Ok(Self {
            dev,
            proc_id,
            writer,
            ctx,
            format,
            check_gate: std::sync::Mutex::new(CheckGate::new(FORMAT_CHECK_TTL_MS)),
        })
    }

    /// 运行期格式/采样率变化检测（尚无系统属性监听，由上层定期轮询）。
    /// 变化时返回 Err（含新旧采样率，由上层记录日志；本 crate 不直接输出）：写入端按旧采样率重采样会变调，
    /// 上层必须丢弃本 `VmicOutput` 并重新 `open`（见 README.md「已知限制」）。
    /// P2-27：检查按 [`FORMAT_CHECK_TTL_MS`] 节流——直通写端每 20ms 调一次，系统属性查询降到约 1 次/秒。
    pub fn check_format_unchanged(&self) -> PResult<()> {
        let skip = self
            .check_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .should_skip(mono_ms());
        if skip {
            return Ok(());
        }
        let result = match read_output_format(self.dev) {
            Ok(r) if r == self.format => Ok(()),
            Ok(r) => Err(PlatformError::Os(format!(
                "vmic format changed {}ch@{} -> {}ch@{}; reopen required",
                self.format.channels, self.format.sample_rate, r.channels, r.sample_rate
            ))),
            Err(e) => Err(e),
        };
        if result.is_err() {
            // 变化/读取失败：不吃 TTL，下一次写必须立刻重查（上层会先丢弃并重开）。
            self.check_gate
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .note_failure();
        }
        result
    }

    pub fn writer(&self) -> &Arc<VmicWriter> {
        &self.writer
    }
}

impl Drop for VmicOutput {
    fn drop(&mut self) {
        unsafe {
            // Stop 失败无可恢复动作；本 crate 不直接输出日志，忽略返回值。
            let _ = AudioDeviceStop(self.dev, self.proc_id);
            let destroy = AudioDeviceDestroyIOProcID(self.dev, self.proc_id);
            if destroy == 0 {
                drop(Arc::from_raw(self.ctx)); // 回调已停，释放回调持有的引用
            } else {
                // 回调可能仍在运行：宁可泄漏一份引用也不释放（避免 use-after-free）
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod checks {
    use super::*;

    /// P2-27：直通写端以 50Hz 调 `check_format_unchanged`；TTL 内不得重复查询系统。
    #[test]
    fn format_check_gate_queries_once_per_ttl() {
        let mut gate = CheckGate::new(FORMAT_CHECK_TTL_MS);
        let mut queries = 0;
        // 3 秒、每 20ms 一次（与底噪线程同频）。
        for step in 0..=150u64 {
            let now = step * 20;
            if !gate.should_skip(now) {
                queries += 1;
            }
        }
        assert!(
            queries <= 4,
            "3s/50Hz 应只查约 1 次/秒（t=0,1000,2000,3000），实际 {queries}"
        );
        assert!(queries >= 3, "TTL 到期必须重查（不能永挂），实际 {queries}");
    }

    /// 设备变化/读取失败后不吃 TTL：下一次写立即重查，确保上层能尽快丢弃重开。
    #[test]
    fn format_check_gate_rechecks_immediately_after_failure() {
        let mut gate = CheckGate::new(FORMAT_CHECK_TTL_MS);
        assert!(!gate.should_skip(10_000), "首次必须查询");
        gate.note_failure();
        assert!(
            !gate.should_skip(10_010),
            "失败/格式变化后下一次调用必须立即重查"
        );
        assert!(gate.should_skip(10_020), "重查成功后才重新进入 TTL");
    }
}
