//! 常用语一键直发、未命中现翻、重播上一句的 app 层入口（T-0043）。
//!
//! 决策都在 `ptt-core`：常用语库/预翻译缓存是纯逻辑（`ptt_core::quick_phrase`），转移是
//! `Event::PhraseLive` / `Event::QuickPhraseSend`（`ptt_core::state::phrase`）。本模块只做两件 IO 相关的事：
//! 1. `QuickSpeak`：持有常用语库，把“发常用语/重播”翻成投递给 Actor 的 `Input`；
//! 2. `prewarm`：用 `Translator` 把缺失/过期的常用语预翻译进缓存（命中后一键直发、零翻译延迟）。
//!
//! 入口（悬浮窗快捷条/菜单栏/热键 ⌃⌥1…6、⌃⌥Z）只调用这里的方法；真实热键注册与 IPC 命令在 app 层接线，
//! 接线前保持 `not_ready`（spec/ipc.md）。日志/Debug 不含文本。

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use ptt_core::quick_phrase::{
    phrases_from_config, CacheCtx, CacheStatus, Completion, PhraseError, QuickPhrases, SendPlan,
};
use ptt_core::state::RiskReason;
use ptt_core::{Chain, Config, Event, Lang, UtteranceId};
use ptt_translate::prompt::{build_request, PromptOptions, PROMPT_VERSION};
use ptt_translate::{Clock, Translator};

use super::{Input, SecretText, SpeakHandle};

/// 单条预翻译的超时（含后端自身重试之外的兜底）。
const PREWARM_TIMEOUT: Duration = Duration::from_secs(30);

/// 一次发送的去向（供界面提示“已直发”/“正在翻译”）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sent {
    /// 命中预翻译缓存，已直发。
    Direct,
    /// 未命中/失败，已按说话链路现翻（按配置确认）。
    Live,
}

pub struct QuickSpeak {
    book: Mutex<QuickPhrases>,
    translator: Arc<dyn Translator>,
    clock: Arc<dyn Clock>,
}

impl QuickSpeak {
    pub fn new(translator: Arc<dyn Translator>, clock: Arc<dyn Clock>) -> Self {
        Self {
            book: Mutex::new(QuickPhrases::new()),
            translator,
            clock,
        }
    }

    /// 锁中毒时继续使用内部数据（库本身无不变式依赖于持锁期间 panic 的中间态）。
    fn lock(&self) -> MutexGuard<'_, QuickPhrases> {
        self.book.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 读取配置：`speak.phrases[]`、缓存环境（`lang.mine`/`lang.peer`/模型/PROMPT_VERSION）。
    /// `model` 是当前翻译路由实际使用的“后端+模型”标识（不含密钥）；传 `None` 表示翻译不可用，缓存清空，
    /// 之后常用语一律走现翻路径。配置变更（语言/模型/翻译后端）时重新调用即可按规则失效缓存。
    pub fn apply_config(&self, cfg: &Config, model: Option<&str>) -> Result<(), PhraseError> {
        let mut book = self.lock();
        book.load(phrases_from_config(cfg))?;
        match model {
            Some(m) => {
                book.set_ctx(CacheCtx {
                    src_lang: cfg.get_str("lang.mine").unwrap_or("zh").to_string(),
                    dst_lang: cfg.get_str("lang.peer").unwrap_or("en").to_string(),
                    model: m.to_string(),
                    prompt_version: PROMPT_VERSION,
                });
            }
            None => book.clear_ctx(),
        }
        Ok(())
    }

    /// 发送一条常用语（热键 ⌃⌥1…6 / 菜单 / 悬浮窗快捷条）。
    /// 命中缓存直发；否则退回现翻。
    pub fn send_phrase(&self, h: &SpeakHandle, id: &str) -> Result<Sent, PhraseError> {
        let plan = self.lock().resolve_send(id)?;
        Ok(self.dispatch_plan(h, plan))
    }

    /// 按热键槽位发送（1..=6）。
    pub fn send_phrase_slot(&self, h: &SpeakHandle, n: usize) -> Result<Sent, PhraseError> {
        let id = self
            .lock()
            .by_hotkey(n)
            .map(|p| p.id.clone())
            .ok_or(PhraseError::UnknownId)?;
        self.send_phrase(h, &id)
    }

