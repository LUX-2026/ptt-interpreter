//! VAD 分段：SmoothedVad（平滑+滞回）+ Segmenter（停顿切分、max_speech 强切、短段丢弃）。
//! 强切规则见 spec/audio-pipeline.md §2；增量分句思路来自 parrots（MIT，R-01）。

use std::collections::VecDeque;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum VadError {
    #[error("VAD 引擎推理失败: {0}")]
    Engine(String),
    #[error("VAD 配置无效: {0}")]
    Config(&'static str),
}

/// 逐帧语音概率引擎（Silero/TEN 等由 sherpa-onnx 后端实现）。
pub trait VadEngine {
    /// 每帧样本数（16kHz mono f32）。
    fn frame_len(&self) -> usize;
    /// 返回该帧语音概率 0..=1。
    fn probability(&mut self, frame: &[f32]) -> Result<f32, VadError>;
    fn reset(&mut self) {}
}

#[derive(Debug, Clone, PartialEq)]
pub struct VadConfig {
    pub sample_rate: u32,
    pub threshold: f32,
    /// 滞回：已在语音中时，低于 `threshold - hysteresis` 才算静音。
    pub hysteresis: f32,
    pub smooth_frames: usize,
    pub min_silence_s: f32,
    /// 句尾宽限（毫秒）：静音达到 `min_silence_s` 后再等这么久才切段；期间重新出现语音则取消切分、同段继续。
    /// 有效句尾 = `min_silence_s + end_grace_ms`（默认 0.4+0.4=0.8s，参照 whisper_streaming 500ms / parrots ≈960ms）。
    /// 0 = 旧行为。
    pub end_grace_ms: u32,
    /// 语音段两侧保留的余量（秒）。起点侧要盖住 VAD 触发滞后（`smooth_frames` + 模型窗口，约 0.2 s），
    /// 否则首字被吃掉：2026-11-07 M1 实测 0.1 s 时中文每句少 1–2 字、首句少半句；0.3 s 后 6 句全对。
    pub speech_pad_s: f32,
    pub max_speech_s: f32,
    pub min_speech_s: f32,
    /// 强切时在 `[max_speech-force_window, max_speech]` 内找概率最低帧。
    pub force_window_s: f32,
}

impl Default for VadConfig {
    fn default() -> Self {
        Self {
            sample_rate: 16_000,
            threshold: 0.5,
            hysteresis: 0.15,
            smooth_frames: 3,
            min_silence_s: 0.4,
            end_grace_ms: 400,
            speech_pad_s: 0.3,
            max_speech_s: 15.0,
            min_speech_s: 0.3,
            force_window_s: 3.0,
        }
    }
}

/// 概率滑动平均 + 滞回判决。
pub struct SmoothedVad<E: VadEngine> {
    engine: E,
    threshold: f32,
    hysteresis: f32,
    n: usize,
    ring: VecDeque<f32>,
    active: bool,
}

impl<E: VadEngine> SmoothedVad<E> {
    pub fn new(engine: E, cfg: &VadConfig) -> Self {
        Self {
            engine,
            threshold: cfg.threshold,
            hysteresis: cfg.hysteresis,
            n: cfg.smooth_frames.max(1),
            ring: VecDeque::new(),
            active: false,
        }
    }

    pub fn frame_len(&self) -> usize {
        self.engine.frame_len()
    }

    /// 返回（平滑概率，是否语音）。非有限概率按 0 处理。
    pub fn step(&mut self, frame: &[f32]) -> Result<(f32, bool), VadError> {
        let raw = self.engine.probability(frame)?;
        let raw = if raw.is_finite() {
            raw.clamp(0.0, 1.0)
        } else {
            0.0
        };
        if self.ring.len() == self.n {
            self.ring.pop_front();
        }
        self.ring.push_back(raw);
        let p = self.ring.iter().sum::<f32>() / self.ring.len() as f32;
        self.active = if self.active {
            p >= self.threshold - self.hysteresis
        } else {
            p >= self.threshold
        };
        Ok((p, self.active))
    }

    pub fn reset(&mut self) {
        self.engine.reset();
        self.ring.clear();
        self.active = false;
    }
}

/// 发言整段识别前裁首尾静音的参数（spec/audio-pipeline/01 §2c）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrimCfg {
    /// 第一个语音帧之前保留的秒数（平滑/滞回有 1–3 帧滞后，余量必须盖住，否则吞首字）。
    pub head_margin_s: f32,
    /// 最后一个语音帧之后保留的秒数。
    pub tail_margin_s: f32,
    /// 首尾合计至少裁掉这么多秒才生效（否则原样返回，省拷贝与误伤风险）。
    pub min_gain_s: f32,
}

