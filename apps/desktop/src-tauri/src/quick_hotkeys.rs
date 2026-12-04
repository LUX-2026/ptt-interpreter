//! 场景热键（T-0048b）：`hotkeys.scene_next`（循环切到下一个场景，默认 ⌃⌥G）与各场景自己的 `scenes[].hotkey`。
//!
//! 与发言链路的热键（`speak::hotkeys`）分开管理：它们不属于发言 actor，按下只是触发 `AppState` 的场景操作。
//! 规则对齐发言热键：
//! - 常驻注册，配置变化时热更新（挂成 [`PipelineHandle`]，每次分发推来的配置快照里比对）；
//! - 失败/冲突**不静默**：每个注册失败的键产生一次上报（`E_HOTKEY_CONFLICT`，`detail=hotkey:<键名>`，场景热键键名为
//!   `scene_<场景 id>`），其余键照常注册；**失败时保留旧键**（先注销旧键再注册新键，新键失败则回滚）；
//!   同一个坏键位不在每次保存设置时重复上报；
//! - 不注册全局 Esc；`hotkeys.cancel` 只在录音期间临时注册，由 `speak::hotkeys::SpeakHotkeys::set_cancel_key` 负责（T-0051A），不在这里；
//!   保存前的“先试注册再落盘”预检见 `meeting_ux::preflight_hotkeys`（场景热键同用）。
//!
//! 触发在阻塞线程里执行（场景套用会写配置文件），事件循环本身不被拖住。

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::Duration;

use ptt_core::Config;
use ptt_platform::hotkey_logic::parse_hotkey;
use ptt_platform::{HotkeyBackend, HotkeyEvent, HotkeyId, HotkeyService, KeyCombo, PResult};
use tokio::sync::broadcast;
use tokio::task::JoinHandle;

use crate::composition::pipeline::PipelineHandle;

/// `scene_next` 的稳定 id；场景热键占 `HK_SCENE_BASE + 槽位`（槽位 0..12）。与发言热键（1–4、10–12、21–26）错开。
pub const HK_SCENE_NEXT: HotkeyId = HotkeyId(40);
pub const HK_SCENE_BASE: u32 = 41;

/// 会中四键（W-01）的稳定 id：显示/隐藏字幕、暂停/继续旁听、打开/显示字幕窗、朗读最新译文。
/// 与发言热键（1–4、10–13、21–26）、场景热键（40–52）、[测试]（96/98）错开。
pub const HK_TOGGLE_OVERLAY: HotkeyId = HotkeyId(60);
pub const HK_PAUSE_LISTEN: HotkeyId = HotkeyId(61);
pub const HK_UNLOCK_OVERLAY: HotkeyId = HotkeyId(62);
pub const HK_READ_LATEST: HotkeyId = HotkeyId(63);
/// 发言模式 A⇄B 切换键（U7b）。
pub const HK_SPEAK_MODE: HotkeyId = HotkeyId(64);
/// 把键盘给字幕窗手柄条（`cmd.overlay.focus`，F6）。
pub const HK_FOCUS_OVERLAY: HotkeyId = HotkeyId(67);
/// `hotkeys.mute`：发言静音开/关（`cmd.speak.mute_toggle`，V2 G02；默认空串=不注册）。
pub const HK_MUTE: HotkeyId = HotkeyId(68);

/// 会中四键：（配置键名, 动作, 固定 id）。默认键位取 `meeting_ux::default_hotkey`（单一来源，R-C3）。
const MEETING_KEYS: [(&str, SceneKey, HotkeyId); 7] = [
    ("speak_mode", SceneKey::SpeakMode, HK_SPEAK_MODE),
    ("focus_overlay", SceneKey::FocusOverlay, HK_FOCUS_OVERLAY),
    ("toggle_overlay", SceneKey::ToggleOverlay, HK_TOGGLE_OVERLAY),
    ("pause_listen", SceneKey::PauseListen, HK_PAUSE_LISTEN),
    ("unlock_overlay", SceneKey::UnlockOverlay, HK_UNLOCK_OVERLAY),
    ("read_latest", SceneKey::ReadLatest, HK_READ_LATEST),
    ("mute", SceneKey::Mute, HK_MUTE),
];

/// 热键触发的动作（场景键 + 会中四键）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SceneKey {
    /// 循环到下一个场景。
    Next,
    /// 套用指定场景。
    Scene(String),
    /// `hotkeys.toggle_overlay`：显示/隐藏字幕（`cmd.overlay.toggle`）。
    ToggleOverlay,
    /// `hotkeys.pause_listen`：暂停/继续旁听（`cmd.listen.pause_toggle`）。
    PauseListen,
    /// `hotkeys.unlock_overlay`：打开/显示字幕窗（`cmd.overlay.unlock`；点击穿透移除后不再有“解除穿透”语义）。
    UnlockOverlay,
    /// `hotkeys.read_latest`：朗读最新一句译文（`cmd.read_latest`，读屏用）。
    ReadLatest,
    /// `hotkeys.speak_mode`：发言模式 A⇄B 切换（`AppState::speak_mode_toggle`，U7b）。
    SpeakMode,
    /// `hotkeys.focus_overlay`：把键盘给字幕窗手柄条（`cmd.overlay.focus`，F6）。
    FocusOverlay,
    /// `hotkeys.mute`：发言静音开/关（`cmd.speak.mute_toggle`，V2 G02）。
    Mute,
}

