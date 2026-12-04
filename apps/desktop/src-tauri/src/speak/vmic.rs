//! 虚拟麦真实出口：`VirtualMicSink` 端口对接 platform 的 `VirtualMicOpener`/`VirtualMicWriter`。
//!
//! 写入端吃 24kHz 单声道 s16（platform-macos 的 `VmicWriter` 在回调侧重采样到设备格式），所以本 sink 的
//! `format()` 固定为 24kHz/1ch，`audio::render_for_sink` 据此把 TTS 块渲染成同格式；这里只做 f32→s16 与生命周期：
//! - 惰性打开（第一次写才 `open`），打不开/中途丢失映射成 `SinkKind` → 错误码（`driver_absent/driver_not_loaded/device_lost`）；
//! - 每句第一次写前 `check_alive`（采样率变化/设备被拔就丢弃重开）；
//! - `end_utterance` = `flush`（冲刷重采样器尾巴）；
//! - `clear`（打断）= 关闭写入端（drop 即停止并销毁设备流，环形缓冲随之丢弃），下一次写再打开。
//!
//! 一切出声路径还要包 `outputs::GatedOutput`。真机行为见 README.md「已知限制」。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use ptt_platform::{OutFormat, PlatformError, VirtualMicOpener, VirtualMicWriter};

use super::ports::{SinkKind, SpeakError, VirtualMicSink};

/// 写入端采样率（`VmicWriter::push_pcm24k` 的固定输入）。
pub const VMIC_IN_RATE: u32 = 24_000;

/// 平台错误 → 虚拟麦失败类别（只看类别）。
pub fn sink_kind(e: &PlatformError) -> SinkKind {
    match e {
        PlatformError::DriverMissing => SinkKind::DriverAbsent,
        // 已安装但系统尚未加载：不能冒充「未安装」（B6）。
        PlatformError::DeviceNotReady => SinkKind::DriverNotLoaded,
        PlatformError::DeviceLost => SinkKind::DeviceLost,
        PlatformError::DeviceNotFound(m) if m.starts_with(OUTPUT_IS_VIRTUAL) => {
            SinkKind::OutputIsVirtual
        }
        _ => SinkKind::DriverNotLoaded,
    }
}

/// `DeviceNotFound` 消息前缀：默认输出是虚拟/聚合设备或无法判断（映射为 `SinkKind::OutputIsVirtual`）。
pub const OUTPUT_IS_VIRTUAL: &str = "output_is_virtual";

/// 名字里带这些词的设备按虚拟声卡处理（小写比较）。
const VIRTUAL_NAME_HINTS: [&str; 7] = [
    "blackhole",
    "loopback",
    "soundflower",
    "vb-cable",
    "vb-audio",
    "virtual",
    "ground control",
];

/// 用户在设置里选的朗读/监听输出（`devices.tts_out_uid` 优先，空则按 `devices.tts_out` 名称回落）。
/// 两者都空 = 跟随系统默认输出（`None` 等价于空偏好）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PreferredOutput {
    pub uid: String,
    pub name: String,
}

impl PreferredOutput {
    pub fn is_set(&self) -> bool {
        !self.uid.is_empty() || !self.name.is_empty()
    }

    /// 在设备清单里找指定输出：UID 优先，名称（大小写不敏感、精确匹配）回落；只看有输出流的设备
    /// （双工设备同时有输入流，也必须是输出设备）。
    pub fn find<'a>(
        &self,
        devices: &'a [ptt_platform::AudioDevice],
    ) -> Option<&'a ptt_platform::AudioDevice> {
        if !self.uid.is_empty() {
            if let Some(d) = devices.iter().find(|d| d.is_output && d.uid == self.uid) {
                return Some(d);
            }
        }
        if self.name.is_empty() {
            return None;
        }
        let want = self.name.to_lowercase();
        devices
            .iter()
            .find(|d| d.is_output && d.name.to_lowercase() == want)
    }
}

/// `pick_headphone_target` 的结果：实际目标设备。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeadphoneTarget {
    pub id: ptt_platform::DeviceId,
}

/// 「偏好设备不可用」的错误原因码前缀（`unknown_device` / `is_vmic` / `transport` / `name`），
/// 供调用方日志分类；不是给用户看的文案。
pub const PREFERRED_UNAVAILABLE: &str = "preferred_unavailable";

/// 实时音频路径（每个音频块都 `check_alive`）上解析目标设备的缓存 TTL。
/// 设为 500ms：设备枚举次数从每秒 50–100 次降到 ≤2 次，改设置/插拔的生效延迟同样 ≤500ms。
pub const HEADPHONE_TARGET_TTL: Duration = Duration::from_millis(500);

/// `check_alive` 用的目标解析缓存：TTL 内直接返回上次解析结果，过期才调用 `source` 重新解析。
/// 只缓存成功结果——`source` 报错不缓存（下次继续重试，写入端会因错误被丢弃重开）。
pub struct HeadphoneTargetCache {
    ttl: Duration,
    source: Box<dyn Fn() -> ptt_platform::PResult<ptt_platform::DeviceId> + Send + Sync>,
    last: Mutex<Option<(Instant, ptt_platform::DeviceId)>>,
}

