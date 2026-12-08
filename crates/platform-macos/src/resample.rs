//! 平台内共用重采样（AC-02）：rubato `Fft` + `FixedSync::Input`，任意采样率、任意声道，10ms 块。
//!
//! 虚拟麦写入（24k→设备格式）与房间麦 AEC（VPIO 24k→16k）共用这一份实现；不要另建第二套重采样。

use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Fft, FixedSync, Indexing, Resampler};

/// 流式重采样：单声道 s16 → 目标采样率、`channels` 声道交错 f32（各声道同值）。
///
/// 基于 rubato 5.0.1 `Fft`（同步 FFT 重采样，`FixedSync::Input`）：持久状态，带抗镜像低通（线性插值没有），
/// 24k→48k/44.1k/96k 等有理比下输出长度精确、无相位漂移；延迟约 5ms（半个 FFT 块）。
/// rubato 要求定长块输入，这里内置块缓冲（10ms），调用方可推任意长度；末尾不足一块的余量与滤波器尾巴由 [`finish`](Self::finish) 冲刷。
/// 输出幅度硬限幅到 [-1, 1]（FFT 重采样的 Gibbs 过冲可能略超 1.0，BlackHole 之后的会议软件会削波）。
/// 热路径不分配：输入累积区、mono 暂存区在构造时预留。
pub(crate) struct PcmResampler {
    inner: Option<Fft<f32>>,
    in_rate: u32,
    out_rate: u32,
    chunk: usize,
    channels: usize,
    pending: Vec<f32>,
    scratch: Vec<f32>,
    skip: usize,
    total_in: u64,
    emitted: u64,
    faults: u32,
}

/// 块时长（毫秒）：越小延迟越低、滤波器过渡带越宽；10ms 在 24k 输入下约 5ms 延迟。
const CHUNK_MS: u64 = 10;

impl PcmResampler {
    /// 参数无效（采样率或声道为 0，或 rubato 拒绝）返回 `None`，由调用方按“丢弃并计数”处理。
    pub fn new(in_rate: u32, out_rate: u32, channels: usize) -> Option<Self> {
        if in_rate == 0 || out_rate == 0 || channels == 0 {
            return None;
        }
        let chunk = ((u64::from(in_rate) * CHUNK_MS / 1000) as usize).max(1);
        let (inner, scratch_len, skip) = if in_rate == out_rate {
            (None, 0, 0)
        } else {
            let r = Fft::<f32>::new(
                in_rate as usize,
                out_rate as usize,
                chunk,
                1,
                FixedSync::Input,
            )
            .ok()?;
            let (skip, n) = (r.output_delay(), r.output_frames_max());
            (Some(r), n, skip)
        };
        Some(Self {
            inner,
            in_rate,
            out_rate,
            chunk,
            channels,
            pending: Vec::with_capacity(chunk * 2),
            scratch: vec![0.0; scratch_len],
            skip,
            total_in: 0,
            emitted: 0,
            faults: 0,
        })
    }

