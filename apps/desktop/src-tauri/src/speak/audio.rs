//! 发言链路的小型音频工具：下混、流式重采样（rubato）、交错、前导静音、峰值限幅。
//!
//! 重采样用 rubato 5.0.1 的 `Fft`（同步 FFT 重采样，`FixedSync::Input`，audio-pipeline §1/§7）：状态持久，
//! 逐帧调用时帧边界无相位跳变、输出长度严格等于 `round(总输入 * to / from)`、带抗混叠低通。
//! 选 `Fft` 而非 `Async` sinc 的理由：采样率对固定且为有理比（48k→16k=3:1、24k→48k=1:2、44.1k→16k 等），
//! 同步重采样无插值误差、无相位漂移，且延迟仅半个 FFT 块（约 3~10ms）；`Async` sinc 是为可变比例（时钟漂移补偿）设计的，
//! 这里用不到，且延迟/CPU 更高。rubato 要求定长块输入，[`StreamResampler`] 内置块缓冲，调用方可喂任意长度。

use ptt_platform::{OutFormat, TtsChunk};
use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Fft, FixedSync, Resampler};

/// 采样块的峰值与平方和（诊断用，只在这里实现一次）。
pub(crate) fn peak_and_sq(samples: &[f32]) -> (f32, f64) {
    let mut peak = 0.0_f32;
    let mut sq = 0.0_f64;
    for &s in samples {
        peak = peak.max(s.abs());
        sq += f64::from(s) * f64::from(s);
    }
    (peak, sq)
}

/// 由平方和与样本数取 RMS；空块为 0。
pub(crate) fn rms_of(sq_sum: f64, n: usize) -> f32 {
    if n == 0 {
        0.0
    } else {
        (sq_sum / n as f64).sqrt() as f32
    }
}

/// 采样块的峰值与 RMS。
pub(crate) fn peak_and_rms(samples: &[f32]) -> (f32, f32) {
    let (peak, sq) = peak_and_sq(samples);
    (peak, rms_of(sq, samples.len()))
}

/// 峰值限幅默认（-1 dBFS，audio-pipeline §7.3；`audio.peak_limit_dbfs` 默认值）。
#[cfg(test)]
const PEAK_LIMIT: f32 = 0.891_251;

/// RMS 归一化增益上限（±12 dB，audio-pipeline §7.3）。
const MAX_GAIN_DB: f32 = 12.0;

/// 计 RMS 时忽略的静音门限（线性幅度，约 -50 dBFS）：合成句首尾的静音不稀释响度估计。
const RMS_GATE: f32 = 0.003_162;

/// 每句响度参数（`audio.target_dbfs` / `audio.peak_limit_dbfs`）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Loudness {
    pub target_dbfs: f32,
    pub peak_limit_dbfs: f32,
}

impl Default for Loudness {
    fn default() -> Self {
        Self {
            target_dbfs: -20.0,
            peak_limit_dbfs: -1.0,
        }
    }
}

