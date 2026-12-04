//! 按住期间的停顿切点（发言增量识别，spec/audio-pipeline/01 §2f）。
//!
//! 与 [`crate::Segmenter`]（把语音段**抠出来**、丢掉段间静音）不同：这里只回答“在已录到的样本里，哪里可以安全地切一刀”，
//! 返回**连续、首尾相接**的样本区间——区间并起来恰好覆盖整段录音，一个样本都不丢（识别前处理 `speech_span` 照常裁每段首尾静音）。
//! 这样增量识别的覆盖面与整句识别完全一致，只是被切成几段提前送识别。
//!
//! 切点规则（偏保守，宁可少切）：一段里已累计有声 ≥ `min_chunk_s`，随后出现连续无声 ≥ `pause_s`，就在
//! “最后一个有声帧之后 `tail_keep_s`”处切（后一段从那里起，仍有 `pause_s - tail_keep_s` 的前导静音，足够盖住下一段首字的前导余量）。

use std::ops::Range;

use crate::{SmoothedVad, VadEngine, VadError};

/// 切点参数（秒）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PauseCfg {
    /// 连续无声多久才算“可以切”（比旁听的 `min_silence_s=0.4` 长：切在句子之间而不是词之间）。
    pub pause_s: f32,
    /// 一段里至少累计这么久的有声才值得单独送识别（太短的片段上下文不足，识别更容易出错）。
    pub min_chunk_s: f32,
    /// 切点放在最后一个有声帧之后多久（给尾音/呼气留余量）。
    pub tail_keep_s: f32,
}

impl Default for PauseCfg {
    fn default() -> Self {
        Self {
            pause_s: 0.7,
            min_chunk_s: 2.0,
            tail_keep_s: 0.3,
        }
    }
}

/// 流式停顿切分器（输入 16kHz 单声道，样本位置以“自上次 `reset` 起累计喂入的样本数”计）。
pub struct PauseSplitter<E: VadEngine> {
    vad: SmoothedVad<E>,
    cfg: PauseCfg,
    rate: usize,
    frame: usize,
    /// 不足一帧的余量。
    rest: Vec<f32>,
    /// 已处理（整帧）样本数。
    pos: usize,
    /// 已切出的区间终点（下一段起点）。
    committed: usize,
    /// 当前段累计有声帧数。
    voiced: usize,
    /// 最后一个有声帧的结束位置（None = 当前段还没出现有声）。
    last_voice_end: Option<usize>,
}

impl<E: VadEngine> PauseSplitter<E> {
    pub fn new(vad: SmoothedVad<E>, sample_rate: u32, cfg: PauseCfg) -> Self {
        let frame = vad.frame_len().max(1);
        Self {
            vad,
            cfg,
            rate: sample_rate as usize,
            frame,
            rest: Vec::new(),
            pos: 0,
            committed: 0,
            voiced: 0,
            last_voice_end: None,
        }
    }

    /// 从头开始（新的一次录音）。
    pub fn reset(&mut self) {
        self.vad.reset();
        self.rest.clear();
        self.pos = 0;
        self.committed = 0;
        self.voiced = 0;
        self.last_voice_end = None;
    }

    /// 已切出的区间终点 = 尾段（还没送识别的那一段）的起点。
    pub fn committed(&self) -> usize {
        self.committed
    }

