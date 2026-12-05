//! 发言/旁听朗读的 TTS 装配（W7）：本地三来源（melo / vctk / 可选 kokoro）+ 系统朗读 + 热更新。
//!
//! 按语言分槽（`voice.zh_engine` / `voice.en_engine` / `voice.engine`）：中文默认 melo、英文默认 vctk、
//! 其它语种与缺失来源走系统朗读；每槽的降级链与失败计数见 `ptt_tts::engine::hub`（`spec/audio-pipeline/02 §7.8`）。
//! 任一级初始化或合成失败都逐级下降（`EngineRouter`），每级回退一行 `event="tts_fallback"`（见 `tts_fallback_log`）。
//! 缺模型不让整条链消失：缺的那级用 [`LazyEngine`] / `UnavailableEngine` 占位，由路由器按原因码跳过。
//! 本地来源惰性加载，空闲 `perf.idle_unload_min` 分钟后释放（见 [`TtsHub::maybe_unload_idle`]）；
//! 预热按语言方向进行（[`TtsHub::warm_up`] / [`TtsHub::warm_lang`]）。
//!
//! 资源布局：模型 `<模型根>/` 下由各来源的 `*Paths::locate` 定位（`melo` / `vctk` / `kokoro`）；
//! `resource_dir` / `data_dir` 保留给装配与诊断。

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{Duration, Instant};

use ptt_core::{Action, Chain, Config, ErrorCode, Lang, SpeakMode, VoiceKind};
use ptt_models::roots::ModelRoots;
use ptt_platform::{BoxFuture, SystemSpeech, TtsChunk};
use ptt_tts::engine::{
    hub::{EngineHub, VoiceConfig},
    EngineId, LazyEngine, RouterConfig, Selection, TtsEngine, UnavailReason, UnavailableEngine,
};
use tokio_util::sync::CancellationToken;

use super::pipeline::PipelineHandle;
use super::synth_activity::SynthActivity;
use crate::speak::events::SpeakEvents;
use crate::speak::ports::{SpeakError, SpeechSynth, SynthReq};
use crate::speak::synth::{EngineSynth, MonoClock};

/// 空闲卸载一行结构化日志：`event="tts_unload"`、`state`=`engine`、`source`=`idle`（白名单字段，无路径/文本）。
fn log_unload(state: &'static str) {
    tracing::info!(
        target: "ptt::app",
        event = "tts_unload",
        state = state,
        source = "idle",
        "tts idle unload"
    );
}

/// 监视任务每 2s 一拍；每 `IDLE_TICK_EVERY` 拍（约 30s）做一次空闲维护。
const IDLE_TICK_EVERY: u32 = 15;

/// 资源/数据位置。
#[derive(Debug, Clone)]
pub struct TtsLayout {
    /// 应用资源目录；开发机可能为 None。
    pub resource_dir: Option<PathBuf>,
    /// 应用数据目录（诊断/日志）。
    pub data_dir: Option<PathBuf>,
    /// 模型根（组合根构造一次并注入；见 [`ModelRoots::resolve`]）。
    pub model_roots: ModelRoots,
}

/// 本地（sherpa-onnx）引擎：中文槽 Melo、英文槽 VCTK、可选 Kokoro。
/// 惰性加载（首次合成才读模型），空闲按 `perf.idle_unload_min` 卸载；模型缺失时用 `UnavailableEngine` 占位，
/// 让路由器按原因码回退到系统朗读而不是整条链消失。
struct Locals {
    /// 参与分槽的全部本地来源（含缺模型的占位）。
    engines: Vec<Arc<dyn TtsEngine>>,
    /// 可空闲卸载/预热的惰性引擎（带来源 id）。
    lazy: Vec<(EngineId, Arc<LazyEngine>)>,
}

#[cfg(not(feature = "sherpa"))]
impl Locals {
    /// 非 sherpa 构建 / 无模型：没有本地引擎（只剩系统朗读）。
    fn empty() -> Self {
        Self {
            engines: Vec::new(),
            lazy: Vec::new(),
        }
    }
}

/// sherpa 引擎的推理线程数（N-1062）：按物理核数取 `clamp(核数, 2, 8)`。
///
/// 依据（Kokoro int8 离线实测 RTF）：2 线程 0.97、4 线程 0.75、8 线程 0.60–0.64、12 线程 0.72（>8 回退）。
/// 固定 2 线程时合成只比播放快约 3%，分块流水线一有块长差就欠载（R2 每轮 2 次可听断音）；
/// 取物理核数避免在超线程上超订，弱机（C 档/4 核）自然落在 4。
#[cfg_attr(not(feature = "sherpa"), allow(dead_code))]
fn local_tts_threads() -> i32 {
    let cores = sysinfo::System::physical_core_count().unwrap_or(2);
    i32::try_from(cores.clamp(2, 8)).unwrap_or(2)
}

