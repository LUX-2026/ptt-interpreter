//! CoreAudio process tap 的 OS 后端（自写，ADR-0005：cidre 非 crates.io 依赖且体积大，改用 objc2-core-audio）。
//!
//! 结构参照 cpal 0.18 `loopback.rs`：tap → 私有聚合设备（主设备=默认输出，tap 加入 tap 列表）→ IOProc。
//! 与 cpal 不同：排除列表放入本进程的 CoreAudio 进程对象（`Process::with_pid` 类查询对未注册进程返回
//! kAudioObjectUnknown，必须自己检查，必要时先开静音输出让本进程向系统音频服务注册）。
//! 本文件无法在 CI/无权限环境验证，只保证编译；真机验收项见 README.md「已知限制」。
#![allow(unsafe_code)]

use crate::capture::{OpenedTap, TapBackend};
use crate::logic::pick_rate;
use crate::ring::{ring, RingProducer};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::AllocAnyThread;
use objc2_core_audio::*;
use objc2_core_audio_types::*;
use objc2_core_foundation::{CFDictionary, CFRetained, CFString};
use objc2_foundation::{NSArray, NSBundle, NSDictionary, NSNumber, NSString};
use ptt_platform::output_apps::{resolve_selected, ProcessObject};
use ptt_platform::{CaptureOpts, PResult, PlatformError, TapCaps};
use std::ffi::c_void;
use std::ptr::{null, null_mut, NonNull};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// 等待本进程向系统音频服务注册的上限（adopted.md R-04：轮询约 2s）。
const REGISTER_TIMEOUT: Duration = Duration::from_secs(2);
/// 按应用过滤时重新解析进程对象集合的间隔（票 A6）：应用起停/helper 重启后静默重建 tap。
const TARGET_POLL: Duration = Duration::from_secs(1);
pub(crate) const MAX_PLANES: usize = 8;

pub(crate) fn os_err(what: &str, status: i32) -> PlatformError {
    PlatformError::Os(format!("{what} failed: OSStatus {status}"))
}

pub(crate) fn addr(selector: u32) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    }
}

/// 读取固定大小的属性。
pub(crate) unsafe fn get_prop<T>(
    obj: AudioObjectID,
    selector: u32,
    qualifier: Option<(&u32, u32)>,
    out: &mut T,
) -> i32 {
    let a = addr(selector);
    let mut size = std::mem::size_of::<T>() as u32;
    let (qp, qs) = match qualifier {
        Some((p, s)) => (p as *const u32 as *const c_void, s),
        None => (null(), 0),
    };
    AudioObjectGetPropertyData(
        obj,
        NonNull::from(&a),
        qs,
        qp,
        NonNull::from(&mut size),
        NonNull::from(out).cast(),
    )
}

/// 写入固定大小的属性（票 16：切换系统默认输入设备）。
pub(crate) unsafe fn set_prop<T>(
    obj: AudioObjectID,
    selector: u32,
    qualifier: Option<(&u32, u32)>,
    val: &T,
) -> i32 {
    let a = addr(selector);
    let (qp, qs) = match qualifier {
        Some((p, s)) => (p as *const u32 as *const c_void, s),
        None => (null(), 0),
    };
    AudioObjectSetPropertyData(
        obj,
        NonNull::from(&a),
        qs,
        qp,
        std::mem::size_of::<T>() as u32,
        NonNull::from(val).cast(),
    )
}

pub(crate) fn system_object() -> AudioObjectID {
    kAudioObjectSystemObject as AudioObjectID
}

