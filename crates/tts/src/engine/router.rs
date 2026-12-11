//! 引擎选择与降级链（T-0024）：固定音色（Kokoro）→ 系统 TTS → 仅字幕。
//!
//! 规则：
//! - 按优先级遍历；`health()` 非 Ready、不支持当前语言、或已被降级的引擎跳过。
//! - 致命错误（模型缺失/加载失败/语言不支持）立即降级；超时与其它失败连续 `fail_threshold` 次才降级。
//! - 降级后 `recover_after_ms` 毫秒起允许“探测”一次：成功即恢复，失败立刻再降级。
//! - 同一块在一个引擎失败后，**同次调用内**直接换下一个引擎重试（不丢这块）；全部失败 → `RouteError`，
//!   由调用方走“仅字幕”（字幕永不被朗读阻塞）。
//! - 原因只给白话说明，不带合成文本。会中途换引擎（句中换声），降级说明会提示一次。

use std::sync::{Arc, Mutex, MutexGuard};

use ptt_core::ErrorCode;

use super::types::{
    EngineError, EngineId, Health, SynthAudio, SynthRequest, TtsEngine, UnavailReason,
};
use crate::playback::Clock;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouterConfig {
    /// 非致命错误连续多少次后降级（自拟初值 2）。
    pub fail_threshold: u32,
    /// 降级后多久允许探测恢复（自拟初值 60s）。
    pub recover_after_ms: u64,
}

impl Default for RouterConfig {
    fn default() -> Self {
        Self {
            fail_threshold: 2,
            recover_after_ms: 60_000,
        }
    }
}

/// 一次引擎切换（给 UI/日志；不含文本）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Degrade {
    pub from: EngineId,
    pub to: EngineId,
    pub reason: UnavailReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeLevel {
    /// 已改用后备引擎。
    Fallback,
    /// 朗读整体不可用，只显示字幕。
    SubtitleOnly,
}

/// 白话降级说明（可直接展示给用户）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub level: NoticeLevel,
    pub message: String,
    pub code: ErrorCode,
}

fn code_for(reason: UnavailReason) -> ErrorCode {
    match reason {
        UnavailReason::ModelMissing => ErrorCode::ModelMissing,
        _ => ErrorCode::TtsFail,
    }
}

impl Degrade {
    pub fn notice(&self) -> Notice {
        Notice {
            level: NoticeLevel::Fallback,
            message: format!(
                "{}暂时用不了（{}），已改用{}",
                self.from.label(),
                self.reason.explain(),
                self.to.label()
            ),
            code: code_for(self.reason),
        }
    }
}

/// 合成成功的结果。
#[derive(Debug, Clone, PartialEq)]
pub struct Routed {
    pub audio: SynthAudio,
    pub engine: EngineId,
    /// 该引擎是否原生支持 speed（不支持则播放端拉伸）。
    pub native_speed: bool,
    /// 相对上一块发生了引擎切换时给出（只发一次）。
    pub degrade: Option<Degrade>,
}

/// 所有引擎都不可用。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{}", .notice.message)]
pub struct RouteError {
    pub notice: Notice,
}

/// 选择结果（不执行合成）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Selection {
    Engine(EngineId),
    SubtitleOnly(UnavailReason),
}

/// 一条“把一句文本变成 PCM”的路由（app 的 `EngineSynth` 只依赖这个接口）：
/// [`EngineRouter`] 是单链实现，`engine::hub::EngineHub` 按语言分槽后再落到各槽的 `EngineRouter`。
pub trait SynthRoute: Send + Sync {
    fn synth(&self, req: &SynthRequest) -> Result<Routed, RouteError>;
    fn select(&self, lang: &str) -> Selection;
    /// 该语言会走的引擎顺序（诊断/装配断言）。
    fn chain_ids(&self, lang: &str) -> Vec<EngineId>;
}

struct Slot {
    engine: Arc<dyn TtsEngine>,
    consec_fail: u32,
    /// 降级原因与降级时刻。
    demoted: Option<(UnavailReason, u64)>,
}

struct State {
    slots: Vec<Slot>,
    last_used: Option<EngineId>,
}

