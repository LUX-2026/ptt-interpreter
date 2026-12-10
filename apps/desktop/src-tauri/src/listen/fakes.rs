//! 旁听链路的 fake 后端与测试台：真实 sherpa 模型/系统声音 tap 不可用时（CI、无模型机器）组装并驱动真实 actor。
//! `tests/e2e_replay.rs` 与本模块单测共用。启用真实后端见 docs/pitfalls.md「W2 旁听 actor」。

// 测试支撑代码（e2e 与单测共用，不进业务路径）：失败即 panic。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ptt_asr::{AsrEngine, AsrError};
use ptt_audio::{VadEngine, VadError};
use ptt_core::{AppError, Chain, Event};
use ptt_platform::mock;
use ptt_platform::{AudioFrame, BoxFuture, FrameSource};
use ptt_translate::fake::{FakeTranslator, Step};
use tokio_util::sync::CancellationToken;

use super::glue::{AppFeedback, AppSink};
use super::ports::{
    AsrAdapter, AsrFactory, BacklogEvent, FeedbackSlot, LangHintEvent, ListenAsr,
    ListenHealthEvent, ListenSink, ListenVoice, SinkSlot, SpeakerTag, SpeakerTagger, SubtitleDraft,
    SubtitleFinal, SubtitlePatch, VadFactory,
};
use super::{ListenDeps, ListenPipeline, DEFAULT_TICK};
use crate::composition::pipeline::FanOutPipeline;
use crate::composition::Services;
use crate::ipc::{AppState, Applied, Outbound};
use crate::speak::fakes::FakeAsr;
use crate::speak::MonotonicClock;

/// 能量 VAD：帧 RMS 超阈值即语音（替代 Silero，纯算法、确定性）。
pub struct EnergyVad;

impl VadEngine for EnergyVad {
    fn frame_len(&self) -> usize {
        512
    }
    fn probability(&mut self, frame: &[f32]) -> Result<f32, VadError> {
        let rms = (frame.iter().map(|s| s * s).sum::<f32>() / frame.len() as f32).sqrt();
        Ok(if rms > 0.01 { 0.95 } else { 0.02 })
    }
}

pub struct EnergyVadFactory;

impl VadFactory for EnergyVadFactory {
    fn create(&self) -> Result<Box<dyn VadEngine + Send>, VadError> {
        Ok(Box::new(EnergyVad))
    }
}

/// 会“坏”的 VAD 工厂：每个新建的引擎共享一个推理计数，在 `fail_from..fail_from+fail_count` 次 `probability` 调用上返回 `Err`
/// （`fail_count = u32::MAX` = 此后永远失败）；其余调用同 [`EnergyVad`]。`creates()` = 工厂被调用（含重建）的次数。
pub struct FlakyVadFactory {
    calls: Arc<AtomicU32>,
    creates: AtomicU32,
    fail_from: u32,
    fail_count: u32,
}

impl FlakyVadFactory {
    pub fn new(fail_from: u32, fail_count: u32) -> Self {
        Self {
            calls: Arc::new(AtomicU32::new(0)),
            creates: AtomicU32::new(0),
            fail_from,
            fail_count,
        }
    }
    pub fn creates(&self) -> u32 {
        self.creates.load(Ordering::SeqCst)
    }
}

struct FlakyVad {
    inner: EnergyVad,
    calls: Arc<AtomicU32>,
    fail_from: u32,
    fail_count: u32,
}

impl VadEngine for FlakyVad {
    fn frame_len(&self) -> usize {
        self.inner.frame_len()
    }
    fn probability(&mut self, frame: &[f32]) -> Result<f32, VadError> {
        let n = self.calls.fetch_add(1, Ordering::SeqCst);
        if n >= self.fail_from && n - self.fail_from < self.fail_count {
            return Err(VadError::Engine("injected".into()));
        }
        self.inner.probability(frame)
    }
}

impl VadFactory for FlakyVadFactory {
    fn create(&self) -> Result<Box<dyn VadEngine + Send>, VadError> {
        self.creates.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(FlakyVad {
            inner: EnergyVad,
            calls: Arc::clone(&self.calls),
            fail_from: self.fail_from,
            fail_count: self.fail_count,
        }))
    }
}

/// 一次性工厂：把预先造好的识别引擎交出去（第二次 `create` 报模型不可用）。
pub struct OnceAsrFactory(Mutex<Option<Box<dyn ListenAsr>>>);

impl OnceAsrFactory {
    pub fn new(engine: Box<dyn ListenAsr>) -> Self {
        Self(Mutex::new(Some(engine)))
    }
    /// 按脚本返回识别结果的 `FakeAsr`。
    pub fn scripted(script: Vec<Result<&str, &str>>) -> Self {
        Self::new(Box::new(AsrAdapter(FakeAsr::new(script))))
    }
}