/// 上层（组合根）实现：触发动作与上报失败。`AppState` 晚于热键注册才存在，所以后绑定。
pub trait SceneKeyHost: Send + Sync {
    fn trigger(&self, key: SceneKey);
    /// 某个键没注册成功（`name` = `scene_next` 或 `scene_<场景 id>`）。
    fn failed(&self, name: &str);
}

#[derive(Debug, Clone)]
struct Reg {
    id: HotkeyId,
    spec: String,
    target: SceneKey,
}

#[derive(Default)]
struct Inner {
    /// 当前已成功注册的键（按名字）。
    active: HashMap<String, Reg>,
    /// 每个名字最近一次**尝试**的规格（成败都记；未变化的坏键不重复上报）。
    attempted: HashMap<String, String>,
}

pub struct SceneHotkeys {
    svc: Arc<dyn HotkeyService>,
    inner: Mutex<Inner>,
    host: RwLock<Option<Arc<dyn SceneKeyHost>>>,
    /// 绑定前的失败（装配顺序：热键先注册，`AppState` 后建好）。
    pending: Mutex<Vec<String>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl SceneHotkeys {
    pub fn new(svc: Arc<dyn HotkeyService>) -> Arc<Self> {
        Arc::new(Self {
            svc,
            inner: Mutex::new(Inner::default()),
            host: RwLock::new(None),
            pending: Mutex::new(Vec::new()),
        })
    }

    /// 绑定宿主并补发绑定前的失败。
    pub fn bind(&self, host: Arc<dyn SceneKeyHost>) {
        *self.host.write().unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&host));
        let pending = std::mem::take(&mut *lock(&self.pending));
        for name in pending {
            host.failed(&name);
        }
    }

    fn report(&self, name: &str) {
        let host = self
            .host
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        match host {
            Some(h) => h.failed(name),
            None => lock(&self.pending).push(name.to_string()),
        }
    }

    /// 期望注册的键：`scene_next` + 每个有热键的场景。
    fn desired(cfg: &Config) -> Vec<(String, String, SceneKey)> {
        let mut v = vec![(
            "scene_next".to_string(),
            cfg.get_str("hotkeys.scene_next")
                .unwrap_or(crate::meeting_ux::default_hotkey("scene_next"))
                .to_string(),
            SceneKey::Next,
        )];
        for (name, target, _) in MEETING_KEYS {
            let spec = cfg
                .get_str(&format!("hotkeys.{name}"))
                .unwrap_or(crate::meeting_ux::default_hotkey(name))
                .to_string();
            // 空串=未设置（仅 `mute` 允许，G02）：不注册、不报失败；其余键空串照旧按非法上报。
            if crate::meeting_ux::is_unset_hotkey(name, &spec) {
                continue;
            }
            v.push((name.to_string(), spec, target));
        }
        for s in ptt_core::scene::user_scenes(cfg) {
            if let Some(h) = s.hotkey {
                v.push((format!("scene_{}", s.id), h, SceneKey::Scene(s.id)));
            }
        }
        v
    }

    fn free_id(inner: &Inner, name: &str) -> HotkeyId {
        if name == "scene_next" {
            return HK_SCENE_NEXT;
        }
        if let Some((_, _, id)) = MEETING_KEYS.iter().find(|(n, _, _)| *n == name) {
            return *id;
        }
        let used: Vec<u32> = inner.active.values().map(|r| r.id.0).collect();
        let slot = (0..u32::try_from(ptt_core::scene::MAX_SCENES).unwrap_or(12))
            .find(|s| !used.contains(&(HK_SCENE_BASE + s)))
            .unwrap_or(0);
        HotkeyId(HK_SCENE_BASE + slot)
    }

    /// 配置热更新（也用于首次注册）：撤掉不再需要的键，新增/改过的键重注册（失败回滚旧键）。
    /// 返回本次失败的键名（同时已上报）。
    pub fn reload(&self, cfg: &Config) -> Vec<String> {
        let desired = Self::desired(cfg);
        let mut failed = Vec::new();
        let mut g = lock(&self.inner);
        // 1) 不再需要的键（场景被删/热键被清）
        let gone: Vec<String> = g
            .active
            .keys()
            .filter(|n| !desired.iter().any(|(d, _, _)| d == *n))
            .cloned()
            .collect();
        for n in gone {
            if let Some(r) = g.active.remove(&n) {
                let _ = self.svc.unregister(r.id);
            }
            g.attempted.remove(&n);
        }
        g.attempted
            .retain(|n, _| desired.iter().any(|(d, _, _)| d == n));
        // 2) 新增/变化
        for (name, spec, target) in desired {
            if g.attempted.get(&name) == Some(&spec) {
                continue;
            }
            g.attempted.insert(name.clone(), spec.clone());
            let combo = match parse_hotkey(&spec) {
                Ok(c) => c,
                Err(_) => {
                    failed.push(name);
                    continue;
                }
            };
            let old = g.active.remove(&name);
            let id = old
                .as_ref()
                .map_or_else(|| Self::free_id(&g, &name), |o| o.id);
            if old.is_some() {
                let _ = self.svc.unregister(id);
            }
            match self.svc.register(id, combo) {
                Ok(()) => {
                    g.active.insert(name, Reg { id, spec, target });
                }
                Err(_) => {
                    failed.push(name.clone());
                    // 回滚：旧键位重新注册；回不去就留空（已在失败里报出）。
                    if let Some(o) = old {
                        if let Ok(c) = parse_hotkey(&o.spec) {
                            if self.svc.register(o.id, c).is_ok() {
                                g.active.insert(name, o);
                            }
                        }
                    }
                }
            }
        }
        drop(g);
        for n in &failed {
            self.report(n);
        }
        failed
    }

    /// 当前已注册成功的键数（测试/诊断）。
    pub fn registered_count(&self) -> usize {
        lock(&self.inner).active.len()
    }

    /// 按 id 找动作（只认本模块注册的键）。
    fn target_of(&self, id: HotkeyId) -> Option<SceneKey> {
        lock(&self.inner)
            .active
            .values()
            .find(|r| r.id == id)
            .map(|r| r.target.clone())
    }

    /// 处理一个热键事件：只响应按下；触发交给宿主（在阻塞线程里跑，不拖住事件循环）。
    pub fn handle(self: &Arc<Self>, ev: &HotkeyEvent) -> bool {
        let HotkeyEvent::Pressed(id, _) = ev else {
            return false;
        };
        let Some(target) = self.target_of(*id) else {
            return false;
        };
        let host = self
            .host
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(h) = host {
            tokio::task::spawn_blocking(move || h.trigger(target));
        }
        true
    }

    /// 起事件循环（必须在 tokio 运行时内）。
    pub fn spawn(self: &Arc<Self>) -> JoinHandle<()> {
        let me = Arc::clone(self);
        let mut rx = self.svc.events();
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(ev) => {
                        me.handle(&ev);
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        })
    }

    /// 退出：注销全部。
    pub fn unregister_all(&self) {
        let mut g = lock(&self.inner);
        for (_, r) in g.active.drain() {
            let _ = self.svc.unregister(r.id);
        }
        g.attempted.clear();
    }
}