#[cfg(feature = "sherpa")]
fn build_locals(layout: &TtsLayout) -> Locals {
    use ptt_tts::engine::{
        KokoroEngine, KokoroPaths, MeloEngine, MeloPaths, VctkEngine, VctkPaths,
    };
    let threads = local_tts_threads();

    // 三个来源都只做文件校验，真正加载在首次合成/预热。
    let mut engines: Vec<Arc<dyn TtsEngine>> = Vec::new();
    let mut lazy: Vec<(EngineId, Arc<LazyEngine>)> = Vec::new();

    fn push_lazy(
        id: EngineId,
        langs: &'static [&'static str],
        loader: ptt_tts::engine::Loader,
        engines: &mut Vec<Arc<dyn TtsEngine>>,
        lazy: &mut Vec<(EngineId, Arc<LazyEngine>)>,
    ) {
        let e = Arc::new(LazyEngine::new(
            id,
            true,
            Arc::new(move |l: &str| langs.contains(&ptt_tts::engine::main_lang(l).as_str())),
            loader,
        ));
        engines.push(Arc::clone(&e) as Arc<dyn TtsEngine>);
        lazy.push((id, e));
    }

    match crate::composition::model_roots::member_path(&layout.model_roots, "tts_melo")
        .ok_or(ptt_tts::engine::EngineError::ModelMissing)
        .and_then(|d| MeloPaths::from_dir(&d))
    {
        Ok(paths) => push_lazy(
            EngineId::Melo,
            &["zh", "en"],
            Arc::new(move || {
                MeloEngine::new(&paths, threads).map(|e| Arc::new(e) as Arc<dyn TtsEngine>)
            }),
            &mut engines,
            &mut lazy,
        ),
        Err(_) => engines.push(Arc::new(UnavailableEngine::new(
            EngineId::Melo,
            UnavailReason::ModelMissing,
        ))),
    }

    match crate::composition::model_roots::member_path(&layout.model_roots, "tts_vctk")
        .ok_or(ptt_tts::engine::EngineError::ModelMissing)
        .and_then(|d| VctkPaths::from_dir(&d))
    {
        Ok(paths) => push_lazy(
            EngineId::Vctk,
            &["en"],
            Arc::new(move || {
                VctkEngine::new(&paths, threads).map(|e| Arc::new(e) as Arc<dyn TtsEngine>)
            }),
            &mut engines,
            &mut lazy,
        ),
        Err(_) => engines.push(Arc::new(UnavailableEngine::new(
            EngineId::Vctk,
            UnavailReason::ModelMissing,
        ))),
    }

    match crate::composition::model_roots::member_path(&layout.model_roots, "tts_fixed")
        .ok_or(ptt_tts::engine::EngineError::ModelMissing)
        .and_then(|d| KokoroPaths::from_dir(&d))
    {
        Ok(paths) => push_lazy(
            EngineId::Kokoro,
            &["zh", "en"],
            Arc::new(move || {
                KokoroEngine::new(&paths, threads).map(|e| Arc::new(e) as Arc<dyn TtsEngine>)
            }),
            &mut engines,
            &mut lazy,
        ),
        // 可选下载：未下载不占槽、不报错（配置选 Kokoro 时槽解析退回 system）。
        Err(_) => engines.push(Arc::new(UnavailableEngine::new(
            EngineId::Kokoro,
            UnavailReason::ModelMissing,
        ))),
    }

    Locals { engines, lazy }
}

#[cfg(not(feature = "sherpa"))]
fn build_locals(_: &TtsLayout) -> Locals {
    Locals::empty()
}

/// 旁听是否真的会出声（决定生命周期预热是否需要加载旁听方向的本地来源）。
/// 听译文是独立开关 `listen.voice`，且打开后强制翻译字幕采集；默认两关：什么都不预热。
fn listen_voice_enabled(cfg: &Config) -> bool {
    cfg.get_bool("listen.voice").unwrap_or(false)
}

/// 发言是否真的会出声（模式 B 全自动时判断是否在生命周期预热发言方向）。默认 `voice`。
fn speak_voice_enabled(cfg: &Config) -> bool {
    matches!(
        cfg.get_str("speak.output").unwrap_or("voice"),
        "voice" | "both"
    )
}

/// 惰性本地引擎注册表（`EngineId → LazyEngine`）：按方向预热（T1）与空闲卸载共用同一批实例。
/// 装配/重扫时整体替换（与 `Locals` 同步）。
type LazyRegistry = BTreeMap<EngineId, Arc<LazyEngine>>;