pub struct EngineRouter {
    state: Mutex<State>,
    cfg: RouterConfig,
    clock: Arc<dyn Clock>,
}

impl<T: SynthRoute + ?Sized> SynthRoute for Arc<T> {
    fn synth(&self, req: &SynthRequest) -> Result<Routed, RouteError> {
        (**self).synth(req)
    }

    fn select(&self, lang: &str) -> Selection {
        (**self).select(lang)
    }

    fn chain_ids(&self, lang: &str) -> Vec<EngineId> {
        (**self).chain_ids(lang)
    }
}

impl SynthRoute for EngineRouter {
    fn synth(&self, req: &SynthRequest) -> Result<Routed, RouteError> {
        EngineRouter::synth(self, req)
    }

    fn select(&self, lang: &str) -> Selection {
        EngineRouter::select(self, lang)
    }

    fn chain_ids(&self, _lang: &str) -> Vec<EngineId> {
        self.ids()
    }
}

impl EngineRouter {
    /// `engines` 按优先级从高到低。
    pub fn new(engines: Vec<Arc<dyn TtsEngine>>, cfg: RouterConfig, clock: Arc<dyn Clock>) -> Self {
        let slots = engines
            .into_iter()
            .map(|engine| Slot {
                engine,
                consec_fail: 0,
                demoted: None,
            })
            .collect();
        Self {
            state: Mutex::new(State {
                slots,
                last_used: None,
            }),
            cfg,
            clock,
        }
    }

    /// 某槽当前不可用的原因；`None` 表示可用（含到期探测）。
    fn blocked(&self, slot: &mut Slot, lang: &str, now: u64) -> Option<UnavailReason> {
        if let Some((reason, since)) = slot.demoted {
            if now.saturating_sub(since) >= self.cfg.recover_after_ms {
                // 到期：放行一次探测，失败一次即再降级。
                slot.demoted = None;
                slot.consec_fail = self.cfg.fail_threshold.saturating_sub(1);
            } else {
                return Some(reason);
            }
        }
        if let Health::Unavailable(r) = slot.engine.health() {
            return Some(r);
        }
        if !slot.engine.supports_lang(lang) {
            return Some(UnavailReason::LangUnsupported);
        }
        None
    }

    /// 槽位顺序（诊断/装配断言用；不改变任何状态）。
    pub fn ids(&self) -> Vec<EngineId> {
        lock(&self.state)
            .slots
            .iter()
            .map(|s| s.engine.id())
            .collect()
    }

    /// 当前会选哪个引擎（不合成）。
    pub fn select(&self, lang: &str) -> Selection {
        let now = self.clock.now_ms();
        let mut st = lock(&self.state);
        let mut first_reason = None;
        for slot in st.slots.iter_mut() {
            match self.blocked(slot, lang, now) {
                None => return Selection::Engine(slot.engine.id()),
                Some(r) => {
                    first_reason.get_or_insert(r);
                }
            }
        }
        Selection::SubtitleOnly(first_reason.unwrap_or(UnavailReason::ModelMissing))
    }

