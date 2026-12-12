//! 钩子的真实实现（仅 `e2e-hooks` 特性编译）。见 `mod.rs` 的总表与 `spec/ipc/18-e2e-hooks.md`。

use std::collections::VecDeque;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use ptt_platform::{
    AudioFrame, CaptureEvent, CaptureHandle, FrameSource, MicCapture, MicOpts, PResult, PermEvent,
    PermKind, PermState, PermissionManager, PlatformServices,
};
use ptt_translate::{TrKind, TranslateError, TranslateRequest, TranslateResponse};
use serde::Serialize;
use serde_json::{json, Value};
use tauri::{AppHandle, Manager};
use tokio::sync::broadcast;

use super::{normalize, path_allowed, StubOutcome};
use crate::ipc_events::UiOut;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 总闸：`PTT_E2E=1`。
pub fn enabled() -> bool {
    std::env::var("PTT_E2E").is_ok_and(|v| v == "1")
}

/// H5：`PTT_E2E_NO_SELFTEST=1` 时关掉**自动**自测（启动/设备变化/唤醒三种触发）。
///
/// 自测会探测麦克风、往虚拟麦写自测音、跑翻译往返；在用例进行中触发时会与录回比对和播放时序互相干扰
/// （实测同一用例的取块等待日志在 0～5 次之间抖动；N-1046 起内部等待记 `tts_internal_wait`）。自测本身另有独立用例覆盖，e2e 只跑被断言的那条链路。
pub fn auto_selftest_suppressed() -> bool {
    enabled() && std::env::var("PTT_E2E_NO_SELFTEST").is_ok_and(|v| v == "1")
}

/// H7：`PTT_E2E_TTS_OUT=<输出设备名>` 指定旁听朗读的实际播放目标（绕过“耳机类/非虚拟”安全闸）。
///
/// M2 要录回朗读音只能走虚拟设备（BlackHole），而产品规则禁止普通构建把朗读送到虚拟/非耳机输出；
/// 该钩子只在 e2e 测试 app 的构建里存在，用于让 M2 能真实验证“朗读有声音且不断续”。
pub fn tts_out_override() -> Option<String> {
    if !enabled() {
        return None;
    }
    std::env::var("PTT_E2E_TTS_OUT")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// N-1156：每次真正合成前记一条 `stage=tts_engine` 日志（字段只有语言与解析后的引擎 token，
/// 不含识别/翻译文本）。e2e 报告据此断言“中文槽=melo、英文槽=vctk”，无需新增 IPC 契约。
pub fn note_tts_engine(lang: &str, engine: &str) {
    if !enabled() {
        return;
    }
    tracing::info!(
        target: "ptt::speak",
        stage = "tts_engine",
        lang = lang,
        engine = engine,
        "tts_engine"
    );
}

fn env_path(var: &str) -> Option<PathBuf> {
    if !enabled() {
        return None;
    }
    let p = PathBuf::from(std::env::var_os(var)?);
    let tmp = std::env::temp_dir();
    let tmp = tmp.canonicalize().unwrap_or(tmp);
    if path_allowed(&p, &tmp) || path_allowed(&p, &std::env::temp_dir()) {
        Some(p)
    } else {
        tracing::warn!(target: "ptt::app", label = var, "e2e hook path rejected (must be under temp dir or .cache/e2e)");
        None
    }
}

fn t0() -> Instant {
    static T0: OnceLock<Instant> = OnceLock::new();
    *T0.get_or_init(Instant::now)
}

// ───────────── H1：事件落盘 ─────────────

fn sink() -> Option<&'static Mutex<File>> {
    static SINK: OnceLock<Option<Mutex<File>>> = OnceLock::new();
    SINK.get_or_init(|| {
        let p = env_path("PTT_E2E_SINK")?;
        ptt_platform::fs_perm::create_private_file(&p)
            .ok()
            .map(Mutex::new)
    })
    .as_ref()
}

/// 写一行 NDJSON：`{"t_ms":<进程内单调毫秒>,"event":名,"data":载荷}`。文本只进此文件。
pub fn write_line(event: &str, data: Value) {
    let Some(f) = sink() else { return };
    let line = json!({ "t_ms": t0().elapsed().as_millis() as u64, "event": event, "data": data });
    let mut g = lock(f);
    let _ = writeln!(g, "{line}");
    let _ = g.flush();
}

