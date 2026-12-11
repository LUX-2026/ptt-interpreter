//! 常用语（T-0043；spec/state-machine.md「常用语」、spec/ipc.md `speak_phrase`）。
//!
//! 纯逻辑、无 IO、无时钟（毫秒由调用方传入）：
//! - **常用语库**：`QuickPhrases` 管理 `speak.phrases[]`（≤12 条）的增删改，以及“预翻译缓存”。
//!   命中缓存 → `Event::QuickPhraseSend`（跳过翻译与确认，延迟最低）；未命中/失败 → 退回 `Event::PhraseLive`（现翻、按配置确认），
//!   **绝不把原文当译文发出**。
//! - **缓存失效**：语言对/模型/`PROMPT_VERSION` 任一变化（`set_ctx`）整体清空并递增 epoch，在途结果迟到时按 epoch 丢弃；
//!   某条常用语的原文/语言被改，只让该条失效。翻译失败按 30s/2min/5min 退避，期间走现翻路径。
//!
//! 日志约束：Debug 输出只含字符数，不含常用语或译文。

use std::collections::HashMap;
use std::fmt;

use serde_json::{json, Value};

use crate::config::Config;
use crate::state::{Event, RiskReason};

/// 常用语条数上限（功能设计 §15）。
pub const MAX_PHRASES: usize = 12;
/// 热键 ⌃⌥1…⌃⌥6 对应的槽位数。
pub const HOTKEY_SLOTS: usize = 6;
/// 单条常用语字数上限（自拟初值：短句场景）。
pub const MAX_PHRASE_CHARS: usize = 200;
/// 常用语标签字数上限（自拟初值）。
pub const MAX_LABEL_CHARS: usize = 20;
/// 预翻译失败后的重试退避（毫秒），按失败次数取档，末档封顶（自拟初值）。
pub const PREWARM_BACKOFF_MS: [u64; 3] = [30_000, 120_000, 300_000];
/// 在途预翻译的丢失判定：超时仍无 `complete`（调用方 future 被 drop 等）就允许重新派发，槽位不会永久卡死。
pub const INFLIGHT_TIMEOUT_MS: u64 = 90_000;

/// 清洗：控制字符（含换行、制表）换成空格后去首尾空白；返回 None 表示清洗后为空。
fn sanitize(raw: &str) -> Option<String> {
    let s: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let s = s.trim();
    (!s.is_empty()).then(|| s.to_string())
}

/// 常用语（与 `speak.phrases[]` 条目同形）。
#[derive(Clone, PartialEq, Eq)]
pub struct Phrase {
    pub id: String,
    pub label: String,
    pub text: String,
    /// `auto` = 跟随 `lang.mine`。
    pub lang: String,
}

impl fmt::Debug for Phrase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Phrase")
            .field("id", &self.id)
            .field("text_chars", &self.text.chars().count())
            .field("lang", &self.lang)
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PhraseError {
    #[error("phrase text empty")]
    EmptyText,
    #[error("phrase text too long")]
    TextTooLong,
    #[error("phrase label too long")]
    LabelTooLong,
    #[error("too many phrases")]
    TooMany,
    #[error("duplicate phrase id")]
    DuplicateId,
    #[error("unknown phrase id")]
    UnknownId,
}

fn validate(label: &str, text: &str) -> Result<(String, String), PhraseError> {
    let text = sanitize(text).ok_or(PhraseError::EmptyText)?;
    if text.chars().count() > MAX_PHRASE_CHARS {
        return Err(PhraseError::TextTooLong);
    }
    let label = sanitize(label).unwrap_or_default();
    if label.chars().count() > MAX_LABEL_CHARS {
        return Err(PhraseError::LabelTooLong);
    }
    Ok((label, text))
}

