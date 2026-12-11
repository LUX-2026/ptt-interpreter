//! 房间麦回声消除（AC-02）：VoiceProcessingIO AudioUnit，24kHz 单声道 f32 进出。
//!
//! 参考信号来自 app 的播放端抽头（`MicCapture::push_reference`，24kHz 单声道），直接喂给 VPIO 的
//! 输出元素（不重采样）；VPIO 处理后的麦克风信号仍是 24kHz，交给 [`MicConverter`](crate::mic::MicConverter)
//! 用平台共用 `PcmResampler` 降到 16kHz。起不来时返回 [`PlatformError::AecUnavailable`]，
//! **不**在运行期退回普通采集（没有 CER 基线，静默降级无法验收）。
//!
//! 只在 macOS 编译；真机未验证（README「已知限制」）。

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ptt_platform::{AudioFrame, FrameSource, PResult, PlatformError, MIC_FRAME_RATE};

use crate::resample::PcmResampler;
use crate::ring::{ring, RingConsumer, RingProducer};

const AEC_RATE: u32 = 24_000;
const AEC_CHANNELS: u32 = 1;
/// 参考环容量：1 秒（24k 样本）。播放端抽头与实时回调之间最多差这么多。
const REF_CAPACITY: usize = AEC_RATE as usize;
/// 输入回调的暂存上限（VPIO 默认最大帧 1156；留 4096 足够）。
const MAX_FRAMES: usize = 4096;

/// 播放端抽头与 VPIO 回调共享的参考信号环。关闭 AEC 时 `active=false`，推送被忽略。
pub(crate) struct AecShared {
    active: AtomicBool,
    reference_frames: AtomicU64,
    tx: Mutex<Option<RingProducer>>,
    rx: Mutex<Option<RingConsumer>>,
}