/// [测试] 临时键的稳定 id（避开发言常驻 1–4、确认 10–13、短语 21–26、场景 40–52、预检 98）。
pub const HK_TEST_PROBE: HotkeyId = HotkeyId(96);
/// [测试] 等待按键的时长：超时即“没收到”。
pub const TEST_WINDOW: Duration = Duration::from_secs(5);
/// 录入热键时的暂停看门狗：界面没有发出恢复（窗口被关、页面崩溃等）时，到点自动恢复，不让全局热键永久失效。
pub const SUSPEND_WATCHDOG: Duration = Duration::from_secs(60);

#[derive(Default)]
struct GateState {
    /// 应用注册成功的键（id → 组合）：暂停期间也保留，恢复时据此重注册。
    desired: HashMap<HotkeyId, KeyCombo>,
    /// 当前真正注册在系统里的 id（暂停时应为空，暂停期间新注册的除外）。
    live: HashSet<HotkeyId>,
    /// 当前是否处于暂停（界面录入或 [测试] 探测中）。
    paused: bool,
    /// 界面录入热键时的暂停标志（`hotkeys_suspend`）。
    ui_suspended: bool,
    /// 进行中的 [测试] 探测数。
    probes: u32,
    /// 每次改动暂停标志 +1：看门狗只恢复自己那一代，防止旧看门狗误恢复新一轮暂停。
    watch_gen: u64,
    /// 当前按住中的应用键（中继时维护）：暂停时据此补发松开，避免消费者卡在录音态。
    held: HashSet<HotkeyId>,
}

/// 发给应用各消费者的事件缓冲。
const EVENT_CAP: usize = 64;

/// 全局热键暂停门（波 4b-E）：包住平台热键服务，录入热键与 [测试] 期间注销应用自己的全局键，让按键落到界面里。
///
/// 运行态，不改配置。暂停 = 把已注册的键从系统注销（记住 `desired`），恢复 = 重新注册。
/// 所有消费者（发言热键、场景热键、设置保存前的预检）都经它注册、经它收事件，所以一处暂停即全部暂停。
pub struct GatedHotkeys {
    inner: Arc<dyn HotkeyService>,
    state: Mutex<GateState>,
    /// 应用消费者看到的事件流：中继任务把 inner 的事件转发到这里（暂停时在这里补发松开）。
    tx: broadcast::Sender<HotkeyEvent>,
    /// 串行化 [测试] 探测：同一时间只有一个临时键，后来的排队，不互相注销/误报。
    probe_lock: tokio::sync::Mutex<()>,
}

