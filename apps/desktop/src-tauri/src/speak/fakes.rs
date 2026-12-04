//! 发言链路的 fake 后端：真实 TTS（T-0024）与虚拟麦写入（platform-macos）就绪前用于组装与测试。
//! 启用真实后端的步骤见 docs/pitfalls.md「T-0010 发言链路」。

use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use ptt_asr::{AsrEngine, AsrError};
use ptt_core::VoiceKind;
use ptt_platform::{BoxFuture, OutFormat, TtsChunk};
use ptt_translate::{BoxFuture as TrBoxFuture, Sleeper};
use tokio_util::sync::CancellationToken;

use super::ports::{SinkKind, SpeakError, SpeechSynth, SynthReq, VirtualMicSink};

/// 按脚本返回识别结果；脚本耗尽后重复最后一次的行为（默认空串）。
pub struct FakeAsr {
    script: VecDeque<Result<String, String>>,
    /// 按音频内容绑定的脚本：`(非零样本均值, 结果)`，`transcribe` 取均值最接近的一档（用掉即移除）。
    /// 并发句的识别调用顺序由调度器决定，按调用顺序取脚本会把文本绑到别的句上。
    signal_script: Vec<(f32, Result<String, String>)>,
    pub calls: u64,
    /// 设置后 `transcribe` 阻塞等待放行（用于证明 ASR 进行中事件循环仍可响应）。
    block: Option<std::sync::mpsc::Receiver<()>>,
    entered: Arc<AtomicBool>,
}

/// `FakeAsr::with_block` 的遥控器。
pub struct AsrRelease {
    tx: std::sync::mpsc::Sender<()>,
    entered: Arc<AtomicBool>,
}

impl AsrRelease {
    /// 引擎是否已进入 `transcribe`（正在阻塞）。
    pub fn entered(&self) -> bool {
        self.entered.load(Ordering::SeqCst)
    }
    /// 放行一次阻塞中的识别。
    pub fn release(&self) {
        let _ = self.tx.send(());
    }
}

impl FakeAsr {
    pub fn new(script: Vec<Result<&str, &str>>) -> Self {
        Self {
            script: script
                .into_iter()
                .map(|r| r.map(str::to_string).map_err(str::to_string))
                .collect(),
            signal_script: Vec::new(),
            calls: 0,
            block: None,
            entered: Arc::new(AtomicBool::new(false)),
        }
    }

    /// 按音频内容绑定识别结果：`(非零样本均值, 结果)`，每次识别取均值最接近的一档（用掉即移除）。
    /// 并发句的识别调用顺序由调度器决定，按调用顺序取脚本会把文本绑到别的句上。
    pub fn with_signal_script(mut self, script: Vec<(f32, Result<&str, &str>)>) -> Self {
        self.signal_script = script
            .into_iter()
            .map(|(a, r)| (a, r.map(str::to_string).map_err(str::to_string)))
            .collect();
        self
    }

    /// 让每次识别阻塞到 `release()`（最长 5 秒真实时间兜底，防挂）。
    pub fn with_block(mut self) -> (Self, AsrRelease) {
        let (tx, rx) = std::sync::mpsc::channel();
        self.block = Some(rx);
        let entered = Arc::clone(&self.entered);
        (self, AsrRelease { tx, entered })
    }
}