    fn dispatch_plan(&self, h: &SpeakHandle, plan: SendPlan) -> Sent {
        match plan {
            SendPlan::Direct(Event::QuickPhraseSend {
                text_src,
                text_dst,
                risk,
            }) => {
                h.send(Input::Phrase {
                    text_src: SecretText(text_src),
                    text_dst: SecretText(text_dst),
                    risk,
                });
                Sent::Direct
            }
            SendPlan::Live(Event::PhraseLive { text_src }) => {
                h.send(Input::PhraseLive {
                    text: SecretText(text_src),
                });
                Sent::Live
            }
            // 其余组合不会由 `resolve_send` 产生。
            SendPlan::Direct(_) | SendPlan::Live(_) => Sent::Live,
        }
    }

    /// 重播上一句译音（热键 ⌃⌥Z）。没有可重播的译音时 Actor 忽略（不出声、不报错）。
    pub fn replay_last(&self, h: &SpeakHandle) {
        h.send(Input::Replay);
    }

    /// 常用语增删改后的缓存状态（供 `phrase_cache` 事件/界面角标）。
    pub fn statuses(&self) -> Vec<(String, CacheStatus)> {
        let book = self.lock();
        book.phrases()
            .iter()
            .map(|p| (p.id.clone(), book.status(&p.id)))
            .collect()
    }

    /// 预翻译缺失/过期/已过退避的常用语（最多 `max` 条，顺序执行）。
    /// 在配置加载、常用语编辑、网络恢复、退避到期时调用；返回状态有变化的条目，供发 `phrase_cache` 事件。
    pub async fn prewarm(&self, max: usize) -> Vec<(String, CacheStatus)> {
        let mut changed = Vec::new();
        self.prewarm_with(max, |id, st| {
            if st != CacheStatus::Pending {
                changed.push((id.to_string(), st));
            }
        })
        .await;
        changed
    }

    /// 同 [`Self::prewarm`]，但每次状态变化（含开始翻译时的 `Pending`）都回调 `emit`，供 `phrase_cache` 事件逐条发出。
    pub async fn prewarm_with(&self, max: usize, mut emit: impl FnMut(&str, CacheStatus)) {
        let jobs = self.lock().next_jobs(self.clock.now_ms(), max);
        for job in &jobs {
            emit(&job.id, CacheStatus::Pending);
        }
        for job in jobs {
            let req = build_request(
                UtteranceId(0),
                Chain::Speak,
                Lang::new(&job.src_lang),
                Lang::new(&job.dst_lang),
                &job.text_src,
                None,
                &[],
                &PromptOptions::default(),
            );
            let res = tokio::time::timeout(PREWARM_TIMEOUT, self.translator.translate(&req)).await;
            let outcome = match res {
                Ok(Ok(r)) => ptt_translate::clean::clean_output(&r.text, &job.text_src)
                    .map(|dst| {
                        let risk = ptt_translate::numcheck::check_numbers(&job.text_src, &dst)
                            .needs_confirm()
                            .then_some(RiskReason::Number);
                        (dst, risk)
                    })
                    .map_err(|_| ()),
                _ => Err(()),
            };
            let changed = {
                let mut book = self.lock();
                (book.complete(&job, outcome, self.clock.now_ms()) != Completion::Stale)
                    .then(|| book.status(&job.id))
            };
            if let Some(st) = changed {
                emit(&job.id, st);
            }
        }
    }