impl AsrFactory for OnceAsrFactory {
    fn create(&self) -> Result<Box<dyn ListenAsr>, AsrError> {
        self.0
            .lock()
            .map_err(|_| AsrError::ModelUnavailable("poisoned".into()))?
            .take()
            .ok_or_else(|| AsrError::ModelUnavailable("fake asr already taken".into()))
    }
}

/// 永远加载失败的识别引擎工厂（模型缺失）。
pub struct MissingAsrFactory;

impl AsrFactory for MissingAsrFactory {
    fn create(&self) -> Result<Box<dyn ListenAsr>, AsrError> {
        Err(AsrError::ModelUnavailable("missing".into()))
    }
}

/// 可重复创建的识别工厂：采集重启/设备重建会再次装载引擎，一次性工厂（[`OnceAsrFactory`]）
/// 在第二轮会报“模型不可用”，把重建测成“采集失败”。
pub struct RepeatAsrFactory(Vec<Result<&'static str, &'static str>>);

impl RepeatAsrFactory {
    /// 按脚本返回识别结果的 `FakeAsr`（每次 `create` 都给一份新的同脚本实例）。
    pub fn scripted(script: Vec<Result<&'static str, &'static str>>) -> Self {
        Self(script)
    }
}

impl AsrFactory for RepeatAsrFactory {
    fn create(&self) -> Result<Box<dyn ListenAsr>, AsrError> {
        Ok(Box::new(AsrAdapter(FakeAsr::new(self.0.clone()))))
    }
}

/// 识别引擎：每次返回文本并携带指定的引擎语种标签（`zh`/`en`/`<|zh/en|>`…，与原样标签同形，09c）。
pub struct LangAsr {
    pub text: String,
    pub lang: &'static str,
}

impl ListenAsr for LangAsr {
    fn transcribe(&mut self, _: &[f32], _: u32) -> Result<super::ports::AsrOut, AsrError> {
        Ok(super::ports::AsrOut {
            text: self.text.clone(),
            lang: Some(self.lang.to_string()),
        })
    }
}

impl AsrEngine for LangAsr {
    fn transcribe(&mut self, _: &[f32], _: u32) -> Result<String, AsrError> {
        Ok(self.text.clone())
    }

    /// 发言链路（`HubSpeakAsr`）走的是 `AsrEngine::transcribe_labeled`：替身也要给标签，否则发言侧永远拿不到（与 `ListenAsr` 同源）。
    fn transcribe_labeled(
        &mut self,
        _: &[f32],
        _: u32,
    ) -> Result<ptt_asr::Transcription, AsrError> {
        Ok(ptt_asr::Transcription {
            text: self.text.clone(),
            lang: Some(self.lang.to_string()),
        })
    }
}