fn db_to_lin(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// 流水线渲染器的响度增益平滑窗口（T-08）：约 300 ms 的时间常数。
/// 句子开头响、后面变轻（或反过来）时增益跟着走，而不是被第一块钉死。
const GAIN_WINDOW_MS: f32 = 300.0;

/// 门限内样本的均方值（只统计高于静音门限的样本）；全静音 = `None`。
fn gated_mean_square(mono: &[f32]) -> Option<f64> {
    let (mut acc, mut n) = (0.0_f64, 0_usize);
    for s in mono {
        if s.abs() >= RMS_GATE {
            acc += f64::from(*s) * f64::from(*s);
            n += 1;
        }
    }
    (n > 0).then(|| acc / n as f64)
}

/// 由均方值取 RMS 归一化增益（线性）：夹在 ±12 dB。
fn gain_from_mean_square(mean_sq: f64, l: Loudness) -> f32 {
    let rms_db = 10.0 * (mean_sq.max(1e-12) as f32).log10();
    db_to_lin((l.target_dbfs - rms_db).clamp(-MAX_GAIN_DB, MAX_GAIN_DB))
}

/// 单句 RMS 归一化（spec §7.3）：只统计高于静音门限的样本；增益夹在 ±12 dB；全静音/空不动。随后峰值限幅（整句线性压到限幅线内）。
/// RMS 归一化增益（线性）：只统计高于静音门限的样本，夹在 ±12 dB；全静音/空 = `None`。
fn rms_gain(mono: &[f32], l: Loudness) -> Option<f32> {
    let (mut acc, mut n) = (0.0_f64, 0_usize);
    for s in mono {
        if s.abs() >= RMS_GATE {
            acc += f64::from(*s) * f64::from(*s);
            n += 1;
        }
    }
    (n > 0).then(|| {
        let rms_db = 10.0 * ((acc / n as f64).max(1e-12) as f32).log10();
        db_to_lin((l.target_dbfs - rms_db).clamp(-MAX_GAIN_DB, MAX_GAIN_DB))
    })
}

pub fn normalize_loudness(mono: &mut [f32], l: Loudness) {
    if let Some(gain) = rms_gain(mono, l) {
        mono.iter_mut().for_each(|s| *s *= gain);
    }
    let limit = db_to_lin(l.peak_limit_dbfs.min(0.0));
    let peak = mono.iter().fold(0.0_f32, |m, s| m.max(s.abs()));
    if peak > limit {
        let g = limit / peak;
        mono.iter_mut().for_each(|s| *s *= g);
    }
}

pub fn downmix_mono(samples: &[f32], channels: u16) -> Vec<f32> {
    let ch = usize::from(channels.max(1));
    if ch == 1 {
        return samples.to_vec();
    }
    samples
        .chunks(ch)
        .map(|f| f.iter().sum::<f32>() / f.len() as f32)
        .collect()
}

#[derive(Debug, thiserror::Error)]
pub enum ResampleError {
    #[error("无效的重采样参数：{0}")]
    Init(String),
}

/// 流式单声道重采样器（持久状态 + 块缓冲）。
///
/// - `process`：喂任意长度输入，追加输出；起始的滤波器延迟已裁掉，输出与输入时间对齐（尾部滞留 ≤ 一块，`finish` 冲刷）。
/// - `finish`：补零冲刷尾部并裁到精确长度 `round(总输入 * to / from)`，随后自动 `reset`。
/// - `reset`：新一段音频（新话语）前调用，清空滤波器历史与计数。
/// - 同率直通（不经 rubato）。热路径不分配：输入累积区与输出暂存区在构造时预留。
pub struct StreamResampler {
    inner: Option<Fft<f32>>,
    in_rate: u32,
    out_rate: u32,
    chunk: usize,
    pending: Vec<f32>,
    scratch: Vec<f32>,
    /// 尚需丢弃的输出帧（滤波器起始延迟）。
    skip: usize,
    total_in: u64,
    emitted: u64,
    faults: u32,
}

impl StreamResampler {
    /// `chunk_ms`：输入块时长（10~20ms 合适，越小延迟越低、滤波器过渡带越宽）。
    pub fn new(in_rate: u32, out_rate: u32, chunk_ms: u32) -> Result<Self, ResampleError> {
        if in_rate == 0 || out_rate == 0 {
            return Err(ResampleError::Init(format!("采样率 {in_rate}->{out_rate}")));
        }
        let chunk = ((u64::from(in_rate) * u64::from(chunk_ms.max(1)) / 1000) as usize).max(1);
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
            .map_err(|e| ResampleError::Init(e.to_string()))?;
            let skip = r.output_delay();
            let n = r.output_frames_max();
            (Some(r), n, skip)
        };
        Ok(Self {
            inner,
            in_rate,
            out_rate,
            chunk,
            pending: Vec::with_capacity(chunk * 2),
            scratch: vec![0.0; scratch_len],
            skip,
            total_in: 0,
            emitted: 0,
            faults: 0,
        })
    }

    pub fn in_rate(&self) -> u32 {
        self.in_rate
    }

    pub fn out_rate(&self) -> u32 {
        self.out_rate
    }

    /// 内部错误次数（rubato 缓冲校验失败，理论上不发生；发生时丢弃该块并继续）。
    pub fn faults(&self) -> u32 {
        self.faults
    }

    /// 滤波器起始延迟（输出帧）。
    pub fn delay_frames(&self) -> usize {
        self.inner.as_ref().map_or(0, |r| r.output_delay())
    }

    pub fn reset(&mut self) {
        if let Some(r) = self.inner.as_mut() {
            r.reset();
            self.skip = r.output_delay();
        }
        self.pending.clear();
        self.total_in = 0;
        self.emitted = 0;
    }

    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if self.inner.is_none() {
            out.extend_from_slice(input);
            self.total_in += input.len() as u64;
            self.emitted += input.len() as u64;
            return;
        }
        self.total_in += input.len() as u64;
        self.pending.extend_from_slice(input);
        let mut off = 0;
        while self.pending.len() - off >= self.chunk {
            let end = off + self.chunk;
            self.run_block(off, self.chunk, out);
            off = end;
        }
        self.pending.drain(..off);
    }

    /// 冲刷尾部（补零）并裁到精确长度，随后 `reset`。
    pub fn finish(&mut self, out: &mut Vec<f32>) {
        if self.inner.is_none() {
            self.reset();
            return;
        }
        let expected = (self.total_in * u64::from(self.out_rate) + u64::from(self.in_rate) / 2)
            / u64::from(self.in_rate);
        let before = out.len();
        let mut guard = 0;
        // 先送出不足一块的余量（partial_len 补零），再送零块直到凑够期望帧数。
        while self.emitted < expected && guard < 64 {
            let n = self.pending.len().min(self.chunk);
            self.run_block(0, n, out);
            self.pending.drain(..n);
            guard += 1;
        }
        let over = self.emitted.saturating_sub(expected) as usize;
        out.truncate(out.len().saturating_sub(over).max(before));
        self.reset();
    }

    /// 处理 `pending[off..off+n]`（n < chunk 时由 partial_len 补零），丢弃起始延迟后追加到 `out`。
    fn run_block(&mut self, off: usize, n: usize, out: &mut Vec<f32>) {
        let Some(r) = self.inner.as_mut() else { return };
        let want = r.input_frames_next();
        let out_frames = r.output_frames_next();
        // 零块（n == 0）也要有可读的输入区：pending 在 n==0 时借用 scratch 之外的空切片会越界，故统一补到 want。
        if self.pending.len() < off + want {
            self.pending.resize(off + want, 0.0);
        }
        let res = {
            let inb = &self.pending[off..off + want];
            match (
                InterleavedSlice::new(inb, 1, want),
                InterleavedSlice::new_mut(&mut self.scratch[..out_frames], 1, out_frames),
            ) {
                (Ok(a), Ok(mut b)) => {
                    let idx = rubato::Indexing {
                        input_offset: 0,
                        output_offset: 0,
                        partial_len: Some(n),
                        active_channels_mask: None,
                    };
                    r.process_into_buffer(&a, &mut b, Some(&idx)).ok()
                }
                _ => None,
            }
        };
        let Some((_, written)) = res else {
            self.faults += 1;
            return;
        };
        let mut produced = &self.scratch[..written];
        if self.skip > 0 {
            let k = self.skip.min(produced.len());
            self.skip -= k;
            produced = &produced[k..];
        }
        self.emitted += produced.len() as u64;
        out.extend_from_slice(produced);
    }
}

