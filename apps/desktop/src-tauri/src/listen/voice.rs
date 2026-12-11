//! 旁听朗读的真实后端（T-0056）：译文 → TTS 引擎降级链（固定音色）→ 播放到“自己的耳机”（系统默认输出，**不进虚拟麦**）。
//!
//! - 合成走 `SpeechSynth`（生产 = `TtsHub::synth()`：Kokoro 固定音色 → 系统朗读 → 全失败报错）；会议音频不上云，合成全在本机。
//! - 播放走 `VirtualMicSink` 端口的“耳机实现”（`speak::vmic::PcmSink` + `MacHeadphoneOpener`）：写入端是实时环形缓冲（约 0.5s），
//!   所以这里按 100ms 一块、最多领先 250ms 配速写入，并在句末等到真正播完才返回——队列/积压追赶由旁听 actor 负责，
//!   本类型只保证“一次只播一句、取消立即停（清缓冲）”。
//! - 取消（`StopPlayback` / 暂停 / 会话结束 / `panic_stop`）= 令牌置位：合成中放弃等待；播放中清缓冲并返回 `Ok`（取消不是错误）。
//! - 与演练的关系（spec/state-machine 与 UI设计 §21 的定论）：演练只约束“发往会议”的出口（虚拟麦 → 电平条、MeetingSend → 丢弃）；
//!   旁听朗读的目标恒为 `OutputTarget::OwnHeadphones`，`Rehearsal::gate` 对它恒 `Pass`，所以演练中旁听朗读**不会被误静音**。
//!   这里仍统一过 `decide`，万一以后 gate 语义变化会第一时间体现在此处（并有测试钉住）。
//!
//! - 回声门控（X-06）：仅当旁听采集**不能**排除本进程声音（SelfLoopGuard/耳机场景，`EchoGate::set_listen_self_loop(true)`）时，
//!   出声期间系统声音路径进门控（`begin_listen_playback`/`end_listen_playback`），防止朗读被系统 tap 回采→重识别→再翻译的自环；
//!   能排除时（默认）不门控，否则朗读期间对方说话会被误静音。与发言侧的 `playing` 标志分开计数，互不清掉对方。
//! - 取消淡出（X-16）：取消（一键全停/暂停/会话结束）发生在出声过程中时，先清缓冲，再从当前播放位置补写 20ms 线性淡出尾
//!   （`ptt_core::ptt_ux::panic::OutputGuard`），避免硬切爆音；尾长 20ms，远小于 150ms 归零上限。听感待真机复核。
//!
//! 日志与错误不含译文。真机行为（设备切换、蓝牙延迟）见 README.md「已知限制」。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use ptt_capability::wizard_steps::{GateDecision, OutputTarget};
use ptt_core::ptt_ux::panic::{OutputGuard, PANIC_FADE_MS};
use ptt_core::{AppError, ErrorCode, Lang, VoiceKind};
use ptt_platform::BoxFuture;
use ptt_translate::Clock;
use ptt_tts::stretch::time_stretch_interleaved;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::ports::ListenVoice;
use crate::speak::audio::render_for_sink;
use crate::speak::gate::EchoGate;
use crate::speak::outputs::{decide, RehearsalState};
use crate::speak::ports::{SinkKind, SpeakError, SpeechSynth, SynthReq, VirtualMicSink};

/// 每次写入耳机缓冲的块长。
const BLOCK_MS: u64 = 100;
/// 写入最多领先播放进度多少毫秒（必须小于环形缓冲容量 ≈500ms，否则会丢样本）。
const LEAD_MS: u64 = 250;

pub struct EngineListenVoice {
    synth: Arc<dyn SpeechSynth>,
    sink: Arc<dyn VirtualMicSink>,
    rehearsal: Arc<dyn RehearsalState>,
    notice: Option<NoticeFn>,
    /// 回声门控 + 与 gate 同源的毫秒时钟（X-06；未注入 = 不进门控）。
    gate: Option<(Arc<EchoGate>, Arc<dyn Clock>)>,
    /// 已就“输出设备不合适”提示过（恢复出声后复位，避免每句都弹）。
    warned: Arc<AtomicBool>,
}