/// 收集所有事件的出口。
#[derive(Default)]
pub struct CollectSink {
    pub drafts: Mutex<Vec<SubtitleDraft>>,
    pub finals: Mutex<Vec<SubtitleFinal>>,
    pub patches: Mutex<Vec<SubtitlePatch>>,
    pub backlogs: Mutex<Vec<BacklogEvent>>,
    pub hints: Mutex<Vec<LangHintEvent>>,
    pub healths: Mutex<Vec<ListenHealthEvent>>,
    /// `room_leg` 的每次调用（N-1293）：`Some(active)` / `Some(failed)` / `None`。
    pub room_legs: Mutex<Vec<Option<crate::quick::RoomLegSnap>>>,
    /// `save_paused` 的每次调用（`true` = 暂停保存，`false` = 恢复）。
    pub save_pauses: Mutex<Vec<bool>>,
    /// `tts_skipped` 的每次调用（`(utt_id, reason)`）。
    pub skipped: Mutex<Vec<(u64, &'static str)>>,
    /// `playback_backlog` 的每次调用（`(depth, skipped_utt_ids)`）。
    pub playback: Mutex<Vec<(usize, Vec<u64>)>>,
    /// `playback_backlog` 每次调用带的倍速（与 `playback` 同序，U4b）。
    pub rates: Mutex<Vec<f32>>,
    /// `diar_degraded` 的每次调用（V2-07）。
    pub diar_degrades: Mutex<Vec<&'static str>>,
    /// `tap_caps` 的每次调用（AC-01 声道探测完成）。
    pub caps: Mutex<Vec<ptt_platform::TapCaps>>,
    /// `asr_backlog` 每次调用带的队列深度（ORD-4）。
    pub asr_backlogs: Mutex<Vec<u32>>,
    /// 听状态快照（#153）的每次上报；`None` = 没在听时的清空。
    pub statuses: Mutex<Vec<Option<crate::quick::ListenStatusSnap>>>,
}

/// 手动推进的毫秒时钟（健康检测的 3 秒/10 秒阈值测试用，不真等）。
#[derive(Default)]
pub struct ManualClock(std::sync::atomic::AtomicU64);

impl ManualClock {
    pub fn advance(&self, ms: u64) {
        self.0.fetch_add(ms, Ordering::SeqCst);
    }
}

impl ptt_translate::Clock for ManualClock {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

fn snap<T: Clone>(m: &Mutex<Vec<T>>) -> Vec<T> {
    m.lock().map(|g| g.clone()).unwrap_or_default()
}

impl CollectSink {
    pub fn drafts(&self) -> Vec<SubtitleDraft> {
        snap(&self.drafts)
    }
    pub fn finals(&self) -> Vec<SubtitleFinal> {
        snap(&self.finals)
    }
    pub fn patches(&self) -> Vec<SubtitlePatch> {
        snap(&self.patches)
    }
    pub fn backlogs(&self) -> Vec<BacklogEvent> {
        snap(&self.backlogs)
    }
    pub fn hints(&self) -> Vec<LangHintEvent> {
        snap(&self.hints)
    }
    pub fn healths(&self) -> Vec<ListenHealthEvent> {
        snap(&self.healths)
    }
    pub fn room_legs(&self) -> Vec<Option<crate::quick::RoomLegSnap>> {
        snap(&self.room_legs)
    }
    pub fn save_pauses(&self) -> Vec<bool> {
        snap(&self.save_pauses)
    }
    pub fn skipped(&self) -> Vec<(u64, &'static str)> {
        snap(&self.skipped)
    }
    pub fn playback(&self) -> Vec<(usize, Vec<u64>)> {
        snap(&self.playback)
    }
    pub fn tap_caps_events(&self) -> Vec<ptt_platform::TapCaps> {
        snap(&self.caps)
    }
    pub fn asr_backlogs(&self) -> Vec<u32> {
        snap(&self.asr_backlogs)
    }
    /// 最近一次听状态快照（#153）；`None` = 还没上报过，或最近一次是“没在听”。
    pub fn last_status(&self) -> Option<crate::quick::ListenStatusSnap> {
        self.statuses
            .lock()
            .ok()
            .and_then(|g| g.last().cloned().flatten())
    }
}

fn push<T>(m: &Mutex<Vec<T>>, v: T) {
    if let Ok(mut g) = m.lock() {
        g.push(v);
    }
}

impl ListenSink for CollectSink {
    fn subtitle_draft(&self, e: SubtitleDraft) {
        push(&self.drafts, e);
    }
    fn subtitle_final(&self, e: SubtitleFinal) {
        push(&self.finals, e);
    }
    fn subtitle_patch(&self, e: SubtitlePatch) {
        push(&self.patches, e);
    }
    fn backlog_level(&self, e: BacklogEvent) {
        push(&self.backlogs, e);
    }
    fn lang_hint(&self, e: LangHintEvent) {
        push(&self.hints, e);
    }
    fn listen_health(&self, e: ListenHealthEvent) {
        push(&self.healths, e);
    }
    fn room_leg(&self, snap: Option<crate::quick::RoomLegSnap>) {
        push(&self.room_legs, snap);
    }
    fn listen_status(&self, snap: Option<crate::quick::ListenStatusSnap>) {
        push(&self.statuses, snap);
    }
    fn save_paused(&self, paused: bool) {
        push(&self.save_pauses, paused);
    }
    fn tts_skipped(&self, utt_id: u64, reason: &'static str) {
        push(&self.skipped, (utt_id, reason));
    }
    fn playback_backlog(&self, depth: usize, rate: f32, skipped_utt_ids: Vec<u64>) {
        push(&self.playback, (depth, skipped_utt_ids));
        push(&self.rates, rate);
    }
    fn diar_degraded(&self, reason: &'static str) {
        push(&self.diar_degrades, reason);
    }
    fn tap_caps(&self, caps: ptt_platform::TapCaps) {
        push(&self.caps, caps);
    }
    fn asr_backlog(&self, depth: u32) {
        push(&self.asr_backlogs, depth);
    }
}

/// 说话人标注：固定返回标签。
pub struct FixedTagger(pub &'static str);

impl SpeakerTagger for FixedTagger {
    fn tag(&self, _: u64, _: &[f32]) -> Option<String> {
        Some(self.0.to_string())
    }
}

/// 说话人标注：恒返回「无标签」，并记录被标注过的句（AC-03 去重清槽用例据此查槽）。
#[derive(Default)]
pub struct NoneTagger {
    seen: Mutex<Vec<u64>>,
}

impl NoneTagger {
    /// 收到过的句 id（按标注调用顺序）。
    pub fn seen(&self) -> Vec<u64> {
        self.seen.lock().map(|v| v.clone()).unwrap_or_default()
    }
}

impl SpeakerTagger for NoneTagger {
    fn tag(&self, utt_id: u64, _: &[f32]) -> Option<String> {
        push(&self.seen, utt_id);
        None
    }
}

/// 说话人标注：`Some(..)` 存在但档位是 `off`（`enabled() == false`）——生产 `perf.diarization="off"` 的真实形态
/// （`Diarizer::new` 成功，所以 tagger 恒 `Some(DiarTagger)`）。用于证明关标注时合并窗口与零等待照旧。
#[derive(Default)]
pub struct OffTagger;

impl SpeakerTagger for OffTagger {
    fn tag(&self, _: u64, _: &[f32]) -> Option<String> {
        None
    }

    fn enabled(&self) -> bool {
        false
    }
}

/// 说话人标注：固定返回“不确定”标签，并在第一次带一个降级原因（测试 V2-04/V2-07 的整条链）。
/// 说话人标注故意慢返回（AC3-a）：阻塞 `delay` 后给固定标签，用来证明定稿不等标注。
pub struct DelayedTagger {
    pub label: &'static str,
    pub delay: Duration,
}

impl SpeakerTagger for DelayedTagger {
    fn tag(&self, _: u64, _: &[f32]) -> Option<String> {
        std::thread::sleep(self.delay);
        Some(self.label.to_string())
    }
}

pub struct UncertainTagger(pub &'static str, pub std::sync::atomic::AtomicBool);

impl SpeakerTagger for UncertainTagger {
    fn tag(&self, _: u64, _: &[f32]) -> Option<String> {
        Some(self.0.to_string())
    }
    fn tag_ex(&self, _: u64, _: &[f32]) -> Option<SpeakerTag> {
        let first = !self.1.swap(true, Ordering::SeqCst);
        Some(SpeakerTag {
            label: self.0.to_string(),
            uncertain: true,
            degraded: first.then_some("extract_failures"),
        })
    }
}

/// 假朗读：记录文本；`hold` 时一直播到被取消。
#[derive(Default)]
pub struct FakeVoice {
    pub spoken: Mutex<Vec<String>>,
    /// 因取消而结束的次数（`hold` 模式）。
    pub cancelled: Arc<AtomicU32>,
    pub hold: bool,
    /// 每次朗读都失败（合成/播放失败：验证 `tts_skipped{failed}`）。
    pub fail: bool,
    /// 每次朗读收到的追赶倍速（U4b）。
    pub rates: Mutex<Vec<f32>>,
    /// `hold` 模式下让当前这句“播完”：`notify_one` 后 `speak` 正常返回（GA-3 播完/恢复测试）。
    pub release: Arc<tokio::sync::Notify>,
}

impl FakeVoice {
    pub fn spoken(&self) -> Vec<String> {
        snap(&self.spoken)
    }
    pub fn rates(&self) -> Vec<f32> {
        snap(&self.rates)
    }
}

impl ListenVoice for FakeVoice {
    fn speak(
        &self,
        text: String,
        _lang: ptt_core::Lang,
        rate: f32,
        cancel: CancellationToken,
    ) -> BoxFuture<Result<(), AppError>> {
        push(&self.spoken, text);
        push(&self.rates, rate);
        let (hold, fail) = (self.hold, self.fail);
        let cancelled = Arc::clone(&self.cancelled);
        let release = Arc::clone(&self.release);
        Box::pin(async move {
            if fail {
                return Err(AppError::new(ptt_core::ErrorCode::TtsFail));
            }
            if hold {
                tokio::select! {
                    _ = cancel.cancelled() => {
                        cancelled.fetch_add(1, Ordering::SeqCst);
                    }
                    _ = release.notified() => {}
                }
            }
            Ok(())
        })
    }
}

/// 在真实时间里轮询直到条件成立（最长 `secs` 秒）；超时返回 false。
pub async fn wait_until(secs: u64, mut cond: impl FnMut() -> bool) -> bool {
    let deadline = std::time::Instant::now() + Duration::from_secs(secs);
    while std::time::Instant::now() < deadline {
        if cond() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    cond()
}

/// 合成测试音频（16kHz 单声道）：依次是 `tone_ms` 毫秒的 220Hz 正弦与 `gap_ms` 毫秒静音，前后各留 500ms 静音。
pub fn tone_stream(tones: usize, tone_ms: usize, gap_ms: usize) -> Vec<f32> {
    let rate = 16_000usize;
    let mut out = vec![0.0; rate / 2];
    for _ in 0..tones {
        out.extend(
            (0..rate * tone_ms / 1000)
                .map(|i| 0.3 * (2.0 * std::f32::consts::PI * 220.0 * i as f32 / rate as f32).sin()),
        );
        out.extend(std::iter::repeat_n(0.0, rate * gap_ms / 1000));
    }
    out
}

/// `Rig::play` 允许的「已推入但 actor 还没消费」的帧数上限。mock 采集的 broadcast 容量是
/// 64 帧（6.4s）：短流（≤ 这么多帧）一次推完，与旧行为一致；只有会撑爆容量的长流才等 actor
/// 消费——这样既有用例（合并窗口按音频时间线判）的时序不被改变，长流也不再靠 `yield_now` 的运气。
const FEED_AHEAD: u64 = 56;

/// 装配好的旁听测试台：真实 actor + `AppState`（状态机）+ mock 平台采集 + fake 后端。
pub struct Rig {
    pub state: AppState,
    pub pipeline: Arc<ListenPipeline>,
    pub caps: mock::MockHandles,
    pub sink: Arc<CollectSink>,
    pub tr: Arc<FakeTranslator>,
    pub voice: Arc<FakeVoice>,
    pub peer_texts: Arc<Mutex<Vec<String>>>,
    pub peer_speech: Arc<Mutex<Vec<u32>>>,
    /// 经 `AppState` 产生的全部对外事件（相位、字幕之外的 UiEvent 映射、错误横幅…），按发出顺序。
    pub emitted: Arc<Mutex<Vec<Outbound>>>,
    /// 会话库（内存实现）的写故障注入：设为 `Some(StoreError::DiskFull)` 即模拟磁盘满。
    pub write_fault: Arc<Mutex<Option<ptt_store::StoreError>>>,
    /// 云腿音频槽：单测可动态切换 `active`/`suspended` 测试运行中互斥边界。
    pub cloud: Arc<crate::listen::ports::CloudAudioSlot>,
}

/// 假流式识别：喂进多少样本就“说出”多少字（每 `samples_per_char` 个样本多一个字，取自 `words`），可带固定终止符时间。
pub struct FakeStreaming {
    words: Vec<char>,
    samples_per_char: usize,
    fed: usize,
    terminator: Option<(usize, f32)>,
}

impl ptt_asr::StreamingAsr for FakeStreaming {
    fn accept(&mut self, samples: &[f32], _: u32) -> Result<(), AsrError> {
        self.fed += samples.len();
        Ok(())
    }
    fn partial(&mut self) -> Result<String, AsrError> {
        let n = (self.fed / self.samples_per_char).min(self.words.len());
        Ok(self.words[..n].iter().collect())
    }
    fn reset(&mut self) {
        self.fed = 0;
    }
    fn last_terminator_time_s(&mut self) -> Result<Option<f32>, AsrError> {
        let n = (self.fed / self.samples_per_char).min(self.words.len());
        Ok(self.terminator.filter(|(k, _)| n > *k).map(|(_, t)| t))
    }
}

/// 假草稿工厂：`enabled` 可在运行中翻转；`fail` 时 `create` 报模型缺失（验证“静默无草稿”）。
pub struct FakeDraftFactory {
    pub enabled: Arc<std::sync::atomic::AtomicBool>,
    pub fail: bool,
    pub text: &'static str,
    /// 每多少个样本多一个字（16kHz：1600 = 0.1s/字）。
    pub samples_per_char: usize,
    /// `(字序号, 秒)`：文本长度超过该序号后，终止符出现在该时间（提前切句测试）。
    pub terminator: Option<(usize, f32)>,
}

impl FakeDraftFactory {
    pub fn new(text: &'static str) -> Self {
        Self {
            enabled: Arc::new(std::sync::atomic::AtomicBool::new(true)),
            fail: false,
            text,
            samples_per_char: 1600,
            terminator: None,
        }
    }
}

impl super::ports::DraftFactory for FakeDraftFactory {
    fn enabled(&self) -> bool {
        self.enabled.load(Ordering::SeqCst)
    }
    fn create(&self) -> Result<Box<dyn ptt_asr::StreamingAsr + Send>, AsrError> {
        if self.fail {
            return Err(AsrError::ModelUnavailable("asr_stream".into()));
        }
        Ok(Box::new(FakeStreaming {
            words: self.text.chars().collect(),
            samples_per_char: self.samples_per_char,
            fed: 0,
            terminator: self.terminator,
        }))
    }
}

/// 固定方案标注（测试缺省：恒本地；需要混源的测试传可变实现）。
pub struct ConstScheme(pub ptt_store::SourceTag);

impl super::ports::SchemeSource for ConstScheme {
    fn current(&self) -> ptt_store::SourceTag {
        self.0.clone()
    }
}

/// 装配选项。
pub struct RigOpts {
    pub asr: Box<dyn AsrFactory>,
    pub tr: Vec<Step>,
    /// 旧三态的兼容写法：`subtitle` → `listen.voice=false`，`voice`/`both` → `listen.voice=true`
    /// （测试台只关心「念不念」；翻译字幕意愿固定开）。
    pub output: &'static str,
    pub tagger: Option<Arc<dyn SpeakerTagger>>,
    pub voice_hold: bool,
    /// 朗读恒失败（`FakeVoice::fail`）。
    pub voice_fail: bool,
    pub tick: Duration,
    /// 覆盖翻译后端（默认用 `tr` 脚本的 `FakeTranslator`）。
    pub translator: Option<Arc<dyn ptt_translate::Translator>>,
    /// 覆盖时钟（默认真实单调时钟）；健康检测测试传 [`ManualClock`]。
    pub clock: Option<Arc<dyn ptt_translate::Clock>>,
    /// 覆盖 VAD 工厂（默认 `EnergyVadFactory`）；自愈测试传 [`FlakyVadFactory`]。
    pub vad: Option<Arc<dyn VadFactory>>,
    /// 草稿（流式）工厂（默认无草稿通道）。
    pub draft: Option<Arc<dyn super::ports::DraftFactory>>,
    /// 识别落盘目录（默认 `None` = 内存保存）。
    pub spill_dir: Option<std::path::PathBuf>,
    /// 方案标注来源（默认恒本地）；混源测试传可变实现。
    pub scheme: Option<Arc<dyn super::ports::SchemeSource>>,
    /// 额外的配置补丁（如 `{"lang":{"per_sentence":true}}`），在听侧基础补丁之外应用。
    pub config_patch: Option<serde_json::Value>,
    /// 方案端口（#123）：传入时出口走生产同款 `LocalListenSink` 装饰，测试可订阅端口事件。
    pub link: Option<Arc<ptt_core::interpreter::LocalInterpreter>>,
}

impl RigOpts {
    pub fn new(asr: Box<dyn AsrFactory>, tr: Vec<Step>) -> Self {
        Self {
            asr,
            tr,
            output: "subtitle",
            tagger: None,
            voice_hold: false,
            voice_fail: false,
            tick: DEFAULT_TICK,
            translator: None,
            clock: None,
            vad: None,
            draft: None,
            spill_dir: None,
            scheme: None,
            config_patch: None,
            link: None,
        }
    }
}

impl Rig {
    /// 必须在 tokio 运行时内调用。
    pub fn new(o: RigOpts) -> Self {
        let (_s, caps) = mock::build();
        let svc = Services::in_memory();
        // 换成带写故障注入的内存库（此时还没有任何会话/句子）。
        let mem = ptt_store::MemoryStore::new();
        let write_fault = mem.write_fault_handle();
        *svc.store
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Box::new(mem);
        // UX-8/GC-1：listen.enabled 默认 false；测试台要驱动采集，必须显式开启翻译字幕。
        // 「说话并入字幕」后朗读是独立的 `listen.voice`，旧三态由 `o.output` 兼容映射。
        // N-1112：短段合并默认 1s 会在现有用例里推迟所有无标点句的翻译；
        // 测试台默认关掉合并（merge_gap_ms=0），需要验证合并的用例用 config_patch 显式打开。
        let voice = !matches!(o.output, "subtitle");
        svc.config
            .set_patch(&serde_json::json!({
                "listen": { "voice": voice, "enabled": true, "merge_gap_ms": 0 }
            }))
            .expect("listen.enabled/voice patch");
        if let Some(p) = &o.config_patch {
            svc.config.set_patch(p).expect("config patch");
        }
        let tr = Arc::new(FakeTranslator::new(o.tr));
        let voice = Arc::new(FakeVoice {
            hold: o.voice_hold,
            fail: o.voice_fail,
            ..FakeVoice::default()
        });
        let sink_slot = Arc::new(SinkSlot::default());
        let fb_slot = Arc::new(FeedbackSlot::default());
        let cloud = Arc::new(crate::listen::ports::CloudAudioSlot::default());
        let deps = ListenDeps {
            capture: caps.capture.clone(),
            room_mic: caps.room_mic.clone(),
            // 测试默认按“输出不是耳机”处理；要测耳机分支的用例自行覆盖。
            aec_eligible: Arc::new(|| true),
            perms: caps.perms.clone(),
            system_audio_perm: caps.system_audio_perm.clone(),
            gate: Arc::clone(&svc.echo_gate),
            asr: Arc::from(o.asr),
            vad: o.vad.unwrap_or_else(|| Arc::new(EnergyVadFactory)),
            draft: o.draft,
            translator: o.translator.unwrap_or_else(|| tr.clone()),
            store: Arc::clone(&svc.store),
            sink: sink_slot.clone(),
            cloud: Arc::clone(&cloud),
            terms: Arc::clone(&svc.terms),
            feedback: fb_slot.clone(),
            peer: Arc::clone(&svc.peer),
            tagger: o.tagger,
            voice: Some(voice.clone()),
            clock: o.clock.unwrap_or_else(|| Arc::new(MonotonicClock::new())),
            tick: o.tick,
            spill_dir: o.spill_dir,
            scheme: o
                .scheme
                .unwrap_or_else(|| Arc::new(ConstScheme(ptt_store::SourceTag::local()))),
        };
        let peer_texts = Arc::new(Mutex::new(Vec::new()));
        let peer_speech = Arc::new(Mutex::new(Vec::new()));
        {
            let t = Arc::clone(&peer_texts);
            svc.peer.bind_text(Arc::new(move |s| push(&t, s)));
            let p = Arc::clone(&peer_speech);
            svc.peer.bind_speech(Arc::new(move |d| push(&p, d)));
        }
        let pipeline = ListenPipeline::spawn(deps, &tokio::runtime::Handle::current());
        let svc = svc.with_pipeline(Arc::new(FanOutPipeline::new(vec![pipeline.clone()])));
        let state = AppState::with_services(svc);
        let sink = Arc::new(CollectSink::default());
        let emitted: Arc<Mutex<Vec<Outbound>>> = Arc::new(Mutex::new(Vec::new()));
        {
            let e = Arc::clone(&emitted);
            fb_slot.bind(Arc::new(AppFeedback {
                state: state.clone(),
                send: Arc::new(move |a: &Applied| {
                    if let Ok(mut g) = e.lock() {
                        g.extend(a.events.iter().cloned());
                    }
                }),
            }));
        }
        // 事件出口：同时进收集器（便于断言字段）与 `emitted`（便于断言信封/顺序）。
        struct Both {
            inner: AppSink,
            collect: Arc<CollectSink>,
        }
        impl ListenSink for Both {
            fn subtitle_draft(&self, e: SubtitleDraft) {
                self.collect.subtitle_draft(e.clone());
                self.inner.subtitle_draft(e);
            }
            fn subtitle_final(&self, e: SubtitleFinal) {
                self.collect.subtitle_final(e.clone());
                self.inner.subtitle_final(e);
            }
            fn subtitle_patch(&self, e: SubtitlePatch) {
                self.collect.subtitle_patch(e.clone());
                self.inner.subtitle_patch(e);
            }
            fn backlog_level(&self, e: BacklogEvent) {
                self.collect.backlog_level(e.clone());
                self.inner.backlog_level(e);
            }
            fn lang_hint(&self, e: LangHintEvent) {
                self.collect.lang_hint(e.clone());
                self.inner.lang_hint(e);
            }
            fn listen_health(&self, e: ListenHealthEvent) {
                self.collect.listen_health(e);
                self.inner.listen_health(e);
            }
            fn room_leg(&self, snap: Option<crate::quick::RoomLegSnap>) {
                self.collect.room_leg(snap.clone());
                self.inner.room_leg(snap);
            }
            fn listen_status(&self, snap: Option<crate::quick::ListenStatusSnap>) {
                self.collect.listen_status(snap.clone());
                self.inner.listen_status(snap);
            }
            fn save_paused(&self, paused: bool) {
                self.collect.save_paused(paused);
                self.inner.save_paused(paused);
            }
            fn tts_skipped(&self, utt_id: u64, reason: &'static str) {
                self.collect.tts_skipped(utt_id, reason);
                self.inner.tts_skipped(utt_id, reason);
            }
            fn playback_backlog(&self, depth: usize, rate: f32, skipped: Vec<u64>) {
                self.collect.playback_backlog(depth, rate, skipped.clone());
                self.inner.playback_backlog(depth, rate, skipped);
            }
            fn diar_degraded(&self, reason: &'static str) {
                self.collect.diar_degraded(reason);
                self.inner.diar_degraded(reason);
            }
            fn tap_caps(&self, caps: ptt_platform::TapCaps) {
                self.collect.tap_caps(caps.clone());
                self.inner.tap_caps(caps);
            }
            fn asr_backlog(&self, depth: u32) {
                self.collect.asr_backlog(depth);
                self.inner.asr_backlog(depth);
            }
        }
        let e = Arc::clone(&emitted);
        let out_sink: Arc<dyn ListenSink> = Arc::new(Both {
            inner: AppSink {
                state: state.clone(),
                send: Arc::new(move |o: &Outbound| {
                    if let Ok(mut g) = e.lock() {
                        g.push(o.clone());
                    }
                }),
            },
            collect: Arc::clone(&sink),
        });
        // #123：需要断言端口事件的用例，走生产同款装饰器（端口只是同源第二订阅线）。
        let out_sink = match &o.link {
            Some(interp) => Arc::new(crate::composition::link::LocalListenSink::new(
                out_sink,
                Arc::clone(interp),
            )) as Arc<dyn ListenSink>,
            None => out_sink,
        };
        sink_slot.bind(out_sink);
        Self {
            state,
            pipeline,
            caps,
            sink,
            tr,
            voice,
            peer_texts,
            peer_speech,
            emitted,
            write_fault,
            cloud,
        }
    }

    /// 开会话（旁听开始采集）。等采集真正启动后返回。
    pub async fn start_session(&self) {
        self.state.session_start().expect("session_start");
        assert!(
            wait_until(5, || self.caps.capture.is_active()).await,
            "采集应在 5 秒内启动"
        );
    }

    /// 同室收音（票 A2）：开会话并等**房间麦**真正启动后返回。
    pub async fn start_session_room(&self) {
        self.state.session_start().expect("session_start");
        assert!(
            wait_until(5, || self.caps.room_mic.is_active()).await,
            "房间麦采集应在 5 秒内启动"
        );
    }

    /// 等“both”听源真正就绪：系统腿已出帧，且 actor 侧房间腿已进入 Running。
    ///
    /// 只等设备层 `room_mic.is_active()` 不够（issue #33）：`MockMic::start` 返回后
    /// `is_active()` 立即为 true，但 actor 可能还没处理完 `RoomStarted` / `RoomVadReady`；
    /// 此时切到云端会命中迟到消息的云接管分支，把已经打开的房间麦句柄停掉。
    /// `CollectSink::room_legs()` 的最后一项为 `Some(RoomLegState::Active)` 只在房间腿
    /// 真正 Running 后推送（`on_room_vad_ready`），因此以它为准。
    pub async fn wait_room_ready(&self) -> bool {
        wait_until(5, || {
            self.caps.capture.is_active()
                && matches!(
                    self.sink.room_legs().last(),
                    Some(Some(s)) if s.state == crate::quick::RoomLegState::Active
                )
        })
        .await
    }

    /// 经 mock 平台把 16kHz 单声道音频当成“会议系统声音”送入（100ms 一帧，边送边让出 CPU 给 actor）。
    pub async fn play(&self, samples: &[f32]) {
        // 按容量喂帧：长素材（如 `meeting_stream` 约 11s）不再赌 `yield_now` 能及时让 actor
        // 消费，避免覆盖 mock broadcast 里未消费的帧、把段落截短（ORD §Test infrastructure）。
        let base = self.pipeline.frames_received();
        let mut pushed = 0_u64;
        let mut paced = true;
        for chunk in samples.chunks(1_600) {
            self.caps.capture.push_frame(AudioFrame {
                samples: Arc::from(chunk.to_vec()),
                sample_rate: 16_000,
                channels: 1,
                ts_mono_ns: 0,
                source: FrameSource::SystemMix,
            });
            pushed += 1;
            if paced {
                paced = self.pace_feed(pushed, base).await;
            } else {
                tokio::task::yield_now().await;
            }
        }
        // 让 actor 消化完队列里的帧。
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
    }

    /// 等 actor 消费，直到「已推入 − 已消费」低于 [`FEED_AHEAD`]。
    /// 返回 `false` = 消费者 500ms 没有动静（采集未开/已停/尚未订阅），剩余帧退回 `yield_now`，不卡死用例。
    async fn pace_feed(&self, pushed: u64, base: u64) -> bool {
        if !self.caps.capture.is_active() {
            tokio::task::yield_now().await;
            return false;
        }
        let start = std::time::Instant::now();
        loop {
            let consumed = self.pipeline.frames_received().saturating_sub(base);
            if pushed.saturating_sub(consumed) < FEED_AHEAD {
                // 每推一帧让出一次（与旧的 `yield_now` 节奏一致）：短流不改变既有用例的调度，
                // 长流只是把「无限推」换成「等消费到 FEED_AHEAD 以内」。
                tokio::task::yield_now().await;
                return true;
            }
            if start.elapsed() >= Duration::from_millis(500) {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }

    /// 经 mock 平台把 16kHz 单声道音频当成“房间麦”送入（同室收音，票 A2）。
    pub async fn play_room(&self, samples: &[f32]) {
        for chunk in samples.chunks(1_600) {
            assert!(
                self.caps.room_mic.push_frame(AudioFrame {
                    samples: Arc::from(chunk.to_vec()),
                    sample_rate: 16_000,
                    channels: 1,
                    ts_mono_ns: 0,
                    source: FrameSource::Mic,
                }),
                "房间麦未开，帧被丢弃"
            );
            tokio::task::yield_now().await;
        }
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
    }

    /// 改配置并通知 actor（运行时热切换：听源/房间麦/VAD 参数等）。
    pub fn reconfigure(&self, patch: &serde_json::Value) {
        let svc = self.state.services();
        svc.config.set_patch(patch).expect("config patch");
        svc.pipeline.configure(&svc.config.get());
    }

    pub fn emitted(&self) -> Vec<Outbound> {
        snap(&self.emitted)
    }

    /// 对状态机/actor 直接投递一个旁听事件（模拟外部事件，如联网恢复）。
    pub fn dispatch_listen(&self, ev: Event) -> Applied {
        let a = self.state.dispatch(Chain::Listen, ev);
        if let Ok(mut g) = self.emitted.lock() {
            g.extend(a.events.iter().cloned());
        }
        a
    }
}

/// 步骤队列辅助：`n` 个依次成功的翻译。
pub fn ok_steps(n: usize) -> Vec<Step> {
    (1..=n).map(|i| Step::ok(&format!("译文{i}"))).collect()
}