fn ev<T: Serialize>(e: &T) -> Option<Value> {
    serde_json::to_value(e).ok()
}

/// H1 自有行：旁听链路就绪（采集已开、引擎已装载、分段器已装好）。
///
/// 与 [`install`] 里写的 `e2e_ready` 区分：后者只表示**进程/控制通道**就绪，此时模型可能还在装载、
/// tap 还没打开；L3 用例必须等 `listen_ready` 再开始播放，否则会丢掉首句（N-1056）。
pub fn notify_listen_ready(asr: bool, draft: bool) {
    write_line(
        "listen_ready",
        json!({ "pid": std::process::id(), "asr": asr, "draft": draft }),
    );
}

/// 选定事件的 JSON（信封整体）；不在清单内的事件（电平/下载进度等高频或无关）返回 `None`。
fn ui_json(out: &UiOut) -> Option<Value> {
    match out {
        UiOut::SubtitleDraft(e) => ev(e),
        UiOut::SubtitleFinal(e) => ev(e),
        UiOut::SubtitlePatch(e) => ev(e),
        UiOut::ConfirmRequest(e) => ev(e),
        UiOut::ConfirmBacktranslation(e) => ev(e),
        UiOut::PipelineStage(e) => ev(e),
        UiOut::MicReady(e) => ev(e),
        UiOut::MicVoiced(e) => ev(e),
        UiOut::MuteState(e) => ev(e),
        UiOut::SpeakModeState(e) => ev(e),
        UiOut::Playback(e) => ev(e),
        UiOut::PlaybackBacklog(e) => ev(e),
        UiOut::PassthroughState(e) => ev(e),
        UiOut::PermChanged(e) => ev(e),
        UiOut::TtsSkipped(e) => ev(e),
        UiOut::HotkeyBusy(e) => ev(e),
        UiOut::LangHint(e) => ev(e),
        // 旁听健康分类（idle/perm_lost/silent_frames/capture_failed…）与朗读堆积档位：
        // M1/M2 用它们断言“没声音=等待，不是故障”和“快速连说不堆积”。低频，可落盘。
        UiOut::ListenHealth(e) => ev(e),
        UiOut::BacklogLevel(e) => ev(e),
        UiOut::SysStats(e) => ev(e),
        // 自测链路（S1）：验证手动自测能用 H3 的 wav 跑完，且不打断正在跑的用例。低频，可落盘。
        UiOut::SelftestProgress(e) => ev(e),
        UiOut::SelftestDone(e) => ev(e),
        UiOut::SelftestFix(e) => ev(e),
        UiOut::TrayState(e) => ev(&**e),
        // 双同传方案级低频事件（C1/C2）：云端方案标识、降级与自动恢复；只含 E_LINK_* 代号，不含文本。
        UiOut::LinkState(e) => ev(e),
        UiOut::Degraded(e) => ev(e),
        UiOut::LinkRecovered(e) => ev(e),
        _ => None,
    }
}

pub fn record_ui(out: &UiOut) {
    if sink().is_none() {
        return;
    }
    if let Some(v) = ui_json(out) {
        let name = v
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("ui")
            .to_owned();
        write_line(&name, v);
    }
}

// ───────────── H9：权限状态覆盖 ─────────────

/// H9：`PTT_E2E_PERM_OVERRIDE=denied|not_determined|granted` 强制权限读取结果。
///
/// 只在 e2e 构建里存在（`inert.rs` 是空实现）。未设总闸 `PTT_E2E=1`、未设该变量或取值不认识时返回 `None`，
/// 权限读取保持真实 TCC 状态。覆盖点见 [`wrap_perms`]：把平台 `PermissionManager` 换成 [`PermForced`]，
/// 因此 `perms_check`（`verify`）与界面渲染读到的 `state` 同源，不会出现“前端假数据、后端仍真查”的偏差；
/// 采集器内部捕获的权限闭包由平台工厂（`platform.rs`）在换完权限后用同一构造器重建。
pub fn perm_override() -> Option<PermState> {
    let raw = std::env::var("PTT_E2E_PERM_OVERRIDE").ok();
    parse_perm_override(enabled(), raw.as_deref())
}

/// [`perm_override`] 的纯解析（不读环境）：总闸关、未设或取值不认识时 `None`。
/// 测试直接调它，避免同进程 `cargo test` 里改环境变量与其它读环境的用例互相干扰。
fn parse_perm_override(master: bool, raw: Option<&str>) -> Option<PermState> {
    if !master {
        return None;
    }
    match raw?.trim() {
        "denied" => Some(PermState::Denied),
        "not_determined" => Some(PermState::NotDetermined),
        "granted" => Some(PermState::Granted),
        _ => None,
    }
}