impl HeadphoneTargetCache {
    pub fn new(
        ttl: Duration,
        source: Box<dyn Fn() -> ptt_platform::PResult<ptt_platform::DeviceId> + Send + Sync>,
    ) -> Self {
        Self {
            ttl,
            source,
            last: Mutex::new(None),
        }
    }

    pub fn get(&self) -> ptt_platform::PResult<ptt_platform::DeviceId> {
        {
            let g = self.last.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some((at, id)) = g.as_ref() {
                if at.elapsed() < self.ttl {
                    return Ok(id.clone());
                }
            }
        }
        let id = (self.source)()?;
        *self.last.lock().unwrap_or_else(PoisonError::into_inner) =
            Some((Instant::now(), id.clone()));
        Ok(id)
    }
}

/// “自己的耳机”的目标设备：用户指定的 `devices.tts_out`（UID 优先、名称回落），未指定时系统默认输出。
/// **安全闸**：否则旁听朗读/演练监听会灌进虚拟麦，对方会听到（T-0056）。
/// **指定设备不可用时直接报错，绝不回落系统默认**（WD-3/LE-1，2026-11-27）：默认输出是外放时，
/// 回落会把译文外放给整个会议室。只有两个键都空（跟随系统默认）时才用系统默认输出。
/// 拒绝的情形：输出缺失/不在设备清单里（无法判断）；id 等于虚拟麦设备；
/// 传输类型为虚拟或聚合（Multi-Output 可能含虚拟麦）；名字含 BlackHole/Loopback/Soundflower/VB-Cable 等。
/// `vmic_device` 为 None（没装虚拟麦）不构成拒绝理由：此时只按设备自身信息判断。
/// **偏离 spec/state-machine.md:59**：只做“非虚拟”判断，不要求“耳机类”（见 FT-108）。
pub fn pick_headphone_target(
    default_output: Option<ptt_platform::DeviceId>,
    devices: &[ptt_platform::AudioDevice],
    vmic_device: Option<ptt_platform::DeviceId>,
    preferred: Option<&PreferredOutput>,
) -> ptt_platform::PResult<HeadphoneTarget> {
    let virtual_reject =
        |why: &str| PlatformError::DeviceNotFound(format!("{OUTPUT_IS_VIRTUAL}:{why}"));
    if let Some(p) = preferred.filter(|p| p.is_set()) {
        // 偏好非空：只认指定设备；找不到 / 被安全闸拒绝都上抛，不静默改道。
        let Some(info) = p.find(devices) else {
            return Err(PlatformError::DeviceNotFound(format!(
                "{PREFERRED_UNAVAILABLE}:unknown_device"
            )));
        };
        if let Some(why) = headphone_reject_reason(info, vmic_device.as_ref()) {
            return Err(virtual_reject(why));
        }
        return Ok(HeadphoneTarget {
            id: info.id.clone(),
        });
    }
    // 两个键都空 = 跟随系统默认；默认输出本身不可用同样报错（不静默改道）。
    let Some(d) = default_output else {
        return Err(PlatformError::DeviceNotFound("default output".into()));
    };
    if vmic_device.as_ref() == Some(&d) {
        return Err(virtual_reject("is_vmic"));
    }
    let Some(info) = devices.iter().find(|x| x.id == d) else {
        return Err(virtual_reject("unknown_device"));
    };
    match headphone_reject_reason(info, vmic_device.as_ref()) {
        Some(why) => Err(virtual_reject(why)),
        None => Ok(HeadphoneTarget { id: d }),
    }
}

/// 单个设备能否当“自己耳机”的纯判定（`pick_headphone_target` 与设备列表命令共用，不重复实现）。
/// 返回 `Some(原因码)`：`is_vmic` | `transport` | `name`；`None` = 可用。
pub fn headphone_reject_reason(
    info: &ptt_platform::AudioDevice,
    vmic_device: Option<&ptt_platform::DeviceId>,
) -> Option<&'static str> {
    use ptt_platform::Transport;
    if vmic_device == Some(&info.id) {
        return Some("is_vmic");
    }
    if matches!(info.transport, Transport::Virtual | Transport::Aggregate) {
        return Some("transport");
    }
    let name = info.name.to_lowercase();
    if VIRTUAL_NAME_HINTS.iter().any(|h| name.contains(h)) {
        return Some("name");
    }
    None
}

/// 自听监听（`speak.self_monitor`）被拒绝的原因（协议码，前端映射逐字文案）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelfMonitorBlock {
    /// 没有可用的耳机输出（设备清单读不到、输出不可用或只有虚拟/聚合设备）。
    Unavailable,
    /// 实际播放目标是非耳机类（外放）：自听会把译音收回麦克风，必须拒绝。
    Speaker,
}