/// 热切换的 `SpeechSynth`：配置变化（`voice.*`）时重建内部 `EngineSynth`，旁听/发言 actor 持同一个句柄；
/// 每次合成后把引擎降级转成错误事件（`E_TTS_FAIL`，固定标签）。
pub struct SwappableSynth {
    inner: RwLock<Arc<EngineSynth>>,
    events: Arc<dyn SpeakEvents>,
    /// 在途合成登记（空档维护只在发言链路空闲时做）。
    activity: Arc<SynthActivity>,
    /// 惰性引擎注册表（按语言方向预热用；T1）。
    lazy: RwLock<Arc<LazyRegistry>>,
    /// 预热在后台阻塞线程执行，不阻塞热键/actor 线程。
    rt: tokio::runtime::Handle,
}

impl SwappableSynth {
    fn new(
        first: EngineSynth,
        events: Arc<dyn SpeakEvents>,
        lazy: LazyRegistry,
        rt: tokio::runtime::Handle,
    ) -> Self {
        Self {
            inner: RwLock::new(Arc::new(first)),
            events,
            activity: Arc::new(SynthActivity::default()),
            lazy: RwLock::new(Arc::new(lazy)),
            rt,
        }
    }

    fn set(&self, s: EngineSynth) {
        *self.inner.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(s);
    }

    /// 重扫模型目录后同步惰性引擎注册表（与 `TtsHub::locals` 换代一致）。
    fn set_lazy(&self, lazy: LazyRegistry) {
        *self.lazy.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(lazy);
    }

    fn current(&self) -> Arc<EngineSynth> {
        Arc::clone(&self.inner.read().unwrap_or_else(PoisonError::into_inner))
    }

    /// 按语言方向加载对应的本地来源（T1）：只预热这个方向要用的那一个槽，
    /// 不碰另一槽。`system` 方向无需预热。失败只记一行日志，不影响后续合成（合成时仍会重试）。
    fn warm_lang(&self, lang: &str) {
        let Some(id) = self.current().warm_id_for(lang) else {
            return;
        };
        let Some(engine) = self
            .lazy
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&id)
            .cloned()
        else {
            return;
        };
        if engine.is_loaded() {
            return;
        }
        self.rt.spawn_blocking(move || {
            if let Err(e) = engine.preload() {
                tracing::warn!(
                    target: "ptt::app",
                    event = "tts_warmup_failed",
                    reason = ?e,
                    "tts warmup failed"
                );
            }
        });
    }
}

impl SpeechSynth for SwappableSynth {
    fn synth(
        &self,
        req: SynthReq,
        cancel: CancellationToken,
    ) -> BoxFuture<Result<Vec<TtsChunk>, SpeakError>> {
        let (cur, events) = (self.current(), Arc::clone(&self.events));
        let activity = Arc::clone(&self.activity);
        Box::pin(async move {
            let guard = activity.begin();
            let r = cur.synth(req, cancel).await;
            drop(guard);
            let degrades = cur.drain_degrades();
            if !degrades.is_empty() {
                // 每次回退一行结构化日志（字段白名单内），再按结果给用户提示。
                super::tts_fallback_log::log_degrades(&degrades);
                // 降级但这句已经出声：只给一行白话，不弹错误横幅、不计入错误率；真失败才报 E_TTS_FAIL。
                if r.is_ok() {
                    events.toast("tts_degraded", None);
                } else {
                    events.error(ErrorCode::TtsFail, "tts_engine_degraded");
                }
            }
            r
        })
    }

    fn synth_stream(
        &self,
        req: SynthReq,
        cancel: CancellationToken,
        tx: tokio::sync::mpsc::UnboundedSender<TtsChunk>,
    ) -> BoxFuture<Result<(), SpeakError>> {
        let (cur, events) = (self.current(), Arc::clone(&self.events));
        let activity = Arc::clone(&self.activity);
        Box::pin(async move {
            let guard = activity.begin();
            let r = cur.synth_stream(req, cancel, tx).await;
            drop(guard);
            let degrades = cur.drain_degrades();
            if !degrades.is_empty() {
                super::tts_fallback_log::log_degrades(&degrades);
                if r.is_ok() {
                    events.toast("tts_degraded", None);
                } else {
                    events.error(ErrorCode::TtsFail, "tts_engine_degraded");
                }
            }
            r
        })
    }

    /// 预热某语言方向的本地来源（T1）：按住发言键时由 speak actor 调用（目标语言 `lang.peer`），
    /// 把冷加载移出「松手 → 出声」路径；生命周期入口只预热旁听方向。
    fn warm_lang(&self, lang: &Lang) {
        self.warm_lang(lang.0.as_ref());
    }

    /// 声音试听探测：转给当前装配（来源/语种支持随 `voice.*` 热切换）。
    fn preview_available(&self, source: &str, lang: &str) -> bool {
        self.current().preview_available(source, lang)
    }

    /// 开播门槛的引擎预判：转给当前装配（语言槽随 `voice.*` 热切换）。
    fn pipeline_engine(&self, req: &SynthReq) -> Option<ptt_tts::engine::EngineId> {
        self.current().pipeline_engine(req)
    }