impl Default for TrimCfg {
    fn default() -> Self {
        Self {
            head_margin_s: 0.30,
            tail_margin_s: 0.20,
            min_gain_s: 0.30,
        }
    }
}

/// 在 `pcm`（16kHz 单声道）里找“值得保留”的样本区间 `[start, end)`：首个/末个语音帧各带余量。
/// 返回 `Ok(None)` = 不裁（没有语音帧、或能裁的不足 `min_gain_s`）；VAD 出错向上传，调用方应原样送识别。
/// `vad` 会被 `reset`，调用结束后也 `reset`（互不污染）。
pub fn speech_span<E: VadEngine>(
    vad: &mut SmoothedVad<E>,
    pcm: &[f32],
    sample_rate: u32,
    cfg: &TrimCfg,
) -> Result<Option<std::ops::Range<usize>>, VadError> {
    let fl = vad.frame_len().max(1);
    vad.reset();
    let (mut first, mut last) = (None, None);
    for (i, frame) in pcm.chunks_exact(fl).enumerate() {
        let (_, active) = vad.step(frame)?;
        if active {
            first.get_or_insert(i);
            last = Some(i);
        }
    }
    vad.reset();
    let (Some(f), Some(l)) = (first, last) else {
        return Ok(None);
    };
    let sr = sample_rate as f32;
    let head = (cfg.head_margin_s * sr) as usize;
    let tail = (cfg.tail_margin_s * sr) as usize;
    let start = (f * fl).saturating_sub(head);
    // 末帧之后还有不足一帧的尾巴（chunks_exact 丢掉的部分）一律算尾部余量内，不会被裁掉太多。
    let end = ((l + 1) * fl + tail).min(pcm.len());
    let gained = (start + (pcm.len() - end)) as f32 / sr;
    if gained < cfg.min_gain_s || end <= start {
        return Ok(None);
    }
    Ok(Some(start..end))
}

/// 短音频补零：不足 `min_s` 秒的在末尾补零到 `to_s` 秒（SenseVoice 对极短输入偶发空输出）。
pub fn pad_short(pcm: &mut Vec<f32>, sample_rate: u32, min_s: f32, to_s: f32) {
    let sr = sample_rate as f32;
    if (pcm.len() as f32) < min_s * sr {
        pcm.resize((to_s * sr) as usize, 0.0);
    }
}

/// 一个语音段。`start_sample` 为相对流起点的样本偏移。
#[derive(Debug, Clone, PartialEq)]
pub struct Segment {
    pub start_sample: u64,
    pub samples: Vec<f32>,
    /// 因超过 max_speech 被强切产生（该段末尾）。
    pub forced: bool,
}

/// 进行中语音段内最近一次停顿（绝对时间线，秒）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pause {
    pub len_s: f32,
    pub end_s: f32,
    pub mid_s: f32,
}

pub struct Segmenter<E: VadEngine> {
    vad: SmoothedVad<E>,
    cfg: VadConfig,
    fl: usize,
    pad_frames: usize,
    /// 真正切段所需静音帧 = `frames(min_silence_s) + frames(end_grace_ms)`（宽限内语音恢复会清零静音计数，切分自然取消）。
    end_sil_frames: usize,
    /// 「候选停」帧数 = `frames(min_silence_s)`：静音到这一步只表示「可能说完了」，还不能切（卡 20）。
    min_sil_frames: usize,
    max_frames: usize,
    win_frames: usize,
    pending: Vec<f32>,
    /// P2-25：逐帧送 VAD 的复用缓冲（此前每帧 `drain(..fl).collect::<Vec<_>>()` 新分配一块）。
    frame_buf: Vec<f32>,
    /// 前导 pad 的扁平样本队列（按整帧存取；此前每帧 `Vec<f32>` 入队，热路径上一帧一分配）。
    preroll: VecDeque<f32>,
    in_speech: bool,
    /// 当前段是强切后的余段：不足 min_speech 也输出（否则丢失 ≤min_speech 的真实语音）。
    continuation: bool,
    seg: Vec<f32>,
    probs: Vec<f32>,
    lead: usize,
    silence: usize,
    seg_start: u64,
    pos: u64,
}