impl AsrEngine for FakeAsr {
    fn transcribe(&mut self, samples: &[f32], _sample_rate: u32) -> Result<String, AsrError> {
        self.calls += 1;
        self.entered.store(true, Ordering::SeqCst);
        if let Some(rx) = &self.block {
            let _ = rx.recv_timeout(std::time::Duration::from_secs(5));
        }
        if !self.signal_script.is_empty() {
            // 只对非零样本取均值（发言识别前会补零，零样本不得拉低幅度档位）。
            let nz = samples.iter().filter(|s| **s != 0.0).count().max(1);
            let mean = samples.iter().sum::<f32>() / nz as f32;
            let mut best: Option<(usize, f32)> = None;
            for (i, (amp, _)) in self.signal_script.iter().enumerate() {
                let d = (mean - amp).abs();
                if best.is_none_or(|(_, bd)| d < bd) {
                    best = Some((i, d));
                }
            }
            if let Some((i, _)) = best {
                let (_, r) = self.signal_script.remove(i);
                return match r {
                    Ok(t) => Ok(t),
                    Err(e) => Err(AsrError::Engine(e)),
                };
            }
        }
        match self.script.pop_front() {
            Some(Ok(t)) => Ok(t),
            Some(Err(e)) => Err(AsrError::Engine(e)),
            None => Ok(String::new()),
        }
    }
}

/// 生成正弦音的 TTS：每次合成 `dur_ms` 毫秒、`sample_rate` Hz，分 `n_chunks` 块。
pub struct FakeSynth {
    pub sample_rate: u32,
    pub dur_ms: u32,
    pub n_chunks: usize,
    /// 前 N 次调用的失败脚本（true=失败），用完后成功。
    fail_script: Mutex<VecDeque<bool>>,
    /// 每次调用使用的音色（用于断言降级固定音色）。
    pub voices: Mutex<Vec<VoiceKind>>,
    /// 每次合成文本的字符数（不保存文本本身）。
    pub text_lens: Mutex<Vec<usize>>,
    /// 每次合成的本句覆盖（声音包 id, 语速）——确认窗音色/语速下拉的断言用。
    pub overrides: Mutex<Vec<Option<f32>>>,
    /// 显式来源试听（`voice_preview`）的调用：`(来源, 音色 id, 实际送合成的文本)`。
    /// 文本只留在测试进程内存里，用于断言“音色 id 透传 + 试听前已归一化”；生产日志不写文本。
    pub explicit: Mutex<Vec<(String, Option<String>, String)>>,
    calls: AtomicU64,
    /// 合成延迟（tokio 时间，测试里为虚拟时间）。
    pub delay_ms: u64,
    /// 按调用顺序各自出队的延迟（用完后回落到 `delay_ms`）：并发合成完成顺序错开的断言用。
    delays: Mutex<VecDeque<u64>>,
    /// 指定文本的合成延迟（其余不受影响）：用于“某一句引擎永久挂起”的回归——按调用顺序排延迟
    /// 会因并发句的启动顺序不同而落到别的句上，故按文本绑定。
    hang: Mutex<Option<(String, u64)>>,
    /// 指定文本的合成延迟（按文本绑定）：并发句的启动顺序不定，按调用顺序排延迟会落到别的句上。
    delay_by_text: Mutex<Vec<(String, u64)>>,
    /// 音高随文本字符数变化（用于 wav 对照“合成的是哪段文本”）。
    pub text_tone: bool,
}

/// `text_tone` 模式下的音高（Hz）：与文本字符数绑定。
pub fn tone_hz_for_text(text: &str) -> f32 {
    300.0 + 25.0 * (text.chars().count() % 40) as f32
}