    /// 声音试听：转给当前装配的显式来源合成（不读槽配置、不带系统兜底）。
    fn synth_explicit(
        &self,
        req: SynthReq,
        source: String,
        voice: Option<String>,
        cancel: CancellationToken,
    ) -> BoxFuture<Result<Vec<TtsChunk>, SpeakError>> {
        let cur = self.current();
        Box::pin(async move { cur.synth_explicit(req, source, voice, cancel).await })
    }
}

/// TTS 装配产物。
pub struct TtsHub {
    /// 构建所需资源布局（`refresh_sources` 重扫模型目录用）。
    layout: TtsLayout,
    speech: Arc<dyn SystemSpeech>,
    /// 本地引擎（melo/vctk/kokoro），惰性加载、空闲卸载；运行期装好模型后整体替换。
    locals: RwLock<Locals>,
    synth: Arc<SwappableSynth>,
    rt: tokio::runtime::Handle,
    /// 监视任务（退出时 abort）。
    monitor: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// 最近一次应用过的配置指纹（`configure` 比较用）：必须覆盖 `apply_config` 实际消费的键，
    /// 否则没列进来的键改了也不会触发重应用（C-02：`perf.idle_unload_min` 曾因此永不生效）。
    last_cfg_fp: Mutex<Option<serde_json::Value>>,
    /// 最近一次应用的配置快照（`refresh_sources` 重建引擎链用）。
    latest_cfg: Mutex<Config>,
    /// 空闲卸载阈值（`perf.idle_unload_min`；`None` = 不卸载）。
    idle_unload: Mutex<Option<Duration>>,
}

impl TtsHub {
    /// 装配。必须在 tokio 运行时内调用（保存运行时句柄给后台任务用）。
    pub fn build(
        layout: TtsLayout,
        speech: Arc<dyn SystemSpeech>,
        cfg: &Config,
        events: Arc<dyn SpeakEvents>,
    ) -> Arc<Self> {
        let locals = build_locals(&layout);
        let lazy = Self::lazy_registry(&locals);
        let hub_synth = Self::engine_synth(&locals, &speech, cfg);
        let idle_unload = Mutex::new(Self::idle_unload_of(cfg));
        let rt = tokio::runtime::Handle::current();
        let hub = Arc::new(Self {
            layout,
            speech,
            locals: RwLock::new(locals),
            synth: Arc::new(SwappableSynth::new(
                hub_synth,
                Arc::clone(&events),
                lazy,
                rt.clone(),
            )),
            rt,
            monitor: Mutex::new(None),
            last_cfg_fp: Mutex::new(Some(Self::cfg_fingerprint(cfg))),
            latest_cfg: Mutex::new(cfg.clone()),
            idle_unload,
        });
        hub.spawn_monitor();
        hub
    }

    /// `Locals.lazy` → 注册表（按方向预热用）。
    fn lazy_registry(locals: &Locals) -> LazyRegistry {
        locals.lazy.iter().cloned().collect()
    }

    fn idle_unload_of(cfg: &Config) -> Option<Duration> {
        cfg.get_i64("perf.idle_unload_min")
            .filter(|m| *m > 0)
            .and_then(|m| u64::try_from(m).ok())
            .map(|m| Duration::from_secs(m.saturating_mul(60)))
    }

    /// 按语言分槽：`voice.*` 解析出 zh/en/其它语种来源，每槽落到“槽来源 → 系统朗读”的链。
    fn engine_synth(locals: &Locals, speech: &Arc<dyn SystemSpeech>, cfg: &Config) -> EngineSynth {
        let system: Arc<dyn TtsEngine> =
            Arc::new(ptt_tts::engine::SystemEngine::new(Arc::clone(speech)));
        let mut engines = locals.engines.clone();
        engines.push(system);
        let hub = Arc::new(EngineHub::new(
            engines,
            VoiceConfig::from_config(cfg),
            RouterConfig::default(),
            Arc::new(MonoClock::new()),
        ));
        EngineSynth::from_hub(hub).with_speed(cfg.get_f64("voice.speed").unwrap_or(1.0) as f32)
    }

    /// 配置指纹：`configure` 用它判断是否需要重应用 `apply_config`。
    /// **新增 `apply_config` 消费的键时必须同步加进来**，否则改了不生效。
    fn cfg_fingerprint(cfg: &Config) -> serde_json::Value {
        serde_json::json!({
            "voice": cfg.get("voice").cloned().unwrap_or_default(),
            "perf.idle_unload_min": cfg.get_i64("perf.idle_unload_min"),
        })
    }