/// 读设备输入域的声道总数（AC-01 的 N）。设备没有输入流/读取失败返回 `None`。
fn input_scope_channels(dev: AudioObjectID) -> Option<u16> {
    let mut a = addr(kAudioDevicePropertyStreamConfiguration);
    a.mScope = kAudioObjectPropertyScopeInput;
    let mut size: u32 = 0;
    let st = unsafe {
        AudioObjectGetPropertyDataSize(dev, NonNull::from(&a), 0, null(), NonNull::from(&mut size))
    };
    if st != 0 || size < std::mem::size_of::<AudioBufferList>() as u32 {
        return None;
    }
    let mut buf = vec![0u8; size as usize];
    let st = unsafe {
        AudioObjectGetPropertyData(
            dev,
            NonNull::from(&a),
            0,
            null(),
            NonNull::from(&mut size),
            NonNull::new(buf.as_mut_ptr().cast())?,
        )
    };
    if st != 0 || size < 4 {
        return None;
    }
    // AudioBufferList 是变长结构：前 4 字节是 mNumberBuffers，随后是 n 个 AudioBuffer。
    let list = buf.as_ptr().cast::<AudioBufferList>();
    let n = unsafe { (*list).mNumberBuffers } as usize;
    let base = unsafe { (*list).mBuffers.as_ptr() };
    let mut channels: u32 = 0;
    for i in 0..n {
        let b = unsafe { &*base.add(i) };
        channels = channels.saturating_add(b.mNumberChannels);
    }
    u16::try_from(channels).ok()
}

/// 轻量探测 tap 声道事实（AC-01）：建一个临时全局 stereo tap 读 C，再读默认输出设备输入域声道 N。
/// 不建聚合设备、不起 IOProc；任何一步读不到都返回 `ProbeFailed`（探测过但失败）。
fn probe_tap_caps() -> TapCaps {
    let excluded: Vec<Retained<NSNumber>> = Vec::new();
    let arr = NSArray::from_retained_slice(&excluded);
    let desc = unsafe {
        let d = objc2_core_audio::CATapDescription::initStereoGlobalTapButExcludeProcesses(
            objc2_core_audio::CATapDescription::alloc(),
            &arr,
        );
        d.setPrivate(true);
        d
    };
    let mut tap_id: AudioObjectID = kAudioObjectUnknown;
    let st = unsafe { AudioHardwareCreateProcessTap(Some(&desc), &mut tap_id) };
    if st != 0 || tap_id == kAudioObjectUnknown {
        return TapCaps::ProbeFailed;
    }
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
    let st = unsafe { get_prop(tap_id, kAudioTapPropertyFormat, None, &mut asbd) };
    let tap_channels = (st == 0 && asbd.mSampleRate >= 1.0 && asbd.mChannelsPerFrame > 0)
        .then(|| asbd.mChannelsPerFrame.min(u16::MAX as u32) as u16);
    // 只读探测：拿到格式立即销毁临时 tap，不建聚合设备、不起 IOProc。
    unsafe { AudioHardwareDestroyProcessTap(tap_id) };
    let mic_channels = default_output_device().ok().and_then(input_scope_channels);
    match (tap_channels, mic_channels) {
        (Some(c), Some(n)) => TapCaps::Probed {
            tap_channels: c,
            mic_channels: n,
        },
        _ => TapCaps::ProbeFailed,
    }
}

fn default_output_device() -> PResult<AudioObjectID> {
    let mut dev: AudioObjectID = kAudioObjectUnknown;
    let st = unsafe {
        get_prop(
            system_object(),
            kAudioHardwarePropertyDefaultOutputDevice,
            None,
            &mut dev,
        )
    };
    if st != 0 {
        return Err(os_err("get default output device", st));
    }
    if dev == kAudioObjectUnknown {
        return Err(PlatformError::DeviceNotFound("default output".into()));
    }
    Ok(dev)
}

pub(crate) fn device_uid(dev: AudioObjectID) -> PResult<String> {
    let mut s: *mut CFString = null_mut();
    let st = unsafe { get_prop(dev, kAudioDevicePropertyDeviceUID, None, &mut s) };
    if st != 0 {
        return Err(os_err("get device uid", st));
    }
    // GetPropertyData 返回已 retain 的 CFString，所有权转给 CFRetained
    let nn = NonNull::new(s).ok_or_else(|| PlatformError::Os("device uid is null".into()))?;
    let cf = unsafe { CFRetained::from_raw(nn) };
    Ok(cf.to_string())
}