    /// 喂入新样本，返回本次新切出的区间（绝对样本位置，首尾相接，起点 = 上一个区间的终点）。
    /// VAD 出错 → 返回错误，调用方应放弃增量（整句识别照常可用）。
    pub fn push(&mut self, samples: &[f32]) -> Result<Vec<Range<usize>>, VadError> {
        let mut out = Vec::new();
        self.rest.extend_from_slice(samples);
        let min_voiced =
            ((self.cfg.min_chunk_s * self.rate as f32) / self.frame as f32).ceil() as usize;
        let pause = (self.cfg.pause_s * self.rate as f32) as usize;
        let keep = (self.cfg.tail_keep_s * self.rate as f32) as usize;
        let mut off = 0;
        while self.rest.len() - off >= self.frame {
            let (_, active) = self.vad.step(&self.rest[off..off + self.frame])?;
            off += self.frame;
            self.pos += self.frame;
            if active {
                self.voiced += 1;
                self.last_voice_end = Some(self.pos);
            } else if let Some(end) = self.last_voice_end {
                if self.voiced >= min_voiced && self.pos - end >= pause {
                    let cut = (end + keep).min(self.pos);
                    out.push(self.committed..cut);
                    self.committed = cut;
                    self.voiced = 0;
                    self.last_voice_end = None;
                }
            }
        }
        self.rest.drain(..off);
        Ok(out)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::VadConfig;

    /// 能量 VAD：整帧峰值 > 0.05 为语音；帧长 160（10ms）。
    struct Energy;
    impl VadEngine for Energy {
        fn frame_len(&self) -> usize {
            160
        }
        fn probability(&mut self, f: &[f32]) -> Result<f32, VadError> {
            Ok(if f.iter().any(|s| s.abs() > 0.05) {
                1.0
            } else {
                0.0
            })
        }
    }

    fn splitter() -> PauseSplitter<Energy> {
        let cfg = VadConfig {
            smooth_frames: 1,
            ..VadConfig::default()
        };
        PauseSplitter::new(SmoothedVad::new(Energy, &cfg), 16_000, PauseCfg::default())
    }

    fn tone(s: f32) -> Vec<f32> {
        vec![0.3; (s * 16_000.0) as usize]
    }
    fn quiet(s: f32) -> Vec<f32> {
        vec![0.0; (s * 16_000.0) as usize]
    }

    #[test]
    fn cuts_after_a_long_pause_and_ranges_are_contiguous() {
        let mut s = splitter();
        let mut pcm = tone(3.0);
        pcm.extend(quiet(0.9));
        pcm.extend(tone(2.5));
        pcm.extend(quiet(0.8));
        pcm.extend(tone(1.0));
        let mut cuts = Vec::new();
        for c in pcm.chunks(1_600) {
            cuts.extend(s.push(c).unwrap());
        }
        assert_eq!(cuts.len(), 2, "两次长停顿 → 两个已完成区间：{cuts:?}");
        assert_eq!(cuts[0].start, 0);
        assert_eq!(cuts[1].start, cuts[0].end, "首尾相接，不丢样本");
        // 第一刀在“最后有声帧后 0.3s”：3.0s + 0.3s
        assert_eq!(cuts[0].end, (3.3 * 16_000.0) as usize);
        assert_eq!(s.committed(), cuts[1].end);
        assert!(s.committed() < pcm.len(), "尾段（末句）留给松键后识别");
    }

    #[test]
    fn short_pause_or_short_chunk_does_not_cut() {
        let mut s = splitter();
        // 0.5s 停顿 < pause_s：不切
        let mut pcm = tone(3.0);
        pcm.extend(quiet(0.5));
        pcm.extend(tone(2.0));
        assert!(s.push(&pcm).unwrap().is_empty());
        // 有声不足 min_chunk_s（1.0s）后的长停顿：不切（片段太短）
        let mut s = splitter();
        let mut pcm = tone(1.0);
        pcm.extend(quiet(1.5));
        assert!(s.push(&pcm).unwrap().is_empty());
    }

    #[test]
    fn leading_silence_never_triggers_a_cut() {
        let mut s = splitter();
        assert!(s.push(&quiet(3.0)).unwrap().is_empty());
        assert_eq!(s.committed(), 0);
    }

    #[test]
    fn partial_frames_carry_over_and_reset_restarts() {
        let mut s = splitter();
        let mut pcm = tone(3.0);
        pcm.extend(quiet(1.0));
        // 每次 123 个样本（不是帧长整数倍）：结果与整块喂入一致
        let mut cuts = Vec::new();
        for c in pcm.chunks(123) {
            cuts.extend(s.push(c).unwrap());
        }
        let mut whole = splitter();
        assert_eq!(cuts, whole.push(&pcm).unwrap());
        s.reset();
        assert_eq!(s.committed(), 0);
        assert!(s.push(&tone(1.0)).unwrap().is_empty());
    }

    #[test]
    fn vad_error_is_reported_not_swallowed() {
        struct Bad;
        impl VadEngine for Bad {
            fn frame_len(&self) -> usize {
                160
            }
            fn probability(&mut self, _: &[f32]) -> Result<f32, VadError> {
                Err(VadError::Engine("x".into()))
            }
        }
        let mut s = PauseSplitter::new(
            SmoothedVad::new(Bad, &VadConfig::default()),
            16_000,
            PauseCfg::default(),
        );
        assert!(s.push(&tone(0.1)).is_err());
    }
}