impl FakeSynth {
    pub fn new(sample_rate: u32, dur_ms: u32) -> Self {
        Self {
            sample_rate,
            dur_ms,
            n_chunks: 3,
            fail_script: Mutex::new(VecDeque::new()),
            voices: Mutex::new(Vec::new()),
            text_lens: Mutex::new(Vec::new()),
            overrides: Mutex::new(Vec::new()),
            explicit: Mutex::new(Vec::new()),
            calls: AtomicU64::new(0),
            delay_ms: 0,
            delays: Mutex::new(VecDeque::new()),
            hang: Mutex::new(None),
            delay_by_text: Mutex::new(Vec::new()),
            text_tone: false,
        }
    }
    pub fn with_text_tone(mut self) -> Self {
        self.text_tone = true;
        self
    }
    pub fn with_failures(self, script: Vec<bool>) -> Self {
        if let Ok(mut q) = self.fail_script.lock() {
            *q = script.into();
        }
        self
    }
    pub fn with_delay(mut self, ms: u64) -> Self {
        self.delay_ms = ms;
        self
    }
    /// 每次调用各自的延迟（毫秒，按调用顺序），用完后回落到 `delay_ms`。
    pub fn with_delays(self, delays: Vec<u64>) -> Self {
        if let Ok(mut q) = self.delays.lock() {
            *q = delays.into();
        }
        self
    }
    /// 指定文本的每次合成都延迟 `ms`（其余调用不延迟）。
    pub fn with_hang_for_text(self, text: &str, ms: u64) -> Self {
        if let Ok(mut h) = self.hang.lock() {
            *h = Some((text.to_string(), ms));
        }
        self
    }
    /// 指定文本的合成延迟（按文本绑定，优先于 `with_delays` 的调用顺序脚本）。
    pub fn with_delay_for_text(self, text: &str, ms: u64) -> Self {
        if let Ok(mut d) = self.delay_by_text.lock() {
            d.push((text.to_string(), ms));
        }
        self
    }
    pub fn calls(&self) -> u64 {
        self.calls.load(Ordering::SeqCst)
    }
    pub fn voices_used(&self) -> Vec<VoiceKind> {
        self.voices.lock().map(|v| v.clone()).unwrap_or_default()
    }
    /// 显式来源试听的调用记录（来源、音色 id、实际送合成的文本）。
    pub fn explicit_calls(&self) -> Vec<(String, Option<String>, String)> {
        self.explicit.lock().map(|v| v.clone()).unwrap_or_default()
    }
}

impl SpeechSynth for FakeSynth {
    fn synth(
        &self,
        req: SynthReq,
        cancel: CancellationToken,
    ) -> BoxFuture<Result<Vec<TtsChunk>, SpeakError>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut v) = self.voices.lock() {
            v.push(req.voice);
        }
        if let Ok(mut v) = self.text_lens.lock() {
            v.push(req.text.chars().count());
        }
        if let Ok(mut v) = self.overrides.lock() {
            v.push(req.speed);
        }
        let fail = self
            .fail_script
            .lock()
            .ok()
            .and_then(|mut q| q.pop_front())
            .unwrap_or(false);
        let hz = if self.text_tone {
            tone_hz_for_text(&req.text)
        } else {
            440.0
        };
        let delay = self
            .hang
            .lock()
            .ok()
            .and_then(|h| {
                h.as_ref()
                    .filter(|(t, _)| *t == req.text)
                    .map(|(_, ms)| *ms)
            })
            .unwrap_or_else(|| {
                self.delay_by_text
                    .lock()
                    .ok()
                    .and_then(|d| d.iter().find(|(t, _)| *t == req.text).map(|(_, ms)| *ms))
                    .unwrap_or_else(|| {
                        self.delays
                            .lock()
                            .ok()
                            .and_then(|mut q| q.pop_front())
                            .unwrap_or(self.delay_ms)
                    })
            });
        let (sr, dur, n) = (self.sample_rate, self.dur_ms, self.n_chunks.max(1));
        Box::pin(async move {
            if delay > 0 {
                tokio::select! {
                    () = tokio::time::sleep(std::time::Duration::from_millis(delay)) => {}
                    () = cancel.cancelled() => return Err(SpeakError::Tts("cancelled".into())),
                }
            }
            if fail {
                return Err(SpeakError::Tts("fake failure".into()));
            }
            let total = (u64::from(sr) * u64::from(dur) / 1000) as usize;
            let per = total.div_ceil(n);
            let mut chunks = Vec::new();
            let mut i = 0usize;
            while i < total {
                let end = (i + per).min(total);
                let samples: Vec<f32> = (i..end)
                    .map(|k| 0.5 * (2.0 * std::f32::consts::PI * hz * k as f32 / sr as f32).sin())
                    .collect();
                chunks.push(TtsChunk {
                    samples,
                    sample_rate: sr,
                    is_last: end == total,
                });
                i = end;
            }
            Ok(chunks)
        })
    }

    fn synth_explicit(
        &self,
        req: SynthReq,
        source: String,
        voice: Option<String>,
        cancel: CancellationToken,
    ) -> BoxFuture<Result<Vec<TtsChunk>, SpeakError>> {
        // 记录显式来源/音色/实际文本（断言 `voice_preview` 的参数透传与归一化），合成走同一 fake。
        if let Ok(mut v) = self.explicit.lock() {
            v.push((source, voice, req.text.clone()));
        }
        self.synth(req, cancel)
    }
}