/// 读一个 CFString 属性（GetPropertyData 返回已 retain 的值，所有权转给 CFRetained）。
pub(crate) fn string_prop(obj: AudioObjectID, selector: u32) -> Option<String> {
    let mut s: *mut CFString = null_mut();
    let st = unsafe { get_prop(obj, selector, None, &mut s) };
    if st != 0 {
        return None;
    }
    let nn = NonNull::new(s)?;
    Some(unsafe { CFRetained::from_raw(nn) }.to_string())
}

/// 读一个 AudioObjectID 数组属性（scope 固定 global）。
pub(crate) fn object_list(obj: AudioObjectID, selector: u32) -> Option<Vec<AudioObjectID>> {
    object_list_scope(obj, selector, kAudioObjectPropertyScopeGlobal)
}

/// 读一个 AudioObjectID 数组属性（指定 scope；进程对象用 input scope 查它正在用的输入设备）。
pub(crate) fn object_list_scope(
    obj: AudioObjectID,
    selector: u32,
    scope: u32,
) -> Option<Vec<AudioObjectID>> {
    let mut a = addr(selector);
    a.mScope = scope;
    let mut size = 0u32;
    let st = unsafe {
        AudioObjectGetPropertyDataSize(obj, NonNull::from(&a), 0, null(), NonNull::from(&mut size))
    };
    if st != 0 {
        return None;
    }
    if size == 0 {
        return Some(Vec::new());
    }
    let mut ids = vec![0 as AudioObjectID; size as usize / std::mem::size_of::<AudioObjectID>()];
    let ptr = NonNull::new(ids.as_mut_ptr() as *mut c_void)?;
    let st = unsafe {
        AudioObjectGetPropertyData(
            obj,
            NonNull::from(&a),
            0,
            null(),
            NonNull::from(&mut size),
            ptr,
        )
    };
    if st != 0 {
        return None;
    }
    ids.truncate(size as usize / std::mem::size_of::<AudioObjectID>());
    Some(ids)
}

/// 当前已向 CoreAudio 注册的进程对象及其 bundle id；读不到返回 `None`。
pub(crate) fn process_objects() -> Option<Vec<ProcessObject>> {
    let ids = object_list(system_object(), kAudioHardwarePropertyProcessObjectList)?;
    Some(
        ids.into_iter()
            .filter_map(|id| {
                string_prop(id, kAudioProcessPropertyBundleID).map(|bundle_id| ProcessObject {
                    object_id: id,
                    bundle_id,
                })
            })
            .collect(),
    )
}

/// 本应用 bundle id（用于「自身始终排除」；读不到返回空串，不会误伤别的应用）。
fn own_bundle_id() -> String {
    NSBundle::mainBundle()
        .bundleIdentifier()
        .map(|s| s.to_string())
        .unwrap_or_default()
}

/// 本进程在 CoreAudio 中的进程对象；未注册时系统返回 kAudioObjectUnknown（不报错），这里转成 None。
fn self_process_object() -> PResult<Option<AudioObjectID>> {
    let pid = std::process::id() as i32;
    let mut obj: AudioObjectID = kAudioObjectUnknown;
    let a = addr(kAudioHardwarePropertyTranslatePIDToProcessObject);
    let mut size = std::mem::size_of::<AudioObjectID>() as u32;
    let st = unsafe {
        AudioObjectGetPropertyData(
            system_object(),
            NonNull::from(&a),
            std::mem::size_of::<i32>() as u32,
            &pid as *const i32 as *const c_void,
            NonNull::from(&mut size),
            NonNull::from(&mut obj).cast(),
        )
    };
    if st != 0 {
        return Err(os_err("translate pid to process object", st));
    }
    Ok((obj != kAudioObjectUnknown).then_some(obj))
}

