//! 快捷短语预翻译调度（T-0043 遗留）：什么时候跑 `QuickSpeak::prewarm`，以及 `phrase_cache` 事件的发送端。
//!
//! 触发时机（都只是“踢一脚”，真正该翻哪几条由 `ptt_core::quick_phrase` 的缓存判定）：
//! 1. 配置加载/变更（`apply_config`：语言、模型、PROMPT_VERSION、常用语文本变化使缓存失效 → 先对每条发当前状态
//!    （清空后即 `missing`），再预翻译）；
//! 2. 网络恢复（`on_network` / `watch_power` 订阅 platform 的 `NetworkChanged`）；
//! 3. 退避到期：有失败项时每 [`RETRY_POLL`] 检查一次，`next_jobs` 只放行已过 `PREWARM_BACKOFF_MS`（30s/2min/5min）的条目。
//!
//! 并发：一次最多 [`MAX_PARALLEL_JOBS`] 条，顺序执行（不占满翻译额度）；常用语编辑后调用 `kick()`。

use std::sync::Arc;
use std::time::Duration;

use ptt_core::quick_phrase::{CacheStatus, PhraseError};
use ptt_core::Config;
use ptt_platform::PowerEvent;
use tokio::sync::{broadcast, Notify};
use tokio::task::JoinHandle;

use super::events::SpeakEvents;
use super::quick_speak::QuickSpeak;

/// 单次最多预翻译几条（预算与速率友好；其余下一轮）。
pub const MAX_PARALLEL_JOBS: usize = 3;
/// 有失败项时的定时复查间隔（小于最短退避 30s，保证到期后最多晚这么久重试）。
pub const RETRY_POLL: Duration = Duration::from_secs(15);

pub struct PhraseScheduler {
    quick: Arc<QuickSpeak>,
    events: Arc<dyn SpeakEvents>,
    kick: Arc<Notify>,
    task: JoinHandle<()>,
}

impl PhraseScheduler {
    /// 启动调度任务。须在 tokio 运行时内调用；构造后立即踢一次（启动时缓存是空的）。
    pub fn spawn(quick: Arc<QuickSpeak>, events: Arc<dyn SpeakEvents>) -> Self {
        let kick = Arc::new(Notify::new());
        let task = tokio::spawn(run(
            Arc::clone(&quick),
            Arc::clone(&events),
            Arc::clone(&kick),
        ));
        kick.notify_one();
        Self {
            quick,
            events,
            kick,
            task,
        }
    }

    /// 配置加载/变更：更新常用语与缓存环境，对每条发一次当前状态，然后触发预翻译。
    /// `model` 为当前翻译路由的“后端+模型”标识，`None` = 翻译不可用（缓存清空，常用语走现翻）。
    pub fn apply_config(&self, cfg: &Config, model: Option<&str>) -> Result<(), PhraseError> {
        self.quick.apply_config(cfg, model)?;
        for (id, st) in self.quick.statuses() {
            self.events.phrase_cache(&id, st);
        }
        self.kick();
        Ok(())
    }

    /// 网络恢复/常用语编辑后：立即重新评估。
    pub fn kick(&self) {
        self.kick.notify_one();
    }

    /// 网络状态变化：上线时踢一脚（离线不动，失败项等退避/上线）。
    pub fn on_network(&self, online: bool) {
        if online {
            self.kick();
        }
    }

    /// 订阅 platform 的电源/网络事件，`NetworkChanged{online:true}` 与 `Wake` 时踢一脚。
    pub fn watch_power(&self, mut rx: broadcast::Receiver<PowerEvent>) -> JoinHandle<()> {
        let kick = Arc::clone(&self.kick);
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(PowerEvent::NetworkChanged(p)) if p.online => kick.notify_one(),
                    Ok(PowerEvent::Wake) | Err(broadcast::error::RecvError::Lagged(_)) => {
                        kick.notify_one();
                    }
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        })
    }

    pub fn shutdown(&self) {
        self.task.abort();
    }
}