/// 从配置读取 `speak.phrases`：宽容解析，跳过无效项（空文本/重复 id/超长），最多 `MAX_PHRASES` 条。
/// 缺 id 的条目补 `p<序号>`。
pub fn phrases_from_config(cfg: &Config) -> Vec<Phrase> {
    let Some(Value::Array(items)) = cfg.get("speak.phrases") else {
        return Vec::new();
    };
    let mut out: Vec<Phrase> = Vec::new();
    for (i, it) in items.iter().enumerate() {
        let s = |k: &str| it.get(k).and_then(Value::as_str).unwrap_or("");
        let Ok((label, text)) = validate(s("label"), s("text")) else {
            continue;
        };
        let id = if s("id").is_empty() {
            format!("p{}", i + 1)
        } else {
            s("id").to_string()
        };
        if out.iter().any(|p| p.id == id) {
            continue;
        }
        let lang = if s("lang").is_empty() {
            "auto"
        } else {
            s("lang")
        };
        out.push(Phrase {
            id,
            label,
            text,
            lang: lang.to_string(),
        });
        if out.len() == MAX_PHRASES {
            break;
        }
    }
    out
}

/// 序列化为 `speak.phrases` 的值（经通用 `set_config` 写回）。
pub fn phrases_to_value(phrases: &[Phrase]) -> Value {
    Value::Array(
        phrases
            .iter()
            .map(|p| json!({"id": p.id, "label": p.label, "text": p.text, "lang": p.lang}))
            .collect(),
    )
}

/// 预翻译缓存的“环境”：任何一项变化都使全部缓存失效。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheCtx {
    /// `lang.mine`
    pub src_lang: String,
    /// `lang.peer`
    pub dst_lang: String,
    /// 实际翻译所用模型标识（后端+模型名，不含密钥）。
    pub model: String,
    /// `ptt_translate::PROMPT_VERSION`（core 不依赖 translate，由 app 传入）。
    pub prompt_version: u32,
}

/// 缓存键中随单条常用语变化的部分：原文与生效的源语言。
#[derive(Clone, PartialEq, Eq)]
struct Fingerprint {
    text: String,
    lang: String,
}

#[derive(Clone)]
enum Slot {
    Ready {
        fp: Fingerprint,
        dst: String,
        risk: Option<RiskReason>,
    },
    InFlight {
        fp: Fingerprint,
        epoch: u64,
        attempts: u32,
        /// 发出任务的时刻；超过 [`INFLIGHT_TIMEOUT_MS`] 仍无回填视为丢失（future 被 drop），可重新派发。
        started_ms: u64,
    },
    Failed {
        fp: Fingerprint,
        attempts: u32,
        retry_at_ms: u64,
    },
}

impl Slot {
    fn fp(&self) -> &Fingerprint {
        match self {
            Slot::Ready { fp, .. } | Slot::InFlight { fp, .. } | Slot::Failed { fp, .. } => fp,
        }
    }
}

/// 界面角标用的缓存状态（事件 `phrase_cache`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheStatus {
    /// 还没翻译（或环境未就绪）。
    Missing,
    Pending,
    Ready,
    Failed,
}

/// 一个预翻译任务（交给 app 层的翻译器执行，结果经 `complete` 回填）。
#[derive(Clone, PartialEq, Eq)]
pub struct PrewarmJob {
    pub id: String,
    pub epoch: u64,
    pub text_src: String,
    pub src_lang: String,
    pub dst_lang: String,
}

impl fmt::Debug for PrewarmJob {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PrewarmJob")
            .field("id", &self.id)
            .field("epoch", &self.epoch)
            .field("text_chars", &self.text_src.chars().count())
            .finish()
    }
}

/// `complete` 的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Completion {
    Stored,
    /// 失败已记录，`retry_at_ms` 之前不再自动重试。
    Failed {
        retry_at_ms: u64,
    },
    /// 环境或原文已变化，结果丢弃。
    Stale,
}

