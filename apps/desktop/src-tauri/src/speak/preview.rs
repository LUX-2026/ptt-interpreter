//! 试听（`speak_preview{utt_id}`，N-1121）：一次性合成 → 只写本机耳机/系统输出。
//!
//! 与正式发送完全分开：
//! - 走独立的 `SpeakDeps::preview` 出口（`PcmSink::new(headphone)`），**绝不写虚拟麦**；
//! - 不经过状态机相位、不占正式发送队列、不改 `played`/重播缓存；
//! - 失败只报一次错（`PreviewOut.code`），绝不自动重发（S15）。
//!
//! 播放节奏沿用旁听朗读（100ms 一块、最多领先 250ms），句末等真正播完再返回；取消清缓冲即停。
//! 日志与错误不含译文。

use std::f32::consts::PI;
use std::sync::Arc;
use std::time::Duration;

use ptt_core::{ErrorCode, Lang, VoiceKind};
use ptt_translate::Clock;
use tokio::sync::mpsc::UnboundedSender;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::audio::render_for_sink;
use super::gate::EchoGate;
use super::ports::{SinkKind, SpeakError, SpeechSynth, SynthReq, VirtualMicSink};
use super::Msg;

/// 每次写入耳机缓冲的块长。
const BLOCK_MS: u64 = 100;
/// 写入最多领先播放进度多少毫秒（必须小于环形缓冲容量 ≈500ms，否则会丢样本）。
const LEAD_MS: u64 = 250;

/// 设备试音时长（毫秒）：0.3–0.6 s 内取 400ms，够听出设备、不刺耳。
pub const TEST_TONE_MS: usize = 400;
/// 设备试音频率（Hz）：A4，普通提示音。
const TEST_TONE_HZ: f32 = 440.0;
/// 设备试音振幅（线性，约 −16 dBFS）：温和。
const TEST_TONE_AMP: f32 = 0.16;
/// 淡入/淡出（毫秒）：避免爆音。
const TEST_TONE_FADE_MS: usize = 20;

/// 试听结果：`started` = 是否真的开始出声；`code` = 需要报给用户的一次错误（成功/取消为 `None`）。
pub struct PreviewOut {
    pub started: bool,
    pub code: Option<ErrorCode>,
}

/// 声音列表试听的显式来源（`voice_preview{engine,voice?}`）：点的是哪一项就合成哪一项，
/// 不读当前槽配置、不带系统兜底。`utt_id` 用固定哨兵 [`VOICE_PREVIEW_UTT_ID`]。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewSource {
    /// `melo` / `vctk` / `kokoro` / `system`。
    pub engine: String,
    /// VCTK 的 `pNNN` 数字串或 Kokoro 音色 id；melo/system 为 `None`。
    pub voice: Option<String>,
}

/// 声音列表试听在 `playback{utt_id}` 里使用的固定哨兵：与真实句子 id（从 1 递增）不冲突。
/// 前端只要按 `state` 显示 ON AIR，不把它当作可回查的句子。
pub const VOICE_PREVIEW_UTT_ID: u64 = 999_999_999;

/// `voice_preview` 省略 `text` 时的内置示例：固定句，念完约 **10 秒**（中文约 51 字 / 英文约 29 词，
/// 按常速估算），**含一个数字与一个英文缩写**，用来同时听出音色、破音/断字、数字读法归一化与中英混读
/// （票 46 真机判据同句）。分段短、不是散文，点一下就能在句首听到数字与缩写。
/// 归一化在 actor 的 `start_preview` 里按试听语种的 `number_style` 做（与正式合成同口径），
/// 引擎侧的 `chunk.normalize_numbers` 仍关闭，避免二次归一化。
pub fn sample_text(lang: &str) -> &'static str {
    if lang.trim().to_ascii_lowercase().starts_with("en") {
        "This meeting starts at 3 o'clock. First we confirm the agenda and attendees, then AI summarizes last week's customer feedback, and finally we align on next steps and owners."
    } else {
        "这次会议在 3 点开始，先确认议程和参会人，再由 AI 汇总上周的客户反馈，最后同步下一步的工作安排和负责人。"
    }
}

/// 出声期间登记旁听朗读门控，离开作用域自动配对结束（与 `listen::voice` 同口径）。
struct GateGuard {
    gate: Arc<EchoGate>,
    clock: Arc<dyn Clock>,
    active: bool,
}