unsafe extern "C-unwind" fn silent_proc(
    _dev: AudioObjectID,
    _now: NonNull<AudioTimeStamp>,
    _input: NonNull<AudioBufferList>,
    _input_time: NonNull<AudioTimeStamp>,
    output: NonNull<AudioBufferList>,
    _output_time: NonNull<AudioTimeStamp>,
    _client: *mut c_void,
) -> i32 {
    let list = output.as_ref();
    let bufs = std::slice::from_raw_parts(list.mBuffers.as_ptr(), list.mNumberBuffers as usize);
    for b in bufs {
        if !b.mData.is_null() {
            std::ptr::write_bytes(b.mData as *mut u8, 0, b.mDataByteSize as usize);
        }
    }
    0
}

/// 静音输出 IO 的 RAII 守卫：drop 时 Stop + DestroyIOProcID。
/// 持有期间本进程对象保持有效，须活到 tap 创建成功之后。
struct SilentIo {
    dev: AudioObjectID,
    proc_id: AudioDeviceIOProcID,
}

impl Drop for SilentIo {
    fn drop(&mut self) {
        unsafe {
            AudioDeviceStop(self.dev, self.proc_id);
            AudioDeviceDestroyIOProcID(self.dev, self.proc_id);
        }
    }
}

/// 确保本进程已向系统音频服务注册，返回进程对象 ID 与（若需要）静音输出守卫。
/// 调用方须持有守卫直到 tap 创建完成。失败返回错误（守卫自动回滚），不 panic。
fn ensure_registered() -> PResult<(AudioObjectID, Option<SilentIo>)> {
    if let Some(o) = self_process_object()? {
        return Ok((o, None));
    }
    // 开一路静音输出让本进程注册
    let out = default_output_device()?;
    let mut proc_id: AudioDeviceIOProcID = None;
    let st = unsafe {
        AudioDeviceCreateIOProcID(
            out,
            Some(silent_proc),
            null_mut(),
            NonNull::from(&mut proc_id),
        )
    };
    if st != 0 {
        return Err(os_err("create silent io proc", st));
    }
    let io = SilentIo { dev: out, proc_id };
    let st = unsafe { AudioDeviceStart(out, proc_id) };
    if st != 0 {
        return Err(os_err("start silent io proc", st)); // io drop 负责销毁
    }
    let deadline = Instant::now() + REGISTER_TIMEOUT;
    let mut result: PResult<Option<AudioObjectID>> = Ok(None);
    while Instant::now() < deadline {
        result = self_process_object();
        if !matches!(result, Ok(None)) {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    match result? {
        Some(o) => Ok((o, Some(io))),
        None => Err(PlatformError::Os(
            "self process not registered with CoreAudio within 2s".into(),
        )),
    }
}

pub(crate) struct CbCtx {
    /// 生产端由 IOProc 线程独占（CoreAudio 对同一 IOProc 串行回调）。
    pub(crate) ring: RingProducer,
    pub(crate) callbacks: Arc<AtomicU64>,
    pub(crate) noninterleaved: bool,
    pub(crate) channels: usize,
}

/// 实时线程：只写环形缓冲与原子计数，无分配、无锁。panic 被拦截，不跨 FFI 展开。
pub(crate) unsafe extern "C-unwind" fn io_proc(
    _dev: AudioObjectID,
    _now: NonNull<AudioTimeStamp>,
    input: NonNull<AudioBufferList>,
    _input_time: NonNull<AudioTimeStamp>,
    _output: NonNull<AudioBufferList>,
    _output_time: NonNull<AudioTimeStamp>,
    client: *mut c_void,
) -> i32 {
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let ctx = &mut *(client as *mut CbCtx);
        ctx.callbacks.fetch_add(1, Ordering::Relaxed);
        let list = input.as_ref();
        let n = list.mNumberBuffers as usize;
        let bufs = std::slice::from_raw_parts(list.mBuffers.as_ptr(), n);
        if ctx.noninterleaved && n > 1 {
            // open() 已保证声道数 <= MAX_PLANES；此处仍防御
            if n > MAX_PLANES {
                return;
            }
            let mut planes: [&[f32]; MAX_PLANES] = [&[]; MAX_PLANES];
            for (i, b) in bufs.iter().enumerate() {
                if b.mData.is_null() {
                    return;
                }
                planes[i] = std::slice::from_raw_parts(
                    b.mData as *const f32,
                    b.mDataByteSize as usize / std::mem::size_of::<f32>(),
                );
            }
            ctx.ring.push_planes(&planes[..n]);
        } else {
            for b in bufs {
                if b.mData.is_null() {
                    continue;
                }
                let s = std::slice::from_raw_parts(
                    b.mData as *const f32,
                    b.mDataByteSize as usize / std::mem::size_of::<f32>(),
                );
                ctx.ring.push_frames(s, ctx.channels);
            }
        }
    }));
    if r.is_err() {
        -1
    } else {
        0
    }
}