    /// 配置快照到达：指纹变了才重建引擎链（`PipelineHandle::configure` 每次分发都会推一份快照）。
    pub fn configure(&self, cfg: &Config) {
        let fp = Self::cfg_fingerprint(cfg);
        {
            let mut last = self
                .last_cfg_fp
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if last.as_ref() == Some(&fp) {
                return;
            }
            *last = Some(fp);
        }
        self.apply_config(cfg);
    }

    /// 配置变化（`voice.*` 与 `perf.idle_unload_min`）：重建引擎链并更新空闲卸载窗口。
    pub fn apply_config(&self, cfg: &Config) {
        *self
            .latest_cfg
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = cfg.clone();
        *self
            .idle_unload
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Self::idle_unload_of(cfg);
        let locals = self.locals.read().unwrap_or_else(PoisonError::into_inner);
        self.synth
            .set(Self::engine_synth(&locals, &self.speech, cfg));
    }

    /// 运行期模型已就绪（下载完成 / `models_repair` / 轻量包首启补模型）：重扫模型目录，
    /// 用真实引擎替换 `UnavailableEngine` 占位并重建引擎链，无需重启应用（N-1155 收尾）。
    ///
    /// 并发安全：`locals` 整体替换；在途合成仍持有旧 `EngineSynth`（`Arc`）按原链完成，
    /// 下一句走新链。空闲卸载/预热在替换前后各取一次快照，不会跨代混淆。
    pub fn refresh_sources(self: &Arc<Self>) {
        let fresh = build_locals(&self.layout);
        let has_lazy = !fresh.lazy.is_empty();
        let lazy = Self::lazy_registry(&fresh);
        *self.locals.write().unwrap_or_else(PoisonError::into_inner) = fresh;
        self.synth.set_lazy(lazy);
        let cfg = self
            .latest_cfg
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        self.apply_config(&cfg);
        if has_lazy {
            self.spawn_monitor();
        }
        tracing::info!(
            target: "ptt::app",
            event = "tts_sources_refreshed",
            "tts sources refreshed"
        );
    }

    /// 给发言/旁听 actor 的 `SpeechSynth`。
    pub fn synth(&self) -> Arc<dyn SpeechSynth> {
        self.synth.clone()
    }

    /// 启动时需要告诉用户的缺失：必需模型（melo/vctk）缺失时该槽只剩系统朗读。
    pub fn startup_notice(&self) -> Option<(ErrorCode, &'static str)> {
        let locals = self.locals.read().unwrap_or_else(PoisonError::into_inner);
        let missing = locals.engines.iter().any(|e| {
            matches!(e.id(), EngineId::Melo | EngineId::Vctk)
                && matches!(e.health(), ptt_tts::engine::Health::Unavailable(_))
        });
        missing.then_some((ErrorCode::ModelMissing, "tts_model_missing"))
    }

    /// 某类声音当前会选的引擎（不合成；装配断言用）。
    pub fn engine_choice(&self, kind: VoiceKind, lang: &str) -> Option<Selection> {
        self.synth.current().select(kind, lang)
    }

    /// 某类声音在目标语言下的引擎顺序（装配断言用）。
    pub fn engine_chain(&self, kind: VoiceKind, lang: &str) -> Vec<EngineId> {
        self.synth.current().chain_ids(kind, lang)
    }

    /// 会前预热（N-1124，T1 改「按方向」）：在后台阻塞线程预加载**当前确实会用到的那一个方向**，
    /// 不再无脑同时加载中英两槽（两槽常驻内存峰值差 ~1% 就会顶到判定线）。
    ///
    /// - 生命周期入口（应用启动旁听常开 `live_started` / 记录开始 `session_started`）只预热**旁听方向**
    ///   （朗读取 `lang.mine`），且仅当听译文确实会出声（`listen.voice`）；
    /// - 模式 B（全自动连续发言）没有「按下」瞬间，生命周期即预热**发言方向**（`lang.peer`）；
    /// - 模式 A 的发言方向由「按住说话」热键按下的瞬间预热（见 `speak::on_input`），
    ///   按键到松手有几百毫秒到数秒窗口，松手后的首句不再吃冷加载；
    /// - 未用到的槽不加载：空闲卸载（`perf.idle_unload_min`）后，下次进入相应生命周期/按键再预热。
    ///
    /// 不阻塞调用方/UI；失败只记一行日志，不 panic、不向用户弹错（首次合成仍会重试并走既有降级链）。
    pub fn warm_up(&self) {
        let cfg = self
            .latest_cfg
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if listen_voice_enabled(&cfg) {
            let mine = cfg.get_str("lang.mine").unwrap_or("zh");
            self.synth.warm_lang(mine);
        }
        if matches!(cfg.speak_mode(), SpeakMode::Auto) && speak_voice_enabled(&cfg) {
            let peer = cfg.get_str("lang.peer").unwrap_or("en");
            self.synth.warm_lang(peer);
        }
    }