impl GateGuard {
    fn begin(gate: &Arc<EchoGate>, clock: &Arc<dyn Clock>) -> Self {
        let active = gate.begin_listen_playback();
        Self {
            gate: Arc::clone(gate),
            clock: Arc::clone(clock),
            active,
        }
    }
}

impl Drop for GateGuard {
    fn drop(&mut self) {
        if self.active {
            self.gate.end_listen_playback(self.clock.now_ms());
        }
    }
}

fn synth_err_code(e: &SpeakError) -> ErrorCode {
    match e {
        // 票 80：输出设备打不开/断开是设备问题（E_DEVICE_LOST），只有合成本身失败才是 E_TTS_FAIL；
        // 文案不得声称“已改用系统声音”（实际没有改）。
        SpeakError::Sink(SinkKind::OutputIsVirtual, _) => ErrorCode::DeviceSame,
        SpeakError::Sink(_, _) => ErrorCode::DeviceLost,
        SpeakError::Tts(_) => ErrorCode::TtsFail,
    }
}

async fn wait_or_cancel(start: Instant, until: Duration, cancel: &CancellationToken) -> bool {
    let target = start + until;
    tokio::select! {
        () = tokio::time::sleep_until(target) => false,
        () = cancel.cancelled() => true,
    }
}

/// 合成并播放一句到本机耳机。`tx`/`seq`/`utt_id` 用于在真正出声时通知 actor 发 `playback{state:"start"}`。
/// `source` 为 `Some` 时按显式来源/音色合成（声音列表试听），`None` 沿用当前槽配置（句子试听）。
#[allow(clippy::too_many_arguments)]
pub(super) async fn play(
    synth: Arc<dyn SpeechSynth>,
    sink: Arc<dyn VirtualMicSink>,
    gate: Arc<EchoGate>,
    clock: Arc<dyn Clock>,
    text: String,
    lang: Lang,
    voice: VoiceKind,
    speed: Option<f32>,
    source: Option<PreviewSource>,
    cancel: CancellationToken,
    tx: UnboundedSender<Msg>,
    seq: u64,
    utt_id: u64,
) -> PreviewOut {
    if cancel.is_cancelled() || text.trim().is_empty() {
        return PreviewOut {
            started: false,
            code: None,
        };
    }
    let req = SynthReq {
        text,
        voice,
        lang,
        speed,
    };
    let synth_fut = match source {
        Some(s) => synth.synth_explicit(req, s.engine, s.voice, cancel.clone()),
        None => synth.synth(req, cancel.clone()),
    };
    let chunks = match synth_fut.await {
        Ok(c) => c,
        // 取消导致的合成失败不是错误。
        Err(_) if cancel.is_cancelled() => {
            return PreviewOut {
                started: false,
                code: None,
            }
        }
        Err(e) => {
            return PreviewOut {
                started: false,
                code: Some(synth_err_code(&e)),
            }
        }
    };
    if cancel.is_cancelled() {
        return PreviewOut {
            started: false,
            code: None,
        };
    }
    let fmt = sink.format();
    let samples = render_for_sink(&chunks, fmt, 0);
    if samples.is_empty() {
        return PreviewOut {
            started: false,
            code: None,
        };
    }
    let ch = usize::from(fmt.channels.max(1));
    let frames_per_ms = u64::from(fmt.sample_rate) / 1000;
    let block_len = (frames_per_ms * BLOCK_MS).max(1) as usize * ch;
    let total_ms = (samples.len() / ch) as u64 * 1000 / u64::from(fmt.sample_rate.max(1));
    let start = Instant::now();
    let _gate_guard = GateGuard::begin(&gate, &clock);
    let mut started = false;
    for (i, block) in samples.chunks(block_len.max(ch)).enumerate() {
        if i == 0 {
            started = true;
            let _ = tx.send(Msg::PreviewStarted { utt_id, seq });
        }
        let due_ms = (i as u64 * BLOCK_MS).saturating_sub(LEAD_MS);
        if wait_or_cancel(start, Duration::from_millis(due_ms), &cancel).await {
            sink.clear();
            return PreviewOut {
                started,
                code: None,
            };
        }
        let block = block.to_vec();
        let s = Arc::clone(&sink);
        if let Err(e) = crate::blocking::run_blocking(move || s.write(&block)) {
            sink.clear();
            if cancel.is_cancelled() {
                return PreviewOut {
                    started,
                    code: None,
                };
            }
            return PreviewOut {
                started,
                code: Some(synth_err_code(&e)),
            };
        }
    }
    sink.end_utterance();
    if wait_or_cancel(start, Duration::from_millis(total_ms), &cancel).await {
        sink.clear();
    }
    PreviewOut {
        started,
        code: None,
    }
}