/// 权限读取的 e2e 覆盖层：`state`/`verify` 恒返回强制值，其余动作（请求、打开设置、订阅事件）委托真实实现。
struct PermForced {
    inner: Arc<dyn PermissionManager>,
    forced: PermState,
}

impl PermissionManager for PermForced {
    fn state(&self, _k: PermKind) -> PermState {
        self.forced
    }
    fn request(&self, k: PermKind) -> PResult<PermState> {
        self.inner.request(k)
    }
    fn verify(&self, _k: PermKind) -> PermState {
        self.forced
    }
    fn open_settings(&self, k: PermKind) -> PResult<()> {
        self.inner.open_settings(k)
    }
    fn open_sound_output_settings(&self) -> PResult<()> {
        self.inner.open_sound_output_settings()
    }
    fn open_sound_input_settings(&self) -> PResult<()> {
        self.inner.open_sound_input_settings()
    }
    fn open_notification_settings(&self) -> PResult<()> {
        self.inner.open_notification_settings()
    }
    fn events(&self) -> broadcast::Receiver<PermEvent> {
        self.inner.events()
    }
}

// ───────────── H3：wav 麦克风 ─────────────

#[derive(Default)]
struct Feed {
    rate: u32,
    buf: VecDeque<f32>,
}

fn feed() -> &'static Mutex<Feed> {
    static F: OnceLock<Mutex<Feed>> = OnceLock::new();
    F.get_or_init(|| {
        Mutex::new(Feed {
            rate: 16_000,
            buf: VecDeque::new(),
        })
    })
}

/// 读 wav → 单声道 f32（多声道取平均）。
fn read_wav(path: &std::path::Path) -> Result<(u32, Vec<f32>), String> {
    let mut r = hound::WavReader::open(path).map_err(|e| e.to_string())?;
    let spec = r.spec();
    let ch = usize::from(spec.channels.max(1));
    let raw: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => r.samples::<f32>().filter_map(Result::ok).collect(),
        hound::SampleFormat::Int => {
            let scale = 1.0 / (f64::from(1u32 << (spec.bits_per_sample - 1)) as f32);
            r.samples::<i32>()
                .filter_map(Result::ok)
                .map(|s| s as f32 * scale)
                .collect()
        }
    };
    let mono = raw
        .chunks(ch)
        .map(|c| c.iter().sum::<f32>() / c.len() as f32)
        .collect();
    Ok((spec.sample_rate, mono))
}

/// 把 wav 排进“麦克风”队列（接在已排队内容之后；队列空了就回到静音帧）。
fn feed_wav(path: &std::path::Path) -> Result<(), String> {
    let (rate, samples) = read_wav(path)?;
    let mut f = lock(feed());
    f.rate = rate;
    f.buf.extend(samples);
    Ok(())
}

/// 用 wav 代替麦克风：`start` 起一个线程，每 20ms 送一帧（队列有内容送内容，否则静音）；最后一个消费者 `stop` 才结束线程。
///
/// `start`/`stop` 按**消费者计数**配对，而不是布尔开关：自测的麦克风探测会短暂 `start`→数帧→`stop`，
/// 真实 CoreAudio 允许多个消费者并存；若探测的 `stop` 把正在进行的发言采集叫停并清队列，wav 输入会被拦腰截断。
struct WavMic {
    tx: broadcast::Sender<AudioFrame>,
    ev: broadcast::Sender<CaptureEvent>,
    next_id: AtomicU64,
    running: Arc<AtomicBool>,
    /// 当前同时在用的消费者数（发言采集 = 1，叠加自测探测 = 2），归零才停线程、清队列。
    starts: AtomicUsize,
    /// 采集代数：stop 后立刻 start 时，旧线程凭代数不符自行退出（不会出现两个线程同时送帧）。
    generation: Arc<AtomicU64>,
    initial: Option<PathBuf>,
}

impl WavMic {
    fn new(initial: Option<PathBuf>) -> Self {
        Self {
            tx: broadcast::channel(256).0,
            ev: broadcast::channel(8).0,
            next_id: AtomicU64::new(1),
            running: Arc::new(AtomicBool::new(false)),
            starts: AtomicUsize::new(0),
            generation: Arc::new(AtomicU64::new(0)),
            initial,
        }
    }
}

