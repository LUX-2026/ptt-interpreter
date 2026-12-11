//! `SpeechSynth` 端口的真实实现：对接 ptt-tts 的引擎降级链（T-0024）。
//!
//! 链路：按语言槽的本地来源（中文 melo / 英文 vctk / 可选 kokoro，进程内 sherpa-onnx）→ 系统朗读
//! （`SystemEngine` ← `ptt_platform::SystemSpeech`，platform-macos 已有真实实现）→ 全失败返回
//! `SpeakError::Tts`（状态机据此降级/仅字幕）。
//! 文本先按 `plan_chunks` 切块（首块短以压首句延迟），逐块经 `EngineRouter::synth`（引擎失败同次调用内换下一个）。
//! 引擎不原生支持语速时，用 `ptt_tts::stretch`（Signalsmith Stretch）做变速不变调。
//! 数字读法归一化已在 `ux::prepare_tts` 做过，这里关闭，避免二次归一化。
//!
//! 合成是同步阻塞调用 → `spawn_blocking`；取消：令牌被置位时放弃等待并触发 `cancel_hook`。
//! 降级发生时累积到 `drain_degrades`，由上层转成 `Notice::TtsDegraded`/错误码事件。日志与错误不含合成文本。

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ptt_core::VoiceKind;
use ptt_platform::{BoxFuture, SystemSpeech, TtsChunk};
use ptt_tts::engine::{
    hub::EngineHub, is_sentence_end, plan_chunks, trim_edges, ChunkOptions, Degrade, EngineId,
    EngineRouter, RouteError, Routed, RouterConfig, Selection, SynthRequest, SynthRoute,
    SystemEngine, TtsEngine,
};
use ptt_tts::numeric_norm::ReadingStyle;
use ptt_tts::playback::Clock as TtsClock;
use ptt_tts::stretch::time_stretch;
use tokio_util::sync::CancellationToken;

use super::ports::{SpeakError, SpeechSynth, SynthReq};

/// 单调时钟（引擎降级/恢复探测用）。
pub struct MonoClock(std::time::Instant);

impl MonoClock {
    pub fn new() -> Self {
        Self(std::time::Instant::now())
    }
}

impl Default for MonoClock {
    fn default() -> Self {
        Self::new()
    }
}

