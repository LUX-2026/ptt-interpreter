//! 识别器枢纽（spec/audio-pipeline/01 §2b–§2d）：旁听与发言两个角色的识别引擎怎么持有。
//!
//! - **默认**（A/B 档）：旁听、发言各一个实例，互不排队；发言实例由本枢纽懒加载/启动预加载，**不卸载**。
//! - **省内存模式**（`perf.asr_share`，C 档 auto 开）：两个角色共用**一个**实例（互斥串行），空闲 `perf.idle_unload_min`
//!   分钟后卸载，按下发言键时后台预加载。
//!
//! **为什么用互斥而不是并发共享**：sherpa-onnx 的 C API 文档只在个别接口写明“非线程安全”，对同一个 `OfflineRecognizer`
//! 并发 `decode` 没有任何明确保证；Rust 绑定的 `Send+Sync` 是 `unsafe impl`（绑定作者的声明，不是上游并发保证）。
//! 不确定就串行：一把锁，“互斥池，池大小 1”。
//! **发言优先**（N-761）：共享时排队顺序是“发言先于旁听”——旁听调用不排互斥锁队，只在没有发言在等时才取锁（见 `EngineSlot::lock`）。
//! 正在跑的那一句（sherpa 的 `decode` 不能中途打断）仍要等它跑完，但跑完后下一个一定是发言。
//!
//! 语种是引擎创建时的配置（SenseVoice 离线识别器没有 SetConfig）：持有者每次用前比较“已加载语种”与工厂此刻想要的语种
//! （`AsrFactory::wanted_lang`），不同就重建（约 0.4s，用户改语言时才发生）。
//!
//! 引擎的加载/识别都在调用方线程里同步做（调用方已在 `spawn_blocking`）；本模块不起线程，只有 [`AsrHub::sweep`] 由组合根周期调用。

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};
use std::time::{Duration, Instant};

use ptt_asr::{AsrEngine, AsrError};
use ptt_core::{Action, Chain};

use crate::composition::pipeline::PipelineHandle;
use crate::listen::draft::RuntimeTune;
use crate::listen::ports::{AsrFactory, AsrOut, AsrRole, ListenAsr};

/// 谁在用识别器：发言（用户在等）优先于旁听（后台字幕）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Prio {
    Speak,
    Listen,
}

/// 旁听让路的轮询间隔（毫秒）与上限（超过上限就不再让，防饿死）。
const LISTEN_POLL_MS: u64 = 2;
const LISTEN_YIELD_MAX: Duration = Duration::from_secs(20);

/// 一个“槽”：某角色下的识别引擎（惰性创建、可卸载、语种变了重建）。
pub struct EngineSlot {
    factory: Arc<dyn AsrFactory>,
    role: AsrRole,
    st: Mutex<SlotState>,
    /// 正在排队等识别器的发言调用数（N-761：共享识别器下发言优先）。
    speak_waiting: AtomicU32,
}

struct SlotState {
    eng: Option<Box<dyn ListenAsr>>,
    /// 已加载引擎创建时的固定语种。
    lang: Option<&'static str>,
    /// 已加载引擎的创建签名（ITN/标点开关变化时重建）。
    sig: u64,
    last_used: Instant,
}

impl EngineSlot {
    pub fn new(factory: Arc<dyn AsrFactory>, role: AsrRole) -> Self {
        Self {
            factory,
            role,
            st: Mutex::new(SlotState {
                eng: None,
                lang: None,
                sig: 0,
                last_used: Instant::now(),
            }),
            speak_waiting: AtomicU32::new(0),
        }
    }