impl<E: VadEngine> Segmenter<E> {
    pub fn new(engine: E, cfg: VadConfig) -> Result<Self, VadError> {
        let fl = engine.frame_len();
        if fl == 0 || cfg.sample_rate == 0 {
            return Err(VadError::Config("帧长/采样率为 0"));
        }
        let fd = fl as f32 / cfg.sample_rate as f32;
        let frames = |s: f32| (s.max(0.0) / fd).ceil() as usize;
        let max_frames = frames(cfg.max_speech_s).max(4);
        let win_frames = frames(cfg.force_window_s).clamp(1, max_frames / 2);
        let min_sil_frames = frames(cfg.min_silence_s).max(1);
        let end_grace_frames = frames(cfg.end_grace_ms as f32 / 1000.0);
        Ok(Self {
            pad_frames: frames(cfg.speech_pad_s),
            end_sil_frames: min_sil_frames.saturating_add(end_grace_frames),
            min_sil_frames,
            max_frames,
            win_frames,
            vad: SmoothedVad::new(engine, &cfg),
            cfg,
            fl,
            pending: Vec::new(),
            frame_buf: Vec::new(),
            preroll: VecDeque::new(),
            in_speech: false,
            continuation: false,
            seg: Vec::new(),
            probs: Vec::new(),
            lead: 0,
            silence: 0,
            seg_start: 0,
            pos: 0,
        })
    }

    /// 单帧时长（秒），供分块规划等与 VAD 帧联动。
    pub fn frame_s(&self) -> f32 {
        self.fl as f32 / self.cfg.sample_rate as f32
    }

    /// 送入任意长度的样本，返回本次完成的语音段。非有限样本按 0 处理。
    pub fn push(&mut self, samples: &[f32]) -> Result<Vec<Segment>, VadError> {
        self.pending
            .extend(samples.iter().map(|s| if s.is_finite() { *s } else { 0.0 }));
        let mut out = Vec::new();
        while self.pending.len() >= self.fl {
            self.frame_buf.clear();
            self.frame_buf.extend(self.pending.drain(..self.fl));
            self.frame(&mut out)?;
        }
        Ok(out)
    }

    /// 上游丢帧：以 `n` 个静音样本补位，保持时间线连续。
    pub fn push_gap(&mut self, n: usize) -> Result<Vec<Segment>, VadError> {
        self.push(&vec![0.0; n])
    }

    /// 流结束：输出进行中的语音段。
    pub fn flush(&mut self) -> Vec<Segment> {
        let mut out = Vec::new();
        if self.in_speech {
            let total = self.probs.len();
            let speech = total.saturating_sub(self.silence + self.lead);
            let keep = total - self.silence.saturating_sub(self.pad_frames);
            self.emit(keep, speech, false, &mut out);
        }
        self.reset_state();
        out
    }

    fn reset_state(&mut self) {
        self.in_speech = false;
        self.continuation = false;
        self.seg.clear();
        self.probs.clear();
        self.preroll.clear();
        self.pending.clear();
        self.lead = 0;
        self.silence = 0;
        self.vad.reset();
    }

    fn emit(
        &mut self,
        keep_frames: usize,
        speech_frames: usize,
        forced: bool,
        out: &mut Vec<Segment>,
    ) {
        let dur = speech_frames as f32 * self.fl as f32 / self.cfg.sample_rate as f32;
        if dur >= self.cfg.min_speech_s || (self.continuation && speech_frames > 0) {
            let end = (keep_frames * self.fl).min(self.seg.len());
            out.push(Segment {
                start_sample: self.seg_start,
                samples: self.seg[..end].to_vec(),
                forced,
            });
        }
    }

    fn frame(&mut self, out: &mut Vec<Segment>) -> Result<(), VadError> {
        let (p, speech) = self.vad.step(&self.frame_buf)?;
        let frame_start = self.pos;
        self.pos += self.fl as u64;
        if !self.in_speech {
            if speech {
                self.in_speech = true;
                self.continuation = false;
                // `preroll` 是扁平样本队列：整帧入队，所以长度必为 `fl` 的整数倍。
                self.lead = self.preroll.len() / self.fl;
                self.seg_start = frame_start - (self.lead * self.fl) as u64;
                self.seg.clear();
                self.seg.extend(self.preroll.drain(..));
                self.probs = vec![0.0; self.lead];
                self.seg.extend(&self.frame_buf);
                self.probs.push(p);
                self.silence = 0;
            } else {
                if self.pad_frames > 0 {
                    let pad_samples = self.pad_frames * self.fl;
                    if self.preroll.len() == pad_samples {
                        self.preroll.drain(..self.fl);
                    }
                    self.preroll.extend(self.frame_buf.iter().copied());
                }
                return Ok(());
            }
        } else {
            self.seg.extend(&self.frame_buf);
            self.probs.push(p);
            self.silence = if speech { 0 } else { self.silence + 1 };
        }
        let total = self.probs.len();
        if self.silence >= self.end_sil_frames {
            let speech_frames = total - self.silence - self.lead;
            let keep = total - self.silence.saturating_sub(self.pad_frames);
            self.emit(keep, speech_frames, false, out);
            self.in_speech = false;
            self.continuation = false;
            // 尾部静音的最后 pad 帧作为下一段的前导 pad（扁平入队，不再逐帧分配 Vec）。
            let tail = (self.pad_frames * self.fl).min(self.seg.len());
            self.preroll.clear();
            self.preroll
                .extend(self.seg[self.seg.len() - tail..].iter().copied());
            self.seg.clear();
            self.probs.clear();
            self.lead = 0;
            self.silence = 0;
        } else if total >= self.max_frames {
            self.force_cut(out);
        }
        Ok(())
    }