impl MicCapture for WavMic {
    fn start(&self, _opts: MicOpts) -> PResult<CaptureHandle> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        if self.starts.fetch_add(1, Ordering::SeqCst) > 0 {
            // 已有消费者：复用同一条送帧线程与队列，不重新排 initial。
            return Ok(CaptureHandle {
                id,
                effective_exclude_self: false,
            });
        }
        self.running.store(true, Ordering::SeqCst);
        if let Some(p) = &self.initial {
            if let Err(e) = feed_wav(p) {
                tracing::warn!(target: "ptt::app", label = "H3", "e2e mic wav unreadable");
                write_line("e2e_error", json!({"hook": "H3", "error": e}));
            }
        }
        let my_gen = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let (tx, running, generation) = (
            self.tx.clone(),
            Arc::clone(&self.running),
            Arc::clone(&self.generation),
        );
        std::thread::spawn(move || {
            let started = Instant::now();
            let mut n: u64 = 0;
            while running.load(Ordering::SeqCst) && generation.load(Ordering::SeqCst) == my_gen {
                let (rate, samples) = {
                    let mut f = lock(feed());
                    let rate = f.rate;
                    let want = (rate / 50) as usize;
                    let take = want.min(f.buf.len());
                    let mut v: Vec<f32> = f.buf.drain(..take).collect();
                    v.resize(want, 0.0);
                    (rate, v)
                };
                let _ = tx.send(AudioFrame {
                    samples: samples.into(),
                    sample_rate: rate,
                    channels: 1,
                    ts_mono_ns: started.elapsed().as_nanos() as u64,
                    source: FrameSource::Mic,
                });
                n += 1;
                // 真实时钟：按帧序号对齐绝对时刻，避免 sleep 累积漂移。
                let due = started + Duration::from_millis(20 * n);
                std::thread::sleep(due.saturating_duration_since(Instant::now()));
            }
        });
        Ok(CaptureHandle {
            id,
            effective_exclude_self: false,
        })
    }

    fn stop(&self, _h: CaptureHandle) -> PResult<()> {
        if self.starts.fetch_sub(1, Ordering::SeqCst) > 1 {
            // 还有别的消费者在用（例如自测探测先于发言采集结束）：不清队列、不停线程。
            return Ok(());
        }
        self.starts.store(0, Ordering::SeqCst);
        self.running.store(false, Ordering::SeqCst);
        lock(feed()).buf.clear();
        Ok(())
    }

    fn frames(&self) -> broadcast::Receiver<AudioFrame> {
        self.tx.subscribe()
    }

    fn events(&self) -> broadcast::Receiver<CaptureEvent> {
        self.ev.subscribe()
    }
}

/// 平台服务集合出厂后先调用（H9）：`PTT_E2E_PERM_OVERRIDE` 设了就把权限读取换成固定状态。
///
/// 采集器（`s.mic`/`s.room_mic`）内部在构造时捕获了当时的权限闭包，换 `s.perms` 管不到它；
/// 采集器重建需要平台构造器，只能在工厂（`platform.rs`，平台 API 唯一允许处）里做，
/// 因此这里只换权限读取，调用方随后重建采集器，再调用 [`wrap_mic_source`]。
pub fn wrap_perms(s: PlatformServices) -> PlatformServices {
    wrap_perms_with(s, perm_override())
}

/// [`wrap_perms`] 的注入版（测试用）：覆盖值由调用方给出，不读环境变量。
pub(crate) fn wrap_perms_with(
    mut s: PlatformServices,
    forced: Option<PermState>,
) -> PlatformServices {
    if let Some(forced) = forced {
        s.perms = Arc::new(PermForced {
            inner: Arc::clone(&s.perms),
            forced,
        });
        tracing::info!(target: "ptt::app", label = "H9", "e2e permission override installed");
    }
    s
}

/// 平台服务集合出厂后调用（H3）：`PTT_E2E_MIC_WAV` 设了就把麦克风换成 wav 源（显式源覆盖优先于 H9 重建）。
pub fn wrap_mic_source(mut s: PlatformServices) -> PlatformServices {
    if enabled() {
        if let Some(v) = std::env::var_os("PTT_E2E_MIC_WAV") {
            let initial = (v != "silence").then(|| PathBuf::from(v));
            // 发言麦与房间麦各一个实例（票 A2）：同室收音的 e2e 也从同一个 wav 喂帧。
            s.mic = Arc::new(WavMic::new(initial.clone()));
            s.room_mic = Arc::new(WavMic::new(initial));
            tracing::info!(target: "ptt::app", label = "H3", "e2e wav microphone installed");
        }
    }
    s
}