    /// 取得槽的锁。**发言优先**（N-761）：发言调用先登记“在等”再阻塞取锁；旁听调用**不排互斥锁队**，
    /// 只在“没有发言在等”时 `try_lock`，否则让出（2 ms 轮询，最多让 20 s 防饿死）。
    /// 这样正在跑的旁听长句结束后，下一个拿到识别器的一定是发言，而不是更早排队的旁听句。
    /// （sherpa 的一次 `decode` 无法中途打断，所以“抢占”指的是排队顺序，不是打断正在跑的那一句。）
    fn lock(&self, prio: Prio) -> MutexGuard<'_, SlotState> {
        match prio {
            Prio::Speak => {
                self.speak_waiting.fetch_add(1, Ordering::SeqCst);
                let g = self.st.lock().unwrap_or_else(PoisonError::into_inner);
                self.speak_waiting.fetch_sub(1, Ordering::SeqCst);
                g
            }
            Prio::Listen => {
                let t0 = Instant::now();
                loop {
                    if self.speak_waiting.load(Ordering::SeqCst) == 0 {
                        match self.st.try_lock() {
                            Ok(g) => return g,
                            Err(TryLockError::Poisoned(p)) => return p.into_inner(),
                            Err(TryLockError::WouldBlock) => {}
                        }
                    }
                    if t0.elapsed() >= LISTEN_YIELD_MAX {
                        return self.st.lock().unwrap_or_else(PoisonError::into_inner);
                    }
                    std::thread::sleep(Duration::from_millis(LISTEN_POLL_MS));
                }
            }
        }
    }

    fn ensure(&self, st: &mut SlotState) -> Result<(), AsrError> {
        let want = self.factory.wanted_lang(self.role);
        let sig = self.factory.wanted_sig(self.role);
        if st.eng.is_some() && (st.lang != want || st.sig != sig) {
            st.eng = None; // 语种/创建期配置换了：丢掉旧引擎，下面按新签名重建
        }
        if st.eng.is_none() {
            st.eng = Some(self.factory.create_for(self.role)?);
            st.lang = want;
            st.sig = sig;
        }
        Ok(())
    }

    /// 识别（必要时先加载）。同一时刻只有一个调用（互斥）；`prio` 决定排队时谁先（见 [`Self::lock`]）。
    fn transcribe(&self, pcm: &[f32], sample_rate: u32, prio: Prio) -> Result<AsrOut, AsrError> {
        let mut st = self.lock(prio);
        self.ensure(&mut st)?;
        let out = match st.eng.as_mut() {
            Some(e) => e.transcribe(pcm, sample_rate),
            None => Err(AsrError::ModelUnavailable("asr engine missing".into())),
        };
        st.last_used = Instant::now();
        out
    }

    /// 预加载（已加载且语种没变则什么都不做）。会等锁：别在 actor/事件线程里调。
    fn warm(&self, prio: Prio) -> Result<(), AsrError> {
        let mut st = self.lock(prio);
        self.ensure(&mut st)?;
        st.last_used = Instant::now();
        Ok(())
    }

    /// 空闲 ≥ `idle` 就卸载（只在拿得到锁时：正在识别/加载的槽不卸）。返回是否卸载了。
    pub fn unload_if_idle(&self, now: Instant, idle: Duration) -> bool {
        let Ok(mut st) = self.st.try_lock() else {
            return false;
        };
        if st.eng.is_some() && now.saturating_duration_since(st.last_used) >= idle {
            st.eng = None;
            return true;
        }
        false
    }

    /// 立刻卸载（拿不到锁则放弃）。
    pub fn unload(&self) -> bool {
        let Ok(mut st) = self.st.try_lock() else {
            return false;
        };
        st.eng.take().is_some()
    }

    pub fn is_loaded(&self) -> bool {
        self.st
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .eng
            .is_some()
    }
}

/// 旁听 actor 拿到的“引擎”：省内存模式下就是共享槽的句柄（每次识别锁槽）。
struct SlotHandle(Arc<EngineSlot>);

impl ListenAsr for SlotHandle {
    fn transcribe(&mut self, pcm: &[f32], sample_rate: u32) -> Result<AsrOut, AsrError> {
        self.0.transcribe(pcm, sample_rate, Prio::Listen)
    }
}

