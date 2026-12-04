//! 发言工作模式变化 → 事件 `speak_mode_state`（U7b，规则见 spec/audio-pipeline.md §15）。
//!
//! 作为 `PipelineHandle` 挂在配置分发链上：每次配置快照到来，若有效模式或确认窗口秒数相对上次变了就通知。
//! 通知回调在组合根里晚绑定（`AppState` 晚于本句柄创建，同 `passthrough_state` 的做法）。首次快照只记录、不发
//! （页面用 `speak_mode_get` 取初值）。

use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use ptt_core::{Action, Chain, Config};

use super::pipeline::PipelineHandle;
use crate::ipc_events::SpeakModeStateData;

type Notify = Arc<dyn Fn(SpeakModeStateData) + Send + Sync>;

pub struct SpeakModeLifecycle {
    last: Mutex<Option<SpeakModeStateData>>,
    notify: OnceLock<Notify>,
}

impl SpeakModeLifecycle {
    pub fn new(cfg: &Config) -> Arc<Self> {
        Arc::new(Self {
            last: Mutex::new(Some(SpeakModeStateData::of(cfg))),
            notify: OnceLock::new(),
        })
    }

    /// 绑定通知回调（只生效一次）。
    pub fn bind(&self, n: Notify) {
        let _ = self.notify.set(n);
    }
}

impl PipelineHandle for SpeakModeLifecycle {
    fn run_actions(&self, _chain: Chain, _actions: &[Action]) {}
    fn panic_stop(&self) {}
    fn session_started(&self, _session_id: u64) {}
    fn session_ended(&self, _session_id: u64) {}

    fn configure(&self, cfg: &Config) {
        let now = SpeakModeStateData::of(cfg);
        {
            let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
            if last.as_ref() == Some(&now) {
                return;
            }
            *last = Some(now.clone());
        }
        if let Some(n) = self.notify.get() {
            n(now);
        }
    }
}
