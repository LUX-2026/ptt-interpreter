//! VirtualMicProvider 实现（泛型于设备表，系统调用在 `coreaudio_vmic.rs`）与写入端（环形缓冲）。

use crate::ring::{ring, RingConsumer, RingProducer};
use crate::vmic_logic::*;
use ptt_platform::{
    AudioDevice, DeviceId, InstallGuide, PResult, PlatformError, ProgressTx, VirtualMicProvider,
    VmicState,
};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// 系统设备表的抽象；真实现读 CoreAudio，测试用 mock。
pub trait DeviceTable: Send + Sync {
    fn devices(&self) -> PResult<Vec<AudioDevice>>;
    fn driver_on_disk(&self) -> bool;
    fn running_somewhere(&self, id: &DeviceId) -> PResult<bool>;
}

pub struct MacVirtualMic<T: DeviceTable> {
    table: T,
    self_streaming: Arc<AtomicBool>,
}

impl<T: DeviceTable> MacVirtualMic<T> {
    pub fn new(table: T) -> Self {
        Self {
            table,
            self_streaming: Arc::new(AtomicBool::new(false)),
        }
    }
    /// 写入端开始/停止时由调用方置位，用于占用检测排除自身。
    pub fn self_streaming_flag(&self) -> Arc<AtomicBool> {
        self.self_streaming.clone()
    }
    /// 带错误的引导：设备枚举失败时返回 Err，而不是伪装成“未安装”。
    pub fn try_install_guide(&self) -> PResult<InstallGuide> {
        Ok(guide_for(&self.guide_state()?))
    }
    pub fn guide_state(&self) -> PResult<GuideState> {
        let devs = self.table.devices()?;
        Ok(decide_guide(self.table.driver_on_disk(), &devs))
    }
}

impl<T: DeviceTable> VirtualMicProvider for MacVirtualMic<T> {
    fn detect(&self) -> PResult<VmicState> {
        Ok(to_vmic_state(&self.guide_state()?))
    }
    fn install_guide(&self) -> InstallGuide {
        // trait 签名不返回 Result：枚举失败时把错误写进引导步骤，不吞掉、不误报“未安装”。
        match self.try_install_guide() {
            Ok(g) => g,
            Err(e) => InstallGuide {
                steps: vec![
                    format!("无法枚举音频设备，状态未知：{e}"),
                    "请重试；持续失败请检查系统音频服务（coreaudiod）".into(),
                ],
                needs_admin: false,
            },
        }
    }
    /// v1 不静默安装（需管理员权限与用户确认），仅提供引导。
    fn install(&self, _progress: ProgressTx) -> PResult<()> {
        Err(PlatformError::Unsupported)
    }
    fn device(&self) -> Option<DeviceId> {
        match self.guide_state() {
            Ok(GuideState::Ready(id)) => Some(id),
            _ => None,
        }
    }
    /// 打开写入端时区分「未安装」与「已安装但系统尚未加载」（B6）：后者不能冒充「未安装」。
    fn device_for_open(&self) -> PResult<DeviceId> {
        match self.guide_state()? {
            GuideState::Ready(id) => Ok(id),
            GuideState::InstalledNotVisible => Err(PlatformError::DeviceNotReady),
            GuideState::NotInstalled => Err(PlatformError::DriverMissing),
        }
    }
    fn display_name(&self) -> String {
        BLACKHOLE_NAME.to_string()
    }
    fn virtual_mic_in_use(&self) -> PResult<bool> {
        match self.guide_state()? {
            GuideState::Ready(id) => Ok(in_use(
                self.table.running_somewhere(&id)?,
                self.self_streaming.load(Ordering::Relaxed),
            )),
            _ => Err(PlatformError::DriverMissing),
        }
    }
}

/// 写入端：生产者推 24kHz 单声道 s16，回调侧 `render` 取设备格式交错 f32（欠载补零）。
pub struct VmicWriter {
    /// 生产端（写入线程；锁只在非实时侧竞争）。
    producer: Mutex<RingProducer>,
    /// 消费端：只有 IOProc 渲染回调使用，因此恒无竞争；回调只用 `try_lock`（无系统调用、不阻塞）。
    consumer: Mutex<RingConsumer>,
    /// 重采样器与复用的输出暂存区；参数无效时为 `None`，写入全部丢弃并计入丢弃数。
    resampler: Mutex<Option<(PcmResampler, Vec<f32>)>>,
    channels: usize,
    device_rate: u32,
    /// 健康统计（G53）：回调里只做原子加/存，不分配不阻塞。
    born: Instant,
    callbacks: AtomicU64,
    underruns: AtomicU64,
    /// 最近一次回调距 `born` 的毫秒 + 1（0 = 从未回调）。
    last_cb_ms: AtomicU64,
}