impl SelfMonitorBlock {
    /// 稳定协议码（IPC/日志/UI 映射用，不是给用户看的文案）。
    pub fn code(self) -> &'static str {
        match self {
            Self::Unavailable => "output_unavailable",
            Self::Speaker => "output_speaker",
        }
    }
}

/// 自听监听的目标设备判定：解析实际播放目标（`devices.tts_out_uid` 优先、`devices.tts_out` 名称回落、
/// 都空跟随系统默认；沿用 `pick_headphone_target` 的“非虚拟”安全闸），再要求它是耳机类
/// （`ptt_platform::device_events::is_headphone`：蓝牙一律算；USB 仅名称明示外放才不算；内置仅名称明示耳机才
/// 算）。外放 → [`SelfMonitorBlock::Speaker`]；没有可用输出/虚拟输出 → [`SelfMonitorBlock::Unavailable`]。
pub fn self_monitor_target(
    default_output: Option<ptt_platform::DeviceId>,
    devices: &[ptt_platform::AudioDevice],
    preferred: Option<&PreferredOutput>,
) -> Result<ptt_platform::DeviceId, SelfMonitorBlock> {
    let target = pick_headphone_target(default_output, devices, None, preferred)
        .map_err(|_| SelfMonitorBlock::Unavailable)?;
    let Some(info) = devices.iter().find(|d| d.id == target.id) else {
        return Err(SelfMonitorBlock::Unavailable);
    };
    if !ptt_platform::device_events::is_headphone(info) {
        return Err(SelfMonitorBlock::Speaker);
    }
    Ok(target.id)
}

/// 提示音耳机守卫（N-367，票 71）：只有“实际输出明确是非耳机类（外放）”才拦。
/// 读不到输出 / 只有虚拟或聚合设备 → [`SelfMonitorBlock::Unavailable`] → **不拦、不提示**（宁可不提示，不可误报；
/// 虚拟设备本身不会外放到会议室）。
pub fn cue_must_mute(target: &Result<ptt_platform::DeviceId, SelfMonitorBlock>) -> bool {
    matches!(target, Err(SelfMonitorBlock::Speaker))
}

/// 写端健康指标（G53，D59）：仅数值，不含音频。累计计数只增；`underruns` 在底噪线程未运行时会因"没人写"而增长，
/// 判据只在 `running=true` 时看增量（见 `selftest::loopback`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct VmicStats {
    /// 空闲底噪写线程在跑（直通开、未静音、未全停、有麦克风与虚拟麦）。
    pub running: bool,
    /// 距最近一次设备回调的毫秒；写入端没打开/从未回调/平台不提供统计 = `None`。
    pub cb_age_ms: Option<u64>,
    pub callbacks: u64,
    pub underruns: u64,
    /// 累计因缓冲满丢弃的样本数。
    pub dropped: u64,
    /// 写入端已打开且设备流可用。
    pub is_alive: bool,
    pub rate_hz: u32,
    pub channels: u16,
}

pub struct PcmSink {
    opener: Arc<dyn VirtualMicOpener>,
    writer: Mutex<Option<Arc<dyn VirtualMicWriter>>>,
    /// `clear()` 代数：`open()` 期间被打断（代数变了）的新流不安装。
    gen: AtomicU64,
    /// 累计因缓冲满丢弃的样本数（诊断）。
    dropped: AtomicU64,
    /// 日志标签（`vmic` 虚拟麦 / `monitor` 自己耳机监听），只用于区分开关日志。
    label: &'static str,
    /// P2-27：f32→s16 的复用缓冲（直通/底噪 20ms 一块，每块新分配一份既费又制造 GC 压力）。
    scratch: Mutex<Vec<i16>>,
}

impl PcmSink {
    pub fn new(opener: Arc<dyn VirtualMicOpener>) -> Self {
        Self {
            opener,
            writer: Mutex::new(None),
            gen: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            label: "vmic",
            scratch: Mutex::new(Vec::new()),
        }
    }

    /// 改日志标签（监听口用 `monitor`）。
    pub fn with_label(mut self, label: &'static str) -> Self {
        self.label = label;
        self
    }

