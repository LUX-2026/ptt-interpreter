//! 发言侧向 UI 的事件“发送端”：只定义载荷与发送 trait/回调，不依赖 Tauri。
//!
//! 事件名、字段以 spec/ipc.md 为准（`phrase_cache`、`backlog_level`、`subtitle_patch`、`tts_skipped`、`playback_backlog`）。
//! 实际 `emit` 由协调者/listen 侧在组合根里实现 [`SpeakEvents`]（把载荷转成 IPC 事件）；发言链路、快捷短语调度与
//! 积压/补译回填方只调用 trait，测试用 [`RecordingEvents`]。载荷都不含识别/翻译文本以外的敏感信息；
//! `subtitle_patch.text` 是字幕回填本来就要给前端的文本（spec），日志里不得打印它（`Debug` 只显示字数）。

use std::sync::Mutex;

use ptt_core::backlog::BacklogLevel;
use ptt_core::quick_phrase::CacheStatus;
use ptt_core::ErrorCode;

use super::Notice;

/// `perf_warning` 记录：(kind, value, threshold)。
pub type PerfWarningRow = (&'static str, Option<f64>, Option<f64>);

/// `phrase_cache.state` 取值（spec/ipc.md）。
pub const fn phrase_state_str(s: CacheStatus) -> &'static str {
    match s {
        CacheStatus::Missing => "missing",
        CacheStatus::Pending => "pending",
        CacheStatus::Ready => "ready",
        CacheStatus::Failed => "failed",
    }
}

/// `backlog_level` 载荷。
#[derive(Debug, Clone, PartialEq)]
pub struct BacklogLevelEvent {
    pub level: BacklogLevel,
    pub prev: BacklogLevel,
    /// 变化原因的短标签（如 `queue_deep` / `lag_sub` / `recovered`），不含文本。
    pub reason: &'static str,
    pub q_t: u32,
    pub q_s: u32,
    pub lag_sub_s: f32,
    pub lag_tts_s: f32,
}

impl BacklogLevelEvent {
    /// 档位的 IPC 字符串 `"L0".."L5"`。
    pub const fn level_str(l: BacklogLevel) -> &'static str {
        match l {
            BacklogLevel::L0 => "L0",
            BacklogLevel::L1 => "L1",
            BacklogLevel::L2 => "L2",
            BacklogLevel::L3 => "L3",
            BacklogLevel::L4 => "L4",
            BacklogLevel::L5 => "L5",
        }
    }
}

/// `subtitle_patch.field`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatchField {
    Raw,
    Translated,
}

impl PatchField {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Raw => "raw",
            Self::Translated => "translated",
        }
    }
}

/// `subtitle_patch` 载荷（status 恒为 `done`）。
#[derive(Clone, PartialEq)]
pub struct SubtitlePatchEvent {
    pub utt_id: u64,
    pub field: PatchField,
    pub text: String,
}

impl std::fmt::Debug for SubtitlePatchEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SubtitlePatchEvent")
            .field("utt_id", &self.utt_id)
            .field("field", &self.field)
            .field("text_chars", &self.text.chars().count())
            .finish()
    }
}

/// `tts_skipped.reason` / `playback_backlog` 来自 `ptt_tts::playback` 的事件，由旁听侧转发，这里只收口类型。
#[derive(Debug, Clone, PartialEq)]
pub struct PlaybackBacklogEvent {
    pub depth: usize,
    pub rate: f32,
    pub skipped_utt_ids: Vec<u64>,
}