    /// 是否有处于“失败、等退避到期”的常用语（调度器据此决定要不要定时再试）。
    pub fn has_failed(&self) -> bool {
        self.statuses()
            .iter()
            .any(|(_, s)| *s == CacheStatus::Failed)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use ptt_core::quick_phrase::{CacheStatus, PhraseError, PREWARM_BACKOFF_MS};
    use ptt_core::{Config, ErrorCode, Phase, UiEvent};
    use ptt_translate::fake::Step;
    use ptt_translate::{TrKind, TranslateError};

    fn auth_err() -> Step {
        Step::err(TranslateError::new(TrKind::Auth))
    }

    use super::*;
    use crate::speak::fakes::FakeSynth;
    use crate::speak::testkit::Harness;
    use crate::speak::{Notice, SpeakCfg};

    fn cfg_with_phrases() -> Config {
        let mut root = Config::default().as_value().clone();
        root["speak"]["phrases"] = serde_json::json!([
            {"id": "a", "label": "稍等", "text": "请稍等一下", "lang": "auto"},
            {"id": "b", "label": "五分钟", "text": "我五分钟后回来", "lang": "auto"}
        ]);
        Config::from_value(root).unwrap()
    }

    fn mk(script: Vec<Step>, mutate: impl FnOnce(&mut SpeakCfg)) -> (Harness, Arc<QuickSpeak>) {
        let mut c = SpeakCfg::new("zh", "en");
        mutate(&mut c);
        let h = Harness::new(c, vec![], script, FakeSynth::new(24_000, 500));
        let q = Arc::new(QuickSpeak::new(h.tr.clone(), h.clock.clone()));
        q.apply_config(&cfg_with_phrases(), Some("deepseek/chat"))
            .unwrap();
        (h, q)
    }

    fn is_busy(n: &Notice) -> bool {
        matches!(n, Notice::Ui(UiEvent::HotkeyBusy { .. }))
    }

    #[tokio::test(start_paused = true)]
    async fn quick_phrase_miss_translates_confirms_and_writes_virtual_mic() {
        let (mut h, q) = mk(vec![Step::ok("One moment please.")], |_| {});
        q.send_phrase(&h.h, "a").unwrap();
        let req = h
            .wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
            .await;
        let Notice::ConfirmRequest { src, dst, .. } = req else {
            panic!("expected confirm request");
        };
        assert_eq!(src.0, "请稍等一下");
        assert_eq!(dst.0, "One moment please.");
        h.settle().await;
        assert!(h.sink.samples().is_empty(), "确认前不出声");
        assert_eq!(h.tr.calls(), 1);
        h.h.send(Input::Confirm {
            utt_id: None,
            text_dst: None,
        });
        h.wait_phase(Phase::Idle).await;
        assert!(!h.sink.samples().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn phrase_live_skips_crosstalk_check_even_if_it_matches_peer_text() {
        use crate::speak::{Input, SecretText};
        // 英文现翻成中文：方向与设置一致（mine=en），免得被“语言设反”强制确认（N-200）干扰本断言。
        let (mut h, _q) = mk(
            vec![Step::ok("让我们回顾下个季度的预算")],
            |c| {
                c.src_lang = ptt_core::Lang::new("en");
                c.dst_lang = ptt_core::Lang::new("zh");
            },
        );
        // 对方刚说过一模一样的话；常用语现翻不是外放串音，不得被强制确认/串音横幅拦。
        h.h.send(Input::PeerText {
            text: SecretText("Let us review the budget for next quarter.".into()),
        });
        h.h.send(Input::PhraseLive {
            text: SecretText("Let us review the budget for next quarter.".into()),
        });
        let req = h
            .wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
            .await;
        assert!(
            matches!(req, Notice::ConfirmRequest { forced: None, .. }),
            "{req:?}"
        );
        assert!(!h.saw(|n| *n == Notice::Banner(ErrorCode::DeviceSame)));
    }

    #[tokio::test(start_paused = true)]
    async fn quick_phrase_live_translation_failure_shows_banner_and_makes_no_sound() {
        let (mut h, q) = mk(vec![auth_err(), auth_err(), auth_err()], |c| {
            c.step.confirm = false
        });
        q.send_phrase(&h.h, "a").unwrap();
        h.wait_for(|n| matches!(n, Notice::Banner(_))).await;
        h.wait_phase(Phase::Idle).await;
        assert!(h.sink.samples().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn phrase_live_while_translating_parks_first_and_queues_it() {
        // 2026-11-11 确认队列：翻译中允许开新句，前一句转后台跑完、按完成顺序排队，不丢话。
        let (mut h, _q) = mk(
            vec![Step::ok("Hello").delayed(5_000), Step::ok("Second")],
            |_| {},
        );
        h.h.send(Input::PhraseLive {
            text: SecretText("第一句".into()),
        });
        h.wait_phase(Phase::Translating).await;
        h.h.send(Input::PhraseLive {
            text: SecretText("第二句".into()),
        });
        let req = h
            .wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
            .await;
        assert!(
            matches!(&req, Notice::ConfirmRequest { src, .. } if src.0 == "第二句"),
            "{req:?}"
        );
        assert!(!h.saw(is_busy), "允许开新句，不再给 Processing 提示");
        assert_eq!(h.tr.calls(), 2, "两句各自翻译，不丢第一句");
        // 后台第一句译完 → 入队，深度 1（当前句仍是第二句）。
        tokio::time::advance(Duration::from_secs(5)).await;
        h.wait_for(|n| matches!(n, Notice::Ui(UiEvent::ConfirmQueue { depth: 1, .. })))
            .await;
        // 放弃当前句 → 排队的第一句自动晋升为唯一 ready。
        h.h.send(Input::Discard { utt_id: None });
        let req = h
            .wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
            .await;
        assert!(
            matches!(&req, Notice::ConfirmRequest { src, .. } if src.0 == "第一句"),
            "{req:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn quick_phrase_cache_hit_sends_without_translation_or_confirm() {
        let (mut h, q) = mk(
            vec![
                Step::ok("One moment please."),
                Step::ok("I'll be back in five minutes."),
            ],
            |c| c.step.undo_window_ms = 0,
        );
        let changed = q.prewarm(8).await;
        assert_eq!(changed.len(), 2);
        assert!(changed.iter().all(|(_, s)| *s == CacheStatus::Ready));
        let calls_after_warm = h.tr.calls();
        assert_eq!(calls_after_warm, 2);

        assert_eq!(q.send_phrase(&h.h, "a").unwrap(), Sent::Direct);
        h.wait_phase(Phase::Outputting).await;
        h.wait_phase(Phase::Idle).await;
        assert!(!h.sink.samples().is_empty());
        assert_eq!(h.tr.calls(), calls_after_warm, "命中缓存零翻译");
        assert!(!h.saw(|n| matches!(n, Notice::ConfirmRequest { .. })));
    }

    #[tokio::test(start_paused = true)]
    async fn quick_phrase_hotkey_slot_and_unknown_id() {
        let (h, q) = mk(vec![], |_| {});
        assert_eq!(q.send_phrase_slot(&h.h, 3), Err(PhraseError::UnknownId));
        assert_eq!(q.send_phrase(&h.h, "zzz"), Err(PhraseError::UnknownId));
        assert_eq!(
            q.send_phrase_slot(&h.h, 2).unwrap(),
            Sent::Live,
            "未预热走现翻"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn quick_phrase_miss_translates_live_and_asks_confirm_never_sends_raw() {
        let (mut h, q) = mk(vec![Step::ok("One moment please.")], |_| {});
        assert_eq!(q.send_phrase(&h.h, "a").unwrap(), Sent::Live);
        let req = h
            .wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
            .await;
        let Notice::ConfirmRequest { dst, .. } = req else {
            panic!()
        };
        assert_eq!(dst.0, "One moment please.");
        h.settle().await;
        assert!(h.sink.samples().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn quick_phrase_prewarm_failure_backs_off_and_falls_back_live() {
        let (h, q) = mk(vec![auth_err(), auth_err()], |_| {});
        let changed = q.prewarm(8).await;
        assert!(changed.iter().all(|(_, s)| *s == CacheStatus::Failed));
        let calls = h.tr.calls();
        // 退避期内不重复请求
        assert!(q.prewarm(8).await.is_empty());
        assert_eq!(h.tr.calls(), calls);
        // 失败态发送走现翻，不报错
        assert_eq!(q.send_phrase(&h.h, "a").unwrap(), Sent::Live);
        // 退避到期后重试（脚本耗尽后 fallback 为成功）
        tokio::time::advance(Duration::from_millis(PREWARM_BACKOFF_MS[0] + 1)).await;
        let changed = q.prewarm(8).await;
        assert!(changed.iter().all(|(_, s)| *s == CacheStatus::Ready));
    }

    #[tokio::test(start_paused = true)]
    async fn quick_phrase_cache_dropped_when_language_model_or_prompt_changes() {
        let (h, q) = mk(vec![], |_| {});
        q.prewarm(8).await;
        assert!(q.statuses().iter().all(|(_, s)| *s == CacheStatus::Ready));
        // 同配置同模型：不失效
        q.apply_config(&cfg_with_phrases(), Some("deepseek/chat"))
            .unwrap();
        assert!(q.statuses().iter().all(|(_, s)| *s == CacheStatus::Ready));
        // 换模型
        q.apply_config(&cfg_with_phrases(), Some("other/model"))
            .unwrap();
        assert!(q.statuses().iter().all(|(_, s)| *s == CacheStatus::Missing));
        q.prewarm(8).await;
        // 换目标语言
        let mut root = cfg_with_phrases().as_value().clone();
        root["lang"]["peer"] = serde_json::json!("ja");
        q.apply_config(&Config::from_value(root).unwrap(), Some("other/model"))
            .unwrap();
        assert!(q.statuses().iter().all(|(_, s)| *s == CacheStatus::Missing));
        // 翻译不可用：清空，发送走现翻
        q.prewarm(8).await;
        q.apply_config(&cfg_with_phrases(), None).unwrap();
        assert!(q.statuses().iter().all(|(_, s)| *s == CacheStatus::Missing));
        assert_eq!(q.send_phrase(&h.h, "a").unwrap(), Sent::Live);
    }

    #[tokio::test(start_paused = true)]
    async fn quick_phrase_number_risk_in_cached_translation_forces_confirm() {
        let (mut h, q) = mk(
            vec![Step::ok("One moment."), Step::ok("Back in ten minutes.")],
            |c| {
                c.step.undo_window_ms = 0;
            },
        );
        q.prewarm(8).await; // b：原文“五”与译文“ten”不一致 → 带数字风险
        assert_eq!(q.send_phrase(&h.h, "b").unwrap(), Sent::Direct);
        let req = h
            .wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
            .await;
        let Notice::ConfirmRequest { forced, .. } = req else {
            panic!()
        };
        assert!(forced.is_some());
        h.settle().await;
        assert!(h.sink.samples().is_empty(), "数字不一致不得直发");
    }

    #[tokio::test(start_paused = true)]
    async fn replay_last_resends_previous_voice_and_cancel_clears_it() {
        let (mut h, q) = mk(vec![Step::ok("One moment please.")], |c| {
            c.step.undo_window_ms = 0
        });
        q.prewarm(1).await;
        q.send_phrase(&h.h, "a").unwrap();
        h.wait_phase(Phase::Idle).await;
        let first = h.sink.samples().len();
        assert!(first > 0);
        q.replay_last(&h.h);
        h.wait_for(|n| matches!(n, Notice::Ui(UiEvent::Replayed { .. })))
            .await;
        h.wait_phase(Phase::Idle).await;
        assert_eq!(h.sink.samples().len(), first * 2, "重播写入同样长度的译音");
        // 取消在途句会清空重播来源：再发一句、播放中取消，然后重播不出声
        q.send_phrase(&h.h, "a").unwrap();
        h.wait_phase(Phase::Outputting).await;
        h.h.send(Input::Cancel);
        h.settle().await;
        let after_cancel = h.sink.samples().len();
        q.replay_last(&h.h);
        h.settle().await;
        assert_eq!(h.sink.samples().len(), after_cancel, "取消后无可重播内容");
    }

    #[tokio::test(start_paused = true)]
    async fn replay_last_without_history_is_silent_noop() {
        let (mut h, q) = mk(vec![], |_| {});
        q.replay_last(&h.h);
        h.settle().await;
        assert!(h.sink.samples().is_empty());
        assert!(!h.saw(|n| matches!(n, Notice::Banner(ErrorCode::TtsFail))));
        assert!(!h.saw(|n| matches!(n, Notice::Ui(UiEvent::Replayed { .. }))));
    }
}