    pub fn dropped_samples(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// 写端健康指标快照（G53）。不打开设备、不写样本：写入端没打开 = `is_alive=false`。
    pub fn vmic_stats(&self, running: bool) -> VmicStats {
        let w = self.lock().clone();
        let mut st = VmicStats {
            running,
            dropped: self.dropped.load(Ordering::Relaxed),
            ..VmicStats::default()
        };
        if let Some(w) = w {
            st.is_alive = w.check_alive().is_ok();
            if let Some(s) = w.stats() {
                st.cb_age_ms = s.cb_age_ms;
                st.callbacks = s.callbacks;
                st.underruns = s.underruns;
                st.rate_hz = s.rate_hz;
                st.channels = s.channels;
            }
        }
        st
    }

    fn lock(&self) -> MutexGuard<'_, Option<Arc<dyn VirtualMicWriter>>> {
        self.writer.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 取得可用的写入端：按需校验/重开。
    /// `Ok(None)` = 打开期间被 `clear()` 打断，本次写入作废。
    /// 每次写前都校验设备流（采样率变化/拔出/默认输出换了 → 立即丢弃重开，不等下一句）；
    /// `open()` 在锁外执行（CoreAudio 打开可能很慢，`clear()` 不得被它卡住）。
    fn ensure(&self) -> Result<Option<Arc<dyn VirtualMicWriter>>, SpeakError> {
        let (cur, gen) = {
            let g = self.lock();
            (g.clone(), self.gen.load(Ordering::SeqCst))
        };
        if let Some(w) = cur {
            if w.check_alive().is_ok() {
                return Ok(Some(w));
            }
            // 设备流已失效：丢弃（锁外 drop，停止设备流可能耗时），下面重开
            let stale = {
                let mut g = self.lock();
                if self.gen.load(Ordering::SeqCst) == gen {
                    g.take()
                } else {
                    None
                }
            };
            drop(stale);
        }
        let w = self.opener.open().map_err(|e| {
            // 只记平台错误种类与系统返回描述（设备/驱动相关，不含任何文本内容）。
            tracing::warn!(target: "ptt::app", label = self.label, kind = ?sink_kind(&e), err = %e, "sink open failed");
            SpeakError::Sink(sink_kind(&e), "open".into())
        })?;
        tracing::info!(target: "ptt::app", label = self.label, "sink opened");
        let mut g = self.lock();
        if self.gen.load(Ordering::SeqCst) != gen {
            drop(g);
            drop(w); // 打开期间被 clear() 打断：新流不安装
            return Ok(None);
        }
        if let Some(other) = g.as_ref() {
            return Ok(Some(Arc::clone(other))); // 并发写已装好
        }
        *g = Some(Arc::clone(&w));
        Ok(Some(w))
    }
}

/// f32 [-1,1] → s16（夹取，避免回绕）；写入复用调用方缓冲（P2-27）。
fn to_s16_into(x: &[f32], out: &mut Vec<i16>) {
    out.clear();
    out.extend(
        x.iter()
            .map(|s| (s.clamp(-1.0, 1.0) * f32::from(i16::MAX)).round() as i16),
    );
}

impl VirtualMicSink for PcmSink {
    fn format(&self) -> OutFormat {
        OutFormat {
            sample_rate: VMIC_IN_RATE,
            channels: 1,
        }
    }

    fn write(&self, interleaved: &[f32]) -> Result<(), SpeakError> {
        let Some(w) = self.ensure()? else {
            return Ok(());
        };
        let mut scratch = self.scratch.lock().unwrap_or_else(PoisonError::into_inner);
        to_s16_into(interleaved, &mut scratch);
        let lost = w.push_pcm24k(&scratch);
        drop(scratch);
        if lost > 0 {
            self.dropped.fetch_add(lost as u64, Ordering::Relaxed);
        }
        Ok(())
    }

    fn clear(&self) {
        self.gen.fetch_add(1, Ordering::SeqCst);
        let old = self.lock().take();
        drop(old); // 锁外释放（停止设备流）
    }

    fn end_utterance(&self) {
        let w = self.lock().clone();
        if let Some(w) = w {
            let lost = w.flush();
            if lost > 0 {
                self.dropped.fetch_add(lost as u64, Ordering::Relaxed);
            }
        }
    }
}

/// macOS 的具体装配（`MacVmicOpener` / `MacHeadphoneOpener`）已挪到 `crate::platform` 工厂（铁律：平台 API 只在工厂层）。
/// 本模块只依赖 `ptt_platform` 的 trait；`pick_headphone_target` 是纯逻辑，由工厂调用。
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use ptt_platform::{DeviceId, PResult};
    use std::sync::atomic::AtomicBool;

    fn dev(id: &str, name: &str, t: ptt_platform::Transport) -> ptt_platform::AudioDevice {
        ptt_platform::AudioDevice {
            id: DeviceId(id.into()),
            uid: format!("uid-{id}"),
            name: name.into(),
            is_input: false,
            is_output: true,
            transport: t,
        }
    }

    /// 双工设备：同时有输入流与输出流（AirPods、BlackHole 的真实形态）。
    fn duplex(id: &str, name: &str, t: ptt_platform::Transport) -> ptt_platform::AudioDevice {
        ptt_platform::AudioDevice {
            id: DeviceId(id.into()),
            uid: format!("uid-{id}"),
            name: name.into(),
            is_input: true,
            is_output: true,
            transport: t,
        }
    }