unsafe extern "C-unwind" fn default_output_listener(
    _obj: AudioObjectID,
    _n: u32,
    _addrs: NonNull<AudioObjectPropertyAddress>,
    client: *mut c_void,
) -> i32 {
    (*(client as *const AtomicBool)).store(true, Ordering::Release);
    0
}

pub struct MacSession {
    tap_id: AudioObjectID,
    agg_id: AudioObjectID,
    proc_id: AudioDeviceIOProcID,
    ctx: *mut CbCtx,
}
// 裸指针仅由创建它的 backend 在 close() 中释放；回调线程只读。
unsafe impl Send for MacSession {}

/// 当前采集用的聚合设备及其 open 时的采样率（`take_format_changed` 据此发现 A2DP↔HFP 切换）。
struct RateWatch {
    agg: AudioObjectID,
    rate: f64,
    last_poll: Instant,
}

/// 采样率轮询间隔（worker 每 5ms 问一次，不能每次都去读 CoreAudio）。
const RATE_POLL: Duration = Duration::from_millis(250);

pub struct MacTapBackend {
    device_changed: Arc<AtomicBool>,
    watch: Option<RateWatch>,
    /// 按应用采集的 bundle id 过滤（空 = 全局 tap，仅排除自身）。
    apps: Vec<String>,
    /// 最近一次解析出的进程对象集合；轮询发现变化时让 worker 静默重建。
    matched: Vec<AudioObjectID>,
    last_target_poll: Instant,
}

/// 设备标称采样率；读不到返回 0（调用方回退）。
fn nominal_rate(dev: AudioObjectID) -> f64 {
    let mut r: f64 = 0.0;
    let st = unsafe { get_prop(dev, kAudioDevicePropertyNominalSampleRate, None, &mut r) };
    if st == 0 {
        r
    } else {
        0.0
    }
}

impl MacTapBackend {
    pub fn new() -> Self {
        let device_changed = Arc::new(AtomicBool::new(false));
        let a = addr(kAudioHardwarePropertyDefaultOutputDevice);
        // 监听失败只意味着无法自动跟随设备切换，不影响采集本身
        unsafe {
            AudioObjectAddPropertyListener(
                system_object(),
                NonNull::from(&a),
                Some(default_output_listener),
                Arc::as_ptr(&device_changed) as *mut c_void,
            );
        }
        Self {
            device_changed,
            watch: None,
            apps: Vec::new(),
            matched: Vec::new(),
            last_target_poll: Instant::now(),
        }
    }
}

impl Default for MacTapBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for MacTapBackend {
    fn drop(&mut self) {
        let a = addr(kAudioHardwarePropertyDefaultOutputDevice);
        unsafe {
            AudioObjectRemovePropertyListener(
                system_object(),
                NonNull::from(&a),
                Some(default_output_listener),
                Arc::as_ptr(&self.device_changed) as *mut c_void,
            );
        }
    }
}

fn as_any<T>(x: &T) -> &AnyObject {
    // 所有 ObjC 对象都可视作 AnyObject
    unsafe { &*(x as *const T as *const AnyObject) }
}

fn ns(s: &str) -> Retained<NSString> {
    NSString::from_str(s)
}

fn key(k: &std::ffi::CStr) -> Retained<NSString> {
    ns(k.to_str().unwrap_or_default())
}