/// 一次性重采样整段音频（含起始延迟裁剪与尾部冲刷），输出长度 = round(n * to / from)。
/// 同率返回原样拷贝；参数无效返回空。
pub fn resample(input: &[f32], from: u32, to: u32) -> Vec<f32> {
    if input.is_empty() || from == 0 || to == 0 {
        return Vec::new();
    }
    if from == to {
        return input.to_vec();
    }
    let Ok(mut r) = StreamResampler::new(from, to, 20) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(input.len() * to as usize / from as usize + 64);
    r.process(input, &mut out);
    r.finish(&mut out);
    out
}

pub fn mono_to_interleaved(mono: &[f32], channels: u16) -> Vec<f32> {
    let ch = usize::from(channels.max(1));
    if ch == 1 {
        return mono.to_vec();
    }
    let mut out = Vec::with_capacity(mono.len() * ch);
    for s in mono {
        out.extend(std::iter::repeat_n(*s, ch));
    }
    out
}

/// 把 TTS 块渲染为输出格式的交错样本：逐块重采样 → 峰值限幅 → 前置 `lead_in_ms` 舒适噪声前导（语音前 50ms 淡入）→ 声道复制。
pub fn render_for_sink(chunks: &[TtsChunk], fmt: OutFormat, lead_in_ms: u32) -> Vec<f32> {
    render_for_sink_with(chunks, fmt, lead_in_ms, Loudness::default())
}