    #[test]
    fn preferred_output_finds_duplex_devices() {
        // H7/P1：回环与蓝牙耳机同时有输入流，旧判定 `!is_input` 会永远找不到它们。
        use ptt_platform::Transport as T;
        let list = vec![
            dev("7", "MacBook Pro Speakers", T::BuiltIn),
            duplex("8", "AirPods", T::Bluetooth),
            duplex("42", "BlackHole 2ch", T::Virtual),
        ];
        let by_uid = PreferredOutput {
            uid: "uid-8".into(),
            name: String::new(),
        };
        assert_eq!(
            by_uid.find(&list).map(|d| d.id.clone()),
            Some(DeviceId("8".into())),
            "双工耳机按 UID 必须能被选成输出"
        );
        let by_name = PreferredOutput {
            uid: "uid-gone".into(),
            name: "blackhole 2ch".into(),
        };
        assert_eq!(
            by_name.find(&list).map(|d| d.id.clone()),
            Some(DeviceId("42".into())),
            "双工回环按名称（大小写不敏感）必须能被选成输出"
        );
    }

    #[test]
    fn headphone_target_accepts_real_outputs_and_rejects_anything_virtual() {
        use ptt_platform::Transport as T;
        let d = |s: &str| Some(DeviceId(s.into()));
        let list = vec![
            dev("7", "MacBook Pro Speakers", T::BuiltIn),
            dev("8", "AirPods", T::Bluetooth),
            dev("42", "BlackHole 2ch", T::Virtual),
            dev("43", "Loopback Audio", T::Other),
            dev("44", "Multi-Output Device", T::Aggregate),
            dev("45", "Soundflower (2ch)", T::Other),
            dev("46", "VB-Cable", T::Other),
        ];
        assert_eq!(
            pick_headphone_target(d("7"), &list, d("42"), None)
                .unwrap()
                .id,
            DeviceId("7".into())
        );
        // 没装虚拟麦（vmic=None）但设备本身是真设备：放行（旁听朗读不依赖虚拟麦）。
        assert_eq!(
            pick_headphone_target(d("8"), &list, None, None).unwrap().id,
            DeviceId("8".into())
        );
        for bad in ["42", "43", "44", "45", "46"] {
            assert!(
                matches!(
                    pick_headphone_target(d(bad), &list, d("42"), None),
                    Err(PlatformError::DeviceNotFound(m)) if m.starts_with(OUTPUT_IS_VIRTUAL)
                ),
                "设备 {bad} 是虚拟/聚合设备，必须拒绝"
            );
        }
        // 无默认输出、或默认输出不在设备清单里（无法判断）→ 拒绝
        assert!(pick_headphone_target(None, &list, d("42"), None).is_err());
        assert!(matches!(
            pick_headphone_target(d("999"), &list, None, None),
            Err(PlatformError::DeviceNotFound(m)) if m.starts_with(OUTPUT_IS_VIRTUAL)
        ));
        // id 恰好等于 vmic.device() 即使清单里名字/类型看起来正常也拒绝
        let odd = vec![dev("9", "Speakers", T::BuiltIn)];
        assert!(pick_headphone_target(d("9"), &odd, d("9"), None).is_err());
    }

    #[test]
    fn self_monitor_requires_a_real_headphone_output() {
        use ptt_platform::Transport as T;
        let d = |s: &str| Some(DeviceId(s.into()));
        let list = vec![
            dev("7", "MacBook Pro Speakers", T::BuiltIn),
            dev("8", "AirPods", T::Bluetooth),
            dev("9", "USB Audio Device", T::Usb),
            dev("10", "Jabra Speakerphone 750", T::Usb),
            dev("42", "BlackHole 2ch", T::Virtual),
        ];
        // 默认输出是内置扬声器 → 外放，拒绝自听。
        assert_eq!(
            self_monitor_target(d("7"), &list, None),
            Err(SelfMonitorBlock::Speaker)
        );
        // 蓝牙耳机、名称中性的 USB 声卡 → 允许。
        assert_eq!(
            self_monitor_target(d("8"), &list, None).unwrap(),
            DeviceId("8".into())
        );
        assert_eq!(
            self_monitor_target(d("9"), &list, None).unwrap(),
            DeviceId("9".into())
        );
        // USB 名称明示外放 → 拒绝。
        assert_eq!(
            self_monitor_target(d("10"), &list, None),
            Err(SelfMonitorBlock::Speaker)
        );
        // 指定了耳机偏好（名称回落）→ 即使默认输出是外放也跟偏好走。
        let pref = PreferredOutput {
            uid: String::new(),
            name: "AirPods".into(),
        };
        assert_eq!(
            self_monitor_target(d("7"), &list, Some(&pref)).unwrap(),
            DeviceId("8".into())
        );
        // 指定偏好本身是外放 → 拒绝（不能因“设了设备”就绕过）。
        let speaker = PreferredOutput {
            uid: String::new(),
            name: "MacBook Pro Speakers".into(),
        };
        assert_eq!(
            self_monitor_target(d("8"), &list, Some(&speaker)),
            Err(SelfMonitorBlock::Speaker)
        );
        // 虚拟设备/没有默认输出 → 不可用。
        assert_eq!(
            self_monitor_target(d("42"), &list, None),
            Err(SelfMonitorBlock::Unavailable)
        );
        assert_eq!(
            self_monitor_target(None, &list, None),
            Err(SelfMonitorBlock::Unavailable)
        );
        assert_eq!(SelfMonitorBlock::Speaker.code(), "output_speaker");
        assert_eq!(SelfMonitorBlock::Unavailable.code(), "output_unavailable");

        // 票 71：提示音耳机守卫只拦“明确外放”；耳机不拦，虚拟/读不到也不拦（判不出来不提示）。
        let mute = |t: Result<DeviceId, SelfMonitorBlock>| cue_must_mute(&t);
        assert!(
            mute(self_monitor_target(d("7"), &list, None)),
            "内置扬声器 → 关提示音"
        );
        assert!(
            mute(self_monitor_target(d("10"), &list, None)),
            "USB 明示外放 → 关"
        );
        assert!(
            !mute(self_monitor_target(d("8"), &list, None)),
            "蓝牙耳机 → 不关"
        );
        assert!(
            !mute(self_monitor_target(d("9"), &list, None)),
            "名称中性 USB → 不关"
        );
        assert!(
            !mute(self_monitor_target(d("42"), &list, None)),
            "虚拟输出 → 不关（不会外放）"
        );
        assert!(
            !mute(self_monitor_target(None, &list, None)),
            "读不到输出 → 不关"
        );
    }