// ───────────── H4：桩翻译 ─────────────

struct StubMap {
    map: Vec<(String, String)>,
    default: Option<String>,
    delay_ms: u64,
    fail: Option<TrKind>,
}

fn load_stub() -> Option<&'static StubMap> {
    static S: OnceLock<Option<StubMap>> = OnceLock::new();
    S.get_or_init(|| {
        if !enabled() {
            return None;
        }
        let p = std::env::var_os("PTT_E2E_TRANSLATE_MAP")?;
        let v: Value = serde_json::from_slice(&std::fs::read(p).ok()?).ok()?;
        let map = v
            .get("map")
            .and_then(Value::as_object)
            .map(|m| {
                m.iter()
                    .filter_map(|(k, d)| Some((normalize(k), d.as_str()?.to_owned())))
                    .collect()
            })
            .unwrap_or_default();
        let fail = match v.get("fail").and_then(Value::as_str) {
            Some("timeout") => Some(TrKind::Timeout),
            Some("net") => Some(TrKind::Net),
            Some("server") => Some(TrKind::Server),
            Some("bad") => Some(TrKind::Bad),
            _ => None,
        };
        Some(StubMap {
            map,
            default: v.get("default").and_then(Value::as_str).map(str::to_owned),
            delay_ms: v.get("delay_ms").and_then(Value::as_u64).unwrap_or(0),
            fail,
        })
    })
    .as_ref()
}

/// 桩翻译：未设映射文件返回 `None`（走真实后端）。命中先精确、再归一后 CER ≤ 0.2 的模糊匹配；
/// 否则 `default`；都没有 → 显式报错（`Bad`）。命中方式写进 `e2e_stub_translate.matched`（exact|fuzzy|default|miss）。
pub fn stub_translate(req: &TranslateRequest) -> Option<StubOutcome> {
    let s = load_stub()?;
    let key = normalize(&req.text);
    let (matched, dst) = match super::pick_stub(&key, &s.map) {
        Some((kind, d)) => (kind, Some(d.to_owned())),
        None => match &s.default {
            Some(d) => ("default", Some(d.clone())),
            None => ("miss", None),
        },
    };
    write_line(
        "e2e_stub_translate",
        json!({ "matched": matched, "src": req.text, "dst": dst, "delay_ms": s.delay_ms,
                "fail": s.fail.map(|k| format!("{k:?}")) }),
    );
    let result = match (s.fail, dst) {
        (Some(kind), _) => Err(TranslateError::new(kind)),
        (None, Some(text)) => Ok(TranslateResponse {
            text,
            backend: "e2e-stub".into(),
            model: "stub".into(),
            engine: None,
            fixes: Vec::new(),
        }),
        (None, None) => Err(TranslateError::new(TrKind::Bad)),
    };
    Some(StubOutcome {
        delay_ms: s.delay_ms,
        result,
    })
}

// ───────────── H2：动作注入 ─────────────

/// `quick_run` 动作（H2）：与按钮/菜单命令（`ipc::quick_run`）走同一出口——执行后广播
/// `applied.events` 并刷新托盘，再回读结果。少了广播，用例看到的界面/托盘状态会与真实入口不一致。
fn run_quick_run(app: &AppHandle, v: &Value) -> Result<Option<Value>, String> {
    run_quick_run_with(app, v, crate::ipc::emit_applied)
}

/// [`run_quick_run`] 的注入版（测试用）：广播函数由调用方给出，生产传同一个 `emit_applied`。
fn run_quick_run_with<R: tauri::Runtime, F>(
    app: &AppHandle<R>,
    v: &Value,
    emit: F,
) -> Result<Option<Value>, String>
where
    F: FnOnce(&AppHandle<R>, &crate::ipc::Applied),
{
    let id = v
        .get("action")
        .and_then(Value::as_str)
        .ok_or("quick_run needs action")?;
    let state = app
        .try_state::<crate::ipc::AppState>()
        .ok_or("app state not ready")?;
    let run = state.quick_run(id, v.get("arg"));
    emit(app, &run.applied);
    Ok(Some(
        serde_json::to_value(run.result).map_err(|e| e.to_string())?,
    ))
}