/// 同 [`render_for_sink`]，响度参数取自配置（`audio.target_dbfs` / `audio.peak_limit_dbfs`）。
pub fn render_for_sink_with(
    chunks: &[TtsChunk],
    fmt: OutFormat,
    lead_in_ms: u32,
    loud: Loudness,
) -> Vec<f32> {
    // 同一句的相邻块共用一个重采样器（滤波器历史跨块连续，块边界无瑕疵）；采样率变化时冲刷后重建。
    let mut mono: Vec<f32> = Vec::new();
    let mut rs: Option<StreamResampler> = None;
    for c in chunks {
        if rs.as_ref().is_none_or(|r| r.in_rate() != c.sample_rate) {
            if let Some(mut old) = rs.take() {
                old.finish(&mut mono);
            }
            rs = StreamResampler::new(c.sample_rate, fmt.sample_rate, 20).ok();
        }
        if let Some(r) = rs.as_mut() {
            r.process(&c.samples, &mut mono);
        }
    }
    if let Some(mut r) = rs {
        r.finish(&mut mono);
    }
    normalize_loudness(&mut mono, loud);
    // 前导为舒适噪声（让会议软件噪声门提前打开，首字不被吞）+ 语音前 50ms 淡入（T-0032 ⑦）。
    let out_mono = ptt_core::ptt_ux::squelch::prepare_utterance(
        &mono,
        fmt.sample_rate,
        lead_in_ms,
        mono.len() as u64,
    );
    mono_to_interleaved(&out_mono, fmt.channels)
}

/// 句级流水线渲染器（audio-pipeline §7.9）：一句的 TTS 块**陆续**到达，逐块渲染成输出格式的交错样本。
///
/// 与整句 [`render_for_sink_with`] 的口径差异只有两处（其余相同）：
/// 1. 响度增益按**滑动窗口**持续更新（约 300 ms 时间常数，±12 dB 夹限，T-08）：句子前响后轻时后半句也会被
///    拉回目标响度，不再被第一块钉死；峰值限幅仍按块做，块内从上一块末的增益线性渐变到本块增益，边界无台阶；
/// 2. 前导舒适噪声与 50 ms 淡入只加在首块前。
///
/// 同一句共用一个重采样器（滤波器历史跨块连续）；最后一块 `is_last` 时或调用 [`Self::finish`] 冲刷尾部。
pub struct ProgressiveRenderer {
    fmt: OutFormat,
    lead_in_ms: u32,
    loud: Loudness,
    rs: Option<StreamResampler>,
    /// 滑动窗口内（门限内的）均方值；`None` = 还没遇到非静音样本。
    gain_ms: Option<f64>,
    /// 上一块末的实际增益（本块从这里渐变过去，允许升也允许降）。
    cur: f32,
    started: bool,
}

impl ProgressiveRenderer {
    pub fn new(fmt: OutFormat, lead_in_ms: u32, loud: Loudness) -> Self {
        Self {
            fmt,
            lead_in_ms,
            loud,
            rs: None,
            gain_ms: None,
            cur: 1.0,
            started: false,
        }
    }

    /// 渲染一块；返回可以立刻播放的交错样本（重采样器有少量滞留，尾部在 `finish`/末块时补齐）。
    pub fn push(&mut self, c: &TtsChunk) -> Vec<f32> {
        let mut mono: Vec<f32> = Vec::new();
        if self
            .rs
            .as_ref()
            .is_none_or(|r| r.in_rate() != c.sample_rate)
        {
            if let Some(mut old) = self.rs.take() {
                old.finish(&mut mono);
            }
            self.rs = StreamResampler::new(c.sample_rate, self.fmt.sample_rate, 20).ok();
        }
        if let Some(r) = self.rs.as_mut() {
            r.process(&c.samples, &mut mono);
        }
        if c.is_last {
            if let Some(r) = self.rs.as_mut() {
                r.finish(&mut mono);
            }
        }
        self.shape(mono)
    }

    /// 冲刷重采样器尾部（块流在没有 `is_last` 的情况下结束时用）。
    pub fn finish(&mut self) -> Vec<f32> {
        let mut mono = Vec::new();
        if let Some(r) = self.rs.as_mut() {
            r.finish(&mut mono);
        }
        self.shape(mono)
    }