    #[test]
    fn preferred_output_is_selected_by_uid_then_name() {
        use ptt_platform::Transport as T;
        let list = vec![
            dev("7", "MacBook Pro Speakers", T::BuiltIn),
            dev("8", "AirPods", T::Bluetooth),
        ];
        let d = |s: &str| Some(DeviceId(s.into()));
        // UID 优先：uid 命中 AirPods，即使 name 指向内置扬声器也选 AirPods。
        let by_uid = PreferredOutput {
            uid: "uid-8".into(),
            name: "MacBook Pro Speakers".into(),
        };
        assert_eq!(
            pick_headphone_target(d("7"), &list, None, Some(&by_uid))
                .unwrap()
                .id,
            DeviceId("8".into())
        );
        // uid 失效时按名称（大小写不敏感）回落。
        let by_name = PreferredOutput {
            uid: "uid-gone".into(),
            name: "airpods".into(),
        };
        assert_eq!(
            pick_headphone_target(d("7"), &list, None, Some(&by_name))
                .unwrap()
                .id,
            DeviceId("8".into())
        );
    }

    #[test]
    fn missing_preferred_is_an_error_and_never_falls_back_to_default() {
        use ptt_platform::Transport as T;
        let list = vec![dev("7", "MacBook Pro Speakers", T::BuiltIn)];
        let d = |s: &str| Some(DeviceId(s.into()));
        let gone = PreferredOutput {
            uid: "uid-gone".into(),
            name: "Unplugged Headset".into(),
        };
        // 指定设备不在：报错（调用方据此暂停朗读并提示），不得静默改道到默认输出（WD-3/LE-1）。
        assert!(matches!(
            pick_headphone_target(d("7"), &list, None, Some(&gone)),
            Err(PlatformError::DeviceNotFound(m)) if m.starts_with(PREFERRED_UNAVAILABLE)
        ));
        // 指定设备不存在且系统默认输出也读不到：仍按原规则报错，不 panic。
        assert!(pick_headphone_target(None, &list, None, Some(&gone)).is_err());
        // 指定设备能解析但仍是虚拟/聚合设备：也报错（不许写进会议，也不许改道）。
        let virtual_list = vec![
            dev("7", "MacBook Pro Speakers", T::BuiltIn),
            dev("42", "BlackHole 2ch", T::Virtual),
        ];
        let bad = PreferredOutput {
            uid: "uid-42".into(),
            name: String::new(),
        };
        assert!(matches!(
            pick_headphone_target(d("7"), &virtual_list, d("42"), Some(&bad)),
            Err(PlatformError::DeviceNotFound(m)) if m.starts_with(OUTPUT_IS_VIRTUAL)
        ));
    }

    #[test]
    fn no_preference_keeps_the_old_default_behavior() {
        use ptt_platform::Transport as T;
        let list = vec![dev("7", "MacBook Pro Speakers", T::BuiltIn)];
        let d = |s: &str| Some(DeviceId(s.into()));
        for pref in [None, Some(PreferredOutput::default())] {
            assert_eq!(
                pick_headphone_target(d("7"), &list, None, pref.as_ref())
                    .unwrap()
                    .id,
                DeviceId("7".into()),
                "只有偏好为空才跟随系统默认"
            );
        }
    }