pub struct AsrHub {
    inner: Arc<dyn AsrFactory>,
    tune: Arc<RuntimeTune>,
    shared: Arc<EngineSlot>,
    speak: Arc<EngineSlot>,
}

impl AsrHub {
    pub fn new(inner: Arc<dyn AsrFactory>, tune: Arc<RuntimeTune>) -> Arc<Self> {
        Arc::new(Self {
            shared: Arc::new(EngineSlot::new(Arc::clone(&inner), AsrRole::Shared)),
            speak: Arc::new(EngineSlot::new(Arc::clone(&inner), AsrRole::Speak)),
            inner,
            tune,
        })
    }

    /// 旁听用的工厂（`ListenDeps.asr`）。
    pub fn listen_factory(self: &Arc<Self>) -> Arc<dyn AsrFactory> {
        Arc::new(HubListenFactory(Arc::clone(self)))
    }

    /// 发言用的引擎（`SpeakDeps.asr` 与“我”的本地识别共用）。
    pub fn speak_engine(self: &Arc<Self>) -> HubSpeakAsr {
        HubSpeakAsr(Arc::clone(self))
    }

    /// 当前发言实际用的槽（共享模式 = 共享槽）。
    /// 读**会话级**性能参数：开始会议时快照，会中改 `perf.asr_share` 不换槽（主窗口 §4.8）。
    fn speak_slot(&self) -> &Arc<EngineSlot> {
        if self.tune.perf().asr_share {
            &self.shared
        } else {
            &self.speak
        }
    }

    /// 后台预加载发言识别（启动 A/B 档、按下发言键时）。失败静默（真用时照常按需加载并报错）。
    pub fn warm_speak(&self) {
        let _ = self.speak_slot().warm(Prio::Speak);
    }

    /// 周期清理（组合根每 30s 调一次）：省内存模式下卸载空闲的识别器（`idle_unload_min`>0）与不再使用的独立发言实例。
    /// 读**会话级**性能参数：会中改设置不改变本场的卸载窗口。非省内存模式什么都不做（A/B 档常驻）。返回本次卸载的实例数。
    pub fn sweep(&self, now: Instant) -> usize {
        let t = self.tune.perf();
        if !t.asr_share {
            return 0;
        }
        let mut n = 0;
        if self.speak.unload() {
            n += 1; // 切到共享后遗留的独立发言实例
        }
        if t.idle_unload_min > 0
            && self
                .shared
                .unload_if_idle(now, Duration::from_secs(u64::from(t.idle_unload_min) * 60))
        {
            n += 1;
        }
        n
    }

    pub fn shared_loaded(&self) -> bool {
        self.shared.is_loaded()
    }

    pub fn speak_loaded(&self) -> bool {
        self.speak.is_loaded()
    }
}

/// 会话边界 → 会话级性能快照（`perf.asr_share` / `perf.idle_unload_min`）。
/// 组合根把枢纽挂进 `FanOutPipeline`：开始会议（`session_started`）冻结本场参数，结束（`session_ended`）恢复跟随配置。
/// 旁听在应用启动时常开（`live_started`），那一刻不取快照——「下一场会议」指的是会话/记录区间。
impl PipelineHandle for AsrHub {
    fn run_actions(&self, _chain: Chain, _actions: &[Action]) {}
    fn panic_stop(&self) {}
    fn session_started(&self, _session_id: u64) {
        self.tune.begin_session();
    }
    fn session_ended(&self, _session_id: u64) {
        self.tune.end_session();
    }
}

struct HubListenFactory(Arc<AsrHub>);

impl AsrFactory for HubListenFactory {
    fn create(&self) -> Result<Box<dyn ListenAsr>, AsrError> {
        if self.0.tune.perf().asr_share {
            // 开始旁听时就加载（与未共享时一样，首句不等加载）；之后每次识别经共享槽。
            self.0.shared.warm(Prio::Listen)?;
            Ok(Box::new(SlotHandle(Arc::clone(&self.0.shared))))
        } else {
            self.0.inner.create_for(AsrRole::Listen)
        }
    }