/// 一条控制指令的处理（纯分派；返回 `data` 供探针类动作回读）。
fn run_action(app: &AppHandle, v: &Value) -> Result<Option<Value>, String> {
    let kind = v
        .get("kind")
        .and_then(Value::as_str)
        .ok_or("missing kind")?;
    if kind == "mic_feed" {
        let p = v
            .get("path")
            .and_then(Value::as_str)
            .ok_or("mic_feed needs path")?;
        feed_wav(std::path::Path::new(p))?;
        return Ok(None);
    }
    if kind == "set_mic" {
        let uid = v.get("uid").and_then(Value::as_str).unwrap_or("");
        let name = v.get("name").and_then(Value::as_str).unwrap_or("");
        let state = app
            .try_state::<crate::ipc::AppState>()
            .ok_or("app state not ready")?;
        let old = state.services().config.get();
        let patch = json!({ "devices": { "mic": name, "mic_uid": uid } });
        // 与设置页同一条落盘 + after_change 路径：只写盘不派发，会让采集中切换收不到配置变更。
        let new = crate::ipc_settings::set_patch_with_hotkey_preflight(state.services(), &patch)
            .map_err(|e| e.user_message())?;
        crate::ipc_settings::after_change(app, state.inner(), &old, &new);
        return Ok(None);
    }
    if kind == "window_open" {
        let label = v.get("label").and_then(Value::as_str).unwrap_or("confirm");
        let open = app.get_webview_window(label).is_some();
        return Ok(Some(json!({ "open": open })));
    }
    if kind == "perm_state" {
        let perm = v
            .get("perm")
            .and_then(Value::as_str)
            .unwrap_or("microphone");
        let state = app
            .try_state::<crate::ipc::AppState>()
            .ok_or("app state not ready")?;
        let perms = state.services().perms.get().map(|p| &**p);
        return crate::ipc_settings::perm_item_of(perms, perm, true)
            .map(|d| Some(json!({ "state": d.state })))
            .map_err(|e| e.user_message);
    }
    // 结构化「在听态」：与实际采集/健康同源（`Snapshot.state.listen` 是链路相位，`tray_state.health` 是旁听健康，
    // `tray_listen` 是用户的开关意图）。e2e 用它断言“是否真的在听”，不靠界面文案。
    if kind == "listen_state" {
        let state = app
            .try_state::<crate::ipc::AppState>()
            .ok_or("app state not ready")?;
        let snap = state.snapshot();
        let tray = state.tray_state();
        return Ok(Some(json!({
            "phase": snap.state.listen,
            "tray_listen": tray.listen,
            "health": tray.health,
            "meeting_active": tray.meeting_active,
            "room_leg": tray.room_leg,
        })));
    }
    // 走与按钮/菜单同一条内部入口（`AppState::quick_run`），用于在用例里开始/暂停旁听等。
    // 动作名用 `action`（信封的 `id` 是消息 id，不能复用）。
    if kind == "quick_run" {
        return run_quick_run(app, v);
    }
    if kind == "selftest_start" {
        let state = app
            .try_state::<crate::ipc::AppState>()
            .ok_or("app state not ready")?;
        let r = crate::ipc_selftest::start_inner(&state, "manual").map_err(|e| e.user_message)?;
        return Ok(Some(serde_json::to_value(r).map_err(|e| e.to_string())?));
    }
    let state = app
        .try_state::<crate::ipc::AppState>()
        .ok_or("app state not ready")?;
    let rt = state
        .services()
        .speak
        .get()
        .ok_or("speak runtime not ready")?;
    use crate::speak::commands as c;
    match kind {
        "hold_down" => c::speak_press(rt),
        "hold_up" => c::speak_release(rt),
        "confirm_send" => c::confirm_send(rt, None, None),
        "discard" => c::confirm_discard(rt, None),
        "speak_cancel" => c::speak_cancel(rt),
        "panic" => c::panic_stop(rt),
        other => return Err(format!("unknown kind {other}")),
    }
    Ok(None)
}