    #[test]
    fn headphone_target_cache_throttles_enumeration_until_ttl() {
        use std::sync::atomic::AtomicUsize;
        let calls = Arc::new(AtomicUsize::new(0));
        let c = Arc::clone(&calls);
        let cache = HeadphoneTargetCache::new(
            Duration::from_millis(200),
            Box::new(move || {
                let n = c.fetch_add(1, Ordering::SeqCst);
                Ok(DeviceId(format!("dev{n}")))
            }),
        );
        // 模拟写入端每块调用 check_alive 的比对：TTL 内反复取到的都是同一设备，只枚举一次。
        let target = cache.get().unwrap();
        for _ in 0..100 {
            assert_eq!(cache.get().unwrap(), target);
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1, "TTL 内不应重复枚举设备");
        // TTL 过期后重新枚举，结果变化可见（换设备/插拔在下一个窗口生效）。
        std::thread::sleep(Duration::from_millis(250));
        let next = cache.get().unwrap();
        assert_ne!(next, target);
        assert_eq!(calls.load(Ordering::SeqCst), 2, "TTL 过期后应重新枚举");
    }

    #[test]
    fn virtual_output_maps_to_its_own_sink_kind_with_plain_error_code() {
        let e = PlatformError::DeviceNotFound(format!("{OUTPUT_IS_VIRTUAL}:x"));
        assert_eq!(sink_kind(&e), SinkKind::OutputIsVirtual);
        assert_eq!(
            SinkKind::OutputIsVirtual.error_code(),
            ptt_core::ErrorCode::DeviceSame
        );
        assert_eq!(
            sink_kind(&PlatformError::DeviceNotFound("default output".into())),
            SinkKind::DriverNotLoaded
        );
    }

    #[test]
    fn device_dying_mid_utterance_reopens_on_the_very_next_write() {
        let o = FakeOpener::new();
        let s = PcmSink::new(o.clone());
        s.write(&[0.1]).unwrap();
        o.last
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .alive
            .store(false, Ordering::SeqCst);
        s.write(&[0.1]).unwrap(); // 同一句中途：不等下一句
        assert_eq!(
            o.opens.load(Ordering::SeqCst),
            2,
            "写入前发现设备失效即重开"
        );
        assert_eq!(
            o.last
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .pcm
                .lock()
                .unwrap()
                .len(),
            1,
            "新写入端收到这一块"
        );
    }

    #[test]
    fn device_lost_when_reopen_also_fails() {
        let o = FakeOpener::new();
        let s = PcmSink::new(o.clone());
        s.write(&[0.1]).unwrap();
        o.last
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .alive
            .store(false, Ordering::SeqCst);
        *o.fail.lock().unwrap() = Some(PlatformError::DeviceNotFound("default output".into()));
        assert!(matches!(
            s.write(&[0.1]),
            Err(SpeakError::Sink(SinkKind::DriverNotLoaded, _))
        ));
    }

    /// `open()` 可能很慢（CoreAudio）：它不能握着写入端互斥锁，否则打断用的 `clear()` 会被卡住。
    #[test]
    fn clear_is_not_blocked_while_open_is_in_progress() {
        use std::sync::mpsc;
        struct SlowOpener {
            entered: mpsc::Sender<()>,
            release: Mutex<mpsc::Receiver<()>>,
        }
        impl VirtualMicOpener for SlowOpener {
            fn open(&self) -> PResult<Arc<dyn VirtualMicWriter>> {
                let _ = self.entered.send(());
                let _ = self.release.lock().unwrap().recv();
                Ok(Arc::new(FakeWriter::default()))
            }
        }
        let (etx, erx) = mpsc::channel();
        let (rtx, rrx) = mpsc::channel();
        let s = Arc::new(PcmSink::new(Arc::new(SlowOpener {
            entered: etx,
            release: Mutex::new(rrx),
        })));
        let s2 = Arc::clone(&s);
        let h = std::thread::spawn(move || s2.write(&[0.1]));
        erx.recv().unwrap(); // open 已进入并卡住
        let (ctx, crx) = mpsc::channel();
        let s3 = Arc::clone(&s);
        std::thread::spawn(move || {
            s3.clear();
            let _ = ctx.send(());
        });
        assert!(
            crx.recv_timeout(std::time::Duration::from_secs(2)).is_ok(),
            "open 进行中 clear() 不得被阻塞"
        );
        rtx.send(()).unwrap();
        h.join().unwrap().unwrap();
    }

    #[derive(Default)]
    struct FakeWriter {
        pcm: Mutex<Vec<i16>>,
        flushes: AtomicU64,
        alive: AtomicBool,
    }
    impl VirtualMicWriter for FakeWriter {
        fn push_pcm24k(&self, pcm: &[i16]) -> usize {
            self.pcm.lock().unwrap().extend_from_slice(pcm);
            0
        }
        fn flush(&self) -> usize {
            self.flushes.fetch_add(1, Ordering::SeqCst);
            0
        }
        fn check_alive(&self) -> PResult<()> {
            if self.alive.load(Ordering::SeqCst) {
                Ok(())
            } else {
                Err(PlatformError::DeviceLost)
            }
        }
    }