/// 记录写入样本的虚拟麦；可导出 wav（32-bit float）。
pub struct WavSink {
    fmt: OutFormat,
    buf: Mutex<Vec<f32>>,
    clears: AtomicU64,
    /// 每次 `clear()` 时的缓冲长度（测试据此把“清空后新写入的样本”单独切出来）。
    cleared_at: Mutex<Vec<usize>>,
    /// `end_utterance()`（冲刷重采样器尾巴）调用次数。
    flushes: AtomicU64,
    fail_writes: std::sync::atomic::AtomicBool,
    fail_kind: Mutex<SinkKind>,
}

impl WavSink {
    pub fn new(fmt: OutFormat) -> Self {
        Self {
            fmt,
            buf: Mutex::new(Vec::new()),
            clears: AtomicU64::new(0),
            cleared_at: Mutex::new(Vec::new()),
            flushes: AtomicU64::new(0),
            fail_writes: std::sync::atomic::AtomicBool::new(false),
            fail_kind: Mutex::new(SinkKind::DriverNotLoaded),
        }
    }
    pub fn set_fail(&self, on: bool) {
        self.fail_writes.store(on, Ordering::SeqCst);
    }
    /// 开启写入失败并指定失败类别。
    pub fn set_fail_kind(&self, kind: SinkKind) {
        if let Ok(mut k) = self.fail_kind.lock() {
            *k = kind;
        }
        self.fail_writes.store(true, Ordering::SeqCst);
    }
    pub fn samples(&self) -> Vec<f32> {
        self.buf.lock().map(|b| b.clone()).unwrap_or_default()
    }
    pub fn clear_count(&self) -> u64 {
        self.clears.load(Ordering::SeqCst)
    }
    pub fn flush_count(&self) -> u64 {
        self.flushes.load(Ordering::SeqCst)
    }
    /// 每次 `clear()` 时的缓冲长度（按调用顺序）。
    pub fn cleared_at(&self) -> Vec<usize> {
        self.cleared_at
            .lock()
            .map(|v| v.clone())
            .unwrap_or_default()
    }
    /// 写 IEEE float WAV（format tag 3）。
    pub fn write_wav(&self, path: &Path) -> std::io::Result<()> {
        write_wav_f32(path, &self.samples(), self.fmt)
    }
}

impl VirtualMicSink for WavSink {
    fn format(&self) -> OutFormat {
        self.fmt
    }
    fn write(&self, interleaved: &[f32]) -> Result<(), SpeakError> {
        if self.fail_writes.load(Ordering::SeqCst) {
            let kind = self
                .fail_kind
                .lock()
                .map_or(SinkKind::DriverNotLoaded, |k| *k);
            return Err(SpeakError::Sink(kind, "fake sink failure".into()));
        }
        self.buf
            .lock()
            .map_err(|_| SpeakError::Sink(SinkKind::DeviceLost, "poisoned".into()))?
            .extend_from_slice(interleaved);
        Ok(())
    }
    fn clear(&self) {
        self.clears.fetch_add(1, Ordering::SeqCst);
        let at = self.buf.lock().map(|b| b.len()).unwrap_or(0);
        if let Ok(mut v) = self.cleared_at.lock() {
            v.push(at);
        }
    }
    fn end_utterance(&self) {
        self.flushes.fetch_add(1, Ordering::SeqCst);
    }
}