fn control_loop(app: AppHandle, path: PathBuf) {
    let mut offset: u64 = 0;
    let mut partial = String::new();
    loop {
        std::thread::sleep(Duration::from_millis(25));
        let Ok(mut f) = File::open(&path) else {
            continue;
        };
        if f.seek(SeekFrom::Start(offset)).is_err() {
            continue;
        }
        let mut chunk = String::new();
        let Ok(n) = f.read_to_string(&mut chunk) else {
            continue;
        };
        offset += n as u64;
        partial.push_str(&chunk);
        while let Some(i) = partial.find('\n') {
            let line: String = partial.drain(..=i).collect();
            let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
                continue;
            };
            let res = run_action(&app, &v);
            let (ok, data, err) = match res {
                Ok(d) => (true, d, None),
                Err(e) => (false, None, Some(e)),
            };
            write_line(
                "e2e_ack",
                json!({ "id": v.get("id"), "kind": v.get("kind"), "ok": ok, "error": err, "data": data }),
            );
        }
    }
}

/// 应用启动时调用（`lib::run` 的 setup 末尾）：起控制文件轮询线程。
pub fn install(app: &AppHandle) {
    let Some(path) = env_path("PTT_E2E_CTRL") else {
        return;
    };
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path);
    let app = app.clone();
    std::thread::spawn(move || control_loop(app, path));
    write_line("e2e_ready", json!({ "pid": std::process::id() }));
    tracing::info!(target: "ptt::app", label = "H2", "e2e control channel installed");
}

#[cfg(test)]
mod tests {
    use super::*;

    struct StubPerm(PermState);
    impl PermissionManager for StubPerm {
        fn state(&self, _k: PermKind) -> PermState {
            self.0
        }
        fn request(&self, _k: PermKind) -> PResult<PermState> {
            Ok(self.0)
        }
        fn open_settings(&self, _k: PermKind) -> PResult<()> {
            Ok(())
        }
        fn events(&self) -> broadcast::Receiver<PermEvent> {
            broadcast::channel(1).1
        }
    }

    #[test]
    fn h9_perm_override_parses_known_values_under_master_switch_only() {
        // 纯解析，不碰进程环境：同进程 `cargo test` 下不会与其它读环境的用例互相干扰。
        assert_eq!(
            parse_perm_override(true, Some("denied")),
            Some(PermState::Denied)
        );
        assert_eq!(
            parse_perm_override(true, Some("not_determined")),
            Some(PermState::NotDetermined)
        );
        assert_eq!(
            parse_perm_override(true, Some("granted")),
            Some(PermState::Granted)
        );
        // 未知取值与未设：保持真实行为（None）。
        assert_eq!(parse_perm_override(true, Some("maybe")), None);
        assert_eq!(parse_perm_override(true, None), None);
        // 没有总闸时不生效，哪怕变量在。
        assert_eq!(parse_perm_override(false, Some("granted")), None);
    }

    #[test]
    fn h9_forces_state_and_verify_but_delegates_events() {
        let inner = Arc::new(StubPerm(PermState::Denied));
        let forced = PermForced {
            inner: inner.clone(),
            forced: PermState::Granted,
        };
        assert_eq!(forced.state(PermKind::Microphone), PermState::Granted);
        assert_eq!(forced.verify(PermKind::SystemAudio), PermState::Granted);
        // 非读取动作委托真实实现。
        assert_eq!(
            forced.request(PermKind::Microphone).unwrap(),
            PermState::Denied
        );
        // 事件订阅也委托真实实现（覆盖层不吞事件）。
        let events = forced.events();
        assert!(events.is_empty());
    }

    #[test]
    fn h9_wrap_perms_forces_reads_seen_by_capture_path() {
        // 「开始看对方」直接 `capture.start()`；采集前的权限判定与 PermissionLost 回读都读
        // `PlatformServices.perms`，包装后这些读取必须是覆盖值（不是只改 perms_request）。
        let s = wrap_perms_with(ptt_platform::mock::services(), Some(PermState::Denied));
        assert_eq!(s.perms.state(PermKind::Microphone), PermState::Denied);
        assert_eq!(s.perms.state(PermKind::SystemAudio), PermState::Denied);
        assert_eq!(s.perms.verify(PermKind::SystemAudio), PermState::Denied);
    }