    fn force_cut(&mut self, out: &mut Vec<Segment>) {
        let total = self.probs.len();
        let lo = total - self.win_frames;
        let mut cut = lo;
        for i in lo..total {
            if self.probs[i] < self.probs[cut] {
                cut = i;
            }
        }
        self.cut_at(cut, out);
    }

    /// 当前是否在一段语音中（草稿通道据此决定喂不喂流式识别）。
    pub fn in_speech(&self) -> bool {
        self.in_speech
    }

    /// 候选停（卡 20）：静音已达 `min_silence_s`，但还没到有效端点（`min_silence_s + end_grace_ms`）。
    /// 这只是「这句可能说完了」的信号——不得切段、改行、送识别；期间重新开口则候选作废。
    /// 宽限为 0 时两级合一，恒为 `false`（该帧已是终点）。
    pub fn endpoint_candidate(&self) -> bool {
        self.in_speech && self.silence >= self.min_sil_frames && self.silence < self.end_sil_frames
    }

    /// 再来一帧就把当前段推到硬上限（`max_speech_s`）：上层可在词边界先切（卡 20），
    /// 避免由 `force_cut` 的最小概率帧把词切两半。
    pub fn at_force_limit(&self) -> bool {
        self.in_speech && self.probs.len().saturating_add(1) >= self.max_frames
    }

    /// 进行中语音段的起点（绝对样本序号，含前导 pad）；不在语音中无意义。
    pub fn seg_start_sample(&self) -> u64 {
        self.seg_start
    }

    /// 当前段尾连续静音时长（秒）；不在语音中为 0。
    pub fn trailing_silence_s(&self) -> f32 {
        if !self.in_speech {
            return 0.0;
        }
        self.silence as f32 * self.fl as f32 / self.cfg.sample_rate as f32
    }

    /// 进行中语音段内最近一次停顿（概率低于 `threshold - hysteresis` 的连续帧）。
    /// 时间用绝对时间线（与 `seg_start_sample` 同源）；不在语音中或无停顿返回 `None`。
    pub fn last_pause(&self) -> Option<Pause> {
        if !self.in_speech || self.probs.is_empty() {
            return None;
        }
        let thr = self.cfg.threshold - self.cfg.hysteresis;
        let n = self.probs.len();
        // 先取最后一段连续静音；若段尾不是静音，再往前找最近的静音段。
        let mut run_end = n;
        while run_end > 0 && self.probs[run_end - 1] >= thr {
            run_end -= 1;
        }
        if run_end == 0 {
            return None;
        }
        let mut run_start = run_end;
        while run_start > 0 && self.probs[run_start - 1] < thr {
            run_start -= 1;
        }
        if run_start == run_end {
            return None;
        }
        let sr = self.cfg.sample_rate as f32;
        let fl = self.fl as f32;
        let start = (self.seg_start as f32 + run_start as f32 * fl) / sr;
        let end = (self.seg_start as f32 + run_end as f32 * fl) / sr;
        Some(Pause {
            len_s: end - start,
            end_s: end,
            mid_s: (start + end) / 2.0,
        })
    }

    /// 提前切句（草稿出现句末终止符，`listen.early_split`）：在绝对样本 `abs_sample` 处把进行中的段切成一个 `forced` 段，
    /// 余段按 continuation 继续。不在语音中、切点落在段首 `min_speech_s` 内或段尾之外 → 不切（返回空）。
    pub fn early_cut(&mut self, abs_sample: u64) -> Vec<Segment> {
        let mut out = Vec::new();
        if !self.in_speech || abs_sample < self.seg_start {
            return out;
        }
        let rel = usize::try_from(abs_sample - self.seg_start).unwrap_or(usize::MAX);
        let cut = rel / self.fl;
        let total = self.probs.len();
        let min_frames = (self.cfg.min_speech_s.max(0.0) * self.cfg.sample_rate as f32
            / self.fl as f32)
            .ceil() as usize;
        // 切点之前至少要有 min_speech，之后至少留一帧（否则等同于正常句尾）。
        if cut < self.lead + min_frames || cut + 1 >= total {
            return out;
        }
        self.cut_at(cut, &mut out);
        out
    }