/// [`GatedHotkeys::probe`] 的守卫：离开时注销临时键，并在最后一个探测结束且界面未暂停时恢复应用键。
struct ProbeGuard<'a>(&'a GatedHotkeys);

impl Drop for ProbeGuard<'_> {
    fn drop(&mut self) {
        let _ = self.0.inner.unregister(HK_TEST_PROBE);
        let mut st = lock(&self.0.state);
        st.probes = st.probes.saturating_sub(1);
        self.0.sync(&mut st);
    }
}

impl GatedHotkeys {
    /// 装配：起一个中继任务（经 `tauri::async_runtime` 起，sync 命令与组合根都可用）。
    pub fn new(inner: Arc<dyn HotkeyService>) -> Arc<Self> {
        let (tx, _) = broadcast::channel(EVENT_CAP);
        let mut rx = inner.events();
        let me = Arc::new(Self {
            inner,
            state: Mutex::new(GateState::default()),
            tx,
            probe_lock: tokio::sync::Mutex::new(()),
        });
        let weak = Arc::downgrade(&me);
        tauri::async_runtime::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(ev) => {
                        let Some(g) = weak.upgrade() else { break };
                        g.relay(ev);
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        me
    }

    /// 中继一个底层事件：记录按住状态，转发给应用消费者。
    fn relay(&self, ev: HotkeyEvent) {
        {
            let mut st = lock(&self.state);
            match &ev {
                HotkeyEvent::Pressed(id, _) => {
                    st.held.insert(*id);
                }
                HotkeyEvent::Released(id, _) => {
                    st.held.remove(id);
                }
                HotkeyEvent::Snapshot => {}
            }
        }
        let _ = self.tx.send(ev);
    }

    /// 当前是否暂停派发（诊断/测试）。
    pub fn is_paused(&self) -> bool {
        lock(&self.state).paused
    }

    /// 按需要的暂停状态对齐系统注册：进入暂停注销全部应用键；退出暂停重注册未在系统里的键（失败只记日志）。
    fn sync(&self, st: &mut GateState) {
        let want = st.ui_suspended || st.probes > 0;
        if want == st.paused {
            return;
        }
        st.paused = want;
        if want {
            let ids: Vec<HotkeyId> = st.live.drain().collect();
            for id in ids {
                let _ = self.inner.unregister(id);
            }
            // 注销后收不到按住键的松开：先给消费者补发一次松开，免得发言链路卡在录音态。
            let held: Vec<HotkeyId> = st
                .held
                .iter()
                .copied()
                .filter(|id| st.desired.contains_key(id))
                .collect();
            for id in held {
                st.held.remove(&id);
                let _ = self.tx.send(HotkeyEvent::Released(id, 0));
            }
        } else {
            let pending: Vec<(HotkeyId, KeyCombo)> = st
                .desired
                .iter()
                .filter(|(id, _)| !st.live.contains(id))
                .map(|(id, c)| (*id, c.clone()))
                .collect();
            for (id, combo) in pending {
                match self.inner.register(id, combo) {
                    Ok(()) => {
                        st.live.insert(id);
                    }
                    Err(_) => {
                        tracing::warn!(target: "ptt::app", "hotkey resume failed: id={}", id.0);
                    }
                }
            }
        }
    }

    /// 界面录入热键时暂停/恢复（`hotkeys_suspend`）。暂停时起看门狗：到点仍暂停就自动恢复。
    pub fn set_ui_suspended(self: &Arc<Self>, on: bool) {
        self.set_ui_suspended_within(on, SUSPEND_WATCHDOG);
    }

    fn set_ui_suspended_within(self: &Arc<Self>, on: bool, watchdog: Duration) {
        let gen = {
            let mut st = lock(&self.state);
            st.ui_suspended = on;
            st.watch_gen += 1;
            self.sync(&mut st);
            st.watch_gen
        };
        if on {
            // 单个异步看门狗任务（不为每次暂停起线程）；代数不符说明已有新一轮，直接放弃。
            let me = Arc::clone(self);
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(watchdog).await;
                let mut st = lock(&me.state);
                if st.watch_gen == gen && st.ui_suspended {
                    st.ui_suspended = false;
                    me.sync(&mut st);
                    tracing::warn!(target: "ptt::app", "hotkey suspend watchdog resumed hotkeys");
                }
            });
        }
    }

    /// [测试]：暂停应用自己的全局键，临时注册 `combo`，`window` 内按到即 true；结束（含超时、取消）即注销并恢复。
    /// 注册失败（组合被别的程序占用）返回 false。
    pub async fn probe(&self, combo: KeyCombo, window: Duration) -> bool {
        // 同一时间只跑一个探测（临时键 id 固定）；排队等待，不互相注销。
        let _single = self.probe_lock.lock().await;
        // 先订阅再注册，避免漏掉注册后马上到来的按键。
        let mut rx = self.inner.events();
        {
            let mut st = lock(&self.state);
            st.probes += 1;
            self.sync(&mut st);
        }
        let _guard = ProbeGuard(self);
        if self.inner.register(HK_TEST_PROBE, combo).is_err() {
            return false;
        }
        let deadline = tokio::time::Instant::now() + window;
        loop {
            match tokio::time::timeout_at(deadline, rx.recv()).await {
                Ok(Ok(HotkeyEvent::Pressed(id, _))) if id == HK_TEST_PROBE => return true,
                Ok(Ok(_) | Err(broadcast::error::RecvError::Lagged(_))) => {}
                Ok(Err(broadcast::error::RecvError::Closed)) | Err(_) => return false,
            }
        }
    }
}