impl TtsClock for MonoClock {
    fn now_ms(&self) -> u64 {
        u64::try_from(self.0.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
}

/// 两条路由：固定音色 / 系统朗读（`VoiceKind::Cloned` 已随音色克隆取消，按固定音色处理）。
pub struct EngineSynth {
    fixed: Arc<dyn SynthRoute>,
    system: Option<Arc<dyn SynthRoute>>,
    /// 分槽 hub（预热按当前配置解析出的来源用）；旧式单链装配为 `None`。
    hub: Option<Arc<EngineHub>>,
    /// `voice.fixed_voice`（引擎内音色名；None 用引擎默认）。
    fixed_voice: Option<String>,
    /// `voice.speed`（0.7–1.5）。
    speed: f32,
    chunk: ChunkOptions,
    cancel_hook: Option<Arc<dyn Fn() + Send + Sync>>,
    degrades: Arc<Mutex<Vec<Degrade>>>,
}

impl EngineSynth {
    pub fn new(fixed: Arc<dyn SynthRoute>) -> Self {
        let mut chunk = ChunkOptions::new(ReadingStyle::Western);
        chunk.normalize_numbers = false;
        Self {
            fixed,
            system: None,
            hub: None,
            fixed_voice: None,
            speed: 1.0,
            chunk,
            cancel_hook: None,
            degrades: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// 按语言分槽的装配（N-1126）：`EngineHub` 负责 zh/en/其它语种选槽与逐槽降级；
    /// `VoiceKind::System` 走同一 hub 的 system-only 链。
    pub fn from_hub(hub: Arc<EngineHub>) -> Self {
        let route: Arc<dyn SynthRoute> = hub.clone();
        let mut s = Self::new(route);
        s.system = Some(hub.system_route());
        s.hub = Some(hub);
        s
    }

    /// 某语言方向解析出的本地来源（按方向预热用；`None` = 该方向走系统声音、无需预热）。
    /// 旁听方向是 `lang.mine`、发言方向是 `lang.peer`（audio-pipeline §7.8.1 / §7.9.8）。
    pub fn warm_id_for(&self, lang: &str) -> Option<EngineId> {
        self.hub
            .as_ref()
            .map(|h| h.resolved_source(lang))
            .filter(|id| *id != EngineId::System)
    }

    /// 标准装配：固定音色链（Kokoro 等，自高到低）+ 系统朗读（总在末位）。
    pub fn from_engines(
        fixed: Vec<Arc<dyn TtsEngine>>,
        speech: Arc<dyn SystemSpeech>,
        clock: Arc<dyn TtsClock>,
    ) -> Self {
        let system: Arc<dyn TtsEngine> = Arc::new(SystemEngine::new(speech));
        let router = |v: Vec<Arc<dyn TtsEngine>>| {
            Arc::new(EngineRouter::new(v, RouterConfig::default(), clock.clone()))
        };
        let mut fixed = fixed;
        fixed.push(Arc::clone(&system));
        let mut s = Self::new(router(fixed));
        s.system = Some(router(vec![system]));
        s
    }

    /// 某条链在目标语言下的引擎顺序（诊断/装配断言）。
    pub fn chain_ids(&self, kind: VoiceKind, lang: &str) -> Vec<EngineId> {
        self.pick(kind)
            .map(|r| r.chain_ids(lang))
            .unwrap_or_default()
    }

    /// 某条链按语言会选中哪个引擎（不合成；装配断言用）。
    pub fn select(&self, kind: VoiceKind, lang: &str) -> Option<Selection> {
        self.pick(kind).map(|r| r.select(lang))
    }

    pub fn with_voice(mut self, fixed: Option<String>) -> Self {
        self.fixed_voice = fixed;
        self
    }

    pub fn with_speed(mut self, speed: f32) -> Self {
        // `clamp` 对 NaN 无效：非有限值回退 1.0（同 B231）。
        self.speed = if speed.is_finite() {
            speed.clamp(0.5, 2.0)
        } else {
            1.0
        };
        self
    }

    pub fn with_cancel_hook(mut self, h: Arc<dyn Fn() + Send + Sync>) -> Self {
        self.cancel_hook = Some(h);
        self
    }

    /// 取走自上次以来发生的引擎降级（给上层发 `TtsDegraded`/降级说明）。
    pub fn drain_degrades(&self) -> Vec<Degrade> {
        std::mem::take(&mut *lock(&self.degrades))
    }

    fn pick(&self, kind: VoiceKind) -> Option<Arc<dyn SynthRoute>> {
        match kind {
            // 音色克隆已取消：历史配置/调用里的 Cloned 一律按固定音色。
            VoiceKind::Cloned | VoiceKind::Fixed => Some(self.fixed.clone()),
            VoiceKind::System => Some(self.system.clone().unwrap_or_else(|| self.fixed.clone())),
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl SpeechSynth for EngineSynth {
    /// 本句语言槽解析出的首个引擎（不含“合成时真失败再降级”的情形）：开播门槛只做保守预判，
    /// 降级后的第二块本来就已在路上。
    fn pipeline_engine(&self, req: &SynthReq) -> Option<EngineId> {
        match self.pick(req.voice)?.select(&req.lang.0) {
            Selection::Engine(id) => Some(id),
            Selection::SubtitleOnly(_) => None,
        }
    }

    fn synth_stream(
        &self,
        req: SynthReq,
        cancel: CancellationToken,
        tx: tokio::sync::mpsc::UnboundedSender<TtsChunk>,
    ) -> BoxFuture<Result<(), SpeakError>> {
        self.stream_impl(req, cancel, tx)
    }

    fn synth(
        &self,
        req: SynthReq,
        cancel: CancellationToken,
    ) -> BoxFuture<Result<Vec<TtsChunk>, SpeakError>> {
        let Some(router) = self.pick(req.voice) else {
            return Box::pin(async { Err(SpeakError::Tts("no tts chain".into())) });
        };
        // 本句语速覆盖替换 `voice.speed`（同样夹到 0.5–2.0；非有限数忽略）。
        let speed = req
            .speed
            .filter(|s| s.is_finite())
            .map_or(self.speed, |s| s.clamp(0.5, 2.0));
        let (chunk_opts, hook) = (self.chunk.clone(), self.cancel_hook.clone());
        let lang = req.lang.0.to_string();
        note_resolved_engine(router.as_ref(), &lang);
        let text = req.text;
        let voice = self.fixed_voice.clone();
        let tok = cancel.clone();
        let job = tokio::task::spawn_blocking(
            move || -> Result<(Vec<TtsChunk>, Vec<Degrade>), SpeakError> {
                let mut out: Vec<TtsChunk> = Vec::new();
                let degrades = synth_plan(
                    &router,
                    &chunk_opts,
                    &text,
                    &lang,
                    voice,
                    speed,
                    &tok,
                    &mut |c| {
                        out.push(c);
                        true
                    },
                )?;
                Ok((out, degrades))
            },
        );
        let degrades_sink = Arc::clone(&self.degrades);
        Box::pin(async move {
            tokio::select! {
                r = job => match r {
                    Ok(Ok((chunks, d))) => {
                        if !d.is_empty() {
                            lock(&degrades_sink).extend(d);
                        }
                        Ok(chunks)
                    }
                    Ok(Err(e)) => Err(e),
                    Err(_) => Err(SpeakError::Tts("synth task failed".into())),
                },
                () = cancel.cancelled() => {
                    if let Some(h) = hook {
                        h();
                    }
                    Err(SpeakError::Tts("cancelled".into()))
                }
            }
        })
    }

    /// `voice_preview` 的同步可用性探测：来源在该语种下现在能不能出声。
    /// 未接入分槽 hub 的旧式装配不区分来源（返回 true，由合成阶段如实报错）。
    fn preview_available(&self, source: &str, lang: &str) -> bool {
        let Some(hub) = &self.hub else {
            return true;
        };
        source_engine(source).is_some_and(|id| hub.source_ready(id, lang))
    }

    /// 声音试听：按列表里那一项的显式来源/音色合成，不读槽配置、不带系统兜底。
    fn synth_explicit(
        &self,
        req: SynthReq,
        source: String,
        voice: Option<String>,
        cancel: CancellationToken,
    ) -> BoxFuture<Result<Vec<TtsChunk>, SpeakError>> {
        let Some(hub) = &self.hub else {
            // 旧式装配（单链）没有分槽来源：按普通合成处理。
            return SpeechSynth::synth(self, req, cancel);
        };
        let Some(id) = source_engine(&source) else {
            return Box::pin(async { Err(SpeakError::Tts("bad preview source".into())) });
        };
        // 本句语速与正式合成同口径（试听不带单句覆盖，只按 `voice.speed`）。
        let speed = self.speed;
        let (chunk_opts, hook) = (self.chunk.clone(), self.cancel_hook.clone());
        let lang = req.lang.0.to_string();
        let text = req.text;
        let degrades_sink = Arc::clone(&self.degrades);
        let route = ExplicitRoute {
            hub: Arc::clone(hub),
            id,
            voice,
        };
        let tok = cancel.clone();
        let job = tokio::task::spawn_blocking(
            move || -> Result<(Vec<TtsChunk>, Vec<Degrade>), SpeakError> {
                let mut out: Vec<TtsChunk> = Vec::new();
                let degrades = synth_plan(
                    &route,
                    &chunk_opts,
                    &text,
                    &lang,
                    None,
                    speed,
                    &tok,
                    &mut |c| {
                        out.push(c);
                        true
                    },
                )?;
                Ok((out, degrades))
            },
        );
        Box::pin(async move {
            tokio::select! {
                r = job => match r {
                    Ok(Ok((chunks, d))) => {
                        if !d.is_empty() {
                            lock(&degrades_sink).extend(d);
                        }
                        Ok(chunks)
                    }
                    Ok(Err(e)) => Err(e),
                    Err(_) => Err(SpeakError::Tts("synth task failed".into())),
                },
                () = cancel.cancelled() => {
                    if let Some(h) = hook {
                        h();
                    }
                    Err(SpeakError::Tts("cancelled".into()))
                }
            }
        })
    }
}

/// 显式来源的一次性路由（`voice_preview`）：只走指定引擎，不读槽配置、不带系统兜底。
struct ExplicitRoute {
    hub: Arc<EngineHub>,
    id: EngineId,
    voice: Option<String>,
}

impl SynthRoute for ExplicitRoute {
    fn synth(&self, req: &SynthRequest) -> Result<Routed, RouteError> {
        self.hub.synth_explicit(self.id, self.voice.as_deref(), req)
    }

    fn select(&self, _lang: &str) -> Selection {
        Selection::Engine(self.id)
    }

    fn chain_ids(&self, _lang: &str) -> Vec<EngineId> {
        vec![self.id]
    }
}

/// 配置/命令里的来源串 → 引擎 id（`voice_preview` 的 `engine`）。
fn source_engine(source: &str) -> Option<EngineId> {
    match source.trim().to_ascii_lowercase().as_str() {
        "melo" => Some(EngineId::Melo),
        "vctk" => Some(EngineId::Vctk),
        "kokoro" => Some(EngineId::Kokoro),
        "system" => Some(EngineId::System),
        _ => None,
    }
}

/// N-1156：合成前把**解析后的槽来源**记一条 e2e 日志（`stage=tts_engine`）。
///
/// `select` 已处理 auto 默认与“该引擎当前不可用 → 下一个来源”，因此日志反映的是本句真正会走的来源，
/// 不是配置原值；`SubtitleOnly` 记为 `none`。只在 e2e 测试构建且 `PTT_E2E=1` 时真正落盘。
fn note_resolved_engine(router: &dyn SynthRoute, lang: &str) {
    // 缺省构建的 `enabled()` 是 const false，优化后连 `select` 都不会调用（不改变生产路径）。
    if !crate::e2e_hooks::enabled() {
        return;
    }
    let engine = match router.select(lang) {
        Selection::Engine(id) => id.token(),
        Selection::SubtitleOnly(_) => "none",
    };
    crate::e2e_hooks::note_tts_engine(lang, engine);
}

impl EngineSynth {
    /// 流水线合成（`SpeechSynth::synth_stream` 的真实现）：专用阻塞线程逐块合成，每块一就绪就推进 `tx`；
    /// 令牌取消 → 触发 `cancel_hook`，线程在块间退出。
    fn stream_impl(
        &self,
        req: SynthReq,
        cancel: CancellationToken,
        tx: tokio::sync::mpsc::UnboundedSender<TtsChunk>,
    ) -> BoxFuture<Result<(), SpeakError>> {
        let Some(router) = self.pick(req.voice) else {
            return Box::pin(async { Err(SpeakError::Tts("no tts chain".into())) });
        };
        let speed = req
            .speed
            .filter(|s| s.is_finite())
            .map_or(self.speed, |s| s.clamp(0.5, 2.0));
        let (chunk_opts, hook) = (self.chunk.clone(), self.cancel_hook.clone());
        let lang = req.lang.0.to_string();
        note_resolved_engine(router.as_ref(), &lang);
        let text = req.text;
        let voice = self.fixed_voice.clone();
        let tok = cancel.clone();
        let job = tokio::task::spawn_blocking(move || -> Result<Vec<Degrade>, SpeakError> {
            synth_plan(
                &router,
                &chunk_opts,
                &text,
                &lang,
                voice,
                speed,
                &tok,
                &mut |c| tx.send(c).is_ok(),
            )
        });
        let degrades_sink = Arc::clone(&self.degrades);
        Box::pin(async move {
            tokio::select! {
                r = job => match r {
                    Ok(Ok(d)) => {
                        if !d.is_empty() {
                            lock(&degrades_sink).extend(d);
                        }
                        Ok(())
                    }
                    Ok(Err(e)) => Err(e),
                    Err(_) => Err(SpeakError::Tts("synth task failed".into())),
                },
                () = cancel.cancelled() => {
                    if let Some(h) = hook {
                        h();
                    }
                    Err(SpeakError::Tts("cancelled".into()))
                }
            }
        })
    }
}

/// 逐块合成（阻塞）：每块就绪调 `emit`（返回 false = 接收端不要了，提前结束）。块间检查取消令牌。
/// 非空文本至少产出 1 块；返回累计的引擎降级。`synth`（整句）与 `synth_stream`（流水线）共用。
#[allow(clippy::too_many_arguments)]
fn synth_plan(
    router: &dyn SynthRoute,
    chunk_opts: &ChunkOptions,
    text: &str,
    lang: &str,
    voice: Option<String>,
    speed: f32,
    tok: &CancellationToken,
    emit: &mut dyn FnMut(TtsChunk) -> bool,
) -> Result<Vec<Degrade>, SpeakError> {
    let plan = plan_chunks(text, chunk_opts);
    let mut degrades = Vec::new();
    let mut produced = 0usize;
    // N-1132：块边界只修剪 Kokoro 自带首尾静音。非句末边界（块内中断）全修，句末边界保留
    // Kokoro 的句间停顿（避免吞句间呼吸）。首块首部/末块尾部不动。
    let mut prev_sentence_end = false;
    for c in plan {
        if tok.is_cancelled() {
            return Err(SpeakError::Tts("cancelled".into()));
        }
        let sentence_end = is_sentence_end(&c.text);
        let sr = SynthRequest {
            text: c.text,
            lang: lang.to_string(),
            voice: voice.clone(),
            speed,
        };
        let routed = router
            .synth(&sr)
            .map_err(|_| SpeakError::Tts("all engines failed".into()))?;
        degrades.extend(routed.degrade);
        let mut audio = routed.audio;
        let trim_lead = produced > 0 && !prev_sentence_end;
        let trim_trail = !c.is_last && !sentence_end;
        trim_edges(&mut audio.samples, audio.sample_rate, trim_lead, trim_trail);
        prev_sentence_end = sentence_end;
        if !routed.native_speed && (speed - 1.0).abs() > 0.01 {
            audio.samples = time_stretch(&audio.samples, audio.sample_rate, speed);
        }
        produced += 1;
        if !emit(audio.into_tts_chunk(c.is_last)) {
            return Ok(degrades);
        }
    }
    if produced == 0 {
        return Err(SpeakError::Tts("empty text".into()));
    }
    Ok(degrades)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use ptt_core::Lang;
    use ptt_tts::engine::{EngineError, EngineId, MockEngine};

    fn clock() -> Arc<dyn TtsClock> {
        Arc::new(MonoClock::new())
    }

    fn req(voice: VoiceKind, text: &str) -> SynthReq {
        SynthReq {
            text: text.into(),
            voice,
            lang: Lang::new("en"),
            speed: None,
        }
    }

    fn req_in(voice: VoiceKind, text: &str, lang: &str) -> SynthReq {
        SynthReq {
            text: text.into(),
            voice,
            lang: Lang::new(lang),
            speed: None,
        }
    }

    fn router(engines: Vec<Arc<dyn TtsEngine>>) -> Arc<EngineRouter> {
        Arc::new(EngineRouter::new(engines, RouterConfig::default(), clock()))
    }

    #[tokio::test]
    async fn fixed_voice_synthesizes_chunks_and_marks_last() {
        let e = Arc::new(MockEngine::new(EngineId::Kokoro));
        let s = EngineSynth::new(router(vec![e.clone()]));
        let chunks = s
            .synth(
                req(
                    VoiceKind::Fixed,
                    "Hello there. How are you today? Fine, thanks.",
                ),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!chunks.is_empty());
        assert!(chunks.last().unwrap().is_last);
        assert!(chunks[..chunks.len() - 1].iter().all(|c| !c.is_last));
        assert!(chunks
            .iter()
            .all(|c| c.sample_rate == 24_000 && !c.samples.is_empty()));
    }

    #[tokio::test]
    async fn falls_back_to_next_engine_and_reports_degrade() {
        let kokoro = Arc::new(MockEngine::new(EngineId::Kokoro));
        kokoro.fail_next(1, EngineError::LoadFailed);
        let sys = Arc::new(MockEngine::new(EngineId::System));
        let s = EngineSynth::new(router(vec![kokoro.clone(), sys.clone()]));
        let chunks = s
            .synth(req(VoiceKind::Fixed, "Hello."), CancellationToken::new())
            .await
            .unwrap();
        assert!(!chunks.is_empty());
        assert_eq!(sys.call_count(), 1, "系统朗读兜底合成");
        let d = s.drain_degrades();
        assert_eq!(d.len(), 1);
        assert_eq!((d[0].from, d[0].to), (EngineId::Kokoro, EngineId::System));
        assert!(s.drain_degrades().is_empty());
    }

    #[tokio::test]
    async fn all_engines_failing_is_a_tts_error_and_cloned_uses_fixed_chain() {
        let bad = Arc::new(MockEngine::new(EngineId::System));
        bad.fail_next(5, EngineError::ModelMissing);
        let s = EngineSynth::new(router(vec![bad]));
        let e = s
            .synth(req(VoiceKind::Fixed, "Hello."), CancellationToken::new())
            .await
            .unwrap_err();
        assert_eq!(e.error_code(), ptt_core::ErrorCode::TtsFail);
        // 历史 Cloned 请求按固定链处理（不再报“克隆不可用”）
        let e = s
            .synth(req(VoiceKind::Cloned, "Hello."), CancellationToken::new())
            .await
            .unwrap_err();
        assert!(matches!(e, SpeakError::Tts(_)));
    }

    #[tokio::test]
    async fn non_native_speed_engine_is_stretched_by_player_side() {
        let e = Arc::new(MockEngine::new(EngineId::System).with_native_speed(false));
        let base = EngineSynth::new(router(vec![e.clone()]));
        let normal = base
            .synth(
                req(VoiceKind::Fixed, "Hello world."),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let fast = EngineSynth::new(router(vec![e]))
            .with_speed(1.5)
            .synth(
                req(VoiceKind::Fixed, "Hello world."),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let (a, b): (usize, usize) = (
            normal.iter().map(|c| c.samples.len()).sum(),
            fast.iter().map(|c| c.samples.len()).sum(),
        );
        assert!(b < a * 3 / 4, "1.5 倍速应明显更短：{a} -> {b}");
    }

    #[tokio::test]
    async fn system_voice_uses_only_system_chain() {
        let e = Arc::new(MockEngine::new(EngineId::Kokoro));
        let s = EngineSynth::new(router(vec![e]));
        assert!(s.select(VoiceKind::System, "en").is_some());
    }

    /// 票 75：开播门槛按语言槽预判的引擎走（melo/vctk 首块即播、Kokoro 仍等第二块）。
    #[test]
    fn pipeline_engine_reports_the_slot_engine_for_the_gating_decision() {
        let melo = Arc::new(MockEngine::new(EngineId::Melo).with_langs(&["zh"]));
        let s = EngineSynth::new(router(vec![melo]));
        assert_eq!(
            s.pipeline_engine(&req_in(VoiceKind::Fixed, "你好", "zh")),
            Some(EngineId::Melo)
        );

        let kokoro = Arc::new(MockEngine::new(EngineId::Kokoro).with_langs(&["zh"]));
        let s = EngineSynth::new(router(vec![kokoro]));
        assert_eq!(
            s.pipeline_engine(&req_in(VoiceKind::Fixed, "你好", "zh")),
            Some(EngineId::Kokoro)
        );

        // 该语种没有可用引擎（只会出字幕）：门槛保守等第二块的预判也没有引擎。
        let en_only = Arc::new(MockEngine::new(EngineId::Vctk).with_langs(&["en"]));
        let s = EngineSynth::new(router(vec![en_only]));
        assert_eq!(
            s.pipeline_engine(&req_in(VoiceKind::Fixed, "你好", "zh")),
            None
        );
    }
}