impl VmicWriter {
    pub fn new(device_rate: u32, channels: usize) -> Self {
        let cap = (device_rate as usize * channels / 2).max(1024); // 约 0.5s
        Self::with_capacity(device_rate, channels, cap)
    }
    /// 指定环容量（样本数，会向下取整到声道数的整数倍）。
    pub fn with_capacity(device_rate: u32, channels: usize, cap: usize) -> Self {
        let channels = channels.max(1);
        let (producer, consumer) = ring((cap - cap % channels).max(channels));
        Self {
            producer: Mutex::new(producer),
            consumer: Mutex::new(consumer),
            resampler: Mutex::new(
                PcmResampler::new(24_000, device_rate, channels)
                    .map(|r| (r, Vec::with_capacity(4096))),
            ),
            channels,
            device_rate,
            born: Instant::now(),
            callbacks: AtomicU64::new(0),
            underruns: AtomicU64::new(0),
            last_cb_ms: AtomicU64::new(0),
        }
    }
    /// 返回因缓冲满而丢弃的样本数。
    pub fn push_pcm24k(&self, pcm: &[i16]) -> usize {
        self.with_resampler(pcm.len(), |r, out| r.process(pcm, out))
    }
    /// 一句话写完后调用：冲刷重采样器的块缓冲与滤波器尾巴（否则最后约 10~15ms 会滞留到下一句开头），并重置状态。
    /// 返回因缓冲满而丢弃的样本数。
    pub fn flush(&self) -> usize {
        self.with_resampler(0, |r, out| r.finish(out))
    }
    fn with_resampler(
        &self,
        input_len: usize,
        f: impl FnOnce(&mut PcmResampler, &mut Vec<f32>),
    ) -> usize {
        let Ok(mut guard) = self.resampler.lock() else {
            return input_len;
        };
        let Some((r, out)) = guard.as_mut() else {
            return input_len;
        };
        out.clear();
        f(r, out);
        let Ok(mut producer) = self.producer.lock() else {
            return out.len();
        };
        out.len()
            .saturating_sub(producer.push_frames(out, self.channels)) // 按帧写，不拆 L/R
    }
    /// 实时回调：不分配、不阻塞（拿不到消费端锁时本次输出静音）。
    pub fn render(&self, out: &mut [f32]) {
        // 只取整帧：回调缓冲长度非声道整数倍时也不拆帧
        let whole = out.len() - out.len() % self.channels;
        let n = match self.consumer.try_lock() {
            Ok(mut c) => c.pop_slice(&mut out[..whole]),
            Err(_) => 0,
        };
        out[n..].fill(0.0);
        self.callbacks.fetch_add(1, Ordering::Relaxed);
        if n < whole {
            self.underruns.fetch_add(1, Ordering::Relaxed);
        }
        let ms = u64::try_from(self.born.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.last_cb_ms
            .store(ms.saturating_add(1), Ordering::Relaxed);
    }
    /// 写端健康统计（G53）。
    pub fn stats(&self) -> ptt_platform::WriterStats {
        let now = u64::try_from(self.born.elapsed().as_millis()).unwrap_or(u64::MAX);
        let last = self.last_cb_ms.load(Ordering::Relaxed);
        ptt_platform::WriterStats {
            callbacks: self.callbacks.load(Ordering::Relaxed),
            underruns: self.underruns.load(Ordering::Relaxed),
            cb_age_ms: (last != 0).then(|| now.saturating_sub(last - 1)),
            rate_hz: self.device_rate,
            channels: u16::try_from(self.channels).unwrap_or(u16::MAX),
        }
    }
    pub fn dropped_samples(&self) -> u64 {
        self.producer.lock().map_or(0, |p| p.dropped_samples())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ptt_platform::Transport;

    struct Mock {
        devs: Vec<AudioDevice>,
        disk: bool,
        running: bool,
    }
    impl DeviceTable for Mock {
        fn devices(&self) -> PResult<Vec<AudioDevice>> {
            Ok(self.devs.clone())
        }
        fn driver_on_disk(&self) -> bool {
            self.disk
        }
        fn running_somewhere(&self, _: &DeviceId) -> PResult<bool> {
            Ok(self.running)
        }
    }
    fn bh() -> AudioDevice {
        AudioDevice {
            id: DeviceId("42".into()),
            uid: BLACKHOLE_UID.into(),
            name: BLACKHOLE_NAME.into(),
            is_input: true,
            is_output: true,
            transport: Transport::Virtual,
        }
    }

    #[test]
    fn provider_over_mock_table() {
        let m = MacVirtualMic::new(Mock {
            devs: vec![bh()],
            disk: true,
            running: true,
        });
        assert_eq!(
            m.detect().unwrap(),
            VmicState::Present {
                device_id: DeviceId("42".into())
            }
        );
        assert_eq!(m.device(), Some(DeviceId("42".into())));
        assert!(m.virtual_mic_in_use().unwrap());
        m.self_streaming_flag().store(true, Ordering::Relaxed);
        assert!(!m.virtual_mic_in_use().unwrap());
        assert_eq!(m.display_name(), "BlackHole 2ch");
    }

    #[test]
    fn provider_missing_and_not_visible() {
        // 已安装但系统未枚举到：打开写入端报 DeviceNotReady（→ E_DRIVER_NOT_LOADED），不是未安装。
        let m = MacVirtualMic::new(Mock {
            devs: vec![],
            disk: true,
            running: false,
        });
        assert_eq!(m.detect().unwrap(), VmicState::Missing);
        assert!(m.install_guide().steps[0].contains("coreaudiod"));
        assert_eq!(m.virtual_mic_in_use(), Err(PlatformError::DriverMissing));
        assert_eq!(m.device(), None);
        assert_eq!(m.device_for_open(), Err(PlatformError::DeviceNotReady));
        // 驱动不在盘上：真未安装。
        let m = MacVirtualMic::new(Mock {
            devs: vec![],
            disk: false,
            running: false,
        });
        assert!(m.install_guide().needs_admin);
        assert_eq!(m.device_for_open(), Err(PlatformError::DriverMissing));
        // 就绪：返回设备。
        let m = MacVirtualMic::new(Mock {
            devs: vec![bh()],
            disk: true,
            running: false,
        });
        assert_eq!(m.device_for_open(), Ok(DeviceId("42".into())));
    }

    #[test]
    fn install_guide_surfaces_enumeration_error() {
        struct Bad;
        impl DeviceTable for Bad {
            fn devices(&self) -> PResult<Vec<AudioDevice>> {
                Err(PlatformError::Os("enum boom".into()))
            }
            fn driver_on_disk(&self) -> bool {
                true
            }
            fn running_somewhere(&self, _: &DeviceId) -> PResult<bool> {
                Ok(false)
            }
        }
        let m = MacVirtualMic::new(Bad);
        assert!(m.try_install_guide().is_err());
        let g = m.install_guide();
        assert!(g.steps[0].contains("enum boom"));
        assert!(!g.needs_admin);
    }

    #[test]
    fn full_ring_never_splits_frames() {
        // 24k→24k 恒等重采样，输入为递增斜坡，每帧 L==R；容量 5（取整为 4）
        let w = VmicWriter::with_capacity(24_000, 2, 5);
        let ramp: Vec<i16> = (1..=10).map(|i| i * 1000).collect();
        let dropped = w.push_pcm24k(&ramp);
        assert!(
            dropped > 0 && dropped.is_multiple_of(2),
            "dropped={dropped}"
        );
        let mut out = vec![9.0f32; 4];
        w.render(&mut out);
        assert!(out.chunks(2).all(|f| f[0] == f[1]), "L/R 错位: {out:?}");
        // 腾出空间后再写，仍然对齐
        assert_eq!(w.push_pcm24k(&[5000, 6000]), 0);
        let mut out = vec![9.0f32; 7]; // 奇数长度：只取整帧，末尾补零
        w.render(&mut out);
        assert!(out[..4].chunks(2).all(|f| f[0] == f[1]), "{out:?}");
        assert!(out[4..].iter().all(|&x| x == 0.0), "{out:?}");
    }

    #[test]
    fn writer_stats_count_callbacks_and_underruns_and_age() {
        let w = VmicWriter::new(48_000, 2);
        assert_eq!(w.stats().cb_age_ms, None, "从未回调");
        let mut out = vec![0.0f32; 8];
        w.render(&mut out); // 环空 → 欠载
        let s = w.stats();
        assert_eq!((s.callbacks, s.underruns), (1, 1));
        assert!(s.cb_age_ms.is_some());
        assert_eq!((s.rate_hz, s.channels), (48_000, 2));
        w.push_pcm24k(&[1000; 480]);
        w.render(&mut out); // 有数据：不欠载
        let s = w.stats();
        assert_eq!((s.callbacks, s.underruns), (2, 1));
    }

    #[test]
    fn writer_converts_and_pads_underrun() {
        let w = VmicWriter::new(48_000, 2);
        assert_eq!(w.push_pcm24k(&[16384; 100]), 0);
        // 不足一块(10ms)的输入先留在重采样器的块缓冲里；flush 后才全部吐出（24k→48k：100 点 → 200 帧 → 400 样本）。
        assert_eq!(w.flush(), 0);
        let mut out = vec![1.0f32; 500];
        w.render(&mut out);
        assert!(
            (out[200] - 0.5).abs() < 0.02,
            "中段直流应≈0.5，got {}",
            out[200]
        );
        assert!(out[400..].iter().all(|&x| x == 0.0));
    }
}
