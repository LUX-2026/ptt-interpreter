//! 惰性加载的本地引擎（Kokoro）与“不可用”占位引擎。
//!
//! 为什么要惰性：这两套 sherpa 模型加载后各占数百 MB 常驻内存，而多数会话只用其中一档；
//! 装配时只校验模型文件在不在，首次合成才真正加载（加载在 app 层的 `spawn_blocking` 线程里发生）。
//! `perf.idle_unload_min` 到期后由 `TtsHub` 调 [`LazyEngine::unload_if_idle`] 丢弃模型，下次使用重载。
//!
//! [`UnavailableEngine`] 让“模型缺失”在链里仍占一个槽位：路由器按 `health()` 跳过它并记录
//! `tts_fallback`（`reason=ModelMissing`），而不是装配期悄悄少一段链。

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use super::types::{
    EngineError, EngineId, Health, SynthAudio, SynthRequest, TtsEngine, UnavailReason,
};

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 模型加载函数（同步、阻塞；调用方保证在阻塞线程里执行）。
pub type Loader = Arc<dyn Fn() -> Result<Arc<dyn TtsEngine>, EngineError> + Send + Sync>;
/// 廉价的语言支持判定（不加载模型）。
pub type LangCheck = Arc<dyn Fn(&str) -> bool + Send + Sync>;

struct State {
    engine: Option<Arc<dyn TtsEngine>>,
    last_used: Option<Instant>,
    /// 最近一次加载失败的原因与时刻（T2）：让 `health()` 如实区分“还没加载”与“加载失败”。
    /// 超过 [`RETRY_WINDOW`] 后重新回到“可重试”（`NotLoaded`），下次合成会再尝试加载。
    /// 加载成功后清空；失败不是永久降级。
    last_failure: Option<(UnavailReason, Instant)>,
}

/// 加载失败后 `health()` 报失败的窗口；到期允许路由器再次尝试（与 `RouterConfig::recover_after_ms`
/// 的 60s 探测口径对齐），避免“health 恒报失败 → 路由器永不重试”的死锁。
const RETRY_WINDOW: Duration = Duration::from_secs(60);

pub struct LazyEngine {
    id: EngineId,
    supports_speed: bool,
    lang_ok: LangCheck,
    loader: Loader,
    state: Mutex<State>,
}

impl LazyEngine {
    pub fn new(id: EngineId, supports_speed: bool, lang_ok: LangCheck, loader: Loader) -> Self {
        Self {
            id,
            supports_speed,
            lang_ok,
            loader,
            state: Mutex::new(State {
                engine: None,
                last_used: None,
                last_failure: None,
            }),
        }
    }

    /// 是否已加载（诊断/测试）。
    pub fn is_loaded(&self) -> bool {
        lock(&self.state).engine.is_some()
    }

    /// 预热：立刻加载模型（幂等）。给应用启动/进入发言前的后台线程用（N-1124），
    /// 把约 0.57s 的**冷加载**从首次合成移出用户可感知路径；失败只返回错误，由调用方记日志。
    /// 同步阻塞，调用方须在阻塞线程执行（`spawn_blocking`）。
    pub fn preload(&self) -> Result<(), EngineError> {
        self.loaded().map(|_| ())
    }

    /// 丢弃已加载模型（参考音等配置变化后调用：下次使用按新配置重载）。
    pub fn invalidate(&self) {
        let mut st = lock(&self.state);
        st.engine = None;
        st.last_failure = None;
    }

    /// 空闲卸载：已加载且距最近一次使用满 `after` 时丢弃，返回是否真的卸载。
    pub fn unload_if_idle(&self, now: Instant, after: Duration) -> bool {
        let mut st = lock(&self.state);
        let Some(last) = st.last_used else {
            return false;
        };
        if st.engine.is_none() || now.saturating_duration_since(last) < after {
            return false;
        }
        st.engine = None;
        true
    }