/// 生成一段按输出格式交错的测试音（sink 格式为 24kHz 单声道，由 platform 重采样到设备）。
pub fn test_tone(fmt: ptt_platform::OutFormat) -> Vec<f32> {
    let rate = usize::try_from(fmt.sample_rate.max(1)).unwrap_or(1);
    let frames = rate * TEST_TONE_MS / 1000;
    let fade = (rate * TEST_TONE_FADE_MS / 1000).clamp(1, frames.max(1) / 2);
    let ch = usize::from(fmt.channels.max(1));
    let mut out = Vec::with_capacity(frames * ch);
    for i in 0..frames {
        let env = if i < fade {
            i as f32 / fade as f32
        } else if i + fade >= frames {
            (frames - i) as f32 / fade as f32
        } else {
            1.0
        };
        let v = (2.0 * PI * TEST_TONE_HZ * i as f32 / rate as f32).sin() * TEST_TONE_AMP * env;
        for _ in 0..ch {
            out.push(v);
        }
    }
    out
}

/// 设备试音（`voice_test_tone`）：在当前「朗读输出设备」上放一段温和测试音，只写耳机/系统输出，
/// 绝不写虚拟麦。与 [`play`] 共用写入节奏与回声门控；不合成、不占正式发送队列，播完才返回。
pub async fn play_tone(
    sink: Arc<dyn VirtualMicSink>,
    gate: Arc<EchoGate>,
    clock: Arc<dyn Clock>,
) -> Result<(), SpeakError> {
    let fmt = sink.format();
    let samples = test_tone(fmt);
    if samples.is_empty() {
        return Ok(());
    }
    let ch = usize::from(fmt.channels.max(1));
    let frames_per_ms = u64::from(fmt.sample_rate) / 1000;
    let block_len = (frames_per_ms * BLOCK_MS).max(1) as usize * ch;
    let total_ms = (samples.len() / ch) as u64 * 1000 / u64::from(fmt.sample_rate.max(1));
    let start = Instant::now();
    let _gate_guard = GateGuard::begin(&gate, &clock);
    for (i, block) in samples.chunks(block_len.max(ch)).enumerate() {
        let due_ms = (i as u64 * BLOCK_MS).saturating_sub(LEAD_MS);
        wait_until(start, Duration::from_millis(due_ms)).await;
        let block = block.to_vec();
        let s = Arc::clone(&sink);
        if let Err(e) = crate::blocking::run_blocking(move || s.write(&block)) {
            sink.clear();
            return Err(e);
        }
    }
    sink.end_utterance();
    // 等设备真正播完再返回，界面上的「已播放」才对得上。
    wait_until(start, Duration::from_millis(total_ms)).await;
    Ok(())
}