    /// 按语言方向预热（热键按下时由 speak actor 调用；目标语言 = 发言译文语言 `lang.peer`）。
    pub fn warm_lang(&self, lang: &str) {
        self.synth.warm_lang(lang);
    }

    /// 空闲卸载（`perf.idle_unload_min`，2-9）：无在途合成且静默满阈值时，惰性引擎丢模型。
    /// 下次合成自动重载。返回是否真的卸了引擎（测试用）。
    pub fn maybe_unload_idle(&self) -> bool {
        let Some(after) = *self
            .idle_unload
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
        else {
            return false;
        };
        let now = Instant::now();
        if !self.synth.activity.is_quiet(now, after) {
            return false;
        }
        let locals = self.locals.read().unwrap_or_else(PoisonError::into_inner);
        let mut unloaded = false;
        for (_, l) in &locals.lazy {
            if l.unload_if_idle(now, after) {
                log_unload("engine");
                unloaded = true;
            }
        }
        unloaded
    }

    fn spawn_monitor(self: &Arc<Self>) {
        if self
            .monitor
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some()
        {
            return;
        }
        if self
            .locals
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .lazy
            .is_empty()
        {
            return;
        }
        let hub = Arc::downgrade(self);
        let h = self.rt.spawn(async move {
            let mut iv = tokio::time::interval(std::time::Duration::from_secs(2));
            let mut n: u32 = 0;
            loop {
                iv.tick().await;
                n = n.wrapping_add(1);
                // 低频空闲维护（约 30s）。
                if n.is_multiple_of(IDLE_TICK_EVERY) {
                    if let Some(h) = hub.upgrade() {
                        let s = Arc::downgrade(&h);
                        tokio::task::spawn_blocking(move || {
                            if let Some(h) = s.upgrade() {
                                h.maybe_unload_idle();
                            }
                        });
                    }
                }
            }
        });
        *self.monitor.lock().unwrap_or_else(PoisonError::into_inner) = Some(h);
    }

    /// 应用退出：停监视任务。
    pub fn shutdown(&self) {
        if let Some(h) = self
            .monitor
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            h.abort();
        }
    }
}

/// 该模型 id 是否是 TTS 槽来源（T3）：从 `spec/models-manifest.json` 派生，约定 TTS 条目 id 以 `tts_` 开头。
/// 新增声音来源（清单里加一条 `tts_*`）后，下载完成即可触发装配重扫，无需再改这里。
pub(crate) fn is_tts_source(model: &str) -> bool {
    model.starts_with("tts_")
}