fn build_aggregate_dict(
    output_uid: &str,
    tap_uuid: &str,
) -> Retained<NSDictionary<NSString, AnyObject>> {
    let yes = NSNumber::new_bool(true);
    let sub = NSDictionary::<NSString, AnyObject>::from_slices(
        &[&*key(kAudioSubDeviceUIDKey)],
        &[as_any(&*ns(output_uid))],
    );
    let subs = NSArray::from_slice(&[&*sub]);
    let tap = NSDictionary::<NSString, AnyObject>::from_slices(
        &[
            &*key(kAudioSubTapUIDKey),
            &*key(kAudioSubTapDriftCompensationKey),
        ],
        &[as_any(&*ns(tap_uuid)), as_any(&*yes)],
    );
    let taps = NSArray::from_slice(&[&*tap]);
    let agg_uid = ns(&format!("ptt-system-tap-{tap_uuid}"));
    let name = ns("PTT System Audio Tap");
    let out = ns(output_uid);
    NSDictionary::<NSString, AnyObject>::from_slices(
        &[
            &*key(kAudioAggregateDeviceNameKey),
            &*key(kAudioAggregateDeviceUIDKey),
            &*key(kAudioAggregateDeviceMainSubDeviceKey),
            &*key(kAudioAggregateDeviceIsPrivateKey),
            &*key(kAudioAggregateDeviceIsStackedKey),
            &*key(kAudioAggregateDeviceTapAutoStartKey),
            &*key(kAudioAggregateDeviceSubDeviceListKey),
            &*key(kAudioAggregateDeviceTapListKey),
        ],
        &[
            as_any(&*name),
            as_any(&*agg_uid),
            as_any(&*out),
            as_any(&*yes),
            as_any(&*NSNumber::new_bool(false)),
            as_any(&*yes),
            as_any(&*subs),
            as_any(&*taps),
        ],
    )
}

impl TapBackend for MacTapBackend {
    type Session = MacSession;