impl Drop for PhraseScheduler {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn run(quick: Arc<QuickSpeak>, events: Arc<dyn SpeakEvents>, kick: Arc<Notify>) {
    loop {
        let wake = async {
            if quick.has_failed() {
                tokio::select! {
                    () = kick.notified() => {}
                    () = tokio::time::sleep(RETRY_POLL) => {}
                }
            } else {
                kick.notified().await;
            }
        };
        wake.await;
        quick
            .prewarm_with(MAX_PARALLEL_JOBS, |id, st: CacheStatus| {
                events.phrase_cache(id, st);
            })
            .await;
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::speak::events::RecordingEvents;
    use crate::speak::fakes::TokioSleeper;
    use crate::speak::MonotonicClock;
    use ptt_translate::fake::{FakeTranslator, Step};
    use ptt_translate::{TrKind, TranslateError};

    fn cfg() -> Config {
        let mut root = Config::default().as_value().clone();
        root["speak"]["phrases"] = serde_json::json!([
            {"id": "a", "label": "稍等", "text": "请稍等一下", "lang": "auto"},
            {"id": "b", "label": "五分钟", "text": "我五分钟后回来", "lang": "auto"}
        ]);
        Config::from_value(root).unwrap()
    }

    fn rig(script: Vec<Step>) -> (PhraseScheduler, Arc<RecordingEvents>, Arc<FakeTranslator>) {
        let tr = Arc::new(FakeTranslator::new(script).with_sleeper(Box::new(TokioSleeper)));
        let quick = Arc::new(QuickSpeak::new(tr.clone(), Arc::new(MonotonicClock::new())));
        let ev = Arc::new(RecordingEvents::default());
        let s = PhraseScheduler::spawn(quick, ev.clone());
        (s, ev, tr)
    }

    async fn idle() {
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
    }

    fn states(ev: &RecordingEvents, id: &str) -> Vec<CacheStatus> {
        ev.phrase
            .lock()
            .unwrap()
            .iter()
            .filter(|(i, _)| i == id)
            .map(|(_, s)| *s)
            .collect()
    }

    #[tokio::test(start_paused = true)]
    async fn config_load_emits_missing_then_pending_then_ready() {
        let (s, ev, tr) = rig(vec![Step::ok("Please wait"), Step::ok("Back in 5 minutes")]);
        s.apply_config(&cfg(), Some("m/1")).unwrap();
        tokio::time::sleep(Duration::from_secs(1)).await;
        idle().await;
        assert_eq!(tr.calls(), 2);
        assert_eq!(
            states(&ev, "a"),
            vec![
                CacheStatus::Missing,
                CacheStatus::Pending,
                CacheStatus::Ready
            ]
        );
        assert_eq!(*states(&ev, "b").last().unwrap(), CacheStatus::Ready);
    }

    #[tokio::test(start_paused = true)]
    async fn failure_backs_off_then_retries_when_due_and_network_kick_respects_backoff() {
        let fail = || Step::err(TranslateError::new(TrKind::Auth));
        let (s, ev, tr) = rig(vec![
            fail(),
            Step::ok("Back"),
            // 第二轮：a 重试成功
            Step::ok("Please wait"),
        ]);
        let mut c = Config::default().as_value().clone();
        c["speak"]["phrases"] = serde_json::json!([
            {"id": "a", "label": "稍等", "text": "请稍等一下", "lang": "auto"},
        ]);
        s.apply_config(&Config::from_value(c).unwrap(), Some("m/1"))
            .unwrap();
        tokio::time::sleep(Duration::from_secs(1)).await;
        idle().await;
        assert_eq!(*states(&ev, "a").last().unwrap(), CacheStatus::Failed);
        let calls = tr.calls();
        // 退避未到（30s）：网络恢复踢一脚也不重试
        s.on_network(true);
        tokio::time::sleep(Duration::from_secs(5)).await;
        idle().await;
        assert_eq!(tr.calls(), calls, "退避期内不得重试");
        // 退避到期（>30s）后定时复查重试
        tokio::time::sleep(Duration::from_secs(40)).await;
        idle().await;
        assert!(tr.calls() > calls);
        assert_eq!(*states(&ev, "a").last().unwrap(), CacheStatus::Ready);
    }

    #[tokio::test(start_paused = true)]
    async fn power_event_network_online_kicks_scheduler() {
        let (s, _ev, tr) = rig(vec![Step::ok("x")]);
        let (tx, rx) = broadcast::channel(8);
        let _w = s.watch_power(rx);
        // 没有 ctx（未 apply_config）时踢也不翻译
        tx.send(PowerEvent::NetworkChanged(ptt_platform::NetworkPath {
            online: true,
            kind: ptt_platform::NetworkKind::Wifi,
        }))
        .unwrap();
        idle().await;
        assert_eq!(tr.calls(), 0);
    }
}
