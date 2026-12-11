//! 虚拟麦静噪底与每句前导（T-0032 ⑦，audio-pipeline §13 / 功能设计 §10）。
//!
//! 会议软件的噪声门/自动静音会在“全 0”后吞掉下一句的首字。做法：
//! 1. **输出流常开**：没话说时也持续写 `audio.gate_floor_dbfs`（默认 -80dBFS）的微噪，流不断、噪声门不反复开合；
//! 2. **每句前导** `audio.lead_in_ms`（默认 200ms）：前导期写舒适噪声（比静噪底高，足以让噪声门提前打开），
//!    语音本体前 `FADE_IN_MS`（50ms）线性淡入，避免起音爆音。
//!
//! 噪声源是确定性伪随机（xorshift，种子注入），测试可复现；不依赖任何随机数 crate。
//! 舒适噪声电平 `COMFORT_DBFS=-70` 是自拟初值，需真机用 Zoom/Teams/Meet 实测首字不丢后回填。

/// 舒适噪声电平（RMS，dBFS）：自拟初值，待会议软件实测。
pub const COMFORT_DBFS: f32 = -70.0;
/// 语音起音淡入时长（ms）。
pub const FADE_IN_MS: u32 = 50;

/// dBFS（RMS）→ 线性幅度。
pub fn dbfs_to_amp(dbfs: f32) -> f32 {
    10.0_f32.powf(dbfs / 20.0)
}

/// 确定性白噪声源，RMS 等于目标 dBFS。
#[derive(Debug, Clone)]
pub struct NoiseSource {
    state: u64,
    /// 均匀分布的峰值幅度（= RMS × √3）。
    peak: f32,
}

impl NoiseSource {
    pub fn new(seed: u64, rms_dbfs: f32) -> Self {
        Self {
            // xorshift 状态不得为 0。
            state: (seed ^ 0x9E37_79B9_7F4A_7C15) | 1,
            peak: dbfs_to_amp(rms_dbfs) * 3.0_f32.sqrt(),
        }
    }

    /// 下一个样本，范围 [-peak, peak]。
    pub fn next_sample(&mut self) -> f32 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        // 取高 24 位映射到 [-1, 1)。
        let u = (x >> 40) as f32 / 8_388_608.0 - 1.0;
        u * self.peak
    }

    pub fn fill(&mut self, buf: &mut [f32]) {
        buf.iter_mut().for_each(|s| *s = self.next_sample());
    }
}

/// 静噪底一个块（交错，声道间相同），供“输出流常开”的写线程在空闲时持续写入。
pub fn idle_block(src: &mut NoiseSource, frames: usize, channels: u16) -> Vec<f32> {
    let ch = usize::from(channels.max(1));
    let mut out = Vec::with_capacity(frames * ch);
    for _ in 0..frames {
        let v = src.next_sample();
        out.extend(std::iter::repeat_n(v, ch));
    }
    out
}

fn ms_to_frames(sample_rate: u32, ms: u32) -> usize {
    (u64::from(sample_rate) * u64::from(ms) / 1000) as usize
}

/// 单声道的一句输出：`lead_in_ms` 舒适噪声 + 语音（前 `FADE_IN_MS` 线性淡入）。
/// 总长恒为 `lead_in_ms` 对应帧数 + `speech.len()`。
pub fn prepare_utterance(speech: &[f32], sample_rate: u32, lead_in_ms: u32, seed: u64) -> Vec<f32> {
    let lead = ms_to_frames(sample_rate, lead_in_ms);
    let mut noise = NoiseSource::new(seed, COMFORT_DBFS);
    let mut out = Vec::with_capacity(lead + speech.len());
    out.extend((0..lead).map(|_| noise.next_sample()));
    let fade = ms_to_frames(sample_rate, FADE_IN_MS).max(1);
    out.extend(speech.iter().enumerate().map(|(i, s)| {
        if i < fade {
            s * (i as f32 / fade as f32)
        } else {
            *s
        }
    }));
    out
}