/// 白话提示出口（生产 = 组合根的错误/横幅事件；参数：错误码、诊断标签）。
pub type NoticeFn = Arc<dyn Fn(ErrorCode, &'static str) + Send + Sync>;

impl EngineListenVoice {
    pub fn new(
        synth: Arc<dyn SpeechSynth>,
        sink: Arc<dyn VirtualMicSink>,
        rehearsal: Arc<dyn RehearsalState>,
    ) -> Self {
        Self {
            synth,
            sink,
            rehearsal,
            notice: None,
            gate: None,
            warned: Arc::new(AtomicBool::new(false)),
        }
    }

    /// 输出设备是虚拟麦/聚合设备（会被会议听到）时发一次 `E_DEVICE_SAME`（“换成耳机”：去系统设置改输出设备）。
    pub fn with_notice(mut self, n: NoticeFn) -> Self {
        self.notice = Some(n);
        self
    }

    /// 接入回声门控（X-06）。`clock` 须与旁听采集门控用的时钟同源（冷却按它计）。
    pub fn with_gate(mut self, gate: Arc<EchoGate>, clock: Arc<dyn Clock>) -> Self {
        self.gate = Some((gate, clock));
        self
    }
}

/// 出声期间登记旁听朗读门控；离开作用域（含取消/出错/future 被丢弃）自动配对结束。
struct ListenGateGuard {
    gate: Arc<EchoGate>,
    clock: Arc<dyn Clock>,
    active: bool,
}

impl ListenGateGuard {
    fn begin(g: Option<&(Arc<EchoGate>, Arc<dyn Clock>)>) -> Option<Self> {
        let (gate, clock) = g?;
        let active = gate.begin_listen_playback();
        Some(Self {
            gate: Arc::clone(gate),
            clock: Arc::clone(clock),
            active,
        })
    }
}

impl Drop for ListenGateGuard {
    fn drop(&mut self) {
        if self.active {
            self.gate.end_listen_playback(self.clock.now_ms());
        }
    }
}

/// 取消时的收尾：清缓冲，再从当前播放位置补一段 20ms 淡出尾并收句（X-16）；写入失败静默（已经在停了）。
pub(crate) fn cut_with_fade(
    sink: &dyn VirtualMicSink,
    samples: &[f32],
    fmt: ptt_platform::OutFormat,
    played_ms: u64,
) {
    sink.clear();
    let ch = usize::from(fmt.channels.max(1));
    let rate = u64::from(fmt.sample_rate.max(1));
    let start = usize::try_from(played_ms * rate / 1000)
        .unwrap_or(usize::MAX)
        .saturating_mul(ch);
    if start >= samples.len() {
        return;
    }
    let fade_len = usize::try_from(rate * u64::from(PANIC_FADE_MS) / 1000)
        .unwrap_or(0)
        .saturating_mul(ch);
    let end = start.saturating_add(fade_len).min(samples.len());
    let mut tail = samples[start..end].to_vec();
    let mut guard = OutputGuard::new();
    guard.panic(0);
    guard.apply(&mut tail, fmt.channels.max(1), fmt.sample_rate, 0);
    if sink.write(&tail).is_ok() {
        sink.end_utterance();
    }
}

fn sink_err(e: &SpeakError) -> AppError {
    match e {
        // 只有“合成”失败才是 E_TTS_FAIL（且不得声称已改用系统声音）；输出设备打不开/断开一律
        // 报设备问题（E_DEVICE_LOST，文案“音频设备已断开，未自动切换设备”），不冒充合成失败。
        SpeakError::Tts(d) => AppError::with_detail(ErrorCode::TtsFail, d.clone()),
        SpeakError::Sink(_, d) => {
            AppError::with_detail(ErrorCode::DeviceLost, format!("headphone: {d}"))
        }
    }
}

/// 等到 `until`（相对起点）或被取消；返回 true = 被取消。
async fn wait_or_cancel(start: Instant, until: Duration, cancel: &CancellationToken) -> bool {
    let target = start + until;
    tokio::select! {
        () = tokio::time::sleep_until(target) => false,
        () = cancel.cancelled() => true,
    }
}

impl ListenVoice for EngineListenVoice {
    fn speak(
        &self,
        text: String,
        lang: Lang,
        rate: f32,
        cancel: CancellationToken,
    ) -> BoxFuture<Result<(), AppError>> {
        let synth = Arc::clone(&self.synth);
        let sink = Arc::clone(&self.sink);
        let (notice, warned) = (self.notice.clone(), Arc::clone(&self.warned));
        let gate = self.gate.clone();
        // 旁听朗读的目标恒为自己的耳机；演练中也放行（见模块文档）。
        let allowed =
            decide(self.rehearsal.as_ref(), OutputTarget::OwnHeadphones) == GateDecision::Pass;
        Box::pin(async move {
            if !allowed || cancel.is_cancelled() || text.trim().is_empty() {
                return Ok(());
            }
            let req = SynthReq {
                text,
                voice: VoiceKind::Fixed,
                lang,
                speed: None,
            };
            let chunks = match synth.synth(req, cancel.clone()).await {
                Ok(c) => c,
                // 被取消导致的合成失败不是错误。
                Err(_) if cancel.is_cancelled() => return Ok(()),
                Err(e) => return Err(sink_err(&e)),
            };
            if cancel.is_cancelled() {
                return Ok(());
            }
            let fmt = sink.format();
            // lead_in_ms=0（P3-v2-03-d）：发言侧给虚拟麦留静音垫（防会议端首音节被吞）；旁听朗读写的是已打开的自己耳机，
            // 本地播放无此问题，且垫静音会平白加大朗读滞后。两条路径的差异是有意的。
            let samples = render_for_sink(&chunks, fmt, 0);
            // 追赶变速（U4b/N-030）：积压时对整句 PCM 做不变调时间拉伸（rate≈1 原样返回）；拉伸是 CPU 活，让出 worker。
            let samples = if rate > 1.005 {
                let (rate_hz, channels) = (fmt.sample_rate, fmt.channels.max(1));
                crate::blocking::run_blocking(|| {
                    time_stretch_interleaved(&samples, rate_hz, channels, rate)
                })
            } else {
                samples
            };
            if samples.is_empty() {
                return Ok(());
            }
            let ch = usize::from(fmt.channels.max(1));
            let frames_per_ms = u64::from(fmt.sample_rate) / 1000;
            let block_len = (frames_per_ms * BLOCK_MS) as usize * ch;
            let total_ms = (samples.len() / ch) as u64 * 1000 / u64::from(fmt.sample_rate.max(1));
            let start = Instant::now();
            let _gate_guard = ListenGateGuard::begin(gate.as_ref());
            let played = |s: Instant| u64::try_from(s.elapsed().as_millis()).unwrap_or(u64::MAX);
            for (i, block) in samples.chunks(block_len.max(ch)).enumerate() {
                let due_ms = (i as u64 * BLOCK_MS).saturating_sub(LEAD_MS);
                if wait_or_cancel(start, Duration::from_millis(due_ms), &cancel).await {
                    cut_with_fade(&*sink, &samples, fmt, played(start));
                    return Ok(());
                }
                // 首块会同步打开耳机输出（可能很慢）：让出 worker（见 `crate::blocking`）。
                if let Err(e) = crate::blocking::run_blocking(|| sink.write(block)) {
                    sink.clear();
                    if matches!(e, SpeakError::Sink(SinkKind::OutputIsVirtual, _)) {
                        // 不是合成失败（不触发降级）：安静跳过这一句，只提示一次。
                        if !warned.swap(true, Ordering::SeqCst) {
                            if let Some(n) = &notice {
                                n(ErrorCode::DeviceSame, "listen_voice_output_virtual");
                            }
                        }
                        return Ok(());
                    }
                    return Err(sink_err(&e));
                }
                warned.store(false, Ordering::SeqCst);
            }
            sink.end_utterance();
            // 等尾巴播完（句末不能提前返回，否则下一句会叠上来）。
            if wait_or_cancel(start, Duration::from_millis(total_ms), &cancel).await {
                cut_with_fade(&*sink, &samples, fmt, played(start));
            }
            Ok(())
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::speak::fakes::{FakeSynth, WavSink};
    use crate::speak::outputs::NeverRehearsal;
    use ptt_platform::OutFormat;
    use std::sync::atomic::AtomicBool;

    const FMT: OutFormat = OutFormat {
        sample_rate: 24_000,
        channels: 1,
    };

    fn zh() -> Lang {
        Lang::new("zh")
    }

    fn rig(
        synth: FakeSynth,
        rehearsal: Arc<dyn RehearsalState>,
    ) -> (Arc<EngineListenVoice>, Arc<FakeSynth>, Arc<WavSink>) {
        let synth = Arc::new(synth);
        let sink = Arc::new(WavSink::new(FMT));
        let v = Arc::new(EngineListenVoice::new(
            synth.clone(),
            sink.clone(),
            rehearsal,
        ));
        (v, synth, sink)
    }

    #[tokio::test(start_paused = true)]
    async fn speaks_fixed_voice_into_headphone_sink_and_ends_utterance() {
        let (v, synth, sink) = rig(FakeSynth::new(24_000, 1_000), Arc::new(NeverRehearsal));
        v.speak("你好".into(), zh(), 1.0, CancellationToken::new())
            .await
            .unwrap();
        let n = sink.samples().len();
        assert!((23_000..=25_000).contains(&n), "整句 1s 都写入耳机口：{n}");
        assert_eq!(
            synth.voices_used(),
            vec![VoiceKind::Fixed],
            "旁听朗读恒为固定音色"
        );
        assert_eq!(sink.clear_count(), 0, "正常播完不清缓冲");
    }

    /// U4b：追赶倍速 >1 时写入耳机口的 PCM 按 1/rate 缩短（整句 1s → 约 0.8s），rate=1.0 不变。
    #[tokio::test(start_paused = true)]
    async fn catchup_rate_shortens_written_pcm() {
        let (v, _s, sink) = rig(FakeSynth::new(24_000, 1_000), Arc::new(NeverRehearsal));
        v.speak("你好".into(), zh(), 1.25, CancellationToken::new())
            .await
            .unwrap();
        let n = sink.samples().len();
        assert!((18_200..=20_200).contains(&n), "1.25x 应约 19200 样本：{n}");
    }

    #[tokio::test(start_paused = true)]
    async fn writes_are_paced_not_dumped_at_once() {
        let (v, _s, sink) = rig(FakeSynth::new(24_000, 3_000), Arc::new(NeverRehearsal));
        let v2 = Arc::clone(&v);
        let h = tokio::spawn(async move {
            v2.speak("x".into(), zh(), 1.0, CancellationToken::new())
                .await
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        let n = sink.samples().len();
        assert!(n > 0, "已开始出声");
        // 领先量 ≤ LEAD_MS + 一块（350ms），远小于环形缓冲 500ms；3s 的整句绝不是一次性灌满。
        assert!(n <= 24_000 * 650 / 1000, "300ms 时最多已写 650ms：{n}");
        h.await.unwrap().unwrap();
        assert!(sink.samples().len() >= 70_000);
    }

    #[tokio::test(start_paused = true)]
    async fn cancel_mid_playback_clears_buffer_and_is_not_an_error() {
        let (v, _s, sink) = rig(FakeSynth::new(24_000, 3_000), Arc::new(NeverRehearsal));
        let tok = CancellationToken::new();
        let (v2, t2) = (Arc::clone(&v), tok.clone());
        let h = tokio::spawn(async move { v2.speak("x".into(), zh(), 1.0, t2).await });
        tokio::time::sleep(Duration::from_millis(500)).await;
        tok.cancel();
        h.await.unwrap().unwrap();
        assert_eq!(sink.clear_count(), 1, "取消 = 立即清耳机缓冲");
        assert!(sink.samples().len() < 24_000 * 1000 / 1000);
    }

    #[tokio::test(start_paused = true)]
    async fn cancel_during_synthesis_is_silent_ok() {
        let (v, _s, sink) = rig(
            FakeSynth::new(24_000, 1_000).with_delay(5_000),
            Arc::new(NeverRehearsal),
        );
        let tok = CancellationToken::new();
        let (v2, t2) = (Arc::clone(&v), tok.clone());
        let h = tokio::spawn(async move { v2.speak("x".into(), zh(), 1.0, t2).await });
        tokio::time::sleep(Duration::from_millis(100)).await;
        tok.cancel();
        h.await.unwrap().unwrap();
        assert!(sink.samples().is_empty());
    }

    /// 旁听朗读目标是自己的耳机：演练中 `Rehearsal::gate(OwnHeadphones)` 恒放行，旁听朗读不得被误静音。
    #[tokio::test(start_paused = true)]
    async fn rehearsal_does_not_mute_listen_voice() {
        let flag = Arc::new(AtomicBool::new(true));
        let (v, _s, sink) = rig(FakeSynth::new(24_000, 500), Arc::new(flag));
        v.speak("hi".into(), zh(), 1.0, CancellationToken::new())
            .await
            .unwrap();
        assert!(sink.samples().len() > 10_000, "演练中旁听朗读照常出声");
    }

    #[tokio::test(start_paused = true)]
    async fn synth_failure_maps_to_tts_fail_without_text_in_detail() {
        let (v, _s, sink) = rig(
            FakeSynth::new(24_000, 500).with_failures(vec![true]),
            Arc::new(NeverRehearsal),
        );
        let e = v
            .speak("机密译文".into(), zh(), 1.0, CancellationToken::new())
            .await
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::TtsFail);
        assert!(!format!("{e:?}").contains("机密译文"));
        assert!(sink.samples().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn sink_device_lost_maps_to_device_lost() {
        let (v, _s, sink) = rig(FakeSynth::new(24_000, 500), Arc::new(NeverRehearsal));
        sink.set_fail_kind(SinkKind::DeviceLost);
        let e = v
            .speak("x".into(), zh(), 1.0, CancellationToken::new())
            .await
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::DeviceLost);
        assert_eq!(sink.clear_count(), 1);
    }

    /// 票 80（E4）：朗读输出打不开/设备故障一律报设备问题（E_DEVICE_LOST），不得冒充合成失败，
    /// 也不得声称“已改用系统声音”（实际并没有改）。
    #[tokio::test(start_paused = true)]
    async fn output_failure_maps_to_device_lost_and_never_claims_system_voice() {
        for kind in [
            SinkKind::DriverAbsent,
            SinkKind::DriverNotLoaded,
            SinkKind::DeviceLost,
        ] {
            let (v, _s, sink) = rig(FakeSynth::new(24_000, 500), Arc::new(NeverRehearsal));
            sink.set_fail_kind(kind);
            let e = v
                .speak("x".into(), zh(), 1.0, CancellationToken::new())
                .await
                .unwrap_err();
            assert_eq!(e.code, ErrorCode::DeviceLost, "sink {kind:?} 应报设备问题");
            let msg = e.code.default_message();
            assert!(
                !msg.contains("已改用系统声音"),
                "没有改用系统声音就不得声称：{msg}"
            );
            assert!(!msg.contains("合成语音失败"), "不得冒充合成失败：{msg}");
        }
    }

    /// 默认输出是虚拟麦/聚合设备：不出声、不当作合成失败（不触发降级），只发一次白话提示（E_DEVICE_SAME，“换成耳机”）。
    #[tokio::test(start_paused = true)]
    async fn virtual_output_is_silent_with_one_notice_until_it_recovers() {
        let synth = Arc::new(FakeSynth::new(24_000, 500));
        let sink = Arc::new(WavSink::new(FMT));
        let notes: Arc<std::sync::Mutex<Vec<ErrorCode>>> = Arc::default();
        let n2 = Arc::clone(&notes);
        let v = EngineListenVoice::new(synth, sink.clone(), Arc::new(NeverRehearsal))
            .with_notice(Arc::new(move |c, _| n2.lock().unwrap().push(c)));
        sink.set_fail_kind(SinkKind::OutputIsVirtual);
        for _ in 0..3 {
            v.speak("x".into(), zh(), 1.0, CancellationToken::new())
                .await
                .unwrap();
        }
        assert_eq!(
            *notes.lock().unwrap(),
            vec![ErrorCode::DeviceSame],
            "只提示一次"
        );
        // 恢复后成功播放，再次变坏会重新提示
        sink.set_fail(false);
        v.speak("x".into(), zh(), 1.0, CancellationToken::new())
            .await
            .unwrap();
        sink.set_fail_kind(SinkKind::OutputIsVirtual);
        v.speak("x".into(), zh(), 1.0, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(notes.lock().unwrap().len(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn empty_text_is_a_noop() {
        let (v, synth, _sink) = rig(FakeSynth::new(24_000, 500), Arc::new(NeverRehearsal));
        v.speak("  ".into(), zh(), 1.0, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(synth.calls(), 0);
    }

    // ───────────── X-06：回声门控 ─────────────

    fn gated(
        risk: bool,
    ) -> (
        Arc<EngineListenVoice>,
        Arc<EchoGate>,
        Arc<crate::listen::fakes::ManualClock>,
    ) {
        use crate::speak::gate::GateCfg;
        let gate = Arc::new(EchoGate::new(GateCfg::default()));
        gate.set_listen_self_loop(risk);
        let clock = Arc::new(crate::listen::fakes::ManualClock::default());
        let v = Arc::new(
            EngineListenVoice::new(
                Arc::new(FakeSynth::new(24_000, 1_000)),
                Arc::new(WavSink::new(FMT)),
                Arc::new(NeverRehearsal),
            )
            .with_gate(gate.clone(), clock.clone()),
        );
        (v, gate, clock)
    }

    /// 自环风险（采集排除不了本进程声音）下：朗读期间系统声音路径被门控，结束后有冷却，且不碰发言侧的 `playing`。
    #[tokio::test(start_paused = true)]
    async fn gate_is_held_during_playback_when_self_loop_risk_and_released_with_cooldown() {
        use crate::speak::gate::GatePath;
        let (v, gate, clock) = gated(true);
        let v2 = Arc::clone(&v);
        let h = tokio::spawn(async move {
            v2.speak("x".into(), zh(), 1.0, CancellationToken::new())
                .await
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(gate.is_listen_playing(), "出声期间 gate 置位");
        assert!(gate.is_muted(GatePath::System, clock.now_ms()));
        assert!(
            !gate.is_muted(GatePath::Mic, clock.now_ms()),
            "麦克风路径不受旁听朗读影响"
        );
        assert!(!gate.is_playing(), "不占用发言侧的 playing 标志");
        h.await.unwrap().unwrap();
        assert!(!gate.is_listen_playing(), "播完即释放");
        clock.advance(100);
        // 冷却内仍静音（尾音不被回采），冷却后放开
        assert!(
            gate.is_muted(GatePath::System, clock.now_ms()),
            "冷却期内仍静音"
        );
        clock.advance(500);
        assert!(!gate.is_muted(GatePath::System, clock.now_ms()));
    }

    /// 默认（tap 能排除本进程声音）：不门控，朗读期间对方说话不会被误静音。
    #[tokio::test(start_paused = true)]
    async fn gate_untouched_when_capture_excludes_self() {
        use crate::speak::gate::GatePath;
        let (v, gate, clock) = gated(false);
        let v2 = Arc::clone(&v);
        let h = tokio::spawn(async move {
            v2.speak("x".into(), zh(), 1.0, CancellationToken::new())
                .await
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!gate.is_listen_playing());
        assert!(!gate.is_muted(GatePath::System, clock.now_ms()));
        h.await.unwrap().unwrap();
        assert!(!gate.is_muted(GatePath::System, clock.now_ms()));
    }

    /// 取消/出错也必须释放门控（guard 的 Drop），不能把系统声音永久静音。
    #[tokio::test(start_paused = true)]
    async fn gate_is_released_when_cancelled_mid_playback() {
        let (v, gate, _clock) = gated(true);
        let tok = CancellationToken::new();
        let (v2, t2) = (Arc::clone(&v), tok.clone());
        let h = tokio::spawn(async move { v2.speak("x".into(), zh(), 1.0, t2).await });
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(gate.is_listen_playing());
        tok.cancel();
        h.await.unwrap().unwrap();
        assert!(!gate.is_listen_playing());
    }

    // ───────────── X-16：取消时 20ms 淡出 ─────────────

    /// 出声中取消：先清缓冲，再补一段 20ms 线性淡出尾（不是硬切）；尾长恰为 20ms，远小于 150ms 归零上限。
    #[tokio::test(start_paused = true)]
    async fn cancel_mid_playback_ends_with_a_20ms_fade_out_tail() {
        let (v, _s, sink) = rig(FakeSynth::new(24_000, 3_000), Arc::new(NeverRehearsal));
        let tok = CancellationToken::new();
        let (v2, t2) = (Arc::clone(&v), tok.clone());
        let h = tokio::spawn(async move { v2.speak("x".into(), zh(), 1.0, t2).await });
        tokio::time::sleep(Duration::from_millis(500)).await;
        let before = sink.samples().len();
        tok.cancel();
        h.await.unwrap().unwrap();
        assert_eq!(sink.clear_count(), 1);
        let all = sink.samples();
        let tail = &all[before..];
        assert_eq!(tail.len(), 480, "20ms @24kHz 的淡出尾");
        let peak = |s: &[f32]| s.iter().fold(0.0_f32, |m, x| m.max(x.abs()));
        assert!(
            peak(&tail[..120]) > 0.05,
            "尾巴从当前播放位置接着出声，不是静音"
        );
        assert!(
            peak(&tail[360..]) < peak(&tail[..120]) * 0.35,
            "包络线性衰减到接近 0：首段 {} 末段 {}",
            peak(&tail[..120]),
            peak(&tail[360..])
        );
        assert!(tail.last().unwrap().abs() < 0.01);
    }

    /// 合成阶段取消：什么都没播过，不写淡出尾。
    #[tokio::test(start_paused = true)]
    async fn cancel_during_synthesis_writes_no_fade_tail() {
        let (v, _s, sink) = rig(
            FakeSynth::new(24_000, 1_000).with_delay(5_000),
            Arc::new(NeverRehearsal),
        );
        let tok = CancellationToken::new();
        let (v2, t2) = (Arc::clone(&v), tok.clone());
        let h = tokio::spawn(async move { v2.speak("x".into(), zh(), 1.0, t2).await });
        tokio::time::sleep(Duration::from_millis(100)).await;
        tok.cancel();
        h.await.unwrap().unwrap();
        assert!(sink.samples().is_empty());
    }
}