    fn shape(&mut self, mut mono: Vec<f32>) -> Vec<f32> {
        if mono.is_empty() {
            return Vec::new();
        }
        let first = !self.started;
        // T-08：增益跟着滑动窗口走（指数平滑，时间常数 GAIN_WINDOW_MS），而不是首块一次定死。
        if let Some(block) = gated_mean_square(&mono) {
            let block_ms = mono.len() as f32 * 1000.0 / self.fmt.sample_rate.max(1) as f32;
            let a = f64::from(block_ms / (GAIN_WINDOW_MS + block_ms));
            self.gain_ms = Some(match self.gain_ms {
                Some(prev) => prev + a * (block - prev),
                None => block,
            });
        }
        let want = self
            .gain_ms
            .map_or(1.0, |ms| gain_from_mean_square(ms, self.loud));
        let limit = db_to_lin(self.loud.peak_limit_dbfs.min(0.0));
        let peak = mono.iter().fold(0.0_f32, |m, s| m.max(s.abs()));
        let mut g_end = want;
        if peak * want > limit {
            g_end = limit / peak;
        }
        let g_start = if first { g_end } else { self.cur };
        // 增益在块首 10 ms 内线性渐变到本块增益（避免台阶），之后恒定；最后再夹一次限幅线兜底
        // （渐变窗内理论上仍可能略超，夹限只发生在“后块比首块响得多”的罕见情形）。
        let ramp = ((self.fmt.sample_rate / 100) as usize).clamp(1, mono.len());
        for (i, s) in mono.iter_mut().enumerate() {
            let g = if i < ramp {
                g_start + (g_end - g_start) * ((i as f32 + 1.0) / ramp as f32)
            } else {
                g_end
            };
            *s = (*s * g).clamp(-limit, limit);
        }
        self.cur = g_end;
        self.started = true;
        let out = if first {
            ptt_core::ptt_ux::squelch::prepare_utterance(
                &mono,
                self.fmt.sample_rate,
                self.lead_in_ms,
                mono.len() as u64,
            )
        } else {
            mono
        };
        mono_to_interleaved(&out, self.fmt.channels)
    }
}

/// 把一整句的块一次喂给 [`ProgressiveRenderer`]，返回与流水线逐块播放**逐样本相同**的整句渲染（重播/测试对照用）。
pub fn render_progressive(
    chunks: &[TtsChunk],
    fmt: OutFormat,
    lead_in_ms: u32,
    loud: Loudness,
) -> Vec<f32> {
    let mut r = ProgressiveRenderer::new(fmt, lead_in_ms, loud);
    let mut out = Vec::new();
    for c in chunks {
        out.extend(r.push(c));
    }
    out.extend(r.finish());
    out
}