/// 清单里当前的 TTS 槽来源 id 集合（派生自 `spec/models-manifest.json`，含 future 新增）。
pub(crate) fn tts_model_ids() -> Vec<String> {
    let Ok(manifest) = serde_json::from_str::<serde_json::Value>(crate::ipc_models::MANIFEST_JSON)
    else {
        return Vec::new();
    };
    manifest
        .get("models")
        .and_then(serde_json::Value::as_array)
        .map(|models| {
            models
                .iter()
                .filter_map(|m| m.get("id")?.as_str())
                .filter(|id| is_tts_source(id))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// 该模型下载完成是否需要刷新 TTS 装配（T3）：按清单派生的 TTS 来源集合判断。
pub(crate) fn should_refresh_tts(model: &str) -> bool {
    tts_model_ids().iter().any(|id| id == model)
}

/// 本地声音模型装好后刷新 TTS 装配（`download_progress{state:"done"}` / `models_repair` 完成时调用）：
/// 重扫模型目录、把 `UnavailableEngine` 占位换成真实引擎，不等重启。覆盖全部 TTS 槽来源（含 future 新增）。
pub(crate) fn on_model_downloaded(state: &crate::ipc::AppState, model: &str) {
    if !should_refresh_tts(model) {
        return;
    }
    if let Some(hub) = state.services().tts.get() {
        hub.refresh_sources();
    }
}

/// `PipelineHandle` 视图：把 TTS 的空闲维护挂到会话生命周期上（退出时的关闭走 `TtsHub::shutdown`）。
pub struct TtsLifecycle(pub Arc<TtsHub>);

impl PipelineHandle for TtsLifecycle {
    fn run_actions(&self, _chain: Chain, _actions: &[Action]) {}
    fn panic_stop(&self) {}
    fn session_started(&self, _session_id: u64) {
        self.0.warm_up();
    }
    // D57：本地模型预热挂应用启动（常开旁听起）。
    fn live_started(&self) {
        self.0.warm_up();
    }
    fn session_ended(&self, _session_id: u64) {}
    fn configure(&self, cfg: &Config) {
        self.0.configure(cfg);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::speak::events::RecordingEvents;
    use ptt_platform::mock::MockSystemSpeech;

    fn layout(res: Option<PathBuf>, data: Option<PathBuf>, model: PathBuf) -> TtsLayout {
        TtsLayout {
            resource_dir: res,
            data_dir: data,
            model_roots: ModelRoots::new(model),
        }
    }

    /// 05：本地声音按各自成员根解析；推荐包的 melo/vctk 走 Resources，Kokoro 不随包仍走 user 根。
    #[test]
    fn local_voice_dirs_follow_each_members_root() {
        use ptt_models::roots::{BUNDLE_SUBDIR, PACK_MARKER};
        let user = tempfile::tempdir().expect("user");
        let res = tempfile::tempdir().expect("res");
        std::fs::create_dir_all(res.path().join(BUNDLE_SUBDIR)).expect("bundle dir");
        std::fs::write(
            res.path().join(PACK_MARKER),
            r#"{ "pack": "recommended", "schema_version": 2 }"#,
        )
        .expect("marker");
        let roots = ModelRoots::with_resource_dir(user.path(), Some(res.path()));
        let bundled = res.path().join(BUNDLE_SUBDIR);
        assert_eq!(
            crate::composition::model_roots::member_path(&roots, "tts_melo"),
            Some(bundled.join("vits-melo-tts-zh_en"))
        );
        assert_eq!(
            crate::composition::model_roots::member_path(&roots, "tts_vctk"),
            Some(bundled.join("vits-vctk"))
        );
        // Kokoro 不在 profiles.recommended：不因推荐包改读 Resources。
        assert_eq!(
            crate::composition::model_roots::member_path(&roots, "tts_fixed"),
            Some(user.path().join("kokoro-int8-multi-lang-v1_1"))
        );

        let minimal = ModelRoots::new(user.path());
        assert_eq!(
            crate::composition::model_roots::member_path(&minimal, "tts_melo"),
            Some(user.path().join("vits-melo-tts-zh_en"))
        );
        assert_eq!(
            crate::composition::model_roots::member_path(&minimal, "tts_vctk"),
            Some(user.path().join("vits-vctk"))
        );
    }

    /// 05：`from_dir` 只校验传入目录；同一根下有名字更长的诱饵目录也不影响。
    #[test]
    fn local_voice_from_dir_uses_the_exact_member_directory() {
        let user = tempfile::tempdir().expect("user");
        let roots = ModelRoots::new(user.path());
        let melo =
            crate::composition::model_roots::member_path(&roots, "tts_melo").expect("member path");
        let vctk =
            crate::composition::model_roots::member_path(&roots, "tts_vctk").expect("member path");
        for (dir, files) in [
            (&melo, &["model.onnx", "lexicon.txt", "tokens.txt"][..]),
            (&vctk, &["vits-vctk.onnx", "lexicon.txt", "tokens.txt"][..]),
        ] {
            std::fs::create_dir_all(dir).expect("dir");
            for f in files {
                std::fs::write(dir.join(f), b"x").expect("file");
            }
        }
        // 诱饵：同前缀、字典序更大且内容也齐全。
        let decoy = user.path().join("vits-melo-tts-zh_en-zzz");
        std::fs::create_dir_all(&decoy).expect("decoy dir");
        for f in ["model.onnx", "lexicon.txt", "tokens.txt"] {
            std::fs::write(decoy.join(f), b"x").expect("decoy file");
        }
        let melo_paths = ptt_tts::engine::MeloPaths::from_dir(&melo).expect("exact melo");
        let vctk_paths = ptt_tts::engine::VctkPaths::from_dir(&vctk).expect("exact vctk");
        assert!(melo_paths.model.starts_with(&melo));
        assert!(!melo_paths.model.starts_with(&decoy));
        assert!(vctk_paths.model.starts_with(&vctk));
    }

    #[test]
    fn idle_unload_window_comes_from_perf_config() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let _g = rt.enter();
        let cfg = Config::default();
        let hub = TtsHub::build(
            layout(None, None, PathBuf::from("/nope")),
            Arc::new(MockSystemSpeech::new()),
            &cfg,
            Arc::new(RecordingEvents::default()),
        );
        assert!(!hub.maybe_unload_idle());
        let ptt_core::config::LoadOutcome::Ok { config: cfg2, .. } =
            Config::load_str(r#"{"schema_version": 5, "perf": {"idle_unload_min": 1}}"#)
        else {
            panic!("配置应能加载");
        };
        hub.apply_config(&cfg2);
        // 没有在途合成，窗口为 1 分钟；刚配置完不够静默时长，不卸载。
        assert!(!hub.maybe_unload_idle());
    }

    #[test]
    fn default_auto_chains_are_melo_for_zh_and_vctk_for_en_ending_with_system() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let _g = rt.enter();
        let hub = TtsHub::build(
            layout(None, None, PathBuf::from("/nope")),
            Arc::new(MockSystemSpeech::new()),
            &Config::default(),
            Arc::new(RecordingEvents::default()),
        );
        assert_eq!(
            hub.engine_chain(VoiceKind::Fixed, "zh"),
            vec![EngineId::Melo, EngineId::System]
        );
        assert_eq!(
            hub.engine_chain(VoiceKind::Fixed, "en"),
            vec![EngineId::Vctk, EngineId::System]
        );
        assert_eq!(
            hub.engine_chain(VoiceKind::Fixed, "ja"),
            vec![EngineId::System]
        );
        assert!(hub.engine_choice(VoiceKind::Cloned, "en").is_some());
    }

    /// N-1155 收尾：运行期把缺少的模型补齐后，`refresh_sources` 必须把 `UnavailableEngine` 占位
    /// 换成真实（惰性）引擎——试听可成功、正式合成不再落到系统声音，且无需重启。
    #[cfg(feature = "sherpa")]
    #[test]
    fn refresh_sources_replaces_missing_model_placeholder_with_real_engine() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let _g = rt.enter();
        let dir = tempfile::tempdir().unwrap();
        let hub = TtsHub::build(
            layout(None, None, dir.path().to_path_buf()),
            Arc::new(MockSystemSpeech::new()),
            &Config::default(),
            Arc::new(RecordingEvents::default()),
        );
        // 模型还没装：试听探测如实报不可用，正式合成落到系统声音。
        assert!(!hub.synth().preview_available("melo", "zh"));
        assert_eq!(
            hub.engine_choice(VoiceKind::Fixed, "zh"),
            Some(Selection::Engine(EngineId::System))
        );
        assert!(hub.startup_notice().is_some());

        // 模拟下载完成：三个必需标记文件出现。
        let model_dir = dir.path().join("vits-melo-tts-zh_en");
        std::fs::create_dir_all(&model_dir).unwrap();
        for f in ["model.onnx", "lexicon.txt", "tokens.txt"] {
            std::fs::write(model_dir.join(f), b"x").unwrap();
        }
        hub.refresh_sources();

        assert!(
            hub.synth().preview_available("melo", "zh"),
            "模型就绪后试听探测必须变为可用（引擎实例已替换）"
        );
        assert_eq!(
            hub.engine_choice(VoiceKind::Fixed, "zh"),
            Some(Selection::Engine(EngineId::Melo)),
            "正式合成应走真实 melo，而不是系统声音"
        );
    }

    /// T3：TTS 槽来源集合从 `spec/models-manifest.json` 派生，而不是写死三个 id。
    /// future 新增的 `tts_*` 来源在下载完成时同样会触发装配重扫（`on_model_downloaded` 的判定即 `is_tts_source`）。
    #[test]
    fn tts_sources_are_derived_from_manifest_and_cover_future_ids() {
        let ids = tts_model_ids();
        for want in ["tts_melo", "tts_vctk", "tts_fixed"] {
            assert!(ids.iter().any(|id| id == want), "清单应包含 {want}");
        }
        // 非 TTS 条目不得混入（避免 vad/asr 下载完成也触发 TTS 重扫）。
        assert!(!ids.iter().any(|id| id == "vad" || id == "asr"));

        // 新增来源下载完成 → 装配刷新：判定按清单派生的集合，不依赖固定列表。
        for id in ["tts_melo", "tts_vctk", "tts_fixed"] {
            assert!(should_refresh_tts(id), "{id} 下载完成应触发 TTS 重扫");
        }
        assert!(!should_refresh_tts("vad"), "非 TTS 模型不触发 TTS 重扫");
        // future 新增：清单里加一条 `tts_*` 即被派生进集合（派生规则由 `is_tts_source` 覆盖）。
        assert!(
            is_tts_source("tts_future_voice"),
            "future 新增的 TTS 来源也要触发刷新"
        );
    }

    /// T1：生命周期预热只针对「确实会出声」的方向；默认两关时不预热任何槽。
    #[test]
    fn warm_policy_follows_actual_output_mode() {
        let cfg = Config::default();
        assert!(!listen_voice_enabled(&cfg), "默认听译文关，不预热");
        assert!(speak_voice_enabled(&cfg), "默认发言出声");

        for (json, want) in [
            (
                r#"{"schema_version":5,"listen":{"enabled":true,"voice":true}}"#,
                true,
            ),
            (
                r#"{"schema_version":5,"listen":{"enabled":true,"voice":false}}"#,
                false,
            ),
            (
                r#"{"schema_version":5,"listen":{"enabled":false,"voice":true}}"#,
                true,
            ),
            (
                r#"{"schema_version":5,"listen":{"enabled":false,"voice":false}}"#,
                false,
            ),
        ] {
            let ptt_core::config::LoadOutcome::Ok { config, .. } = Config::load_str(json) else {
                panic!("配置应能加载: {json}");
            };
            assert_eq!(listen_voice_enabled(&config), want, "{json}");
        }
    }
}