impl AecShared {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            active: AtomicBool::new(false),
            reference_frames: AtomicU64::new(0),
            tx: Mutex::new(None),
            rx: Mutex::new(None),
        })
    }

    /// 开启一次采集：新环、清计数。
    fn begin(&self) {
        let (tx, rx) = ring(REF_CAPACITY);
        *self.tx.lock().unwrap_or_else(PoisonError::into_inner) = Some(tx);
        *self.rx.lock().unwrap_or_else(PoisonError::into_inner) = Some(rx);
        self.reference_frames.store(0, Ordering::Relaxed);
        self.active.store(true, Ordering::Release);
    }

    fn end(&self) {
        self.active.store(false, Ordering::Release);
        *self.tx.lock().unwrap_or_else(PoisonError::into_inner) = None;
        *self.rx.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// app 线程调用：24kHz 单声道参考；未启用 AEC 时直接忽略。
    pub(crate) fn push(&self, samples: &[f32]) {
        if !self.active.load(Ordering::Acquire) || samples.is_empty() {
            return;
        }
        let mut g = self.tx.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(tx) = g.as_mut() {
            tx.push_frames(samples, 1);
            self.reference_frames.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// 回调可渲染的帧数：超过 `scratch` 容量时拒绝整块（不渲染、不半填），并计数。
fn render_frames(frames: u32, overflow: &AtomicU64) -> Option<u32> {
    if frames as usize > MAX_FRAMES {
        overflow.fetch_add(1, Ordering::Relaxed);
        None
    } else {
        Some(frames)
    }
}

/// `stop` 等回调退出的上限：超过就保活、不释放 `Ctx`。
const STOP_DRAIN_TIMEOUT: Duration = Duration::from_millis(500);

/// 有界等待在途回调归零；返回是否已归零。1ms 步进，超时立即返回 false。
fn wait_inflight(inflight: &AtomicUsize, timeout: Duration) -> bool {
    let start = Instant::now();
    loop {
        if inflight.load(Ordering::Acquire) == 0 {
            return true;
        }
        if start.elapsed() >= timeout {
            return false;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// 把两个回调属性设为空回调（`inputProc=None`），返回两个属性是否都设置成功。
///
/// # Safety
/// `unit` 必须是已初始化、尚未 Dispose 的 AudioUnit；调用方负责保证它在这一刻仍有效。
unsafe fn clear_callbacks(unit: *mut objc2_audio_toolbox::OpaqueAudioComponentInstance) -> bool {
    let empty = objc2_audio_toolbox::AURenderCallbackStruct {
        inputProc: None,
        inputProcRefCon: std::ptr::null_mut(),
    };
    let size = std::mem::size_of::<objc2_audio_toolbox::AURenderCallbackStruct>() as u32;
    let mut ok = true;
    for (prop, scope) in [
        (
            objc2_audio_toolbox::kAudioUnitProperty_SetRenderCallback,
            objc2_audio_toolbox::kAudioUnitScope_Input,
        ),
        (
            objc2_audio_toolbox::kAudioOutputUnitProperty_SetInputCallback,
            objc2_audio_toolbox::kAudioUnitScope_Global,
        ),
    ] {
        let st = objc2_audio_toolbox::AudioUnitSetProperty(
            unit,
            prop,
            scope,
            0,
            &empty as *const _ as *const c_void,
            size,
        );
        ok &= st == 0;
    }
    ok
}

/// 回调在途计数守卫：进入加一，任何返回路径（含提前 return）Drop 时减一。
struct InflightGuard<'a>(&'a AtomicUsize);

impl<'a> InflightGuard<'a> {
    fn new(inflight: &'a AtomicUsize) -> Self {
        inflight.fetch_add(1, Ordering::AcqRel);
        Self(inflight)
    }
}

impl Drop for InflightGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// 回调上下文：地址必须稳定（`Box` 后取裸指针交给 AudioUnit）。
struct Ctx {
    unit: std::sync::atomic::AtomicPtr<c_void>,
    mic_tx: Mutex<RingProducer>,
    ref_rx: Mutex<RingConsumer>,
    scratch: Mutex<Vec<f32>>,
    /// 超过 `MAX_FRAMES` 被整块丢掉的输入回调次数（只计数，停止时汇总一条 warn）。
    render_overflow: AtomicU64,
    /// 在途回调数：`stop` 等它归零后才 Dispose/释放 `Ctx`。
    inflight: AtomicUsize,
}

unsafe extern "C-unwind" fn render_cb(
    ref_con: NonNull<c_void>,
    _flags: NonNull<objc2_audio_toolbox::AudioUnitRenderActionFlags>,
    _ts: NonNull<objc2_core_audio_types::AudioTimeStamp>,
    _bus: u32,
    frames: u32,
    io_data: *mut objc2_core_audio_types::AudioBufferList,
) -> i32 {
    let ctx = unsafe { &*(ref_con.as_ptr() as *const Ctx) };
    let _inflight = InflightGuard::new(&ctx.inflight);
    if io_data.is_null() {
        return 0;
    }
    let abl = unsafe { &mut *io_data };
    if abl.mNumberBuffers == 0 {
        return 0;
    }
    let buf = &mut abl.mBuffers[0];
    let n = frames as usize;
    let want = n * AEC_CHANNELS as usize;
    if buf.mData.is_null() || (buf.mDataByteSize as usize) < want * 4 {
        return 0;
    }
    let out = unsafe { std::slice::from_raw_parts_mut(buf.mData as *mut f32, want) };
    out.fill(0.0);
    // 实时回调只用 `try_lock`：不阻塞、不进内核。`ref_rx` 在 `open` 时就从 `AecShared` 取走，
    // 逻辑上只归本回调所有；锁只为拿到 `&mut` 端点（rtrb 是 wait-free SPSC），不用于跨线程互斥。
    // 争用只可能来自同一回调被并发调用——那时等待并无进展保证，输出已清零，静音这一块即可。
    let mut g = match ctx.ref_rx.try_lock() {
        Ok(g) => g,
        Err(_) => return 0,
    };
    let _ = g.pop_slice(out);
    0
}

unsafe extern "C-unwind" fn input_cb(
    ref_con: NonNull<c_void>,
    flags: NonNull<objc2_audio_toolbox::AudioUnitRenderActionFlags>,
    ts: NonNull<objc2_core_audio_types::AudioTimeStamp>,
    bus: u32,
    frames: u32,
    _data: *mut objc2_core_audio_types::AudioBufferList,
) -> i32 {
    let ctx = unsafe { &*(ref_con.as_ptr() as *const Ctx) };
    let _inflight = InflightGuard::new(&ctx.inflight);
    // 超过 scratch 容量的块整块丢弃：AudioUnit 会按 `frames` 写满，不能只准备半块。
    let Some(frames) = render_frames(frames, &ctx.render_overflow) else {
        return 0;
    };
    let n = frames as usize;
    // 同上：`scratch`/`mic_tx` 都只归本回调所有，`try_lock` 不阻塞；失败就整块丢弃（返回 0，
    // 不半填），下一次回调照常继续。
    let mut scratch = match ctx.scratch.try_lock() {
        Ok(s) => s,
        Err(_) => return 0,
    };
    debug_assert!(scratch.len() >= n);
    let mut abl = objc2_core_audio_types::AudioBufferList {
        mNumberBuffers: 1,
        mBuffers: [objc2_core_audio_types::AudioBuffer {
            mNumberChannels: AEC_CHANNELS,
            mDataByteSize: (n * 4) as u32,
            mData: scratch.as_mut_ptr() as *mut c_void,
        }],
    };
    let unit = ctx.unit.load(Ordering::Acquire);
    if unit.is_null() {
        return 0;
    }
    let st = unsafe {
        objc2_audio_toolbox::AudioUnitRender(
            unit as *mut _,
            flags.as_ptr(),
            ts,
            bus,
            frames,
            NonNull::from(&mut abl),
        )
    };
    if st != 0 {
        return st;
    }
    let mut g = match ctx.mic_tx.try_lock() {
        Ok(g) => g,
        Err(_) => return 0,
    };
    g.push_frames(&scratch[..n], 1);
    0
}

struct Session {
    unit: *mut objc2_audio_toolbox::OpaqueAudioComponentInstance,
    /// `None` 只出现在 `stop` 超时保活路径（`Ctx` 已泄漏，不再释放）。
    _ctx: Option<Box<Ctx>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Session {
    fn open(
        shared: &Arc<AecShared>,
        device: Option<u32>,
        frames: tokio::sync::broadcast::Sender<AudioFrame>,
    ) -> PResult<Self> {
        // 参考环已由 `begin` 建立；这里取出消费者交给回调。
        let rx = shared
            .rx
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
            .ok_or(PlatformError::AecUnavailable)?;
        let (mic_tx, mut mic_rx) = ring(AEC_RATE as usize * 2);
        let ctx = Box::new(Ctx {
            unit: std::sync::atomic::AtomicPtr::new(std::ptr::null_mut()),
            mic_tx: Mutex::new(mic_tx),
            ref_rx: Mutex::new(rx),
            scratch: Mutex::new(vec![0.0; MAX_FRAMES]),
            render_overflow: AtomicU64::new(0),
            inflight: AtomicUsize::new(0),
        });

        // 1) 找 VoiceProcessingIO 组件。
        let desc = objc2_audio_toolbox::AudioComponentDescription {
            componentType: objc2_audio_toolbox::kAudioUnitType_Output,
            componentSubType: objc2_audio_toolbox::kAudioUnitSubType_VoiceProcessingIO,
            componentManufacturer: objc2_audio_toolbox::kAudioUnitManufacturer_Apple,
            componentFlags: 0,
            componentFlagsMask: 0,
        };
        let component = unsafe {
            objc2_audio_toolbox::AudioComponentFindNext(std::ptr::null_mut(), NonNull::from(&desc))
        };
        if component.is_null() {
            return Err(PlatformError::AecUnavailable);
        }
        let mut unit: *mut objc2_audio_toolbox::OpaqueAudioComponentInstance = std::ptr::null_mut();
        let st = unsafe {
            objc2_audio_toolbox::AudioComponentInstanceNew(component, NonNull::from(&mut unit))
        };
        if st != 0 || unit.is_null() {
            return Err(PlatformError::AecUnavailable);
        }

        // 2) 24k 单声道 f32，输入/输出两侧同格式；参考直接喂，不重采样。
        let asbd = objc2_core_audio_types::AudioStreamBasicDescription {
            mSampleRate: f64::from(AEC_RATE),
            mFormatID: objc2_core_audio_types::kAudioFormatLinearPCM,
            mFormatFlags: objc2_core_audio_types::kAudioFormatFlagIsFloat
                | objc2_core_audio_types::kAudioFormatFlagsNativeEndian
                | objc2_core_audio_types::kAudioFormatFlagIsPacked,
            mBytesPerPacket: 4,
            mFramesPerPacket: 1,
            mBytesPerFrame: 4,
            mChannelsPerFrame: AEC_CHANNELS,
            mBitsPerChannel: 32,
            mReserved: 0,
        };
        let set_fmt = |scope: u32, element: u32| unsafe {
            objc2_audio_toolbox::AudioUnitSetProperty(
                unit,
                objc2_audio_toolbox::kAudioUnitProperty_StreamFormat,
                scope,
                element,
                &asbd as *const _ as *const c_void,
                std::mem::size_of::<objc2_core_audio_types::AudioStreamBasicDescription>() as u32,
            )
        };
        // 输出元素 0 的输入侧 = 我们要喂的参考；输入元素 1 的输出侧 = VPIO 处理后的麦。
        if set_fmt(objc2_audio_toolbox::kAudioUnitScope_Input, 0) != 0
            || set_fmt(objc2_audio_toolbox::kAudioUnitScope_Output, 1) != 0
        {
            unsafe { objc2_audio_toolbox::AudioComponentInstanceDispose(unit) };
            return Err(PlatformError::AecUnavailable);
        }

        // 指定设备（房间麦 UID）：VPIO 以该设备的输入/输出成对工作；未指定用系统默认。
        if let Some(dev) = device {
            let st = unsafe {
                objc2_audio_toolbox::AudioUnitSetProperty(
                    unit,
                    objc2_audio_toolbox::kAudioOutputUnitProperty_CurrentDevice,
                    objc2_audio_toolbox::kAudioUnitScope_Global,
                    0,
                    &dev as *const _ as *const c_void,
                    std::mem::size_of::<u32>() as u32,
                )
            };
            if st != 0 {
                // 这里只知道「VPIO 不接受这个设备」，不能确认设备真的被拔了（也可能不被该单元支持、
                // 被独占等）。`mic.rs` 只把 UID 按数字解析，解析本身不会失败，所以设备丢失（被拔/切换）
                // 也会走到这里：按「AEC 起不来」报 `AecUnavailable`——房间麦本次启动失败并额外发一次
                // `aec_degraded`，外层横幅仍按 `E_LISTEN_ROOM_LOST` 提示，不把原因说成单纯的设备丢失。
                unsafe { objc2_audio_toolbox::AudioComponentInstanceDispose(unit) };
                return Err(PlatformError::AecUnavailable);
            }
        }

        // 3) 回调。`ctx` 的地址在 Session 生命周期内稳定。
        let ref_con = NonNull::from(ctx.as_ref()).cast::<c_void>();
        let render = objc2_audio_toolbox::AURenderCallbackStruct {
            inputProc: Some(render_cb),
            inputProcRefCon: ref_con.as_ptr(),
        };
        let st = unsafe {
            objc2_audio_toolbox::AudioUnitSetProperty(
                unit,
                objc2_audio_toolbox::kAudioUnitProperty_SetRenderCallback,
                objc2_audio_toolbox::kAudioUnitScope_Input,
                0,
                &render as *const _ as *const c_void,
                std::mem::size_of::<objc2_audio_toolbox::AURenderCallbackStruct>() as u32,
            )
        };
        if st != 0 {
            unsafe { objc2_audio_toolbox::AudioComponentInstanceDispose(unit) };
            return Err(PlatformError::AecUnavailable);
        }
        let input = objc2_audio_toolbox::AURenderCallbackStruct {
            inputProc: Some(input_cb),
            inputProcRefCon: ref_con.as_ptr(),
        };
        // EnableIO 默认已开；显式开输入/输出元素，避免某些设备默认关。
        for (scope, element) in [
            (objc2_audio_toolbox::kAudioUnitScope_Input, 1u32),
            (objc2_audio_toolbox::kAudioUnitScope_Output, 0u32),
        ] {
            let one: u32 = 1;
            let st = unsafe {
                objc2_audio_toolbox::AudioUnitSetProperty(
                    unit,
                    objc2_audio_toolbox::kAudioOutputUnitProperty_EnableIO,
                    scope,
                    element,
                    &one as *const _ as *const c_void,
                    4,
                )
            };
            if st != 0 {
                unsafe { objc2_audio_toolbox::AudioComponentInstanceDispose(unit) };
                return Err(PlatformError::AecUnavailable);
            }
        }
        let st = unsafe {
            objc2_audio_toolbox::AudioUnitSetProperty(
                unit,
                objc2_audio_toolbox::kAudioOutputUnitProperty_SetInputCallback,
                objc2_audio_toolbox::kAudioUnitScope_Global,
                0,
                &input as *const _ as *const c_void,
                std::mem::size_of::<objc2_audio_toolbox::AURenderCallbackStruct>() as u32,
            )
        };
        if st != 0 {
            unsafe { objc2_audio_toolbox::AudioComponentInstanceDispose(unit) };
            return Err(PlatformError::AecUnavailable);
        }

        ctx.unit.store(unit as *mut c_void, Ordering::Release);
        if unsafe { objc2_audio_toolbox::AudioUnitInitialize(unit) } != 0
            || unsafe { objc2_audio_toolbox::AudioOutputUnitStart(unit) } != 0
        {
            unsafe {
                objc2_audio_toolbox::AudioUnitUninitialize(unit);
                objc2_audio_toolbox::AudioComponentInstanceDispose(unit);
            }
            return Err(PlatformError::AecUnavailable);
        }

        // 4) 24k 麦 → 16k 单声道，复用平台共用重采样器。
        let mut session = Self {
            unit,
            _ctx: Some(ctx),
            stop: Arc::new(AtomicBool::new(false)),
            thread: None,
        };
        let stop2 = Arc::clone(&session.stop);
        let spawned = std::thread::Builder::new()
            .name("ptt-aec-convert".into())
            .spawn(move || {
                let mut rs = PcmResampler::new(AEC_RATE, MIC_FRAME_RATE, 1);
                let mut pending: Vec<f32> = Vec::with_capacity(AEC_RATE as usize / 50);
                let mut block = [0.0f32; 240];
                while !stop2.load(Ordering::Acquire) {
                    let n = mic_rx.pop_slice(&mut block);
                    if n == 0 {
                        std::thread::sleep(std::time::Duration::from_millis(2));
                        continue;
                    }
                    let Some(rs) = rs.as_mut() else { continue };
                    pending.clear();
                    rs.process_f32(&block[..n], &mut pending);
                    if !pending.is_empty() {
                        let _ = frames.send(AudioFrame {
                            samples: Arc::from(pending.as_slice()),
                            sample_rate: MIC_FRAME_RATE,
                            channels: 1,
                            ts_mono_ns: 0,
                            source: FrameSource::Mic,
                        });
                    }
                }
            });
        match spawned {
            Ok(t) => {
                session.thread = Some(t);
                Ok(session)
            }
            Err(_) => {
                // Unit 已经 Start，回调 refCon 还指着 `ctx`：必须先 Stop、清回调、等在途回调归零，
                // 再让 `ctx` 随 `session` 释放；直接 `?` 会在回调仍在跑时释放 `ctx`（UAF）。
                session.stop();
                Err(PlatformError::AecUnavailable)
            }
        }
    }

    fn stop(&mut self) {
        let Some(ctx) = self._ctx.as_ref() else {
            return;
        };
        let overflow = ctx.render_overflow.load(Ordering::Relaxed);
        if overflow > 0 {
            tracing::warn!("aec input blocks over scratch capacity dropped: {overflow}");
        }
        self.stop.store(true, Ordering::Release);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        // 先停 Unit，再把两个回调属性清成空回调，最后有界等在途回调退出。
        // `AudioOutputUnitStop` 只保证不再发起新的一轮，不保证返回后不会有回调首次进入；
        // 清掉属性 + `inflight` 归零，Dispose 的前置条件才是完整的。
        unsafe {
            objc2_audio_toolbox::AudioOutputUnitStop(self.unit);
        }
        // SAFETY: Unit 已 Stop、尚未 Dispose；清属性失败时下面不会 Dispose（保活）。
        let cleared = unsafe { clear_callbacks(self.unit) };
        let drained = cleared && wait_inflight(&ctx.inflight, STOP_DRAIN_TIMEOUT);
        if drained {
            unsafe {
                objc2_audio_toolbox::AudioUnitUninitialize(self.unit);
                objc2_audio_toolbox::AudioComponentInstanceDispose(self.unit);
            }
            ctx.unit.store(std::ptr::null_mut(), Ordering::Release);
        } else {
            // 属性没清掉或仍有回调在跑：不 Dispose、不释放 `Ctx`（故意泄漏），绝不 UAF。
            if cleared {
                tracing::warn!(
                    "aec stop timed out waiting for in-flight callbacks; keeping AudioUnit and Ctx alive"
                );
            } else {
                tracing::warn!(
                    "aec stop could not clear callbacks; keeping AudioUnit and Ctx alive"
                );
            }
            if let Some(ctx) = self._ctx.take() {
                std::mem::forget(ctx);
            }
        }
    }
}

/// 打开/关闭一次 VPIO 会话；`Session` 离开作用域时由 [`Session::stop`] 显式关闭。
// SAFETY: 会话独占一个 VPIO 实例；`stop` 先停 Unit，再把两个回调属性清成空回调，
// 并等 `inflight` 归零后才 Dispose/释放 `Ctx`；清属性失败或等待超时则保活（不释放），
// 所以跨线程只传递所有权不会造成回调 UAF。
unsafe impl Send for Session {}

pub(crate) struct AecCapture {
    shared: Arc<AecShared>,
    session: Option<Session>,
}

impl AecCapture {
    pub(crate) fn new(shared: Arc<AecShared>) -> Self {
        Self {
            shared,
            session: None,
        }
    }

    pub(crate) fn start(
        &mut self,
        device: Option<u32>,
        frames: tokio::sync::broadcast::Sender<AudioFrame>,
    ) -> PResult<()> {
        if self.session.is_some() {
            return Err(PlatformError::Os("aec already started".into()));
        }
        self.shared.begin();
        match Session::open(&self.shared, device, frames) {
            Ok(s) => {
                self.session = Some(s);
                Ok(())
            }
            Err(e) => {
                self.shared.end();
                Err(e)
            }
        }
    }

    pub(crate) fn is_active(&self) -> bool {
        self.session.is_some()
    }

    pub(crate) fn stop(&mut self) {
        if let Some(mut s) = self.session.take() {
            s.stop();
        }
        self.shared.end();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_frames_rejects_frames_over_scratch_capacity() {
        let dropped = AtomicU64::new(0);
        assert_eq!(
            render_frames(MAX_FRAMES as u32, &dropped),
            Some(MAX_FRAMES as u32)
        );
        assert_eq!(dropped.load(Ordering::Relaxed), 0);
        assert_eq!(render_frames(MAX_FRAMES as u32 + 1, &dropped), None);
        assert_eq!(dropped.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn wait_inflight_returns_true_when_counter_is_zero() {
        let inflight = AtomicUsize::new(0);
        let t0 = Instant::now();
        assert!(wait_inflight(&inflight, Duration::from_millis(50)));
        assert!(t0.elapsed() < Duration::from_millis(50));
    }

    #[test]
    fn wait_inflight_times_out_with_a_still_running_callback() {
        let inflight = AtomicUsize::new(1);
        let t0 = Instant::now();
        let drained = wait_inflight(&inflight, Duration::from_millis(5));
        let elapsed = t0.elapsed();
        assert!(!drained, "计数仍为 1 时不得报告已归零");
        assert!(elapsed >= Duration::from_millis(5), "elapsed={elapsed:?}");
        assert!(
            elapsed < Duration::from_secs(1),
            "等待必须有界，elapsed={elapsed:?}"
        );
    }
}