    struct FakeOpener {
        opens: AtomicU64,
        fail: Mutex<Option<PlatformError>>,
        last: Mutex<Option<Arc<FakeWriter>>>,
    }
    impl FakeOpener {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                opens: AtomicU64::new(0),
                fail: Mutex::new(None),
                last: Mutex::new(None),
            })
        }
    }
    impl VirtualMicOpener for FakeOpener {
        fn open(&self) -> PResult<Arc<dyn VirtualMicWriter>> {
            if let Some(e) = self.fail.lock().unwrap().clone() {
                return Err(e);
            }
            self.opens.fetch_add(1, Ordering::SeqCst);
            let w = Arc::new(FakeWriter {
                alive: AtomicBool::new(true),
                ..FakeWriter::default()
            });
            *self.last.lock().unwrap() = Some(w.clone());
            Ok(w)
        }
    }

    #[test]
    fn write_reuses_s16_scratch_buffer_across_blocks() {
        let o = FakeOpener::new();
        let s = PcmSink::new(o);
        // 20ms@24k 立体声约 960 样本；用同长度块验证容量不再增长（P2-27）。
        s.write(&[0.0; 960]).unwrap();
        let cap = s.scratch.lock().unwrap().capacity();
        assert!(cap >= 960, "首块应一次性备足容量，实际 {cap}");
        for _ in 0..10 {
            s.write(&[0.1; 960]).unwrap();
        }
        assert_eq!(
            s.scratch.lock().unwrap().capacity(),
            cap,
            "同长度连续写入不得重新分配 s16 缓冲"
        );
    }

    #[test]
    fn opens_lazily_converts_to_s16_and_flushes_at_end_of_utterance() {
        let o = FakeOpener::new();
        let s = PcmSink::new(o.clone());
        assert_eq!(o.opens.load(Ordering::SeqCst), 0, "未写入不打开设备");
        assert_eq!(
            s.format(),
            OutFormat {
                sample_rate: 24_000,
                channels: 1
            }
        );
        s.write(&[0.0, 1.0, -1.0, 2.0]).unwrap();
        s.write(&[0.5]).unwrap();
        assert_eq!(o.opens.load(Ordering::SeqCst), 1, "同一句内复用写入端");
        let w = o.last.lock().unwrap().clone().unwrap();
        assert_eq!(
            *w.pcm.lock().unwrap(),
            vec![0, 32767, -32767, 32767, 16384],
            "超界夹取不回绕"
        );
        s.end_utterance();
        assert_eq!(w.flushes.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn clear_closes_writer_and_next_write_reopens() {
        let o = FakeOpener::new();
        let s = PcmSink::new(o.clone());
        s.write(&[0.1]).unwrap();
        s.clear();
        s.write(&[0.1]).unwrap();
        assert_eq!(o.opens.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn dead_device_stream_is_reopened_at_next_utterance_start() {
        let o = FakeOpener::new();
        let s = PcmSink::new(o.clone());
        s.write(&[0.1]).unwrap();
        s.end_utterance();
        o.last
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .alive
            .store(false, Ordering::SeqCst);
        s.write(&[0.1]).unwrap();
        assert_eq!(o.opens.load(Ordering::SeqCst), 2, "check_alive 失败即重开");
    }

    #[test]
    fn open_errors_map_to_sink_kinds() {
        for (e, k) in [
            (PlatformError::DriverMissing, SinkKind::DriverAbsent),
            (PlatformError::DeviceNotReady, SinkKind::DriverNotLoaded),
            (PlatformError::DeviceLost, SinkKind::DeviceLost),
            (PlatformError::Os("x".into()), SinkKind::DriverNotLoaded),
        ] {
            let o = FakeOpener::new();
            *o.fail.lock().unwrap() = Some(e);
            let s = PcmSink::new(o);
            match s.write(&[0.1]) {
                Err(SpeakError::Sink(got, _)) => assert_eq!(got, k),
                other => panic!("应失败：{other:?}"),
            }
        }
    }

    /// B6：已安装但未加载 ≠ 未安装。两者必须给出不同错误码与不同用户文案（「去安装」只属于真未装）。
    #[test]
    fn installed_not_ready_reports_driver_not_loaded_while_absent_reports_driver_absent() {
        let not_ready = sink_kind(&PlatformError::DeviceNotReady).error_code();
        let absent = sink_kind(&PlatformError::DriverMissing).error_code();
        assert_eq!(not_ready, ptt_core::ErrorCode::DriverNotLoaded);
        assert_eq!(not_ready.as_str(), "E_DRIVER_NOT_LOADED");
        assert_eq!(absent, ptt_core::ErrorCode::DriverAbsent);
        assert_eq!(absent.as_str(), "E_DRIVER_ABSENT");
        assert_ne!(not_ready, absent, "合并回一个码必须变红");
        let msg = not_ready.default_message();
        assert!(!msg.contains("未安装"), "已安装未加载不得说未安装：{msg}");
        assert!(
            absent.default_message().contains("未安装"),
            "真未安装仍要说安装：{}",
            absent.default_message()
        );
    }
}