async fn wait_until(start: Instant, until: Duration) {
    let target = start + until;
    if target > Instant::now() {
        tokio::time::sleep_until(target).await;
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::speak::fakes::WavSink;
    use crate::speak::MonotonicClock;
    use ptt_core::Config;

    fn fmt(sample_rate: u32, channels: u16) -> ptt_platform::OutFormat {
        ptt_platform::OutFormat {
            sample_rate,
            channels,
        }
    }

    #[test]
    fn tone_is_about_400ms_and_gentle() {
        let samples = test_tone(fmt(24_000, 1));
        assert_eq!(samples.len(), 24_000 * TEST_TONE_MS / 1000);
        let peak = samples.iter().fold(0.0_f32, |m, s| m.max(s.abs()));
        assert!(peak > 0.05, "必须听得到");
        assert!(peak <= TEST_TONE_AMP + 1e-6, "振幅温和，不刺耳");
        // 首尾必须有淡入淡出，避免爆音。
        assert!(samples[0].abs() < 0.01);
        assert!(samples[samples.len() - 1].abs() < 0.01);
    }

    #[test]
    fn tone_duplicates_mono_into_every_channel() {
        let samples = test_tone(fmt(48_000, 2));
        assert_eq!(samples.len(), 48_000 * TEST_TONE_MS / 1000 * 2);
        for pair in samples.chunks(2) {
            assert_eq!(pair[0], pair[1]);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn play_tone_writes_to_the_given_sink_only() {
        let sink = Arc::new(WavSink::new(fmt(48_000, 2)));
        let gate = Arc::new(EchoGate::new(crate::speak::runtime::gate_cfg_from_config(
            &Config::default(),
            ptt_core::state::Trigger::Hold,
        )));
        let clock = Arc::new(MonotonicClock::new());
        play_tone(sink.clone(), gate, clock).await.unwrap();
        let written = sink.samples();
        assert!(!written.is_empty(), "必须真的写测试音");
        assert!(sink.flush_count() >= 1, "句末冲刷重采样器尾巴");
        let peak = written.iter().fold(0.0_f32, |m, s| m.max(s.abs()));
        assert!(peak > 0.05 && peak <= TEST_TONE_AMP + 1e-6);
    }

    #[tokio::test(start_paused = true)]
    async fn play_tone_reports_sink_failure() {
        let sink = Arc::new(WavSink::new(fmt(48_000, 2)));
        sink.set_fail_kind(SinkKind::DeviceLost);
        let gate = Arc::new(EchoGate::new(crate::speak::runtime::gate_cfg_from_config(
            &Config::default(),
            ptt_core::state::Trigger::Hold,
        )));
        let clock = Arc::new(MonotonicClock::new());
        let err = play_tone(sink.clone(), gate, clock).await.unwrap_err();
        assert!(matches!(err, SpeakError::Sink(SinkKind::DeviceLost, _)));
        assert_eq!(sink.clear_count(), 1, "失败必须清缓冲");
    }

    /// 票 80：试听输出打不开/断开是设备问题（E_DEVICE_LOST），不得冒充合成失败、
    /// 也不得声称“已改用系统声音”（实际没有改）。
    #[test]
    fn output_failures_report_device_lost_and_only_synthesis_reports_tts_fail() {
        for kind in [
            SinkKind::DriverAbsent,
            SinkKind::DriverNotLoaded,
            SinkKind::DeviceLost,
        ] {
            let code = synth_err_code(&SpeakError::Sink(kind, "x".into()));
            assert_eq!(code, ErrorCode::DeviceLost, "sink {kind:?} 应报设备问题");
            let msg = code.default_message();
            assert!(!msg.contains("已改用系统声音"), "{msg}");
            assert!(!msg.contains("合成语音失败"), "{msg}");
        }
        assert_eq!(
            synth_err_code(&SpeakError::Sink(SinkKind::OutputIsVirtual, "x".into())),
            ErrorCode::DeviceSame
        );
        assert_eq!(
            synth_err_code(&SpeakError::Tts("x".into())),
            ErrorCode::TtsFail
        );
    }

    // 试听样本是约 10 秒的固定句（票 46 判据同句）：每种语言都要有一个数字与一个英文缩写。
    // 数字与缩写都按试听语种的读法归一化后才进合成，用户才能听出“规范化对不对 + 音色差异”。
    #[test]
    fn sample_text_is_about_ten_seconds_with_digit_and_abbreviation() {
        let zh = sample_text("zh");
        let en = sample_text("en");
        for (lang, s) in [("zh", zh), ("en", en)] {
            assert_eq!(
                s.chars().filter(char::is_ascii_digit).count(),
                1,
                "{lang} 样本必须恰好含一个数字：{s}"
            );
            assert!(s.contains("AI"), "{lang} 样本必须含英文缩写 AI：{s}");
        }
        // 时长按常速字数估算（真是时长属真机检查点）：
        // 中文约 5 字/秒 → 45–60 字 ≈ 9–12 秒；英文约 2.8 词/秒 → 24–34 词 ≈ 9–12 秒。
        let zh_chars = zh.chars().filter(|c| !c.is_whitespace()).count();
        assert!(
            (45..=60).contains(&zh_chars),
            "中文样本 {zh_chars} 字，估算约 10 秒：{zh}"
        );
        let en_words = en.split_whitespace().count();
        assert!(
            (24..=34).contains(&en_words),
            "英文样本 {en_words} 词，估算约 10 秒：{en}"
        );
        assert!(zh.contains("会议"), "中文样本用中文");
        assert!(en.starts_with("This meeting"), "英文样本用英文");
        // 大小写与空白不影响语言选择。
        assert_eq!(sample_text("EN-us"), en);
    }
}