/// 发送一条常用语的方案。
#[derive(Debug, Clone, PartialEq)]
pub enum SendPlan {
    /// 命中缓存：`Event::QuickPhraseSend`（跳过翻译与确认）。
    Direct(Event),
    /// 未命中/失败/过期：`Event::PhraseLive`（现翻，按配置确认）。
    Live(Event),
}

/// 常用语库 + 预翻译缓存。
#[derive(Default)]
pub struct QuickPhrases {
    phrases: Vec<Phrase>,
    ctx: Option<CacheCtx>,
    epoch: u64,
    slots: HashMap<String, Slot>,
    next_id: u64,
}

impl fmt::Debug for QuickPhrases {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QuickPhrases")
            .field("phrases", &self.phrases.len())
            .field("epoch", &self.epoch)
            .field("cached", &self.slots.len())
            .finish()
    }
}

impl QuickPhrases {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn phrases(&self) -> &[Phrase] {
        &self.phrases
    }

    pub fn get(&self, id: &str) -> Option<&Phrase> {
        self.phrases.iter().find(|p| p.id == id)
    }

    /// 热键 ⌃⌥1…⌃⌥6：`n` 从 1 起，对应库中前 6 条。
    pub fn by_hotkey(&self, n: usize) -> Option<&Phrase> {
        if n == 0 || n > HOTKEY_SLOTS {
            return None;
        }
        self.phrases.get(n - 1)
    }

    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// 整体替换（配置加载/导入）。校验失败时库不变。保留仍然有效的缓存。
    pub fn load(&mut self, phrases: Vec<Phrase>) -> Result<(), PhraseError> {
        if phrases.len() > MAX_PHRASES {
            return Err(PhraseError::TooMany);
        }
        let mut seen: Vec<&str> = Vec::new();
        for p in &phrases {
            validate(&p.label, &p.text)?;
            if seen.contains(&p.id.as_str()) || p.id.is_empty() {
                return Err(PhraseError::DuplicateId);
            }
            seen.push(&p.id);
        }
        self.next_id = phrases
            .iter()
            .filter_map(|p| p.id.strip_prefix('p')?.parse::<u64>().ok())
            .max()
            .unwrap_or(0)
            .max(self.next_id);
        self.phrases = phrases;
        let ids: Vec<String> = self.phrases.iter().map(|p| p.id.clone()).collect();
        // 重新加载时在途任务的 future 可能已随旧配置被 drop：在途槽一律清掉，由 `next_jobs` 重新派发。
        self.slots
            .retain(|k, s| ids.contains(k) && !matches!(s, Slot::InFlight { .. }));
        Ok(())
    }

    /// 新增；返回生成的 id（`p<n>`，不复用已删除的号）。
    pub fn add(&mut self, label: &str, text: &str, lang: &str) -> Result<String, PhraseError> {
        if self.phrases.len() >= MAX_PHRASES {
            return Err(PhraseError::TooMany);
        }
        let (label, text) = validate(label, text)?;
        let id = loop {
            self.next_id += 1;
            let id = format!("p{}", self.next_id);
            if self.get(&id).is_none() {
                break id;
            }
        };
        self.phrases.push(Phrase {
            id: id.clone(),
            label,
            text,
            lang: if lang.is_empty() { "auto" } else { lang }.to_string(),
        });
        Ok(id)
    }

    /// 修改：原文或语言变了，该条缓存立即失效（其余不动）。
    pub fn update(
        &mut self,
        id: &str,
        label: &str,
        text: &str,
        lang: &str,
    ) -> Result<(), PhraseError> {
        let (label, text) = validate(label, text)?;
        let lang = if lang.is_empty() { "auto" } else { lang }.to_string();
        let p = self
            .phrases
            .iter_mut()
            .find(|p| p.id == id)
            .ok_or(PhraseError::UnknownId)?;
        let changed = p.text != text || p.lang != lang;
        p.label = label;
        p.text = text;
        p.lang = lang;
        if changed {
            self.slots.remove(id);
        }
        Ok(())
    }