/// 发送端。全部方法有空默认实现：不关心某类事件的装配可以只实现需要的。
pub trait SpeakEvents: Send + Sync {
    /// 快捷短语预翻译缓存状态变化（`phrase_cache{id,state}`）。
    fn phrase_cache(&self, _id: &str, _state: CacheStatus) {}
    /// 积压档位变化（`backlog_level`；升档持续 2s、降档持续 5s 的防抖由 `BacklogTracker` 做，调用方只在返回 `Some` 时发）。
    fn backlog_level(&self, _ev: &BacklogLevelEvent) {}
    /// 补识别/补译回填（`subtitle_patch`）。
    fn subtitle_patch(&self, _ev: &SubtitlePatchEvent) {}
    /// 朗读堆积/加速/跳句（`playback_backlog`）。
    fn playback_backlog(&self, _ev: &PlaybackBacklogEvent) {}
    /// 朗读被略过（`tts_skipped{utt_id, reason}`，reason 见 `SkipReason::ipc_reason`）。
    fn tts_skipped(&self, _utt_id: u64, _reason: &'static str) {}
    /// 需要弹给用户的错误（热键冲突、虚拟麦失败等）：只带错误码与固定标签，不带文本。
    fn error(&self, _code: ErrorCode, _detail: &'static str) {}
    /// 性能/资源提示（`perf_warning{kind,value,threshold?}`，只提示不改设置）。
    fn perf_warning(&self, _kind: &'static str, _value: Option<f64>, _threshold: Option<f64>) {}
    /// 某个热键没注册成功（`key` 为配置键名，如 `phrase_1`/`hold`）。缺省转成 `error(code, "hotkey")`。
    fn hotkey_failed(&self, _key: &str, code: ErrorCode) {
        self.error(code, "hotkey");
    }
    /// 发言 actor 的通知（`Notice`：阶段、确认请求、横幅、撤回窗口…）。由组合根转成 IPC 事件。
    fn notice(&self, _n: &Notice) {}
    /// 给用户一行白话反馈（走 `quick://toast`）。`key` = `quick.toast.<key>` 的后缀；`arg` 替换文案里的 `{key}` 占位（热键显示串）。
    fn toast(&self, _key: &'static str, _arg: Option<String>) {}
    /// 运行关着且 `hotkeys.auto_open_run=true` 时由发言 actor 调用：写 `run.enabled=true` 并广播
    /// `config://changed`（WC-16 / U-36）。返回 true = 已生效，actor 才继续执行这次触发。
    fn enable_run(&self) -> bool {
        false
    }
    /// 全停热键被按下。返回 true = 上层已接管（组合根走 `AppState::panic_stop`：同时停旁听、发 `output_lock`，
    /// 并经链路句柄给发言 actor 投 `PanicStop`）；false（缺省）= 由发言运行时自己给 actor 投 `PanicStop`。
    fn panic_requested(&self) -> bool {
        false
    }
}

/// 丢弃一切。
pub struct NoEvents;
impl SpeakEvents for NoEvents {}

/// 记录所有事件（测试）。
#[derive(Debug, Default)]
pub struct RecordingEvents {
    pub phrase: Mutex<Vec<(String, CacheStatus)>>,
    pub backlog: Mutex<Vec<BacklogLevelEvent>>,
    pub patches: Mutex<Vec<SubtitlePatchEvent>>,
    pub playback: Mutex<Vec<PlaybackBacklogEvent>>,
    pub skipped: Mutex<Vec<(u64, &'static str)>>,
    pub errors: Mutex<Vec<(ErrorCode, &'static str)>>,
    /// `perf_warning`：(kind, value, threshold)。
    pub perf_warnings: Mutex<Vec<PerfWarningRow>>,
    pub hotkey_failures: Mutex<Vec<(String, ErrorCode)>>,
    pub notices: Mutex<Vec<Notice>>,
    /// 用户可见的一行反馈（`quick.toast.<key>` 的 key 与热键显示串参数）。
    pub toasts: Mutex<Vec<(&'static str, Option<String>)>>,
    /// `enable_run` 被调用几次（热键自动开运行，票 10）。
    pub run_enables: Mutex<u32>,
}

fn push<T>(m: &Mutex<Vec<T>>, v: T) {
    m.lock().unwrap_or_else(|e| e.into_inner()).push(v);
}

impl SpeakEvents for RecordingEvents {
    fn phrase_cache(&self, id: &str, state: CacheStatus) {
        push(&self.phrase, (id.to_string(), state));
    }
    fn backlog_level(&self, ev: &BacklogLevelEvent) {
        push(&self.backlog, ev.clone());
    }
    fn subtitle_patch(&self, ev: &SubtitlePatchEvent) {
        push(&self.patches, ev.clone());
    }
    fn playback_backlog(&self, ev: &PlaybackBacklogEvent) {
        push(&self.playback, ev.clone());
    }
    fn tts_skipped(&self, utt_id: u64, reason: &'static str) {
        push(&self.skipped, (utt_id, reason));
    }
    fn error(&self, code: ErrorCode, detail: &'static str) {
        push(&self.errors, (code, detail));
    }
    fn perf_warning(&self, kind: &'static str, value: Option<f64>, threshold: Option<f64>) {
        push(&self.perf_warnings, (kind, value, threshold));
    }
    fn hotkey_failed(&self, key: &str, code: ErrorCode) {
        push(&self.hotkey_failures, (key.to_string(), code));
    }
    fn enable_run(&self) -> bool {
        *self.run_enables.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        true
    }
    fn notice(&self, n: &Notice) {
        push(&self.notices, n.clone());
    }
    fn toast(&self, key: &'static str, arg: Option<String>) {
        push(&self.toasts, (key, arg));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipc_strings_match_spec() {
        assert_eq!(phrase_state_str(CacheStatus::Missing), "missing");
        assert_eq!(phrase_state_str(CacheStatus::Pending), "pending");
        assert_eq!(phrase_state_str(CacheStatus::Ready), "ready");
        assert_eq!(phrase_state_str(CacheStatus::Failed), "failed");
        assert_eq!(BacklogLevelEvent::level_str(BacklogLevel::L5), "L5");
        assert_eq!(PatchField::Translated.as_str(), "translated");
    }

    #[test]
    fn patch_debug_hides_text() {
        let e = SubtitlePatchEvent {
            utt_id: 1,
            field: PatchField::Raw,
            text: "秘密内容".into(),
        };
        let d = format!("{e:?}");
        assert!(!d.contains("秘密") && d.contains("text_chars"));
    }
}