    fn wanted_lang(&self, role: AsrRole) -> Option<&'static str> {
        self.0.inner.wanted_lang(role)
    }

    fn wanted_sig(&self, role: AsrRole) -> u64 {
        self.0.inner.wanted_sig(role)
    }
}

/// 发言引擎（`ptt_asr::AsrEngine`）：转给当前发言槽。
pub struct HubSpeakAsr(Arc<AsrHub>);

impl AsrEngine for HubSpeakAsr {
    fn transcribe(&mut self, samples: &[f32], sample_rate: u32) -> Result<String, AsrError> {
        Ok(self.transcribe_labeled(samples, sample_rate)?.text)
    }

    /// 09c：语种标签随同一次识别一起回（引擎侧已按“固定语种 / 模型 LID 不可用”过滤，见 `SherpaSenseVoice`）。
    fn transcribe_labeled(
        &mut self,
        samples: &[f32],
        sample_rate: u32,
    ) -> Result<ptt_asr::Transcription, AsrError> {
        self.0
            .speak_slot()
            .transcribe(samples, sample_rate, Prio::Speak)
            .map(|o| ptt_asr::Transcription {
                text: o.text,
                lang: o.lang,
            })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::listen::draft::Tune;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

    /// 计数工厂：记录创建次数与每次创建的角色；语种可在运行中改（模拟用户改“我的语言”）。
    struct CountFactory {
        creates: AtomicU32,
        roles: Mutex<Vec<AsrRole>>,
        lang: Mutex<Option<&'static str>>,
    }

    impl CountFactory {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                creates: AtomicU32::new(0),
                roles: Mutex::new(Vec::new()),
                lang: Mutex::new(None),
            })
        }
    }

    struct Eng(u32);

    impl ListenAsr for Eng {
        fn transcribe(&mut self, _: &[f32], _: u32) -> Result<AsrOut, AsrError> {
            Ok(AsrOut {
                text: format!("e{}", self.0),
                lang: None,
            })
        }
    }

    impl AsrFactory for CountFactory {
        fn create(&self) -> Result<Box<dyn ListenAsr>, AsrError> {
            self.create_for(AsrRole::Listen)
        }

        fn create_for(&self, role: AsrRole) -> Result<Box<dyn ListenAsr>, AsrError> {
            self.roles.lock().unwrap().push(role);
            let n = self.creates.fetch_add(1, Ordering::SeqCst) + 1;
            Ok(Box::new(Eng(n)))
        }

        fn wanted_lang(&self, role: AsrRole) -> Option<&'static str> {
            if role == AsrRole::Shared {
                None
            } else {
                *self.lang.lock().unwrap()
            }
        }
    }

    fn tune_with(share: bool, idle_min: u32) -> Arc<RuntimeTune> {
        let t = Arc::new(RuntimeTune::default());
        let tune = Tune {
            asr_share: share,
            idle_unload_min: idle_min,
            ..Tune::default()
        };
        t.bind(Arc::new(move || tune));
        t
    }

    fn hub(share: bool, idle_min: u32) -> (Arc<AsrHub>, Arc<CountFactory>) {
        let f = CountFactory::new();
        (AsrHub::new(f.clone(), tune_with(share, idle_min)), f)
    }

    #[test]
    fn default_mode_listen_and_speak_get_separate_instances_and_never_unload() {
        let (h, f) = hub(false, 10);
        let mut l = h.listen_factory().create().unwrap();
        let mut s = h.speak_engine();
        assert_eq!(l.transcribe(&[0.1; 160], 16_000).unwrap().text, "e1");
        assert_eq!(s.transcribe(&[0.1; 160], 16_000).unwrap(), "e2");
        assert_eq!(f.creates.load(Ordering::SeqCst), 2, "两个实例");
        assert_eq!(
            f.roles.lock().unwrap().as_slice(),
            &[AsrRole::Listen, AsrRole::Speak]
        );
        assert_eq!(h.sweep(Instant::now() + Duration::from_secs(86_400)), 0);
        assert!(h.speak_loaded());
    }

    #[test]
    fn shared_mode_uses_one_instance_for_both_roles() {
        let (h, f) = hub(true, 10);
        let mut l = h.listen_factory().create().unwrap();
        let mut s = h.speak_engine();
        assert_eq!(l.transcribe(&[0.1; 160], 16_000).unwrap().text, "e1");
        assert_eq!(
            s.transcribe(&[0.1; 160], 16_000).unwrap(),
            "e1",
            "同一个实例"
        );
        assert_eq!(f.creates.load(Ordering::SeqCst), 1);
        assert_eq!(f.roles.lock().unwrap().as_slice(), &[AsrRole::Shared]);
        assert!(!h.speak_loaded());
    }

    #[test]
    fn shared_engine_serialises_concurrent_use() {
        struct Probe {
            inside: Arc<AtomicU32>,
            max: Arc<AtomicU32>,
        }
        impl ListenAsr for Probe {
            fn transcribe(&mut self, _: &[f32], _: u32) -> Result<AsrOut, AsrError> {
                let n = self.inside.fetch_add(1, Ordering::SeqCst) + 1;
                self.max.fetch_max(n, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(20));
                self.inside.fetch_sub(1, Ordering::SeqCst);
                Ok(AsrOut {
                    text: "x".into(),
                    lang: None,
                })
            }
        }
        struct F(Arc<AtomicU32>, Arc<AtomicU32>);
        impl AsrFactory for F {
            fn create(&self) -> Result<Box<dyn ListenAsr>, AsrError> {
                Ok(Box::new(Probe {
                    inside: Arc::clone(&self.0),
                    max: Arc::clone(&self.1),
                }))
            }
        }
        let (inside, max) = (Arc::new(AtomicU32::new(0)), Arc::new(AtomicU32::new(0)));
        let h = AsrHub::new(Arc::new(F(inside, max.clone())), tune_with(true, 10));
        let mut l = h.listen_factory().create().unwrap();
        let mut s = h.speak_engine();
        let t = std::thread::spawn(move || {
            for _ in 0..5 {
                s.transcribe(&[0.1; 160], 16_000).unwrap();
            }
        });
        for _ in 0..5 {
            l.transcribe(&[0.1; 160], 16_000).unwrap();
        }
        t.join().unwrap();
        assert_eq!(max.load(Ordering::SeqCst), 1, "共享实例不得并发识别");
    }

    /// N-761：共享识别器被旁听长句占着时，排队的“发言”要先于排队的“旁听”拿到识别器（旁听不排互斥锁队，只在无人等发言时才抢）。
    #[test]
    fn speak_preempts_queued_listen_work_on_the_shared_engine() {
        struct Order {
            log: Arc<Mutex<Vec<usize>>>,
            first_started: Arc<AtomicBool>,
            release: Arc<AtomicBool>,
        }
        impl ListenAsr for Order {
            fn transcribe(&mut self, p: &[f32], _: u32) -> Result<AsrOut, AsrError> {
                self.log.lock().unwrap().push(p.len());
                if p.len() == 1 {
                    // 第一个旁听句：占着识别器一会儿（模拟长句），期间另一个旁听句与发言句都来排队
                    self.first_started.store(true, Ordering::SeqCst);
                    // Hold until the test releases it (not a fixed sleep: a slow runner must not
                    // let the hold expire before the speak call has queued).
                    let deadline = std::time::Instant::now() + Duration::from_secs(10);
                    while !self.release.load(Ordering::SeqCst)
                        && std::time::Instant::now() < deadline
                    {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                }
                Ok(AsrOut {
                    text: "x".into(),
                    lang: None,
                })
            }
        }
        struct F(Arc<Mutex<Vec<usize>>>, Arc<AtomicBool>, Arc<AtomicBool>);
        impl AsrFactory for F {
            fn create(&self) -> Result<Box<dyn ListenAsr>, AsrError> {
                Ok(Box::new(Order {
                    log: Arc::clone(&self.0),
                    first_started: Arc::clone(&self.1),
                    release: Arc::clone(&self.2),
                }))
            }
        }
        let log = Arc::new(Mutex::new(Vec::new()));
        let started = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let h = AsrHub::new(
            Arc::new(F(log.clone(), started.clone(), release.clone())),
            tune_with(true, 10),
        );
        let mut l1 = h.listen_factory().create().unwrap();
        let mut l2 = h.listen_factory().create().unwrap();
        let mut s = h.speak_engine();
        let t1 = std::thread::spawn(move || l1.transcribe(&[0.1; 1], 16_000).unwrap());
        while !started.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(1));
        }
        // 先让旁听句 2 开始排队，再来发言句 3
        let t2 = std::thread::spawn(move || l2.transcribe(&[0.1; 2], 16_000).unwrap());
        std::thread::sleep(Duration::from_millis(30));
        let t3 = std::thread::spawn(move || s.transcribe(&[0.1; 3], 16_000).unwrap());
        // Release the first sentence only once the speak call is really queued on the engine.
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while h.shared.speak_waiting.load(Ordering::SeqCst) == 0
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(1));
        }
        release.store(true, Ordering::SeqCst);
        for t in [t1, t2] {
            t.join().unwrap();
        }
        t3.join().unwrap();
        assert_eq!(
            log.lock().unwrap().as_slice(),
            &[1, 3, 2],
            "发言(3) 先于排队更早的旁听(2)"
        );
    }

    #[test]
    fn idle_unload_drops_the_shared_engine_and_next_use_reloads() {
        let (h, f) = hub(true, 5);
        let mut s = h.speak_engine();
        s.transcribe(&[0.1; 160], 16_000).unwrap();
        assert!(h.shared_loaded());
        let t0 = Instant::now();
        assert_eq!(
            h.sweep(t0 + Duration::from_secs(4 * 60)),
            0,
            "不足 5 分钟不卸"
        );
        assert!(h.shared_loaded());
        assert_eq!(h.sweep(t0 + Duration::from_secs(6 * 60)), 1);
        assert!(!h.shared_loaded());
        assert_eq!(s.transcribe(&[0.1; 160], 16_000).unwrap(), "e2", "按需重载");
        assert_eq!(f.creates.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn idle_unload_zero_means_never() {
        let (h, _f) = hub(true, 0);
        h.warm_speak();
        assert_eq!(
            h.sweep(Instant::now() + Duration::from_secs(10 * 86_400)),
            0
        );
        assert!(h.shared_loaded());
    }

    #[test]
    fn busy_engine_is_not_unloaded() {
        let (h, _f) = hub(true, 1);
        h.warm_speak();
        let guard = h.shared.st.lock().unwrap(); // 模拟正在识别
        assert_eq!(h.sweep(Instant::now() + Duration::from_secs(3600)), 0);
        drop(guard);
        assert!(h.shared_loaded());
    }

    #[test]
    fn warm_is_idempotent_and_loads_the_slot_the_speak_path_uses() {
        let (h, f) = hub(false, 10);
        h.warm_speak();
        h.warm_speak();
        assert_eq!(f.creates.load(Ordering::SeqCst), 1);
        assert!(h.speak_loaded() && !h.shared_loaded());
        let (h2, _f2) = hub(true, 10);
        h2.warm_speak();
        assert!(h2.shared_loaded() && !h2.speak_loaded());
    }

    #[test]
    fn language_change_rebuilds_the_engine_once() {
        let (h, f) = hub(false, 10);
        let mut s = h.speak_engine();
        *f.lang.lock().unwrap() = Some("zh");
        assert_eq!(s.transcribe(&[0.1; 160], 16_000).unwrap(), "e1");
        assert_eq!(
            s.transcribe(&[0.1; 160], 16_000).unwrap(),
            "e1",
            "语种没变不重建"
        );
        *f.lang.lock().unwrap() = Some("en");
        assert_eq!(
            s.transcribe(&[0.1; 160], 16_000).unwrap(),
            "e2",
            "语种变了重建"
        );
        *f.lang.lock().unwrap() = None;
        assert_eq!(
            s.transcribe(&[0.1; 160], 16_000).unwrap(),
            "e3",
            "改回自动也重建"
        );
        assert_eq!(f.creates.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn model_unavailable_is_reported_then_recovers() {
        use crate::listen::fakes::{MissingAsrFactory, OnceAsrFactory};
        let h = AsrHub::new(Arc::new(MissingAsrFactory), tune_with(false, 10));
        let mut a = h.speak_engine();
        assert!(matches!(
            a.transcribe(&[0.1; 160], 16_000),
            Err(AsrError::ModelUnavailable(_))
        ));
        let h = AsrHub::new(
            Arc::new(OnceAsrFactory::scripted(vec![Ok("你好")])),
            tune_with(false, 10),
        );
        let mut b = h.speak_engine();
        assert_eq!(b.transcribe(&[0.1; 160], 16_000).unwrap(), "你好");
    }

    /// 主窗口 §4.8：开始会议时快照 `perf.asr_share` / `perf.idle_unload_min`；会中改配置不换槽、不改清理窗口，
    /// 结束会议后下一场才生效。
    #[test]
    fn session_snapshot_freezes_share_and_idle_window_until_end() {
        let share = Arc::new(AtomicBool::new(false));
        let idle = Arc::new(AtomicU32::new(10));
        let t = Arc::new(RuntimeTune::default());
        let (s2, i2) = (Arc::clone(&share), Arc::clone(&idle));
        t.bind(Arc::new(move || Tune {
            asr_share: s2.load(Ordering::SeqCst),
            idle_unload_min: i2.load(Ordering::SeqCst),
            ..Tune::default()
        }));
        let f = CountFactory::new();
        let factory: Arc<dyn AsrFactory> = Arc::clone(&f) as Arc<dyn AsrFactory>;
        let h = AsrHub::new(factory, Arc::clone(&t));
        h.warm_speak();
        assert_eq!(
            f.roles.lock().unwrap().as_slice(),
            &[AsrRole::Speak],
            "非共享模式先建独立发言实例"
        );

        h.session_started(7);
        share.store(true, Ordering::SeqCst);
        idle.store(0, Ordering::SeqCst);
        h.warm_speak();
        assert_eq!(
            f.roles.lock().unwrap().as_slice(),
            &[AsrRole::Speak],
            "会中改 perf.asr_share 不得换槽/新建共享实例"
        );
        assert_eq!(
            h.sweep(Instant::now() + Duration::from_secs(86_400)),
            0,
            "会中改 idle_unload_min 不得改变本场清理窗口"
        );

        h.session_ended(7);
        assert_eq!(
            h.sweep(Instant::now()),
            1,
            "下一场按 asr_share=on 丢掉独立发言实例"
        );
        h.warm_speak();
        assert_eq!(
            f.roles.lock().unwrap().as_slice(),
            &[AsrRole::Speak, AsrRole::Shared],
            "结束会议后按新值使用共享槽"
        );
    }

    #[test]
    fn switching_to_shared_drops_the_leftover_speak_instance_on_sweep() {
        let share = Arc::new(AtomicBool::new(false));
        let t = Arc::new(RuntimeTune::default());
        let s2 = Arc::clone(&share);
        t.bind(Arc::new(move || Tune {
            asr_share: s2.load(Ordering::SeqCst),
            idle_unload_min: 10,
            ..Tune::default()
        }));
        let h = AsrHub::new(CountFactory::new(), t);
        h.warm_speak();
        assert!(h.speak_loaded());
        share.store(true, Ordering::SeqCst);
        assert_eq!(h.sweep(Instant::now()), 1);
        assert!(!h.speak_loaded());
    }
}