    fn open(&mut self, opts: &CaptureOpts) -> PResult<OpenedTap<MacSession>> {
        self.apps = opts.apps.clone();
        // 1. 构造 tap 描述：空列表 = 全局 tap（排除自身）；非空 = 只混所选应用。
        //    `_silent_io` 必须活到 tap 创建之后，避免静音 IO 提前销毁导致进程对象失效。
        let mut _silent_io: Option<SilentIo> = None;
        self.matched.clear();
        self.last_target_poll = Instant::now();
        let desc = if self.apps.is_empty() {
            let excluded: Vec<Retained<NSNumber>> = if opts.exclude_self {
                let (o, io) = ensure_registered()?;
                _silent_io = io;
                vec![NSNumber::new_u32(o)]
            } else {
                Vec::new()
            };
            let arr = NSArray::from_retained_slice(&excluded);
            unsafe {
                let d = objc2_core_audio::CATapDescription::initStereoGlobalTapButExcludeProcesses(
                    objc2_core_audio::CATapDescription::alloc(),
                    &arr,
                );
                d.setPrivate(true);
                d
            }
        } else {
            // 按应用：解析失败直接报错，绝不静默回退成全局 tap（否则会把会议里其他声音也采进来）。
            let objs = process_objects()
                .ok_or_else(|| PlatformError::Os("list process objects for per-app tap".into()))?;
            let matched = resolve_selected(&objs, &self.apps, &own_bundle_id());
            self.matched = matched.clone();
            let ids: Vec<Retained<NSNumber>> =
                matched.iter().map(|id| NSNumber::new_u32(*id)).collect();
            let arr = NSArray::from_retained_slice(&ids);
            unsafe {
                let d = objc2_core_audio::CATapDescription::initStereoMixdownOfProcesses(
                    objc2_core_audio::CATapDescription::alloc(),
                    &arr,
                );
                d.setPrivate(true);
                d
            }
        };
        let tap_uuid = unsafe { desc.UUID().UUIDString().to_string() };

        // 2. 创建 tap
        let mut tap_id: AudioObjectID = kAudioObjectUnknown;
        let st = unsafe { AudioHardwareCreateProcessTap(Some(&desc), &mut tap_id) };
        if st != 0 || tap_id == kAudioObjectUnknown {
            return Err(os_err("AudioHardwareCreateProcessTap", st));
        }
        // tap 已创建：全局路径下复查进程对象仍有效，否则回滚
        if self.apps.is_empty()
            && opts.exclude_self
            && !matches!(self_process_object(), Ok(Some(_)))
        {
            unsafe { AudioHardwareDestroyProcessTap(tap_id) };
            return Err(PlatformError::Os(
                "self process object invalid after tap creation".into(),
            ));
        }
        drop(_silent_io);
        let destroy_tap = |id| unsafe {
            AudioHardwareDestroyProcessTap(id);
        };

        // 3. 实读格式，不假设 48k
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
        let st = unsafe { get_prop(tap_id, kAudioTapPropertyFormat, None, &mut asbd) };
        if st != 0 || asbd.mSampleRate < 1.0 || asbd.mChannelsPerFrame == 0 {
            destroy_tap(tap_id);
            return Err(os_err("read tap format", st));
        }
        let is_f32 = asbd.mFormatFlags & kAudioFormatFlagIsFloat != 0 && asbd.mBitsPerChannel == 32;
        if !is_f32 {
            destroy_tap(tap_id);
            return Err(PlatformError::Os(format!(
                "unsupported tap format (need f32): flags={} bits={}",
                asbd.mFormatFlags, asbd.mBitsPerChannel
            )));
        }
        let sample_rate = asbd.mSampleRate as u32;
        let channels = asbd.mChannelsPerFrame.min(u16::MAX as u32) as u16;
        let noninterleaved = asbd.mFormatFlags & kAudioFormatFlagIsNonInterleaved != 0;
        if noninterleaved && channels as usize > MAX_PLANES {
            destroy_tap(tap_id);
            return Err(PlatformError::Os(format!(
                "non-interleaved tap with {channels} channels exceeds {MAX_PLANES}"
            )));
        }

        // 4. 聚合设备
        let out_dev = match default_output_device() {
            Ok(d) => d,
            Err(e) => {
                destroy_tap(tap_id);
                return Err(e);
            }
        };
        let out_uid = match device_uid(out_dev) {
            Ok(u) => u,
            Err(e) => {
                destroy_tap(tap_id);
                return Err(e);
            }
        };
        // AC-01：探测 tap 自报声道 C 与默认输出设备输入域声道 N。N 读不到时 probe_ok=false（设置页隐藏开关）。
        let mic_channels = input_scope_channels(out_dev);
        let probe_ok = mic_channels.is_some();
        let dict = build_aggregate_dict(&out_uid, &tap_uuid);
        let cf: &CFDictionary = unsafe { &*(Retained::as_ptr(&dict) as *const CFDictionary) };
        let mut agg_id: AudioObjectID = kAudioObjectUnknown;
        let st = unsafe { AudioHardwareCreateAggregateDevice(cf, NonNull::from(&mut agg_id)) };
        if st != 0 {
            destroy_tap(tap_id);
            return Err(os_err("AudioHardwareCreateAggregateDevice", st));
        }
        // 聚合设备由主设备（默认输出）定时钟，IOProc 收到的数据按**聚合设备的采样率**走；而 tap 自己报的格式
        // 固定是 48k 立体声，与设备无关。蓝牙耳机一开麦克风就从 A2DP(44.1k) 掉到 HFP(16k)，此时若仍按 tap 格式标注，
        // 数据会被当成 3 倍速喂给 VAD/识别，永远出不了字幕。所以以聚合设备的实际采样率为准。
        let agg_rate = nominal_rate(agg_id);
        let sample_rate = pick_rate(sample_rate, agg_rate);
        let rollback_agg = |agg: AudioObjectID, tap: AudioObjectID| unsafe {
            AudioHardwareDestroyAggregateDevice(agg);
            AudioHardwareDestroyProcessTap(tap);
        };

        // 5. IOProc → 环形缓冲（容量 1 秒）
        let (producer, consumer) = ring(sample_rate as usize * channels as usize);
        let callbacks = Arc::new(AtomicU64::new(0));
        let ctx = Box::into_raw(Box::new(CbCtx {
            ring: producer,
            callbacks: callbacks.clone(),
            noninterleaved,
            channels: channels as usize,
        }));
        let mut proc_id: AudioDeviceIOProcID = None;
        let st = unsafe {
            AudioDeviceCreateIOProcID(
                agg_id,
                Some(io_proc),
                ctx as *mut c_void,
                NonNull::from(&mut proc_id),
            )
        };
        if st != 0 {
            drop(unsafe { Box::from_raw(ctx) });
            rollback_agg(agg_id, tap_id);
            return Err(os_err("AudioDeviceCreateIOProcID", st));
        }
        let st = unsafe { AudioDeviceStart(agg_id, proc_id) };
        if st != 0 {
            unsafe { AudioDeviceDestroyIOProcID(agg_id, proc_id) };
            drop(unsafe { Box::from_raw(ctx) });
            rollback_agg(agg_id, tap_id);
            return Err(os_err("AudioDeviceStart", st));
        }
        self.watch = (agg_rate >= 1.0).then(|| RateWatch {
            agg: agg_id,
            rate: agg_rate,
            last_poll: Instant::now(),
        });
        Ok(OpenedTap {
            session: MacSession {
                tap_id,
                agg_id,
                proc_id,
                ctx,
            },
            sample_rate,
            channels,
            tap_channels: channels,
            mic_channels: mic_channels.unwrap_or(0),
            probe_ok,
            ring: consumer,
            callbacks,
        })
    }

