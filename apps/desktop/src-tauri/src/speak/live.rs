//! 连续（live）发言的句子切分：麦克风 16kHz 单声道 → VAD 停顿切句。
//!
//! 状态机侧（`Trigger::Live`、`Event::LiveStart/LiveStop/VadSentenceEnd`，spec state-machine「live 模式」）早已完成；
//! 这里只提供 actor 需要的最小抽象 [`SentenceCutter`]，真实实现是 `ptt_audio::Segmenter`（Silero/TEN 由 sherpa-onnx 的
//! `VadEngine` 提供），测试用 [`EnergyCutter`]（按能量与停顿切）。
//!
//! 半双工：live 是“一直开着麦”，外放时译音会被自己的麦收进去再翻译。所以 live 强制回声门控的麦克风路径：
//! 播放期及冷却内麦克风样本被置零后再喂给切句器（保持时间轴连续），即“我说的译音播放期间不听我这边”，见 [`live_gate_cfg`]。

use ptt_audio::{Segmenter, VadEngine};

use super::gate::GateCfg;

/// 把连续的 16kHz 单声道样本切成句子。
pub trait SentenceCutter: Send {
    /// 送入任意长度样本，返回本次完成的整句（可能 0 或多句）。
    fn push(&mut self, samples: &[f32]) -> Vec<Vec<f32>>;
    /// 流结束（停止 live / 取消）：输出进行中的半句（可能为空）。
    fn flush(&mut self) -> Vec<Vec<f32>>;
    /// VAD 参数热更新（`listen.vad.*`）；默认无操作（能量切句器等不用）。
    fn reconfigure(&mut self, _vad: &ptt_audio::VadConfig) {}

    // ───────── 增量识别用的停顿切点（按住说话，spec/audio-pipeline/01 §2f）─────────
    // 与上面的“切句”是两套状态（互不影响）：切句把语音抠出来；这里只给**首尾相接**的样本区间，不丢样本。

    /// 送入按住期间新录到的样本（16kHz 单声道），返回新切出的区间（绝对样本位置，自上次 `pause_reset` 起算）。
    /// 默认不支持（返回空）；VAD 不可用/出错时也返回空（增量静默关闭，整句识别照常）。
    fn pause_push(&mut self, _samples: &[f32]) -> Vec<std::ops::Range<usize>> {
        Vec::new()
    }
    /// 已切出的区间终点 = 尾段起点。
    fn pause_committed(&self) -> usize {
        0
    }
    /// 新一次录音开始：清空切点状态。
    fn pause_reset(&mut self) {}
}

/// `ptt_audio::Segmenter` 适配。VAD 推理失败时丢弃本次输入（不 panic、不上报文本）。
pub struct VadCutter<E: VadEngine + Send>(pub Segmenter<E>);

impl<E: VadEngine + Send> SentenceCutter for VadCutter<E> {
    fn push(&mut self, samples: &[f32]) -> Vec<Vec<f32>> {
        self.0
            .push(samples)
            .map(|v| v.into_iter().map(|s| s.samples).collect())
            .unwrap_or_default()
    }
    fn flush(&mut self) -> Vec<Vec<f32>> {
        self.0.flush().into_iter().map(|s| s.samples).collect()
    }
}

/// 能量切句（测试/无模型时的兜底）：峰值超过 `threshold` 为有声；有声后连续 `silence_ms` 无声则出句；
/// 短于 `min_ms` 的有声段丢弃。仅按 16kHz 计时。
pub struct EnergyCutter {
    threshold: f32,
    silence: usize,
    min_len: usize,
    buf: Vec<f32>,
    voiced: usize,
    quiet_run: usize,
}

impl EnergyCutter {
    pub fn new(threshold: f32, silence_ms: u32, min_ms: u32) -> Self {
        Self {
            threshold,
            silence: (silence_ms as usize) * 16,
            min_len: (min_ms as usize) * 16,
            buf: Vec::new(),
            voiced: 0,
            quiet_run: 0,
        }
    }

    fn take(&mut self) -> Option<Vec<f32>> {
        let ok = self.voiced >= self.min_len;
        self.voiced = 0;
        self.quiet_run = 0;
        let b = std::mem::take(&mut self.buf);
        ok.then_some(b)
    }
}

impl SentenceCutter for EnergyCutter {
    fn push(&mut self, samples: &[f32]) -> Vec<Vec<f32>> {
        let mut out = Vec::new();
        // 逐 10ms 窗判决。
        for w in samples.chunks(160) {
            let loud = w.iter().any(|s| s.abs() > self.threshold);
            if loud {
                self.voiced += w.len();
                self.quiet_run = 0;
                self.buf.extend_from_slice(w);
            } else if self.voiced > 0 {
                self.quiet_run += w.len();
                self.buf.extend_from_slice(w);
                if self.quiet_run >= self.silence {
                    if let Some(s) = self.take() {
                        out.push(s);
                    }
                }
            }
        }
        out
    }

    fn flush(&mut self) -> Vec<Vec<f32>> {
        self.take().into_iter().collect()
    }
}

/// live 的回声门控配置：强制麦克风路径门控（半双工），冷却取调用方给的值（至少 100ms，避免尾音被当成下一句）。
pub fn live_gate_cfg(base: GateCfg) -> GateCfg {
    GateCfg {
        mute_mic: true,
        mic_cooldown_ms: base.mic_cooldown_ms.max(100),
        ..base
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn tone(ms: usize) -> Vec<f32> {
        vec![0.3; ms * 16]
    }
    fn quiet(ms: usize) -> Vec<f32> {
        vec![0.0; ms * 16]
    }

    #[test]
    fn energy_cutter_splits_on_pause_and_drops_blips() {
        let mut c = EnergyCutter::new(0.05, 400, 200);
        let mut got = Vec::new();
        for part in [
            tone(600),
            quiet(500),
            tone(50),
            quiet(500),
            tone(800),
            quiet(450),
        ] {
            got.extend(c.push(&part));
        }
        assert_eq!(got.len(), 2, "50ms 的杂音被丢弃，两句各自成段");
        assert!(got[0].len() >= 600 * 16 && got[1].len() >= 800 * 16);
        assert!(c.flush().is_empty());
    }

    #[test]
    fn flush_returns_partial_sentence_once() {
        let mut c = EnergyCutter::new(0.05, 400, 200);
        assert!(c.push(&tone(700)).is_empty());
        assert_eq!(c.flush().len(), 1);
        assert!(c.flush().is_empty());
    }

    #[test]
    fn live_forces_mic_half_duplex() {
        let g = live_gate_cfg(GateCfg {
            mute_mic: false,
            mic_cooldown_ms: 20,
            ..GateCfg::default()
        });
        assert!(g.mute_mic);
        assert_eq!(g.mic_cooldown_ms, 100);
    }
}
