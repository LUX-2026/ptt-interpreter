//! 旁听 actor 单测：真实 actor + `AppState` 状态机 + mock 平台采集 + fake 识别/翻译/朗读。
//! 用真实时间（识别在 `spawn_blocking` 线程里跑，暂停虚拟时钟会误触发定时器）。

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ptt_core::backlog::{BacklogInput, BacklogLevel};
use ptt_core::state::NetKind;
use ptt_core::{ErrorCode, Event, Phase};
use ptt_translate::fake::Step;
use ptt_translate::{
    BoxFuture, TrKind, TranslateError, TranslateRequest, TranslateResponse, Translator,
};
use tokio::sync::Semaphore;

use super::actor::backlog_reason;
use super::fakes::{
    ok_steps, tone_stream, wait_until, LangAsr, MissingAsrFactory, OnceAsrFactory, Rig, RigOpts,
};
use super::ports::{AsrAdapter, Secret};
use crate::ipc::Outbound;
use crate::ipc_events::UiOut;
use crate::speak::gate::GatePath;

fn script(texts: &[&'static str]) -> OnceAsrFactory {
    OnceAsrFactory::scripted(texts.iter().map(|t| Ok(*t)).collect())
}

fn banners(rig: &Rig) -> Vec<String> {
    rig.emitted()
        .iter()
        .filter_map(|o| match o {
            Outbound::Error(e) => Some(e.data.code.clone()),
            _ => None,
        })
        .collect()
}

/// 翻译永远不返回（用于制造积压）。
struct Stuck;
impl Translator for Stuck {
    fn translate<'a>(
        &'a self,
        _: &'a TranslateRequest,
    ) -> BoxFuture<'a, Result<TranslateResponse, TranslateError>> {
        Box::pin(std::future::pending())
    }
}

/// 可闸住的翻译：`translate` 计数后等放行；记录积压降级开关（N-1211/N-1212 用）。
struct Gated {
    calls: AtomicUsize,
    permits: Semaphore,
    fast: Mutex<Vec<bool>>,
}

impl Gated {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
            permits: Semaphore::new(0),
            fast: Mutex::new(Vec::new()),
        })
    }
    fn release_all(&self) {
        self.permits.add_permits(64);
    }
    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
    fn fast_flags(&self) -> Vec<bool> {
        self.fast.lock().map(|v| v.clone()).unwrap_or_default()
    }
}

impl Translator for Gated {
    fn translate<'a>(
        &'a self,
        _: &'a TranslateRequest,
    ) -> BoxFuture<'a, Result<TranslateResponse, TranslateError>> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let _permit = self
                .permits
                .acquire()
                .await
                .map_err(|_| TranslateError::new(TrKind::Timeout))?;
            Ok(TranslateResponse {
                text: "译文".into(),
                backend: "gated".into(),
                model: String::new(),
                engine: None,
                fixes: Vec::new(),
            })
        })
    }

    fn set_fast_model(&self, active: bool) {
        if let Ok(mut v) = self.fast.lock() {
            v.push(active);
        }
    }
}

mod apps;
mod both;
mod chain;
mod diar_prompt;
mod engine_race;
mod health;
mod lang_stream;
mod merge;
mod queue;
mod room;
mod selfheal;
mod speaker;
mod spill;
mod status;
mod storage;
mod tap_caps;
mod translate_queue;