    /// 内部错误次数（rubato 缓冲校验失败，理论上不发生）。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn faults(&self) -> u32 {
        self.faults
    }

    /// 新一句话前调用：清空滤波器历史与计数。
    pub fn reset(&mut self) {
        if let Some(r) = self.inner.as_mut() {
            r.reset();
            self.skip = r.output_delay();
        }
        self.pending.clear();
        self.total_in = 0;
        self.emitted = 0;
    }

    pub fn process(&mut self, input: &[i16], out: &mut Vec<f32>) {
        if input.is_empty() {
            return;
        }
        self.total_in += input.len() as u64;
        if self.inner.is_none() {
            self.emitted += input.len() as u64;
            for &s in input {
                self.push_frame(f32::from(s) / 32768.0, out);
            }
            return;
        }
        self.pending
            .extend(input.iter().map(|&s| f32::from(s) / 32768.0));
        let mut off = 0;
        while self.pending.len() - off >= self.chunk {
            self.run_block(off, self.chunk, out);
            off += self.chunk;
        }
        self.pending.drain(..off);
    }

    /// 与 [`process`](Self::process) 相同，但输入为 [-1,1] 的 f32 单声道（麦克风 16k 链路复用同一重采样内核）。
    pub fn process_f32(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if input.is_empty() {
            return;
        }
        self.total_in += input.len() as u64;
        if self.inner.is_none() {
            self.emitted += input.len() as u64;
            for &s in input {
                self.push_frame(s, out);
            }
            return;
        }
        self.pending.extend_from_slice(input);
        let mut off = 0;
        while self.pending.len() - off >= self.chunk {
            self.run_block(off, self.chunk, out);
            off += self.chunk;
        }
        self.pending.drain(..off);
    }

    /// 冲刷尾部（补零）并裁到精确长度 `round(总输入 * out / in)`，随后 `reset`。
    pub fn finish(&mut self, out: &mut Vec<f32>) {
        if self.inner.is_some() {
            let expected = (self.total_in * u64::from(self.out_rate) + u64::from(self.in_rate) / 2)
                / u64::from(self.in_rate);
            let before = out.len();
            let mut guard = 0;
            while self.emitted < expected && guard < 64 {
                let n = self.pending.len().min(self.chunk);
                self.run_block(0, n, out);
                self.pending.drain(..n);
                guard += 1;
            }
            let over = self.emitted.saturating_sub(expected) as usize * self.channels;
            out.truncate(out.len().saturating_sub(over).max(before));
        }
        self.reset();
    }

    fn push_frame(&self, v: f32, out: &mut Vec<f32>) {
        let v = v.clamp(-1.0, 1.0);
        for _ in 0..self.channels {
            out.push(v);
        }
    }

    fn run_block(&mut self, off: usize, n: usize, out: &mut Vec<f32>) {
        let Some(r) = self.inner.as_mut() else { return };
        let want = r.input_frames_next();
        let out_frames = r.output_frames_next();
        if self.pending.len() < off + want {
            self.pending.resize(off + want, 0.0); // 仅 finish 的补零路径会走到
        }
        let res = match (
            InterleavedSlice::new(&self.pending[off..off + want], 1, want),
            InterleavedSlice::new_mut(&mut self.scratch[..out_frames], 1, out_frames),
        ) {
            (Ok(a), Ok(mut b)) => {
                let idx = Indexing {
                    input_offset: 0,
                    output_offset: 0,
                    partial_len: Some(n),
                    active_channels_mask: None,
                };
                r.process_into_buffer(&a, &mut b, Some(&idx)).ok()
            }
            _ => None,
        };
        let Some((_, written)) = res else {
            self.faults += 1;
            return;
        };
        let skip = self.skip.min(written);
        self.skip -= skip;
        self.emitted += (written - skip) as u64;
        for i in skip..written {
            let v = self.scratch[i].clamp(-1.0, 1.0);
            for _ in 0..self.channels {
                out.push(v);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine_i16(freq: f64, rate: u32, n: usize, amp: f64) -> Vec<i16> {
        (0..n)
            .map(|i| {
                let ph = 2.0 * std::f64::consts::PI * freq * i as f64 / f64::from(rate);
                (amp * 32767.0 * ph.sin()) as i16
            })
            .collect()
    }

    /// 单频幅度（Goertzel），取左声道（interleaved 的 ch 间隔）。
    fn tone_amp(x: &[f32], freq: f64, rate: u32, ch: usize) -> f64 {
        let (mut re, mut im, mut n) = (0.0_f64, 0.0_f64, 0usize);
        for (i, f) in x.chunks(ch).enumerate() {
            let ph = 2.0 * std::f64::consts::PI * freq * i as f64 / f64::from(rate);
            re += f64::from(f[0]) * ph.cos();
            im += f64::from(f[0]) * ph.sin();
            n += 1;
        }
        2.0 * (re * re + im * im).sqrt() / n as f64
    }

    fn run(input: &[i16], rin: u32, rout: u32, ch: usize, block: usize) -> Vec<f32> {
        let mut r = PcmResampler::new(rin, rout, ch).unwrap();
        let mut out = Vec::new();
        for c in input.chunks(block) {
            r.process(c, &mut out);
            r.process(&[], &mut out); // 空块不得扰动状态
        }
        r.finish(&mut out);
        out
    }

    #[test]
    fn resample_24k_to_16k_mono_length_and_blocks() {
        // AC-02：VPIO 输出 24k 单声道 → 16k；逐 10ms 块推入与整段一致，长度精确。
        let input: Vec<i16> = (0..24_000)
            .map(|i| ((i * 37) % 20_000 - 10_000) as i16)
            .collect();
        let whole = run(&input, 24_000, 16_000, 1, input.len());
        assert_eq!(whole.len(), 16_000);
        for chunk in [1usize, 3, 80, 240, 241, 480, 1023] {
            let parts = run(&input, 24_000, 16_000, 1, chunk);
            assert_eq!(parts.len(), whole.len(), "chunk={chunk}");
            let d = whole
                .iter()
                .zip(&parts)
                .map(|(a, b)| (a - b).abs())
                .fold(0.0_f32, f32::max);
            assert!(d < 1e-5, "chunk={chunk} diff={d}");
        }
        // 5kHz@24k → 16k：19k 镜像（下采样后 3k）不得出现（FFT 低通）。
        // 注意 11k 在 16k 采样率下与 5k 同址，不能用 Goertzel 区分，故不列入镜像检查。
        let x = sine_i16(5_000.0, 24_000, 24_000, 0.8);
        let y = run(&x, 24_000, 16_000, 1, 240);
        let steady = &y[600..y.len() - 600];
        let main = tone_amp(steady, 5_000.0, 16_000, 1);
        assert!((main - 0.8).abs() < 0.03, "5kHz 幅度={main}");
        let image = tone_amp(steady, 3_000.0, 16_000, 1);
        assert!(image < 1e-3, "3kHz 镜像={image}");
    }

    #[test]
    fn resample_24k_to_48k_stereo_length_duplicates_and_level() {
        let input = vec![16384i16; 2400];
        let out = run(&input, 24_000, 48_000, 2, 2400);
        assert_eq!(out.len(), 2400 * 2 * 2); // finish 后长度精确
        assert!(out.chunks(2).all(|f| f[0] == f[1]));
        // 直流 0.5：稳态中段应为 0.5（两端有起止边沿的滤波瞬态）
        let mid = out.len() / 2;
        assert!((out[mid] - 0.5).abs() < 0.01, "mid={}", out[mid]);
    }

    #[test]
    fn resample_empty_single_and_min_value() {
        let mut r = PcmResampler::new(24_000, 48_000, 1).unwrap();
        let mut out = Vec::new();
        r.process(&[], &mut out);
        assert!(out.is_empty());
        r.process(&[16384], &mut out);
        r.finish(&mut out);
        assert_eq!(out.len(), 2); // 上采样 2x：单样本产 2 点，不 panic
        assert!(out.iter().all(|v| v.is_finite()));
        // 阶跃到 i16::MIN：FFT 重采样的 Gibbs 过冲被硬限幅到 [-1,1]
        let out = run(&[i16::MIN; 480], 24_000, 48_000, 2, 480);
        assert!(out.iter().all(|&v| (-1.0..=1.0).contains(&v)));
        assert!(PcmResampler::new(0, 48_000, 2).is_none());
        assert!(PcmResampler::new(24_000, 48_000, 0).is_none());
        // 同率直通
        let out = run(&[16384, -16384], 48_000, 48_000, 1, 2);
        assert_eq!(out, vec![0.5, -0.5]);
    }

    #[test]
    fn resample_44k1_chunk_boundaries_match_whole() {
        let input: Vec<i16> = (0..3000)
            .map(|i| ((i * 91) % 60000 - 30000) as i16)
            .collect();
        let whole = run(&input, 24_000, 44_100, 2, input.len());
        for chunk in [1usize, 2, 3, 7, 160, 240, 480, 1023] {
            let parts = run(&input, 24_000, 44_100, 2, chunk);
            assert_eq!(whole.len(), parts.len(), "chunk={chunk}");
            let d = whole
                .iter()
                .zip(&parts)
                .map(|(a, b)| (a - b).abs())
                .fold(0.0_f32, f32::max);
            assert!(d < 1e-5, "chunk={chunk} diff={d}");
        }
    }

    #[test]
    fn resample_length_does_not_drift_and_lag_is_bounded() {
        // 24k 推 10ms 帧 × 1000（10s）→ 44.1k：总长精确；流中滞留（未吐出的输出）有界。
        let mut r = PcmResampler::new(24_000, 44_100, 1).unwrap();
        let (mut out, frame) = (Vec::new(), vec![1000i16; 240]);
        let mut fed = 0u64;
        for _ in 0..1000 {
            r.process(&frame, &mut out);
            fed += 240;
            let lag = (fed * 44_100 / 24_000) as i64 - out.len() as i64;
            assert!((0..=1500).contains(&lag), "lag={lag}");
        }
        r.finish(&mut out);
        assert_eq!(out.len() as u64, (fed * 44_100 + 12_000) / 24_000);
        assert_eq!(r.faults(), 0);
    }

    #[test]
    fn resample_suppresses_images_and_keeps_tone() {
        // 5kHz@24k → 48k：线性插值会留下 19kHz 镜像（约 -30dB）；FFT 低通应把它压到 < -60dB，且 5kHz 本体不损。
        let x = sine_i16(5_000.0, 24_000, 24_000, 0.8);
        let y = run(&x, 24_000, 48_000, 1, 240);
        let steady = &y[600..y.len() - 600];
        let image = tone_amp(steady, 19_000.0, 48_000, 1);
        let main = tone_amp(steady, 5_000.0, 48_000, 1);
        assert!(image < 1e-3, "19kHz 镜像={image}");
        assert!((main - 0.8).abs() < 0.03, "5kHz 幅度={main}");
    }

    #[test]
    fn resample_frame_boundaries_have_no_jump() {
        // 440Hz 正弦逐 10ms 帧推入 → 44.1k：相邻样本差不超过正弦最大斜率（0.9*2π*440/44100≈0.056）。
        let x = sine_i16(440.0, 24_000, 48_000, 0.9);
        let y = run(&x, 24_000, 44_100, 1, 240);
        let (at, max_step) = y[300..y.len() - 300] // 去掉首尾的起止瞬态（信号本身被截断）
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .enumerate()
            .fold((0, 0.0_f32), |m, (i, d)| if d > m.1 { (i, d) } else { m });
        assert!(max_step < 0.06, "max_step={max_step} at {}", at + 300);
    }
}