    pub fn remove(&mut self, id: &str) -> Result<(), PhraseError> {
        let before = self.phrases.len();
        self.phrases.retain(|p| p.id != id);
        if self.phrases.len() == before {
            return Err(PhraseError::UnknownId);
        }
        self.slots.remove(id);
        Ok(())
    }

    /// 设置缓存环境。语言对/模型/PROMPT_VERSION 任一变化 → 清空全部缓存、epoch+1，返回 true。
    pub fn set_ctx(&mut self, ctx: CacheCtx) -> bool {
        if self.ctx.as_ref() == Some(&ctx) {
            return false;
        }
        self.ctx = Some(ctx);
        self.epoch += 1;
        self.slots.clear();
        true
    }

    /// 环境不可用（如翻译后端被移除）：清空缓存，之后常用语一律走现翻路径。
    pub fn clear_ctx(&mut self) {
        if self.ctx.take().is_some() {
            self.epoch += 1;
            self.slots.clear();
        }
    }

    fn fingerprint(&self, p: &Phrase) -> Option<Fingerprint> {
        let ctx = self.ctx.as_ref()?;
        let lang = if p.lang == "auto" {
            ctx.src_lang.clone()
        } else {
            p.lang.clone()
        };
        Some(Fingerprint {
            text: p.text.clone(),
            lang,
        })
    }

    pub fn status(&self, id: &str) -> CacheStatus {
        let Some(p) = self.get(id) else {
            return CacheStatus::Missing;
        };
        let (Some(fp), Some(slot)) = (self.fingerprint(p), self.slots.get(id)) else {
            return CacheStatus::Missing;
        };
        if *slot.fp() != fp {
            return CacheStatus::Missing;
        }
        match slot {
            Slot::Ready { .. } => CacheStatus::Ready,
            Slot::InFlight { .. } => CacheStatus::Pending,
            Slot::Failed { .. } => CacheStatus::Failed,
        }
    }

    /// 取出需要（重新）预翻译的任务并标记为在途；`max` 限制本次个数（翻译并发）。
    /// 需要翻译：无缓存 / 原文或语言已变 / 失败且已过退避。环境未设置时返回空。
    pub fn next_jobs(&mut self, now_ms: u64, max: usize) -> Vec<PrewarmJob> {
        let Some(ctx) = self.ctx.clone() else {
            return Vec::new();
        };
        let mut jobs = Vec::new();
        let phrases = self.phrases.clone();
        for p in &phrases {
            if jobs.len() >= max {
                break;
            }
            let Some(fp) = self.fingerprint(p) else {
                continue;
            };
            let attempts = match self.slots.get(&p.id) {
                Some(s) if *s.fp() == fp => match s {
                    Slot::Ready { .. } => continue,
                    Slot::InFlight {
                        attempts,
                        started_ms,
                        ..
                    } => {
                        if now_ms.saturating_sub(*started_ms) < INFLIGHT_TIMEOUT_MS {
                            continue;
                        }
                        *attempts
                    }
                    Slot::Failed {
                        attempts,
                        retry_at_ms,
                        ..
                    } => {
                        if now_ms < *retry_at_ms {
                            continue;
                        }
                        *attempts
                    }
                },
                _ => 0,
            };
            self.slots.insert(
                p.id.clone(),
                Slot::InFlight {
                    fp: fp.clone(),
                    epoch: self.epoch,
                    attempts,
                    started_ms: now_ms,
                },
            );
            jobs.push(PrewarmJob {
                id: p.id.clone(),
                epoch: self.epoch,
                text_src: p.text.clone(),
                src_lang: fp.lang,
                dst_lang: ctx.dst_lang.clone(),
            });
        }
        jobs
    }