pub fn write_wav_f32(path: &Path, samples: &[f32], fmt: OutFormat) -> std::io::Result<()> {
    let data_len = (samples.len() * 4) as u32;
    let block_align = fmt.channels * 4;
    let mut out = Vec::with_capacity(44 + samples.len() * 4);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&3u16.to_le_bytes());
    out.extend_from_slice(&fmt.channels.to_le_bytes());
    out.extend_from_slice(&fmt.sample_rate.to_le_bytes());
    out.extend_from_slice(&(fmt.sample_rate * u32::from(block_align)).to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    std::fs::write(path, out)
}

/// 读回 `write_wav_f32` 产出的 wav：(格式, 样本)。测试用，格式不符返回 None。
#[allow(clippy::chunks_exact_to_as_chunks)] // as_chunks 需要较新的工具链，保持兼容
pub fn read_wav_f32(path: &Path) -> Option<(OutFormat, Vec<f32>)> {
    let b = std::fs::read(path).ok()?;
    if b.len() < 44 || &b[0..4] != b"RIFF" || &b[8..16] != b"WAVEfmt " {
        return None;
    }
    let channels = u16::from_le_bytes([b[22], b[23]]);
    let sample_rate = u32::from_le_bytes([b[24], b[25], b[26], b[27]]);
    let data_len = u32::from_le_bytes([b[40], b[41], b[42], b[43]]) as usize;
    let data = b.get(44..44 + data_len)?;
    let samples = data
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect();
    Some((
        OutFormat {
            sample_rate,
            channels,
        },
        samples,
    ))
}

/// 用 tokio 时间睡眠（测试里即虚拟时间）。
pub struct TokioSleeper;

impl Sleeper for TokioSleeper {
    fn sleep(&self, ms: u64) -> TrBoxFuture<'_, ()> {
        Box::pin(tokio::time::sleep(std::time::Duration::from_millis(ms)))
    }
}

/// 记录写入的虚拟麦打开器（真实出口 `vmic::PcmSink` 的测试替身，e2e 用）：`pushed_samples()` 为累计推入的 s16 样本数。
#[derive(Default)]
pub struct FakeVmicOpener {
    pushed: Arc<AtomicU64>,
    opens: AtomicU64,
}

struct FakeVmicWriter {
    pushed: Arc<AtomicU64>,
}

impl ptt_platform::VirtualMicWriter for FakeVmicWriter {
    fn push_pcm24k(&self, pcm: &[i16]) -> usize {
        self.pushed.fetch_add(pcm.len() as u64, Ordering::SeqCst);
        0
    }
    fn flush(&self) -> usize {
        0
    }
    fn check_alive(&self) -> ptt_platform::PResult<()> {
        Ok(())
    }
}

impl FakeVmicOpener {
    pub fn new() -> Self {
        Self::default()
    }
    /// 累计推入真实虚拟麦写入端的样本数（演练时必须恒为 0）。
    pub fn pushed_samples(&self) -> u64 {
        self.pushed.load(Ordering::SeqCst)
    }
    /// `open` 被调用次数（演练时不应打开真实设备）。
    pub fn opens(&self) -> u64 {
        self.opens.load(Ordering::SeqCst)
    }
}

impl ptt_platform::VirtualMicOpener for FakeVmicOpener {
    fn open(&self) -> ptt_platform::PResult<Arc<dyn ptt_platform::VirtualMicWriter>> {
        self.opens.fetch_add(1, Ordering::SeqCst);
        Ok(Arc::new(FakeVmicWriter {
            pushed: Arc::clone(&self.pushed),
        }))
    }
}