    #[test]
    fn h2_quick_run_broadcasts_applied_like_the_ui_path() {
        // H2 驱动按钮/菜单动作时必须与 `ipc::quick_run` 同一出口：把 `applied`（事件 + 托盘源）
        // 交给广播函数。这里注入观察者，断言动作确实产生了可广播的 `applied`，且结果照旧回读。
        let app = tauri::test::mock_app();
        app.manage(crate::ipc::AppState::new());
        let h = app.handle().clone();
        let mut seen: Option<crate::ipc::Applied> = None;
        let out = run_quick_run_with(
            &h,
            &json!({ "kind": "quick_run", "action": "cmd.session.start" }),
            |_app, applied| seen = Some(applied.clone()),
        )
        .expect("quick_run 分派失败")
        .expect("quick_run 必须回读结果");
        assert_eq!(out.get("ok").and_then(Value::as_bool), Some(true), "{out}");
        let applied = seen.expect("H2 quick_run 必须广播 applied（与 UI 路径一致）");
        assert!(
            !applied.events.is_empty() || applied.tray != Default::default(),
            "会话开始应带出可广播的事件或托盘状态：{applied:?}"
        );
    }

    #[test]
    fn read_wav_downmixes_and_reports_rate() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.wav");
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: 16_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut w = hound::WavWriter::create(&p, spec).unwrap();
        for _ in 0..10 {
            w.write_sample(16_384i16).unwrap();
            w.write_sample(0i16).unwrap();
        }
        w.finalize().unwrap();
        let (rate, s) = read_wav(&p).unwrap();
        assert_eq!(rate, 16_000);
        assert_eq!(s.len(), 10);
        assert!((s[0] - 0.25).abs() < 1e-3);
    }

    #[test]
    fn h1_captures_sys_stats() {
        // spec/ipc/18：sys_stats 在 H1 事件落盘清单内（e2e 性能快照靠它切回 source=sys_stats）。
        let env = crate::ipc_events::Env {
            seq: 1,
            chain: crate::ipc::ChainTag::Global,
            gen: 0,
            ts: 0,
        };
        let out = crate::ipc_events::sys_stats_event(
            env,
            crate::ipc_events::SysStatsData {
                cpu_pct: 1.5,
                mem_mb: 42.0,
                asr_live_depth: 2,
                asr_drop_total: 0,
                draft_drop_total: 3,
            },
        );
        let v = ui_json(&out).expect("sys_stats 必须在 H1 白名单内");
        assert_eq!(v.get("type").and_then(Value::as_str), Some("sys_stats"));
        assert_eq!(
            v.get("data")
                .and_then(|d| d.get("mem_mb"))
                .and_then(Value::as_f64),
            Some(42.0)
        );
    }

    #[test]
    fn h1_captures_cloud_link_events() {
        // spec/ipc/18：link_state / degraded / link_recovered 在 H1 清单内（C1/C2 断言云端方案标识、
        // “不降级/不回本地”，并把外部失败归类成 SKIP 而不是 FAIL）。
        use crate::ipc_events::{
            DegradedData, DegradedEvent, Env, LinkRecoveredData, LinkRecoveredEvent, LinkStateData,
            LinkStateEvent, UiOut,
        };
        let env = Env {
            seq: 1,
            chain: crate::ipc::ChainTag::Listen,
            gen: 0,
            ts: 0,
        };
        let out = [
            UiOut::LinkState(LinkStateEvent::new(
                env,
                LinkStateData {
                    direction: "listen".into(),
                    scheme: "cloud".into(),
                    provider: Some("gemini".into()),
                    mode: Some("translate".into()),
                    phase: "live".into(),
                    error: None,
                },
            )),
            UiOut::Degraded(DegradedEvent::new(
                env,
                DegradedData {
                    direction: "listen".into(),
                    code: "E_LINK_OFFLINE".into(),
                    from: "cloud".into(),
                    to: "local".into(),
                    detail: Some("reason=offline".into()),
                },
            )),
            UiOut::LinkRecovered(LinkRecoveredEvent::new(
                env,
                LinkRecoveredData {
                    direction: "listen".into(),
                    attempts: 1,
                },
            )),
        ];
        for (o, name) in out.iter().zip(["link_state", "degraded", "link_recovered"]) {
            let v = ui_json(o).unwrap_or_else(|| panic!("{name} 必须在 H1 白名单内"));
            assert_eq!(v.get("type").and_then(Value::as_str), Some(name));
        }
    }

    #[test]
    fn hooks_off_without_master_switch() {
        // 测试进程不设 PTT_E2E：所有钩子必须是惰性的。
        assert!(!enabled());
        assert!(sink().is_none());
        assert!(load_stub().is_none());
    }
}
