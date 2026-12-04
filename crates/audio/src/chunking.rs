//! 30–40s 停顿分块：长音频（回放/补识别）在最长静音处切块，避免模型输入过长。
//!
//! 层次说明：本模块属“识别分块”层（离线回放/补识别，T-0005 的 30–40s 停顿分块）；
//! spec/audio-pipeline.md §6 的 `mic_segment_max_s=25` 是“说话链路单段上限”（末 8s 找静音、
//! 否则硬切留 0.3s 重叠），属 VAD 段强切之上的另一层，尚未在此 crate 实现，二者互不替代。
//! `frame_s` 应取自 `Segmenter::frame_s()`，见 [`ChunkPlan::with_frame_s`]。

use std::ops::Range;

/// 分块参数（秒）。
#[derive(Debug, Clone, Copy)]
pub struct ChunkPlan {
    pub min_s: f32,
    pub max_s: f32,
    /// 概率低于该值视为静音帧。
    pub silence_prob: f32,
    pub frame_s: f32,
}

impl ChunkPlan {
    /// 默认分块参数，帧时长取自 VAD（`Segmenter::frame_s()`）。
    pub fn with_frame_s(frame_s: f32) -> Self {
        Self {
            frame_s,
            ..Self::default()
        }
    }
}

impl Default for ChunkPlan {
    fn default() -> Self {
        Self {
            min_s: 30.0,
            max_s: 40.0,
            silence_prob: 0.3,
            frame_s: 0.032,
        }
    }
}

/// 依据逐帧语音概率规划分块，返回帧区间（覆盖全部帧、互不重叠）。
/// 在 `[min_s, max_s]` 内取最长静音段中点；无静音则取概率最低帧；参数异常时退化为整段。
pub fn plan_pause_chunks(probs: &[f32], plan: ChunkPlan) -> Vec<Range<usize>> {
    let n = probs.len();
    if n == 0 {
        return Vec::new();
    }
    let ok = plan.frame_s.is_finite()
        && plan.frame_s > 0.0
        && plan.min_s.is_finite()
        && plan.min_s > 0.0
        && plan.max_s >= plan.min_s;
    if !ok {
        return std::iter::once(0..n).collect();
    }
    let min_f = ((plan.min_s / plan.frame_s) as usize).max(1);
    let max_f = ((plan.max_s / plan.frame_s) as usize).max(min_f);
    let mut out = Vec::new();
    let mut start = 0;
    while n - start > max_f {
        let lo = start + min_f;
        let hi = start + max_f;
        let cut = best_cut(&probs[lo..hi], plan.silence_prob).map_or(hi, |i| lo + i);
        out.push(start..cut);
        start = cut;
    }
    out.push(start..n);
    out
}

fn best_cut(win: &[f32], thr: f32) -> Option<usize> {
    let mut best: Option<(usize, usize)> = None; // (run_start, run_len)
    let mut i = 0;
    while i < win.len() {
        if win[i] < thr {
            let s = i;
            while i < win.len() && win[i] < thr {
                i += 1;
            }
            if best.is_none_or(|(_, l)| i - s > l) {
                best = Some((s, i - s));
            }
        } else {
            i += 1;
        }
    }
    if let Some((s, l)) = best {
        return Some(s + l / 2);
    }
    let mut min_i = None;
    let mut min_p = f32::INFINITY;
    for (i, &p) in win.iter().enumerate() {
        if p < min_p {
            min_p = p;
            min_i = Some(i);
        }
    }
    min_i
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan() -> ChunkPlan {
        ChunkPlan {
            min_s: 3.0,
            max_s: 4.0,
            silence_prob: 0.3,
            frame_s: 0.1,
        }
    }

    #[test]
    fn short_audio_single_chunk() {
        assert_eq!(plan_pause_chunks(&[0.9; 35], plan()).len(), 1);
        assert!(plan_pause_chunks(&[], plan()).is_empty());
    }

    #[test]
    fn cuts_at_longest_silence() {
        let mut p = vec![0.9; 100];
        p[32..34].fill(0.0);
        p[35..39].fill(0.0); // 更长
        let c = plan_pause_chunks(&p, plan());
        assert_eq!(c[0], 0..37);
        assert_eq!(c.last().map(|r| r.end), Some(100));
        for w in c.windows(2) {
            assert_eq!(w[0].end, w[1].start);
        }
    }

    #[test]
    fn no_silence_cuts_at_min_prob_and_bad_params_safe() {
        let mut p = vec![0.9; 50];
        p[36] = 0.5;
        let c = plan_pause_chunks(&p, plan());
        assert_eq!(c[0], 0..36);
        let bad = ChunkPlan {
            frame_s: 0.0,
            ..plan()
        };
        assert_eq!(plan_pause_chunks(&p, bad).len(), 1);
    }
}