impl HotkeyService for GatedHotkeys {
    fn register(&self, id: HotkeyId, combo: KeyCombo) -> PResult<()> {
        let mut st = lock(&self.state);
        if st.paused {
            // 暂停中不真注册：只做一次试注册以如实回报成败（组合被占用会返回错误），随即注销；恢复时才真正注册。
            self.inner.register(id, combo.clone())?;
            let _ = self.inner.unregister(id);
            st.desired.insert(id, combo);
            return Ok(());
        }
        self.inner.register(id, combo.clone())?;
        st.live.insert(id);
        st.desired.insert(id, combo);
        Ok(())
    }

    fn unregister(&self, id: HotkeyId) -> PResult<()> {
        let mut st = lock(&self.state);
        st.desired.remove(&id);
        if st.live.remove(&id) {
            self.inner.unregister(id)
        } else {
            Ok(())
        }
    }

    fn events(&self) -> broadcast::Receiver<HotkeyEvent> {
        self.tx.subscribe()
    }

    fn is_reserved(&self, combo: &KeyCombo) -> bool {
        self.inner.is_reserved(combo)
    }

    fn backend(&self) -> HotkeyBackend {
        self.inner.backend()
    }

    fn format_hotkey_display(&self, combo: &KeyCombo) -> String {
        self.inner.format_hotkey_display(combo)
    }
}

/// 把场景热键接到链路句柄表：每次分发推来的配置快照里热更新。
pub struct SceneHotkeysPipeline(pub Arc<SceneHotkeys>);