    /// 取（必要时加载）引擎；加载期间持锁，卸载会等它完成。
    fn loaded(&self) -> Result<Arc<dyn TtsEngine>, EngineError> {
        let mut st = lock(&self.state);
        if let Some(e) = st.engine.clone() {
            st.last_used = Some(Instant::now());
            return Ok(e);
        }
        match (self.loader)() {
            Ok(e) => {
                st.engine = Some(Arc::clone(&e));
                st.last_used = Some(Instant::now());
                st.last_failure = None;
                Ok(e)
            }
            Err(err) => {
                st.last_failure = Some((err.reason(), Instant::now()));
                Err(err)
            }
        }
    }
}

impl TtsEngine for LazyEngine {
    fn id(&self) -> EngineId {
        self.id
    }

    /// 惰性引擎的真实健康度（T2）：已加载 → `Ready`；未加载且没失败过 → `NotLoaded`；
    /// 上次加载失败 → `Unavailable(reason)`。加载/合成仍会重试，失败不是永久降级。
    fn health(&self) -> Health {
        let st = lock(&self.state);
        if let Some((reason, at)) = st.last_failure {
            // 重试窗口内如实报失败；到期回到 `NotLoaded`，让路由器/试听重新尝试加载。
            if at.elapsed() < RETRY_WINDOW {
                return Health::Unavailable(reason);
            }
        }
        if st.engine.is_some() {
            Health::Ready
        } else {
            Health::NotLoaded
        }
    }

    fn supports_lang(&self, lang: &str) -> bool {
        (self.lang_ok)(lang)
    }

    fn supports_speed(&self) -> bool {
        self.supports_speed
    }

    fn synth(&self, req: &SynthRequest) -> Result<SynthAudio, EngineError> {
        self.loaded()?.synth(req)
    }
}

/// 已知不可用的占位引擎：`health()` 报原因，路由器跳过并把它记进 `tts_fallback`。
pub struct UnavailableEngine {
    id: EngineId,
    reason: UnavailReason,
}

impl UnavailableEngine {
    pub fn new(id: EngineId, reason: UnavailReason) -> Self {
        Self { id, reason }
    }
}

impl TtsEngine for UnavailableEngine {
    fn id(&self) -> EngineId {
        self.id
    }

    fn health(&self) -> Health {
        Health::Unavailable(self.reason)
    }

    /// 恒真：让“不可用”的原因停留在模型缺失/加载失败上，而不是被误报为语言不支持。
    fn supports_lang(&self, _lang: &str) -> bool {
        true
    }

    fn supports_speed(&self) -> bool {
        true
    }