    fn close(&mut self, s: MacSession) {
        self.watch = None;
        // 顺序：Stop → DestroyIOProc → 销毁聚合设备 → 最后销毁 tap
        // Stop 失败（OSStatus≠0）无可恢复动作，且本 crate 不直接输出日志（不绕过 tracing），故忽略返回值。
        let _ = unsafe { AudioDeviceStop(s.agg_id, s.proc_id) };
        let destroy = unsafe { AudioDeviceDestroyIOProcID(s.agg_id, s.proc_id) };
        // destroy≠0 时 IOProc 可能仍在运行：下方故意泄漏 ctx，避免回调 use-after-free。
        unsafe {
            AudioHardwareDestroyAggregateDevice(s.agg_id);
            AudioHardwareDestroyProcessTap(s.tap_id);
            if destroy == 0 {
                drop(Box::from_raw(s.ctx));
            }
        }
    }

    fn take_device_changed(&mut self) -> bool {
        self.device_changed.swap(false, Ordering::AcqRel)
    }

    fn probe_caps(&mut self, _opts: &CaptureOpts) -> Option<TapCaps> {
        Some(probe_tap_caps())
    }

    fn take_targets_changed(&mut self) -> bool {
        // 只有按应用采集才需要跟随；1 秒轮询一次，读不到进程列表不算变化。
        if self.apps.is_empty() || self.last_target_poll.elapsed() < TARGET_POLL {
            return false;
        }
        self.last_target_poll = Instant::now();
        let Some(objs) = process_objects() else {
            return false;
        };
        let now = resolve_selected(&objs, &self.apps, &own_bundle_id());
        if now == self.matched {
            return false;
        }
        self.matched = now;
        true
    }

    fn take_format_changed(&mut self) -> bool {
        let Some(w) = self.watch.as_mut() else {
            return false;
        };
        if w.last_poll.elapsed() < RATE_POLL {
            return false;
        }
        w.last_poll = Instant::now();
        let now = nominal_rate(w.agg);
        // 读不到（0）不算变化：设备正在被拔/重建时由设备变化路径处理。
        now >= 1.0 && (now - w.rate).abs() >= 1.0
    }
}