impl PipelineHandle for SceneHotkeysPipeline {
    fn run_actions(&self, _chain: ptt_core::Chain, _actions: &[ptt_core::Action]) {}
    fn panic_stop(&self) {}
    fn session_started(&self, _session_id: u64) {}
    fn session_ended(&self, _session_id: u64) {}
    fn configure(&self, cfg: &Config) {
        self.0.reload(cfg);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use ptt_platform::mock;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Default)]
    struct Host {
        triggered: Mutex<Vec<SceneKey>>,
        failed: Mutex<Vec<String>>,
        count: AtomicUsize,
    }
    impl SceneKeyHost for Host {
        fn trigger(&self, key: SceneKey) {
            self.triggered.lock().unwrap().push(key);
            self.count.fetch_add(1, Ordering::SeqCst);
        }
        fn failed(&self, name: &str) {
            self.failed.lock().unwrap().push(name.to_string());
        }
    }

    fn cfg(f: impl FnOnce(&mut serde_json::Value)) -> Config {
        let mut v = Config::default().as_value().clone();
        f(&mut v);
        Config::from_value(v).unwrap()
    }

    fn scene(id: &str, hotkey: Option<&str>) -> serde_json::Value {
        let mut s = json!({"id": id, "name": id, "values": {}});
        if let Some(h) = hotkey {
            s["hotkey"] = json!(h);
        }
        s
    }

    #[test]
    fn quick_hotkeys_register_scene_next_by_default_and_scene_keys_from_config() {
        let (svc, h) = mock::build();
        let hk = SceneHotkeys::new(svc.hotkey.clone());
        assert!(hk.reload(&Config::default()).is_empty());
        assert_eq!(
            h.hotkey.registered(),
            7,
            "scene_next（⌃⌥G）+ 会中四键（⌃⌥S/P/L/V，W-01）+ 发言模式（⌃⌥M，U7b）+ 字幕窗键盘入口（⌃⌥F）"
        );
        let c = cfg(|v| {
            v["scenes"] = json!([scene("a", Some("Ctrl+Alt+K")), scene("b", None)]);
        });
        assert!(hk.reload(&c).is_empty());
        assert_eq!(h.hotkey.registered(), 8);
        assert_eq!(hk.registered_count(), 8);
        // 场景被删/热键被清：注销
        assert!(hk.reload(&Config::default()).is_empty());
        assert_eq!(h.hotkey.registered(), 7);
        hk.unregister_all();
        assert_eq!(h.hotkey.registered(), 0);
    }

    /// G02：`hotkeys.mute` 默认空串=不注册、不报失败；设了键位才注册并触发 `SceneKey::Mute`；清空后注销。
    #[tokio::test]
    async fn quick_hotkeys_mute_is_skipped_when_empty_and_registered_when_set() {
        let (svc, h) = mock::build();
        let hk = SceneHotkeys::new(svc.hotkey.clone());
        let host = Arc::new(Host::default());
        hk.bind(host.clone());
        assert!(hk.reload(&Config::default()).is_empty(), "空串不算失败");
        assert_eq!(h.hotkey.registered(), 7, "默认不注册 mute");
        let c = cfg(|v| v["hotkeys"]["mute"] = json!("Ctrl+Alt+U"));
        assert!(hk.reload(&c).is_empty());
        assert_eq!(h.hotkey.registered(), 8);
        let task = hk.spawn();
        assert!(h.hotkey.press(HK_MUTE, 0));
        for _ in 0..100 {
            if host.count.load(Ordering::SeqCst) >= 1 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(host.triggered.lock().unwrap().contains(&SceneKey::Mute));
        task.abort();
        // 清空：注销，且不上报失败
        assert!(hk.reload(&Config::default()).is_empty());
        assert_eq!(h.hotkey.registered(), 7);
    }

    #[tokio::test]
    async fn quick_hotkeys_press_triggers_host_in_blocking_task() {
        let (svc, h) = mock::build();
        let hk = SceneHotkeys::new(svc.hotkey.clone());
        let host = Arc::new(Host::default());
        hk.bind(host.clone());
        let c = cfg(|v| v["scenes"] = json!([scene("a", Some("Ctrl+Alt+K"))]));
        hk.reload(&c);
        let task = hk.spawn();
        assert!(h.hotkey.press(HK_SCENE_NEXT, 0));
        assert!(h.hotkey.press(HotkeyId(HK_SCENE_BASE), 0));
        for _ in 0..100 {
            if host.count.load(Ordering::SeqCst) >= 2 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let got = host.triggered.lock().unwrap().clone();
        assert!(got.contains(&SceneKey::Next) && got.contains(&SceneKey::Scene("a".into())));
        // 松开与未知 id 不触发
        let before = host.count.load(Ordering::SeqCst);
        h.hotkey.release(HK_SCENE_NEXT, 0);
        assert!(!hk.handle(&HotkeyEvent::Pressed(HotkeyId(999), 0)));
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(host.count.load(Ordering::SeqCst), before);
        task.abort();
    }

    #[test]
    fn quick_hotkeys_conflict_is_reported_once_and_keeps_old_key() {
        let (svc, h) = mock::build();
        let hk = SceneHotkeys::new(svc.hotkey.clone());
        let host = Arc::new(Host::default());
        hk.bind(host.clone());
        let c1 = cfg(|v| v["scenes"] = json!([scene("a", Some("Ctrl+Alt+K"))]));
        assert!(hk.reload(&c1).is_empty());
        // 另一个模块占住 ⌃⌥J
        svc.hotkey
            .register(HotkeyId(999), parse_hotkey("Ctrl+Alt+J").unwrap())
            .unwrap();
        let c2 = cfg(|v| v["scenes"] = json!([scene("a", Some("Ctrl+Alt+J"))]));
        let failed = hk.reload(&c2);
        assert_eq!(failed, vec!["scene_a".to_string()]);
        assert_eq!(
            host.failed.lock().unwrap().clone(),
            vec!["scene_a".to_string()]
        );
        // 旧键仍然可用
        assert!(
            h.hotkey.press(HotkeyId(HK_SCENE_BASE), 0),
            "回滚后旧键 ⌃⌥K 仍在"
        );
        // 同一个坏键位不重复上报
        assert!(hk.reload(&c2).is_empty());
        assert_eq!(host.failed.lock().unwrap().len(), 1);
        // scene_next 被占用 → 报 scene_next
        let c3 = cfg(|v| v["hotkeys"]["scene_next"] = json!("Ctrl+Alt+J"));
        assert_eq!(hk.reload(&c3), vec!["scene_next".to_string()]);
        assert!(
            h.hotkey.press(HK_SCENE_NEXT, 0),
            "scene_next 保留原来的 ⌃⌥G"
        );
    }

    #[test]
    fn quick_hotkeys_failures_before_bind_are_replayed_on_bind() {
        let (svc, _h) = mock::build();
        svc.hotkey
            .register(HotkeyId(999), parse_hotkey("Ctrl+Alt+G").unwrap())
            .unwrap();
        let hk = SceneHotkeys::new(svc.hotkey.clone());
        assert_eq!(
            hk.reload(&Config::default()),
            vec!["scene_next".to_string()]
        );
        let host = Arc::new(Host::default());
        hk.bind(host.clone());
        assert_eq!(
            host.failed.lock().unwrap().clone(),
            vec!["scene_next".to_string()]
        );
        // 非法键位：按失败上报，不 panic
        let bad = cfg(|v| v["hotkeys"]["scene_next"] = json!("Ctrl+Alt+"));
        assert_eq!(hk.reload(&bad), vec!["scene_next".to_string()]);
    }

    #[test]
    fn quick_hotkeys_ids_do_not_collide_with_speak_or_confirm_keys() {
        use crate::meeting_ux::{HK_CONFIRM_DISCARD, HK_CONFIRM_RETRANSLATE, HK_CONFIRM_SEND};
        use crate::speak::hotkeys::{phrase_hotkey_id, HK_HOLD, HK_PANIC, HK_REPLAY, HK_TOGGLE};
        let mut taken = vec![
            HK_HOLD.0,
            HK_TOGGLE.0,
            HK_PANIC.0,
            HK_REPLAY.0,
            HK_CONFIRM_SEND.0,
            HK_CONFIRM_DISCARD.0,
            HK_CONFIRM_RETRANSLATE.0,
            crate::speak::hotkeys::HK_CANCEL.0,
            98, // meeting_ux 预检的试注册 id
        ];
        taken.extend((1..=6u8).map(|n| phrase_hotkey_id(n).0));
        for s in 0..12 {
            assert!(!taken.contains(&(HK_SCENE_BASE + s)));
        }
        assert!(!taken.contains(&HK_SCENE_NEXT.0));
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod gate_tests {
    use super::*;
    use ptt_platform::mock;

    fn combo(s: &str) -> KeyCombo {
        parse_hotkey(s).unwrap()
    }

    #[test]
    fn hotkeys_suspend_unregisters_app_keys_and_restores_them() {
        let (svc, h) = mock::build();
        let gate = GatedHotkeys::new(svc.hotkey.clone());
        gate.register(HK_SCENE_NEXT, combo("Ctrl+Alt+G")).unwrap();
        gate.set_ui_suspended(true);
        assert!(gate.is_paused());
        assert_eq!(h.hotkey.registered(), 0, "录入期间应用键全部注销");
        assert!(!h.hotkey.press(HK_SCENE_NEXT, 0), "注销后按键不会派发");
        gate.set_ui_suspended(false);
        assert!(!gate.is_paused());
        assert_eq!(h.hotkey.registered(), 1, "恢复后重新注册");
        assert!(h.hotkey.press(HK_SCENE_NEXT, 0));
    }

    #[test]
    fn hotkeys_suspend_respects_unregister_done_while_paused() {
        let (svc, h) = mock::build();
        let gate = GatedHotkeys::new(svc.hotkey.clone());
        gate.register(HK_SCENE_NEXT, combo("Ctrl+Alt+G")).unwrap();
        gate.set_ui_suspended(true);
        gate.unregister(HK_SCENE_NEXT).unwrap();
        gate.set_ui_suspended(false);
        assert_eq!(h.hotkey.registered(), 0, "暂停期间注销的键恢复时不得复活");
    }

    #[test]
    fn hotkeys_suspend_watchdog_resumes_when_ui_never_releases() {
        let (svc, h) = mock::build();
        let gate = GatedHotkeys::new(svc.hotkey.clone());
        gate.register(HK_SCENE_NEXT, combo("Ctrl+Alt+G")).unwrap();
        gate.set_ui_suspended_within(true, Duration::from_millis(30));
        assert!(gate.is_paused());
        std::thread::sleep(Duration::from_millis(250));
        assert!(!gate.is_paused(), "界面没有恢复也要到点自动恢复");
        assert_eq!(h.hotkey.registered(), 1);
    }

    #[test]
    fn hotkeys_suspend_stale_watchdog_does_not_end_a_newer_pause() {
        let (svc, _h) = mock::build();
        let gate = GatedHotkeys::new(svc.hotkey.clone());
        gate.set_ui_suspended_within(true, Duration::from_millis(30));
        gate.set_ui_suspended_within(false, SUSPEND_WATCHDOG);
        gate.set_ui_suspended_within(true, Duration::from_secs(600));
        std::thread::sleep(Duration::from_millis(150));
        assert!(gate.is_paused(), "旧看门狗不得恢复新一轮暂停");
    }

    #[tokio::test]
    async fn hotkeys_test_probe_detects_press_then_restores_app_keys() {
        let (svc, h) = mock::build();
        let gate = GatedHotkeys::new(svc.hotkey.clone());
        gate.register(HK_SCENE_NEXT, combo("Ctrl+Alt+G")).unwrap();
        let g2 = Arc::clone(&gate);
        let probe = combo("Ctrl+Alt+K");
        let task = tokio::spawn(async move { g2.probe(probe, Duration::from_secs(2)).await });
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(gate.is_paused());
        assert_eq!(h.hotkey.registered(), 1, "探测期间应用键注销，只剩临时键");
        assert!(h.hotkey.press(HK_TEST_PROBE, 0));
        assert!(task.await.unwrap(), "按到了 = 收到");
        assert!(!gate.is_paused());
        assert_eq!(h.hotkey.registered(), 1, "临时键注销，应用键恢复");
        assert!(h.hotkey.press(HK_SCENE_NEXT, 0));
    }

    #[tokio::test]
    async fn hotkeys_test_probe_times_out_as_not_received_and_restores() {
        let (svc, h) = mock::build();
        let gate = GatedHotkeys::new(svc.hotkey.clone());
        gate.register(HK_SCENE_NEXT, combo("Ctrl+Alt+G")).unwrap();
        let window = Duration::from_millis(40);
        let got = gate.probe(combo("Ctrl+Alt+K"), window).await;
        assert!(!got, "超时 = 没收到");
        assert!(!gate.is_paused());
        assert_eq!(h.hotkey.registered(), 1);
        assert!(h.hotkey.press(HK_SCENE_NEXT, 0));
    }

    #[tokio::test]
    async fn hotkeys_test_probe_reports_taken_combo_and_still_restores() {
        let (svc, h) = mock::build();
        let gate = GatedHotkeys::new(svc.hotkey.clone());
        gate.register(HK_SCENE_NEXT, combo("Ctrl+Alt+G")).unwrap();
        let taken = combo("Ctrl+Alt+K");
        svc.hotkey.register(HotkeyId(999), taken.clone()).unwrap();
        let got = gate.probe(taken, Duration::from_millis(40)).await;
        assert!(!got, "组合被占用 = 没收到");
        assert!(!gate.is_paused());
        assert_eq!(h.hotkey.registered(), 2, "组合被占用时应用键也要恢复");
    }

    #[test]
    fn hotkeys_register_while_paused_takes_effect_only_after_resume() {
        let (svc, h) = mock::build();
        let gate = GatedHotkeys::new(svc.hotkey.clone());
        gate.set_ui_suspended(true);
        gate.register(HK_SCENE_NEXT, combo("Ctrl+Alt+G")).unwrap();
        assert_eq!(h.hotkey.registered(), 0, "暂停中注册不真正生效");
        assert!(!h.hotkey.press(HK_SCENE_NEXT, 0));
        gate.set_ui_suspended(false);
        assert_eq!(h.hotkey.registered(), 1, "恢复后才注册");
        assert!(h.hotkey.press(HK_SCENE_NEXT, 0));
    }

    #[test]
    fn hotkeys_register_while_paused_reports_a_taken_combo_honestly() {
        let (svc, _h) = mock::build();
        let gate = GatedHotkeys::new(svc.hotkey.clone());
        svc.hotkey
            .register(HotkeyId(999), combo("Ctrl+Alt+G"))
            .unwrap();
        gate.set_ui_suspended(true);
        assert!(
            gate.register(HK_SCENE_NEXT, combo("Ctrl+Alt+G")).is_err(),
            "暂停中也要如实回报冲突"
        );
    }

    #[tokio::test]
    async fn hotkeys_test_sequential_probes_each_get_their_own_answer() {
        let (svc, h) = mock::build();
        let gate = GatedHotkeys::new(svc.hotkey.clone());
        let first = gate.probe(combo("Ctrl+Alt+K"), Duration::from_millis(40));
        assert!(!first.await);
        let g2 = Arc::clone(&gate);
        let probe = combo("Ctrl+Alt+K");
        let t = tokio::spawn(async move { g2.probe(probe, Duration::from_secs(2)).await });
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(h.hotkey.press(HK_TEST_PROBE, 0));
        assert!(t.await.unwrap(), "第二次按到 = 收到");
    }

    #[tokio::test]
    async fn hotkeys_test_concurrent_probes_queue_instead_of_clobbering() {
        let (svc, h) = mock::build();
        let gate = GatedHotkeys::new(svc.hotkey.clone());
        let g1 = Arc::clone(&gate);
        let a = tokio::spawn(async move {
            g1.probe(combo("Ctrl+Alt+K"), Duration::from_millis(60))
                .await
        });
        tokio::time::sleep(Duration::from_millis(10)).await;
        let g2 = Arc::clone(&gate);
        let probe = combo("Ctrl+Alt+K");
        let b = tokio::spawn(async move { g2.probe(probe, Duration::from_secs(2)).await });
        assert!(!a.await.unwrap(), "第一次超时 = 没收到");
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(h.hotkey.press(HK_TEST_PROBE, 0));
        let got_b = b.await.unwrap();
        assert!(got_b, "排队的第二次按到 = 收到，不得被第一次搅乱");
    }

    #[tokio::test]
    async fn hotkeys_suspend_releases_a_held_key_so_the_consumer_does_not_stick() {
        let (svc, h) = mock::build();
        let gate = GatedHotkeys::new(svc.hotkey.clone());
        let hold = combo("Ctrl+Alt+Return");
        gate.register(HotkeyId(1), hold).unwrap();
        let mut rx = gate.events();
        assert!(h.hotkey.press(HotkeyId(1), 1));
        let first = tokio::time::timeout(Duration::from_secs(1), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(first, HotkeyEvent::Pressed(HotkeyId(1), _)));
        gate.set_ui_suspended(true);
        let second = tokio::time::timeout(Duration::from_secs(1), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(
            matches!(second, HotkeyEvent::Released(HotkeyId(1), _)),
            "暂停瞬间须补发松开"
        );
    }
}