/// 对交错块尾部做线性淡出（打断/块边界收尾，spec: 20ms 淡出）。
pub fn fade_out(block: &mut [f32]) {
    let n = block.len().max(1) as f32;
    for (i, s) in block.iter_mut().enumerate() {
        *s *= 1.0 - (i as f32 + 1.0) / n;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(freq: f32, rate: u32, n: usize, amp: f32) -> Vec<f32> {
        (0..n)
            .map(|i| amp * (2.0 * std::f32::consts::PI * freq * i as f32 / rate as f32).sin())
            .collect()
    }

    fn fmt24() -> OutFormat {
        OutFormat {
            sample_rate: 24_000,
            channels: 1,
        }
    }

    fn chunks_of(x: &[f32], rate: u32, parts: usize) -> Vec<TtsChunk> {
        let step = x.len().div_ceil(parts);
        let n = x.chunks(step).count();
        x.chunks(step)
            .enumerate()
            .map(|(i, c)| TtsChunk {
                samples: c.to_vec(),
                sample_rate: rate,
                is_last: i + 1 == n,
            })
            .collect()
    }

    /// 流水线逐块渲染 = 整句渲染（匀幅正弦：首块 RMS 等于整句 RMS）：长度一致、样本几乎逐点相等，块边界无台阶。
    #[test]
    fn progressive_matches_one_shot_for_steady_tone() {
        let x = sine(300.0, 16_000, 16_000 * 2, 0.2);
        let chunks = chunks_of(&x, 16_000, 4);
        let one = render_for_sink_with(&chunks, fmt24(), 0, Loudness::default());
        let mut r = ProgressiveRenderer::new(fmt24(), 0, Loudness::default());
        let mut got = Vec::new();
        for c in &chunks {
            got.extend(r.push(c));
        }
        got.extend(r.finish());
        assert_eq!(got.len(), one.len());
        let worst = got
            .iter()
            .zip(&one)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0_f32, f32::max);
        assert!(worst < 2e-3, "worst diff {worst}");
    }

    /// 后面的块更响：增益跟着滑动窗口下降、渐变，峰值不超限幅线，且相邻样本无台阶（T-08 后的新口径）。
    #[test]
    fn progressive_gain_follows_the_window_without_steps_at_boundaries() {
        let mut x = sine(200.0, 24_000, 24_000, 0.1);
        x.extend(sine(200.0, 24_000, 24_000, 0.9));
        let chunks = chunks_of(&x, 24_000, 2);
        let l = Loudness::default();
        let mut r = ProgressiveRenderer::new(fmt24(), 0, l);
        let mut got = Vec::new();
        for c in &chunks {
            got.extend(r.push(c));
        }
        got.extend(r.finish());
        let limit = db_to_lin(l.peak_limit_dbfs);
        assert!(got.iter().all(|s| s.abs() <= limit + 1e-4));
        // 200 Hz@24k 的正常相邻差 ≤ 2π·200/24000·幅度 ≈ 0.052·幅度；台阶会远大于此。
        let max_step = got
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0_f32, f32::max);
        assert!(max_step < 0.1, "step {max_step}");
    }

    /// T-08：句子后半段变轻时增益要**升**回来（旧实现按首块定死后半句一直偏小）。
    #[test]
    fn progressive_gain_rises_when_later_blocks_are_quieter() {
        let mut x = sine(200.0, 24_000, 24_000, 0.9);
        x.extend(sine(200.0, 24_000, 24_000, 0.05));
        // 20 块 × 100ms：后半句 1s 足够让 300ms 时间常数的窗口收敛。
        let chunks = chunks_of(&x, 24_000, 20);
        let mut r = ProgressiveRenderer::new(fmt24(), 0, Loudness::default());
        let mut got = Vec::new();
        for c in &chunks {
            got.extend(r.push(c));
        }
        got.extend(r.finish());
        // 末尾 300ms 的 RMS：旧（首块定死）口径 ≈ 0.05/√2 × gain(0.9 幅正弦) ≈ 0.0055；
        // 滑动窗口把增益从 0.11 抬到 ≈0.5–0.6，输出 RMS 应 ≥ 0.015。
        let tail = rms(&got[got.len().saturating_sub(7_200)..]);
        assert!(tail > 0.015, "后半句仍被压得太小：rms {tail}");
        // 渐变仍然连续：相邻样本无台阶。
        let max_step = got
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0_f32, f32::max);
        assert!(max_step < 0.1, "step {max_step}");
    }

    /// 前导噪声与淡入只出现在首块前。
    #[test]
    fn progressive_lead_in_only_on_first_chunk() {
        let x = sine(300.0, 24_000, 24_000, 0.2);
        let chunks = chunks_of(&x, 24_000, 2);
        let mut r = ProgressiveRenderer::new(fmt24(), 200, Loudness::default());
        let a = r.push(&chunks[0]);
        let b = r.push(&chunks[1]);
        assert!(a.len() >= 24_000 * 200 / 1000);
        assert!(b.len() <= chunks[1].samples.len() + 1);
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    /// 单频能量（Goertzel）幅度，归一到正弦幅度。
    fn tone_amp(x: &[f32], freq: f32, rate: u32) -> f32 {
        let (mut re, mut im) = (0.0_f64, 0.0_f64);
        for (i, v) in x.iter().enumerate() {
            let ph = 2.0 * std::f64::consts::PI * f64::from(freq) * i as f64 / f64::from(rate);
            re += f64::from(*v) * ph.cos();
            im += f64::from(*v) * ph.sin();
        }
        (2.0 * (re * re + im * im).sqrt() / x.len() as f64) as f32
    }

    fn stream(input: &[f32], from: u32, to: u32, block: usize) -> Vec<f32> {
        let mut r = StreamResampler::new(from, to, 20).unwrap();
        let mut out = Vec::new();
        for c in input.chunks(block) {
            r.process(c, &mut out);
            r.process(&[], &mut out); // 空块不得扰动状态
        }
        r.finish(&mut out);
        out
    }

    #[test]
    fn resample_length_and_identity() {
        let x: Vec<f32> = (0..2400).map(|i| (i as f32 * 0.01).sin()).collect();
        assert_eq!(resample(&x, 24_000, 48_000).len(), 4800);
        assert_eq!(resample(&x, 48_000, 16_000).len(), 800);
        assert_eq!(resample(&x, 24_000, 24_000), x);
        assert!(resample(&[], 1, 2).is_empty());
        assert!(resample(&x, 0, 16_000).is_empty());
        assert!(StreamResampler::new(0, 16_000, 20).is_err());
    }

    #[test]
    fn downsample_filters_alias_and_keeps_passband() {
        // 10kHz 高于 16k 的奈奎斯特(8k)：无抗混叠会折叠成 6kHz 伪频；有低通应被压到 < -60dBFS。
        let x = sine(10_000.0, 48_000, 48_000, 0.8);
        let y = resample(&x, 48_000, 16_000);
        let steady = &y[200..y.len() - 200];
        assert!(rms(steady) < 8e-4, "10kHz 应被滤掉，rms={}", rms(steady));
        assert!(
            tone_amp(steady, 6_000.0, 16_000) < 8e-4,
            "不得出现 6kHz 混叠伪频"
        );
        // 通带：1kHz 几乎无损（±0.2dB 内），频率不漂。
        let x = sine(1_000.0, 48_000, 48_000, 0.8);
        let y = resample(&x, 48_000, 16_000);
        let steady = &y[200..y.len() - 200];
        let amp = tone_amp(steady, 1_000.0, 16_000);
        assert!((amp - 0.8).abs() < 0.02, "1kHz 幅度={amp}");
    }

    #[test]
    fn upsample_24k_to_48k_and_44k1_keep_tone() {
        for to in [48_000_u32, 44_100] {
            let x = sine(1_000.0, 24_000, 24_000, 0.5);
            let y = resample(&x, 24_000, to);
            assert_eq!(y.len(), to as usize);
            let amp = tone_amp(&y[300..y.len() - 300], 1_000.0, to);
            assert!((amp - 0.5).abs() < 0.02, "to={to} amp={amp}");
        }
    }

    #[test]
    fn streaming_chunks_equal_one_shot() {
        let x: Vec<f32> = (0..48_000)
            .map(|i| ((i * 7919) % 2001) as f32 / 2001.0 - 0.5)
            .collect();
        for (from, to) in [
            (48_000, 16_000),
            (44_100, 16_000),
            (24_000, 48_000),
            (24_000, 44_100),
        ] {
            let whole = resample(&x, from, to);
            for block in [1_usize, 7, 160, 441, 960, 1023, 5000] {
                let parts = stream(&x, from, to, block);
                assert_eq!(whole.len(), parts.len(), "{from}->{to} block={block}");
                let max_diff = whole
                    .iter()
                    .zip(&parts)
                    .map(|(a, b)| (a - b).abs())
                    .fold(0.0_f32, f32::max);
                assert!(
                    max_diff < 1e-5,
                    "{from}->{to} block={block} diff={max_diff}"
                );
            }
        }
    }

    #[test]
    fn frame_boundaries_have_no_jump() {
        // 连续 440Hz 正弦逐 10ms 帧(441/480)喂入；16k 输出的相邻样本差应不超过正弦本身的最大斜率（0.9*2π*440/16k≈0.156）。
        for (from, frame) in [(44_100_u32, 441_usize), (48_000, 480)] {
            let x = sine(440.0, from, from as usize * 2, 0.9);
            let y = stream(&x, from, 16_000, frame);
            let max_step = y[100..y.len() - 100] // 去掉首尾起止瞬态
                .windows(2)
                .map(|w| (w[1] - w[0]).abs())
                .fold(0.0_f32, f32::max);
            assert!(max_step < 0.17, "from={from} max_step={max_step}");
        }
    }

    #[test]
    fn output_length_does_not_drift() {
        // 441 帧@44.1k 喂 100 次（1s）×10：总输出长度必须恰为 round(n*16000/44100)，且流中滞留量有界。
        let mut r = StreamResampler::new(44_100, 16_000, 20).unwrap();
        let (mut out, mut fed) = (Vec::new(), 0_u64);
        let frame = vec![0.1_f32; 441];
        for _ in 0..1000 {
            r.process(&frame, &mut out);
            fed += 441;
            let ideal = (fed * 16_000 / 44_100) as i64;
            let lag = ideal - out.len() as i64;
            assert!(
                (0..=1000).contains(&lag),
                "滞留应有界（<一块+延迟），lag={lag}"
            );
        }
        r.finish(&mut out);
        assert_eq!(out.len() as u64, (fed * 16_000 + 22_050) / 44_100);
        // finish 后自动 reset：再来一段，行为与新建一致。
        let again = {
            let mut o = Vec::new();
            r.process(&frame, &mut o);
            r.finish(&mut o);
            o
        };
        assert_eq!(again.len(), 160);
    }

    #[test]
    fn impulse_is_time_aligned() {
        // 起始延迟已裁掉：48k 第 4800 帧的脉冲应出现在 16k 第 1600 帧附近（±2）。
        let mut x = vec![0.0_f32; 9600];
        x[4800] = 1.0;
        let y = resample(&x, 48_000, 16_000);
        let peak = y
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
            .map(|(i, _)| i)
            .unwrap_or(0);
        assert!((1598..=1602).contains(&peak), "peak={peak}");
    }

    #[test]
    fn render_changes_rate_midstream_and_empty_chunks() {
        let mk = |n, sr, last| TtsChunk {
            samples: vec![0.3; n],
            sample_rate: sr,
            is_last: last,
        };
        let fmt = OutFormat {
            sample_rate: 48_000,
            channels: 1,
        };
        let out = render_for_sink(
            &[
                mk(1200, 24_000, false),
                mk(0, 24_000, false),
                mk(480, 16_000, true),
            ],
            fmt,
            0,
        );
        assert_eq!(out.len(), 2400 + 1440);
        assert!(render_for_sink(&[], fmt, 0).is_empty());
    }

    #[test]
    fn downmix_and_interleave_roundtrip() {
        let st = [1.0, 0.0, 0.5, 0.5];
        assert_eq!(downmix_mono(&st, 2), vec![0.5, 0.5]);
        assert_eq!(
            mono_to_interleaved(&[0.5, 0.25], 2),
            vec![0.5, 0.5, 0.25, 0.25]
        );
    }

    #[test]
    fn render_adds_lead_in_and_limits_peak() {
        let chunk = TtsChunk {
            samples: vec![1.0; 2400],
            sample_rate: 24_000,
            is_last: true,
        };
        let fmt = OutFormat {
            sample_rate: 48_000,
            channels: 2,
        };
        let out = render_for_sink(&[chunk], fmt, 200);
        // 200ms 前导 = 9600 帧；2400@24k → 4800 帧；双声道
        assert_eq!(out.len(), (9600 + 4800) * 2);
        // 前导不是全 0：舒适噪声（约 -70dBFS，峰值 <0.002），语音起点淡入。
        assert!(out[..9600 * 2].iter().any(|s| *s != 0.0));
        assert!(out[..9600 * 2].iter().all(|s| s.abs() < 0.002));
        assert!(out[9600 * 2].abs() < 1e-3, "语音首帧从 0 淡入");
        assert!(out.iter().all(|s| s.abs() <= PEAK_LIMIT + 1e-6));
    }

    fn rms_db(v: &[f32]) -> f32 {
        let a: f64 = v.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>() / v.len() as f64;
        10.0 * (a.max(1e-12).log10() as f32)
    }

    #[test]
    fn quiet_sentence_is_raised_to_target_rms() {
        // 方波 ±0.05 的 RMS = -26 dBFS → 抬到约 -20。
        let mut v: Vec<f32> = (0..4800)
            .map(|i| if i % 2 == 0 { 0.05 } else { -0.05 })
            .collect();
        normalize_loudness(&mut v, Loudness::default());
        assert!((rms_db(&v) + 20.0).abs() < 0.2, "got {}", rms_db(&v));
    }

    #[test]
    fn gain_is_clamped_to_12db_and_silence_untouched() {
        // 原 RMS -50 dBFS（刚过门限）：想抬 30dB，只给 12dB。
        let mut v: Vec<f32> = (0..4800)
            .map(|i| if i % 2 == 0 { 0.004 } else { -0.004 })
            .collect();
        let before = rms_db(&v);
        normalize_loudness(&mut v, Loudness::default());
        assert!((rms_db(&v) - before - 12.0).abs() < 0.2);
        let mut z = vec![0.0_f32; 100];
        normalize_loudness(&mut z, Loudness::default());
        assert!(z.iter().all(|s| *s == 0.0));
    }

    #[test]
    fn loud_sentence_is_lowered_then_peak_limited() {
        // 满幅方波 RMS 0 dBFS → 压 12dB 到 -12，峰值 0.25 之内；尖峰句最终不超 -1 dBFS。
        let mut v = vec![0.9_f32; 4800];
        normalize_loudness(&mut v, Loudness::default());
        assert!(rms_db(&v) < -11.0);
        let mut spiky = vec![0.01_f32; 4800];
        spiky[100] = 1.0;
        normalize_loudness(&mut spiky, Loudness::default());
        assert!(spiky.iter().all(|s| s.abs() <= PEAK_LIMIT + 1e-6));
    }

    #[test]
    fn fade_reaches_zero() {
        let mut b = vec![1.0; 10];
        fade_out(&mut b);
        assert!(b[9].abs() < 1e-6 && b[0] < 1.0);
    }
}