    /// 合成一块：失败时同次调用内换下一个引擎。
    pub fn synth(&self, req: &SynthRequest) -> Result<Routed, RouteError> {
        let mut tried: Vec<EngineId> = Vec::new();
        let mut first_reason: Option<(EngineId, UnavailReason)> = None;
        loop {
            let (engine, primary) = {
                let now = self.clock.now_ms();
                let mut st = lock(&self.state);
                let primary = st.slots.first().map(|s| s.engine.id());
                let mut pick = None;
                for slot in st.slots.iter_mut() {
                    let id = slot.engine.id();
                    if tried.contains(&id) {
                        continue;
                    }
                    match self.blocked(slot, &req.lang, now) {
                        None => {
                            pick = Some(Arc::clone(&slot.engine));
                            break;
                        }
                        Some(r) => {
                            first_reason.get_or_insert((id, r));
                        }
                    }
                }
                (pick, primary)
            };
            let Some(engine) = engine else {
                let reason = first_reason.map_or(UnavailReason::ModelMissing, |(_, r)| r);
                return Err(RouteError {
                    notice: Notice {
                        level: NoticeLevel::SubtitleOnly,
                        message: format!("朗读暂时用不了（{}），先只显示字幕", reason.explain()),
                        code: code_for(reason),
                    },
                });
            };
            let id = engine.id();
            match engine.synth(req) {
                Ok(audio) => {
                    let mut st = lock(&self.state);
                    if let Some(s) = st.slots.iter_mut().find(|s| s.engine.id() == id) {
                        s.consec_fail = 0;
                        s.demoted = None;
                    }
                    let switched = st.last_used.is_some_and(|l| l != id);
                    let from_primary = primary.filter(|p| *p != id);
                    let degrade = match (from_primary, first_reason) {
                        (Some(from), r) if switched || st.last_used.is_none() => Some(Degrade {
                            from,
                            to: id,
                            reason: r.map_or(UnavailReason::Failing, |(_, r)| r),
                        }),
                        _ => None,
                    };
                    st.last_used = Some(id);
                    return Ok(Routed {
                        audio,
                        engine: id,
                        native_speed: engine.supports_speed(),
                        degrade,
                    });
                }
                Err(EngineError::Cancelled) => {
                    // 用户取消：不计失败、不降级、不试下一个引擎；调用方（取消路径）本来就会丢弃结果。
                    return Err(RouteError {
                        notice: Notice {
                            level: NoticeLevel::SubtitleOnly,
                            message: "这句朗读已取消".to_string(),
                            code: ErrorCode::TtsFail,
                        },
                    });
                }
                Err(e) => {
                    self.record_failure(id, &e);
                    first_reason.get_or_insert((id, e.reason()));
                    tried.push(id);
                }
            }
        }
    }

    fn record_failure(&self, id: EngineId, e: &EngineError) {
        let now = self.clock.now_ms();
        let mut st = lock(&self.state);
        if let Some(s) = st.slots.iter_mut().find(|s| s.engine.id() == id) {
            s.consec_fail += 1;
            if e.is_fatal() || s.consec_fail >= self.cfg.fail_threshold {
                s.demoted = Some((e.reason(), now));
            }
        }
    }

    /// app 层在引擎之外观察到失败时调用（例如 `tokio::time::timeout` 包住 `spawn_blocking` 超时）。
    /// 返回是否因此触发了降级。
    pub fn report_failure(&self, id: EngineId, e: &EngineError) -> bool {
        self.record_failure(id, e);
        lock(&self.state)
            .slots
            .iter()
            .any(|s| s.engine.id() == id && s.demoted.is_some())
    }

    /// 某引擎是否处于降级状态。
    pub fn is_demoted(&self, id: EngineId) -> bool {
        lock(&self.state)
            .slots
            .iter()
            .any(|s| s.engine.id() == id && s.demoted.is_some())
    }

    /// 清除所有降级记录（用户点“重试”/模型修复完成后）。
    pub fn reset(&self) {
        let mut st = lock(&self.state);
        for s in st.slots.iter_mut() {
            s.demoted = None;
            s.consec_fail = 0;
        }
        st.last_used = None;
    }

    /// 白话降级说明：全部可用返回 `None`；用了后备引擎 → `Fallback`；全部不可用 → `SubtitleOnly`。
    pub fn notice(&self, lang: &str) -> Option<Notice> {
        let now = self.clock.now_ms();
        let mut st = lock(&self.state);
        let primary = st.slots.first().map(|s| s.engine.id())?;
        let mut first_reason = None;
        for (i, slot) in st.slots.iter_mut().enumerate() {
            let id = slot.engine.id();
            match self.blocked(slot, lang, now) {
                None => {
                    return if i == 0 {
                        None
                    } else {
                        Some(
                            Degrade {
                                from: primary,
                                to: id,
                                reason: first_reason.unwrap_or(UnavailReason::Failing),
                            }
                            .notice(),
                        )
                    };
                }
                Some(r) => {
                    first_reason.get_or_insert(r);
                }
            }
        }
        let reason = first_reason.unwrap_or(UnavailReason::ModelMissing);
        Some(Notice {
            level: NoticeLevel::SubtitleOnly,
            message: format!("朗读暂时用不了（{}），先只显示字幕", reason.explain()),
            code: code_for(reason),
        })
    }
}