    /// 回填预翻译结果。`Ok((译文, 数字风险))`：译文须已经过清洗与数字一致性检查（app 层负责）。
    pub fn complete(
        &mut self,
        job: &PrewarmJob,
        res: Result<(String, Option<RiskReason>), ()>,
        now_ms: u64,
    ) -> Completion {
        let current_lang = self
            .get(&job.id)
            .and_then(|p| self.fingerprint(p))
            .map(|f| f.lang);
        let current = job.epoch == self.epoch
            && self.get(&job.id).is_some_and(|p| p.text == job.text_src)
            && current_lang.as_deref() == Some(job.src_lang.as_str());
        let Some(Slot::InFlight {
            fp,
            attempts,
            epoch,
            ..
        }) = self.slots.get(&job.id).cloned()
        else {
            return Completion::Stale;
        };
        // 源语言也要对得上：改了常用语的语言后，旧语言的迟到结果不能回填成新语言的缓存。
        if !current || epoch != job.epoch || fp.text != job.text_src || fp.lang != job.src_lang {
            return Completion::Stale;
        }
        match res {
            Ok((dst, risk)) if !dst.trim().is_empty() => {
                self.slots
                    .insert(job.id.clone(), Slot::Ready { fp, dst, risk });
                Completion::Stored
            }
            _ => {
                let attempts = attempts.saturating_add(1);
                let idx = usize::try_from(attempts - 1)
                    .unwrap_or(usize::MAX)
                    .min(PREWARM_BACKOFF_MS.len() - 1);
                let retry_at_ms = now_ms.saturating_add(PREWARM_BACKOFF_MS[idx]);
                self.slots.insert(
                    job.id.clone(),
                    Slot::Failed {
                        fp,
                        attempts,
                        retry_at_ms,
                    },
                );
                Completion::Failed { retry_at_ms }
            }
        }
    }