    fn synth(&self, _req: &SynthRequest) -> Result<SynthAudio, EngineError> {
        Err(match self.reason {
            UnavailReason::ModelMissing => EngineError::ModelMissing,
            UnavailReason::LoadFailed => EngineError::LoadFailed,
            UnavailReason::LangUnsupported => EngineError::LangUnsupported,
            UnavailReason::Timeout => EngineError::Timeout,
            UnavailReason::Failing => EngineError::Failed("unavailable".into()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::MockEngine;

    fn engine(id: EngineId) -> Arc<dyn TtsEngine> {
        Arc::new(MockEngine::new(id))
    }

    fn loader(id: EngineId, calls: Arc<Mutex<u32>>) -> Loader {
        Arc::new(move || {
            *lock(&calls) += 1;
            Ok(engine(id))
        })
    }

    fn req() -> SynthRequest {
        SynthRequest {
            text: "hi".into(),
            lang: "en".into(),
            voice: None,
            speed: 1.0,
        }
    }

    #[test]
    fn loads_once_on_first_synth_then_reuses() {
        let calls = Arc::new(Mutex::new(0));
        let e = LazyEngine::new(
            EngineId::Kokoro,
            true,
            Arc::new(|_| true),
            loader(EngineId::Kokoro, Arc::clone(&calls)),
        );
        assert!(!e.is_loaded());
        assert_eq!(e.health(), Health::NotLoaded);
        assert!(e.synth(&req()).is_ok());
        assert!(e.synth(&req()).is_ok());
        assert!(e.is_loaded());
        assert_eq!(e.health(), Health::Ready);
        assert_eq!(*lock(&calls), 1, "第二次复用已加载的引擎");
    }

    #[test]
    fn preload_loads_once_and_is_idempotent() {
        // N-1124：启动预热不能等首次合成才加载；重复预热复用已加载引擎。
        let calls = Arc::new(Mutex::new(0));
        let e = LazyEngine::new(
            EngineId::Kokoro,
            true,
            Arc::new(|_| true),
            loader(EngineId::Kokoro, Arc::clone(&calls)),
        );
        assert!(!e.is_loaded());
        e.preload().expect("预热应成功");
        assert!(e.is_loaded(), "预热后模型应常驻");
        e.preload().expect("重复预热应幂等");
        assert_eq!(*lock(&calls), 1, "预热只加载一次");
        // 预热后的首句不再触发加载。
        assert!(e.synth(&req()).is_ok());
        assert_eq!(*lock(&calls), 1);
    }

    #[test]
    fn preload_failure_is_reported_without_panicking() {
        // N-1124：预热失败只返回错误（调用方记日志、不向用户弹错）。
        let e = LazyEngine::new(
            EngineId::Kokoro,
            true,
            Arc::new(|_| true),
            Arc::new(|| Err(EngineError::LoadFailed)),
        );
        assert_eq!(e.health(), Health::NotLoaded, "没试过加载前不算失败");
        assert_eq!(e.preload(), Err(EngineError::LoadFailed));
        assert!(!e.is_loaded());
        // T2：加载失败后 health 必须如实报失败原因，试听/启动提示据此显示不可用。
        assert_eq!(e.health(), Health::Unavailable(UnavailReason::LoadFailed));
    }

    #[test]
    fn health_recovers_after_a_later_successful_load() {
        // T2：一次失败不是永久降级；模型修好后再次加载成功应回到 Ready。
        let calls = Arc::new(Mutex::new(0u32));
        let calls2 = Arc::clone(&calls);
        let e = LazyEngine::new(
            EngineId::Melo,
            true,
            Arc::new(|_| true),
            Arc::new(move || {
                let n = {
                    *lock(&calls2) += 1;
                    *lock(&calls2)
                };
                if n == 1 {
                    Err(EngineError::LoadFailed)
                } else {
                    Ok(engine(EngineId::Melo))
                }
            }),
        );
        assert_eq!(e.preload(), Err(EngineError::LoadFailed));
        assert_eq!(e.health(), Health::Unavailable(UnavailReason::LoadFailed));
        assert!(e.preload().is_ok());
        assert_eq!(e.health(), Health::Ready);
        assert_eq!(*lock(&calls), 2);
    }

    #[test]
    fn unloads_only_after_idle_window_and_reloads_next_time() {
        let calls = Arc::new(Mutex::new(0));
        let e = LazyEngine::new(
            EngineId::Kokoro,
            true,
            Arc::new(|_| true),
            loader(EngineId::Kokoro, Arc::clone(&calls)),
        );
        assert!(
            !e.unload_if_idle(Instant::now(), Duration::ZERO),
            "没加载时不做事"
        );
        e.synth(&req()).unwrap();
        let now = Instant::now();
        assert!(!e.unload_if_idle(now, Duration::from_secs(600)), "未到期");
        assert!(e.is_loaded());
        assert!(
            e.unload_if_idle(now + Duration::from_secs(601), Duration::from_secs(600)),
            "到期卸载"
        );
        assert!(!e.is_loaded());
        e.synth(&req()).unwrap();
        assert_eq!(*lock(&calls), 2, "卸载后重载");
    }

    #[test]
    fn invalidate_drops_loaded_model() {
        let calls = Arc::new(Mutex::new(0));
        let e = LazyEngine::new(
            EngineId::Kokoro,
            true,
            Arc::new(|_| true),
            loader(EngineId::Kokoro, Arc::clone(&calls)),
        );
        e.synth(&req()).unwrap();
        e.invalidate();
        assert!(!e.is_loaded());
        e.synth(&req()).unwrap();
        assert_eq!(*lock(&calls), 2);
    }

    #[test]
    fn unavailable_engine_reports_reason_and_is_skipped_by_language_check() {
        let e = UnavailableEngine::new(EngineId::Kokoro, UnavailReason::ModelMissing);
        assert_eq!(e.id(), EngineId::Kokoro);
        assert_eq!(e.health(), Health::Unavailable(UnavailReason::ModelMissing));
        assert!(e.supports_lang("zh"));
        assert_eq!(e.synth(&req()).unwrap_err(), EngineError::ModelMissing);
    }
}