    fn cut_at(&mut self, cut: usize, out: &mut Vec<Segment>) {
        let total = self.probs.len();
        let end = (cut + self.pad_frames + 1).min(total);
        let speech = end.saturating_sub(self.lead);
        self.emit(end, speech, true, out);
        let start = cut.saturating_sub(self.pad_frames).max(1).min(total - 1);
        self.seg.drain(..start * self.fl);
        self.probs.drain(..start);
        self.seg_start += (start * self.fl) as u64;
        self.lead = 0;
        self.continuation = true;
        // 余下帧重新统计末尾静音
        self.silence = self
            .probs
            .iter()
            .rev()
            .take_while(|p| **p < self.cfg.threshold - self.cfg.hysteresis)
            .count();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 假引擎：帧首样本值即概率。
    struct Fake;
    impl VadEngine for Fake {
        fn frame_len(&self) -> usize {
            160 // 10ms
        }
        fn probability(&mut self, f: &[f32]) -> Result<f32, VadError> {
            Ok(f.first().copied().unwrap_or(0.0))
        }
    }

    fn cfg() -> VadConfig {
        VadConfig {
            smooth_frames: 1,
            // 旧语义（0 = 不宽限）便于既有切分用例按 min_silence 精确定位；宽限行为另有用例。
            end_grace_ms: 0,
            ..VadConfig::default()
        }
    }

    fn tone(p: f32, frames: usize) -> Vec<f32> {
        vec![p; frames * 160]
    }

    fn run(parts: &[Vec<f32>]) -> Vec<Segment> {
        let mut s = Segmenter::new(Fake, cfg()).expect("cfg");
        let mut out = Vec::new();
        for p in parts {
            out.extend(s.push(p).expect("push"));
        }
        out.extend(s.flush());
        out
    }

    /// `speech_pad_s` 换算成帧数，与 `Segmenter::new` 的 `ceil` 同口径：10ms 帧下 0.3s 因 f32
    /// 落在 30.000002 而向上取到 31 帧（旧的 0.1s 恰好 10 帧）。测试只跟随配置，不硬编码旧值。
    fn pad_frames() -> usize {
        let frame_s = 160.0 / VadConfig::default().sample_rate as f32;
        (VadConfig::default().speech_pad_s / frame_s).ceil() as usize
    }

    #[test]
    fn endpoint_candidate_is_true_only_between_min_silence_and_the_effective_endpoint() {
        // 卡 20：候选停 = 静音 ≥ min_silence(0.4s) 且 < 有效端点(0.8s)；到有效端点即切段。
        let mut s = Segmenter::new(
            Fake,
            VadConfig {
                smooth_frames: 1,
                end_grace_ms: 400,
                ..VadConfig::default()
            },
        )
        .expect("cfg");
        s.push(&tone(0.0, 40)).expect("pad");
        s.push(&tone(0.9, 100)).expect("speech");
        assert!(s.in_speech());
        s.push(&tone(0.0, 39)).expect("silence < min");
        assert!(!s.endpoint_candidate(), "静音不足 min_silence 不是候选停");
        s.push(&tone(0.0, 1)).expect("silence = min");
        assert!(s.endpoint_candidate(), "达到 min_silence 即为候选停");
        let segs = s.push(&tone(0.0, 40)).expect("silence = endpoint");
        assert!(
            !s.endpoint_candidate(),
            "到达有效端点后已切段，不再是候选停"
        );
        assert_eq!(segs.len(), 1);
    }

    /// P2-25：热路径逐帧/逐静音帧不再新分配——帧缓冲与前导 pad 缓冲容量稳定。
    #[test]
    fn frame_and_preroll_buffers_are_reused_across_frames() {
        let mut s = Segmenter::new(Fake, cfg()).expect("cfg");
        // 先跑到前导 pad 稳态（pad 帧数填满），再记录容量。
        s.push(&tone(0.0, pad_frames() + 5)).expect("warm");
        let frame_cap = s.frame_buf.capacity();
        let preroll_cap = s.preroll.capacity();
        for _ in 0..100 {
            s.push(&tone(0.0, 1)).expect("idle frame");
        }
        assert_eq!(
            s.frame_buf.capacity(),
            frame_cap,
            "逐帧送 VAD 的缓冲不得重新分配"
        );
        assert_eq!(
            s.preroll.capacity(),
            preroll_cap,
            "前导 pad 队列不得逐帧重新分配"
        );
        s.push(&tone(0.9, 10)).expect("speech");
        assert_eq!(s.frame_buf.capacity(), frame_cap, "进入语音后帧缓冲仍复用");
    }

    #[test]
    fn splits_on_pause_with_pad() {
        let pad = pad_frames();
        // 前导静音 40 帧足以填满 pad，让“前导 pad + 语音 + 尾 pad”不变量成立
        let segs = run(&[
            tone(0.0, 40),
            tone(0.9, 100),
            tone(0.0, 50),
            tone(0.9, 80),
            tone(0.0, 50),
        ]);
        assert_eq!(segs.len(), 2);
        // 前导 pad 帧 + 语音 100 帧 + 尾 pad 帧
        assert_eq!(segs[0].samples.len(), (pad + 100 + pad) * 160);
        assert_eq!(segs[0].start_sample, (40 - pad) as u64 * 160);
        assert!(!segs[0].forced);
    }

    #[test]
    fn short_blips_dropped() {
        assert!(run(&[tone(0.0, 30), tone(0.9, 20), tone(0.0, 60)]).is_empty());
    }

    #[test]
    fn short_gap_does_not_split() {
        let segs = run(&[tone(0.9, 50), tone(0.0, 20), tone(0.9, 50), tone(0.0, 60)]);
        assert_eq!(segs.len(), 1);
    }

    #[test]
    fn forced_cut_at_lowest_prob_in_window() {
        let pad = pad_frames();
        // 连续 20s 语音，12–15s 窗口内第 1300 帧概率最低（仍>阈值滞回，不触发静音）
        let mut v = tone(0.9, 2000);
        v[1300 * 160..1301 * 160].fill(0.4);
        let segs = run(&[v]);
        assert!(segs.len() >= 2);
        assert!(segs[0].forced);
        let end = segs[0].start_sample as usize + segs[0].samples.len();
        // 切点 1300 帧 + pad + 1（含切点帧）
        assert_eq!(end, (1300 + pad + 1) * 160);
        // 后续段从切点前 pad 处开始（两侧各保留 pad）
        assert_eq!(segs[1].start_sample, (1300 - pad) as u64 * 160);
        let total: usize = segs.iter().map(|s| s.samples.len()).sum();
        assert!(total >= 2000 * 160);
    }

    #[test]
    fn forced_cut_short_remainder_not_dropped() {
        // 12.2s 连续语音：强切后余段约 0.2s 语音，仍须输出
        let mut v = tone(0.9, 1500 + 20);
        v[1500 * 160..1501 * 160].fill(0.4);
        let mut parts = vec![v];
        parts.push(tone(0.0, 60));
        let segs = run(&parts);
        assert!(segs.len() >= 2, "{}", segs.len());
        assert!(segs[0].forced);
        let last = segs.last().expect("seg");
        assert!(!last.samples.is_empty());
        assert!(!last.forced);
    }

    #[test]
    fn gap_in_middle_of_speech_splits_and_keeps_pad() {
        let pad = pad_frames();
        // 前导静音 40 帧足以填满 pad，让“前导 pad + 语音 + 尾 pad”不变量成立
        let mut s = Segmenter::new(Fake, cfg()).expect("cfg");
        let mut out = s.push(&tone(0.0, 40)).expect("p");
        out.extend(s.push(&tone(0.9, 50)).expect("p"));
        out.extend(s.push_gap(160 * 60).expect("gap"));
        out.extend(s.push(&tone(0.9, 50)).expect("p"));
        out.extend(s.push(&tone(0.0, 50)).expect("p"));
        out.extend(s.flush());
        assert_eq!(out.len(), 2);
        // 前导 pad 帧 + 语音 50 帧 + 尾 pad 帧
        assert_eq!(out[0].samples.len(), (pad + 50 + pad) * 160);
        assert!(out[1].start_sample > out[0].start_sample);
    }

    #[test]
    fn end_grace_suppresses_mid_sentence_pause_and_resumes() {
        let cfg = VadConfig {
            smooth_frames: 1,
            end_grace_ms: 400, // 有效句尾 0.8s = 80 帧
            ..VadConfig::default()
        };
        let mut s = Segmenter::new(Fake, cfg).expect("cfg");
        let mut out = s.push(&tone(0.9, 50)).expect("p");
        // 0.5s 句中停顿：旧行为会切，宽限下不切
        out.extend(s.push(&tone(0.0, 50)).expect("p"));
        // 恢复说话 → 取消待确认句尾，同段继续
        out.extend(s.push(&tone(0.9, 50)).expect("p"));
        assert!(out.is_empty(), "0.5s 停顿不应切段");
        assert!(s.in_speech());
        // 句尾 0.8s 静音才切
        out.extend(s.push(&tone(0.0, 80)).expect("p"));
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].start_sample, 0);
        // 两段语音 100 帧 + 中间的 50 帧停顿留在同段内 + 尾 pad
        assert_eq!(out[0].samples.len(), (100 + 50 + pad_frames()) * 160);
        assert!(!s.in_speech());
    }

    #[test]
    fn end_grace_requires_the_whole_grace_silence() {
        let cfg = VadConfig {
            smooth_frames: 1,
            end_grace_ms: 400,
            ..VadConfig::default()
        };
        let mut s = Segmenter::new(Fake, cfg).expect("cfg");
        assert!(s.push(&tone(0.9, 50)).expect("p").is_empty());
        // 0.79s 静音仍不切（阈值 80 帧）
        assert!(s.push(&tone(0.0, 79)).expect("p").is_empty());
        assert!(s.in_speech());
        assert_eq!(s.push(&tone(0.0, 1)).expect("p").len(), 1);
    }

    #[test]
    fn end_grace_zero_is_legacy_behavior() {
        let mut s = Segmenter::new(
            Fake,
            VadConfig {
                smooth_frames: 1,
                end_grace_ms: 0,
                ..VadConfig::default()
            },
        )
        .expect("cfg");
        assert!(s.push(&tone(0.9, 50)).expect("p").is_empty());
        // 0.4s 静音即切
        assert_eq!(s.push(&tone(0.0, 40)).expect("p").len(), 1);
    }

    #[test]
    fn next_segment_gets_leading_pad_after_cut() {
        let pad = pad_frames();
        // 间隔 45 帧静音（略大于 min_silence=40）：第二段仍应有前导 pad
        let segs = run(&[tone(0.9, 50), tone(0.0, 45), tone(0.9, 50), tone(0.0, 50)]);
        assert_eq!(segs.len(), 2);
        let second_speech_start = (50 + 45) as u64 * 160;
        assert_eq!(segs[1].start_sample, second_speech_start - pad as u64 * 160);
    }

    #[test]
    fn arbitrary_chunk_sizes_and_bad_samples_ok() {
        let mut s = Segmenter::new(Fake, cfg()).expect("cfg");
        let mut data = tone(0.9, 60);
        data[5] = f32::NAN;
        let mut out = Vec::new();
        for c in data.chunks(77) {
            out.extend(s.push(c).expect("push"));
        }
        out.extend(s.push(&tone(0.0, 60)).expect("push"));
        out.extend(s.flush());
        assert_eq!(out.len(), 1);
    }

    #[test]
    fn dropped_frames_gap_keeps_going() {
        let mut s = Segmenter::new(Fake, cfg()).expect("cfg");
        let mut out = s.push(&tone(0.9, 50)).expect("push");
        out.extend(s.push_gap(160 * 100).expect("gap"));
        out.extend(s.push(&tone(0.9, 50)).expect("push"));
        out.extend(s.flush());
        assert_eq!(out.len(), 2);
        assert!(s.push(&[]).expect("empty").is_empty());
    }

    #[test]
    fn smoothing_suppresses_single_frame_spike() {
        let mut v = SmoothedVad::new(Fake, &VadConfig::default());
        assert!(!v.step(&[0.0; 160]).expect("s").1);
        assert!(!v.step(&[0.9; 160]).expect("s").1); // (0+0.9)/2=0.45
        assert!(v.step(&[0.9; 160]).expect("s").1);
    }

    #[test]
    fn zero_frame_len_rejected() {
        struct Z;
        impl VadEngine for Z {
            fn frame_len(&self) -> usize {
                0
            }
            fn probability(&mut self, _: &[f32]) -> Result<f32, VadError> {
                Ok(0.0)
            }
        }
        assert!(Segmenter::new(Z, cfg()).is_err());
    }

    #[test]
    fn early_cut_splits_inside_speech_and_keeps_the_rest_as_continuation() {
        let mut s = Segmenter::new(Fake, cfg()).expect("cfg");
        assert!(!s.in_speech());
        assert!(s.push(&tone(0.9, 300)).expect("push").is_empty()); // 3s 语音，仍在说
        assert!(s.in_speech());
        let start = s.seg_start_sample();
        // 切点：段内 1.5s 处
        let segs = s.early_cut(start + 160 * 150);
        assert_eq!(segs.len(), 1);
        assert!(segs[0].forced);
        // 切点 150 帧 + pad + 1（含切点帧）
        assert_eq!(segs[0].samples.len(), (150 + pad_frames() + 1) * 160);
        assert!(s.in_speech(), "余段继续");
        // 余段之后说完：作为 continuation 段输出
        let mut rest = s.push(&tone(0.0, 50)).expect("push");
        rest.extend(s.flush());
        assert_eq!(rest.len(), 1);
        assert!(!rest[0].forced);
    }

    #[test]
    fn early_cut_refuses_bad_points() {
        let mut s = Segmenter::new(Fake, cfg()).expect("cfg");
        assert!(s.early_cut(0).is_empty(), "不在语音中不切");
        s.push(&tone(0.9, 100)).expect("push");
        let start = s.seg_start_sample();
        assert!(
            s.early_cut(start + 160 * 5).is_empty(),
            "切点太靠前（<min_speech）不切"
        );
        assert!(
            s.early_cut(start + 160 * 1000).is_empty(),
            "切点在段尾之外不切"
        );
        assert!(s.early_cut(start.saturating_sub(1)).is_empty() || start == 0);
        assert!(s.in_speech());
    }

    // ───────── speech_span / pad_short（发言识别前处理，spec/audio-pipeline/01 §2c） ─────────

    fn span(pcm: &[f32]) -> Option<std::ops::Range<usize>> {
        let mut v = SmoothedVad::new(Fake, &cfg());
        speech_span(&mut v, pcm, 16_000, &TrimCfg::default()).expect("vad")
    }

    #[test]
    fn trims_long_head_and_tail_silence_keeping_margins() {
        // 1.0s 静音 + 2.0s 语音 + 1.5s 静音（10ms 帧）
        let mut pcm = tone(0.0, 100);
        pcm.extend(tone(0.9, 200));
        pcm.extend(tone(0.0, 150));
        let r = span(&pcm).expect("应裁剪");
        // 头：语音从第 100 帧起，留 0.30s=30 帧 → 起点第 70 帧；尾：末语音帧 299，留 0.20s=20 帧 → 终点 320 帧
        assert_eq!(r.start, 70 * 160);
        assert_eq!(r.end, 320 * 160);
        assert!(r.end - r.start < pcm.len());
    }

    #[test]
    fn small_gain_returns_none_and_no_speech_returns_none() {
        // 只有 0.2s 头静音 + 1s 语音 + 0.1s 尾静音：能裁 <0.3s → 不裁
        let mut pcm = tone(0.0, 20);
        pcm.extend(tone(0.9, 100));
        pcm.extend(tone(0.0, 10));
        assert!(span(&pcm).is_none());
        assert!(span(&tone(0.0, 300)).is_none(), "全静音不在这里处理");
        assert!(span(&[]).is_none());
    }

    #[test]
    fn margins_are_clamped_to_the_buffer() {
        // 语音紧贴开头：起点不得下溢；末尾同理
        let mut pcm = tone(0.9, 50);
        pcm.extend(tone(0.0, 200));
        let r = span(&pcm).expect("尾部 2s 静音应裁");
        assert_eq!(r.start, 0);
        assert_eq!(r.end, (50 + 20) * 160);
    }

    #[test]
    fn vad_error_propagates_for_caller_fallback() {
        struct Bad;
        impl VadEngine for Bad {
            fn frame_len(&self) -> usize {
                160
            }
            fn probability(&mut self, _: &[f32]) -> Result<f32, VadError> {
                Err(VadError::Engine("x".into()))
            }
        }
        let mut v = SmoothedVad::new(Bad, &cfg());
        assert!(speech_span(&mut v, &tone(0.5, 10), 16_000, &TrimCfg::default()).is_err());
    }

    #[test]
    fn pad_short_pads_only_below_threshold() {
        let mut a = vec![0.1_f32; 8_000]; // 0.5s
        pad_short(&mut a, 16_000, 1.0, 1.25);
        assert_eq!(a.len(), 20_000);
        assert!(a[8_000..].iter().all(|x| *x == 0.0));
        let mut b = vec![0.1_f32; 16_000]; // 正好 1.0s：不补
        pad_short(&mut b, 16_000, 1.0, 1.25);
        assert_eq!(b.len(), 16_000);
    }
}