    /// 发送一条常用语：命中缓存 → 直发；否则现翻（按配置确认）。
    pub fn resolve_send(&self, id: &str) -> Result<SendPlan, PhraseError> {
        let p = self.get(id).ok_or(PhraseError::UnknownId)?;
        if let (Some(fp), Some(Slot::Ready { fp: sfp, dst, risk })) =
            (self.fingerprint(p), self.slots.get(id))
        {
            if *sfp == fp {
                return Ok(SendPlan::Direct(Event::QuickPhraseSend {
                    text_src: p.text.clone(),
                    text_dst: dst.clone(),
                    risk: *risk,
                }));
            }
        }
        Ok(SendPlan::Live(Event::PhraseLive {
            text_src: p.text.clone(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> CacheCtx {
        CacheCtx {
            src_lang: "zh".into(),
            dst_lang: "en".into(),
            model: "deepseek/chat".into(),
            prompt_version: 1,
        }
    }

    fn book() -> (QuickPhrases, String) {
        let mut q = QuickPhrases::new();
        let id = q.add("稍等", "请稍等一下", "auto").unwrap();
        q.set_ctx(ctx());
        (q, id)
    }

    fn warm(q: &mut QuickPhrases, now: u64) -> Vec<PrewarmJob> {
        let jobs = q.next_jobs(now, 8);
        for j in &jobs {
            assert_eq!(
                q.complete(j, Ok(("One moment please.".into(), None)), now),
                Completion::Stored
            );
        }
        jobs
    }

    #[test]
    fn quick_phrase_crud_validates_and_limits() {
        let mut q = QuickPhrases::new();
        assert_eq!(q.add("", "  ", "auto"), Err(PhraseError::EmptyText));
        assert_eq!(
            q.add("", &"a".repeat(MAX_PHRASE_CHARS + 1), "auto"),
            Err(PhraseError::TextTooLong)
        );
        assert_eq!(
            q.add(&"a".repeat(MAX_LABEL_CHARS + 1), "x", "auto"),
            Err(PhraseError::LabelTooLong)
        );
        for i in 0..MAX_PHRASES {
            q.add("", &format!("句子{i}"), "auto").unwrap();
        }
        assert_eq!(q.add("", "多一条", "auto"), Err(PhraseError::TooMany));
        let first = q.phrases()[0].id.clone();
        q.remove(&first).unwrap();
        assert_eq!(q.remove(&first), Err(PhraseError::UnknownId));
        // 删除后新增不复用旧 id
        let new_id = q.add("", "补一条", "auto").unwrap();
        assert_ne!(new_id, first);
        assert_eq!(
            q.update("nope", "", "x", "auto"),
            Err(PhraseError::UnknownId)
        );
        assert_eq!(q.by_hotkey(0), None);
        assert!(q.by_hotkey(1).is_some());
        assert_eq!(q.by_hotkey(7), None);
    }

    #[test]
    fn quick_phrase_load_rejects_duplicates_and_keeps_old_on_error() {
        let (mut q, id) = book();
        let dup = vec![
            Phrase {
                id: "a".into(),
                label: String::new(),
                text: "x".into(),
                lang: "auto".into(),
            };
            2
        ];
        assert_eq!(q.load(dup), Err(PhraseError::DuplicateId));
        assert_eq!(q.phrases().len(), 1);
        assert_eq!(q.phrases()[0].id, id);
    }

    #[test]
    fn quick_phrase_cache_hit_skips_translation_and_confirm() {
        let (mut q, id) = book();
        assert_eq!(q.status(&id), CacheStatus::Missing);
        let jobs = q.next_jobs(0, 8);
        assert_eq!(jobs.len(), 1);
        assert_eq!(q.status(&id), CacheStatus::Pending);
        // 在途不重复下发
        assert!(q.next_jobs(0, 8).is_empty());
        assert_eq!(
            q.complete(&jobs[0], Ok(("One moment please.".into(), None)), 0),
            Completion::Stored
        );
        assert_eq!(q.status(&id), CacheStatus::Ready);
        match q.resolve_send(&id).unwrap() {
            SendPlan::Direct(Event::QuickPhraseSend {
                text_src,
                text_dst,
                risk,
            }) => {
                assert_eq!(text_src, "请稍等一下");
                assert_eq!(text_dst, "One moment please.");
                assert_eq!(risk, None);
            }
            other => panic!("expected direct, got {other:?}"),
        }
        assert!(q.next_jobs(1, 8).is_empty(), "已缓存不重复翻译");
    }

    #[test]
    fn quick_phrase_miss_falls_back_to_live_translation_never_raw_text() {
        let (q, id) = book();
        assert_eq!(
            q.resolve_send(&id).unwrap(),
            SendPlan::Live(Event::PhraseLive {
                text_src: "请稍等一下".into()
            })
        );
        assert_eq!(q.resolve_send("nope"), Err(PhraseError::UnknownId));
        // 环境未设置同样走现翻
        let mut q2 = QuickPhrases::new();
        let id2 = q2.add("", "你好", "auto").unwrap();
        assert!(matches!(q2.resolve_send(&id2).unwrap(), SendPlan::Live(_)));
        assert!(q2.next_jobs(0, 8).is_empty());
    }

    #[test]
    fn quick_phrase_cache_invalidates_on_lang_model_or_prompt_version_change() {
        for change in [
            |c: &mut CacheCtx| c.dst_lang = "ja".into(),
            |c: &mut CacheCtx| c.src_lang = "en".into(),
            |c: &mut CacheCtx| c.model = "other/model".into(),
            |c: &mut CacheCtx| c.prompt_version = 2,
        ] {
            let (mut q, id) = book();
            warm(&mut q, 0);
            assert_eq!(q.status(&id), CacheStatus::Ready);
            let epoch = q.epoch();
            let mut c = ctx();
            change(&mut c);
            assert!(q.set_ctx(c));
            assert_eq!(q.epoch(), epoch + 1);
            assert_eq!(q.status(&id), CacheStatus::Missing);
            assert!(matches!(q.resolve_send(&id).unwrap(), SendPlan::Live(_)));
        }
        // 环境不变不失效
        let (mut q, id) = book();
        warm(&mut q, 0);
        assert!(!q.set_ctx(ctx()));
        assert_eq!(q.status(&id), CacheStatus::Ready);
    }

    #[test]
    fn quick_phrase_late_result_after_ctx_or_text_change_is_dropped() {
        let (mut q, id) = book();
        let job = q.next_jobs(0, 8).remove(0);
        let mut c = ctx();
        c.model = "new".into();
        q.set_ctx(c);
        assert_eq!(
            q.complete(&job, Ok(("old model".into(), None)), 1),
            Completion::Stale
        );
        assert_eq!(q.status(&id), CacheStatus::Missing);

        let job2 = q.next_jobs(2, 8).remove(0);
        q.update(&id, "", "请稍等三分钟", "auto").unwrap();
        assert_eq!(
            q.complete(&job2, Ok(("old text".into(), None)), 3),
            Completion::Stale
        );
        assert_eq!(q.status(&id), CacheStatus::Missing);
    }

    #[test]
    fn quick_phrase_late_result_with_old_src_lang_is_dropped() {
        let mut q = QuickPhrases::new();
        let id = q.add("x", "请稍等一下", "zh").unwrap();
        q.set_ctx(ctx());
        let old = q.next_jobs(0, 8).remove(0);
        assert_eq!(old.src_lang, "zh");
        q.update(&id, "x", "请稍等一下", "ja").unwrap();
        let new = q.next_jobs(1, 8).remove(0);
        assert_eq!(new.src_lang, "ja");
        assert_eq!(
            q.complete(&old, Ok(("old lang".into(), None)), 2),
            Completion::Stale
        );
        assert_eq!(q.status(&id), CacheStatus::Pending);
        assert_eq!(
            q.complete(&new, Ok(("new lang".into(), None)), 3),
            Completion::Stored
        );
        assert_eq!(q.status(&id), CacheStatus::Ready);
    }

    #[test]
    fn quick_phrase_inflight_lost_future_times_out_and_load_resets_it() {
        let (mut q, id) = book();
        assert_eq!(q.next_jobs(0, 8).len(), 1);
        // future 被 drop：永远没有 complete。超时前不重复派发，超时后重新派发。
        assert!(q.next_jobs(INFLIGHT_TIMEOUT_MS - 1, 8).is_empty());
        assert_eq!(q.status(&id), CacheStatus::Pending);
        let again = q.next_jobs(INFLIGHT_TIMEOUT_MS, 8);
        assert_eq!(again.len(), 1);
        assert_eq!(
            q.complete(
                &again[0],
                Ok(("One moment.".into(), None)),
                INFLIGHT_TIMEOUT_MS + 1
            ),
            Completion::Stored
        );
        // load 重置在途槽：配置重载后立即可重新派发。
        let (mut q, _) = book();
        assert_eq!(q.next_jobs(0, 8).len(), 1);
        let phrases = q.phrases().to_vec();
        q.load(phrases).unwrap();
        assert_eq!(q.next_jobs(1, 8).len(), 1);
    }

    #[test]
    fn quick_phrase_edit_invalidates_only_that_entry() {
        let (mut q, a) = book();
        let b = q.add("", "我马上回来", "auto").unwrap();
        warm(&mut q, 0);
        q.update(&a, "稍等", "请等我五分钟", "auto").unwrap();
        assert_eq!(q.status(&a), CacheStatus::Missing);
        assert_eq!(q.status(&b), CacheStatus::Ready);
        // 只改标签不失效
        q.update(&b, "回来", "我马上回来", "auto").unwrap();
        assert_eq!(q.status(&b), CacheStatus::Ready);
        // 改语言也失效
        q.update(&b, "回来", "我马上回来", "en").unwrap();
        assert_eq!(q.status(&b), CacheStatus::Missing);
    }

    #[test]
    fn quick_phrase_failure_backs_off_then_retries_and_never_sends_raw() {
        let (mut q, id) = book();
        let mut now = 1_000;
        for (n, expect) in PREWARM_BACKOFF_MS.iter().enumerate() {
            let j = q.next_jobs(now, 8).remove(0);
            let Completion::Failed { retry_at_ms } = q.complete(&j, Err(()), now) else {
                panic!("expected failed");
            };
            assert_eq!(retry_at_ms, now + expect, "第 {} 次失败的退避", n + 1);
            assert_eq!(q.status(&id), CacheStatus::Failed);
            assert!(matches!(q.resolve_send(&id).unwrap(), SendPlan::Live(_)));
            assert!(q.next_jobs(retry_at_ms - 1, 8).is_empty(), "退避期内不重试");
            now = retry_at_ms;
        }
        // 第 4 次起封顶在末档
        let j = q.next_jobs(now, 8).remove(0);
        assert_eq!(
            q.complete(&j, Err(()), now),
            Completion::Failed {
                retry_at_ms: now + PREWARM_BACKOFF_MS[2]
            }
        );
        // 空译文也算失败
        let (mut q, id) = book();
        let j = q.next_jobs(0, 8).remove(0);
        assert!(matches!(
            q.complete(&j, Ok(("  ".into(), None)), 0),
            Completion::Failed { .. }
        ));
        assert_eq!(q.status(&id), CacheStatus::Failed);
    }

    #[test]
    fn quick_phrase_number_risk_is_carried_to_the_event() {
        let (mut q, id) = book();
        let j = q.next_jobs(0, 8).remove(0);
        q.complete(
            &j,
            Ok(("Five minutes.".into(), Some(RiskReason::Number))),
            0,
        );
        match q.resolve_send(&id).unwrap() {
            SendPlan::Direct(Event::QuickPhraseSend { risk, .. }) => {
                assert_eq!(risk, Some(RiskReason::Number));
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn quick_phrase_next_jobs_respects_max_and_explicit_lang() {
        let mut q = QuickPhrases::new();
        for i in 0..4 {
            q.add("", &format!("句子{i}"), if i == 0 { "en" } else { "auto" })
                .unwrap();
        }
        q.set_ctx(ctx());
        let jobs = q.next_jobs(0, 2);
        assert_eq!(jobs.len(), 2);
        assert_eq!(jobs[0].src_lang, "en", "显式语言优先于 lang.mine");
        assert_eq!(jobs[1].src_lang, "zh");
        assert_eq!(jobs[0].dst_lang, "en");
        assert_eq!(q.next_jobs(0, 8).len(), 2);
    }

    #[test]
    fn quick_phrase_config_roundtrip_and_diagnostics_drop_phrases() {
        let mut cfg = Config::default();
        let v = json!([
            {"id": "a", "label": "稍等", "text": "请稍等", "lang": "auto"},
            {"id": "a", "label": "重复", "text": "x", "lang": "auto"},
            {"id": "", "label": "", "text": "  ", "lang": "auto"},
            {"label": "无 id", "text": "我马上回来"}
        ]);
        let mut root = cfg.as_value().clone();
        root["speak"]["phrases"] = v;
        cfg = Config::from_value(root).unwrap();
        let ps = phrases_from_config(&cfg);
        assert_eq!(ps.len(), 2, "重复 id 与空文本被跳过");
        assert_eq!(ps[1].id, "p4");
        assert_eq!(ps[1].lang, "auto");
        let back = phrases_to_value(&ps);
        assert_eq!(back[0]["text"], "请稍等");
        // 常用语属用户自由文本：诊断包里的配置必须整棵丢弃
        let red = crate::diagnostics::redact_config(cfg.as_value());
        assert!(red["speak"].get("phrases").is_none());
    }

    #[test]
    fn quick_phrase_debug_never_prints_text() {
        let (mut q, _) = book();
        let job = q.next_jobs(0, 1).remove(0);
        let s = format!("{q:?} {:?} {:?}", q.phrases()[0], job);
        assert!(!s.contains("请稍等"), "Debug 不得含常用语文本: {s}");
    }
}
