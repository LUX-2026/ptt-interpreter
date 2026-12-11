//! 旁听 actor 与 `AppState` 的粘合：回灌（状态机事件）与事件出口（带信封的 IPC 事件）。
//!
//! 两个适配器都只持 `AppState`（克隆共享同一份状态）与一个“发送”闭包：生产里闭包做 Tauri 广播（`lib.rs`），测试里闭包收集事件，
//! 因此 e2e 可以不起 Tauri 就驱动真实 actor。

use std::sync::Arc;

use ptt_core::{Chain, Event};

use super::ports::{
    BacklogEvent, LangHintEvent, ListenFeedback, ListenHealthEvent, ListenSink, SubtitleDraft,
    SubtitleFinal, SubtitlePatch,
};
use crate::ipc::{AppState, Applied, Outbound};
use crate::ipc_events as ev;

/// 发送一次状态机分发的结果（事件广播 + 托盘刷新）。
pub type ApplySend = Arc<dyn Fn(&Applied) + Send + Sync>;
/// 发送单个事件。
pub type OutSend = Arc<dyn Fn(&Outbound) + Send + Sync>;

/// 回灌：actor 的事件 → `AppState::dispatch(Chain::Listen, ev)`（状态机 + 相位事件 + 动作再下发给 actor）。
pub struct AppFeedback {
    pub state: AppState,
    pub send: ApplySend,
}

impl ListenFeedback for AppFeedback {
    fn dispatch(&self, e: Event) -> bool {
        let applied = self.state.dispatch(Chain::Listen, e);
        (self.send)(&applied);
        applied.handled
    }
}

/// 事件出口：actor 的字幕等消息 → 带 seq/gen 信封的 IPC 事件。
pub struct AppSink {
    pub state: AppState,
    pub send: OutSend,
}

impl AppSink {
    fn out(&self, f: impl FnOnce(ev::Env) -> ev::UiOut) {
        (self.send)(&self.state.ui_out(Chain::Listen, f));
    }
}

impl ListenSink for AppSink {
    fn subtitle_draft(&self, e: SubtitleDraft) {
        self.out(|env| ev::draft_event(env, e));
    }
    fn subtitle_final(&self, e: SubtitleFinal) {
        // WB-1：本次运行有定稿字幕内容（退出 / 关运行告知的事实源）。
        self.state.mark_subtitle_seen();
        self.out(|env| ev::final_event(env, e));
    }
    fn subtitle_patch(&self, e: SubtitlePatch) {
        self.out(|env| ev::patch_event(env, e));
    }
    fn backlog_level(&self, e: BacklogEvent) {
        self.out(|env| ev::backlog_event(env, e));
    }
    fn lang_hint(&self, e: LangHintEvent) {
        self.out(|env| ev::lang_hint_event(env, e));
    }
    fn listen_health(&self, e: ListenHealthEvent) {
        // 先写 `tray_state.health` 与翻译健康（变化时服务会触发 `tray_state` 发布），再发 `listen_health` 事件。
        self.state.services().quick.set_health(e.kind);
        self.state
            .services()
            .quick
            .set_translate_health(e.tr_fail_streak, e.translate_broken);
        self.out(|env| ev::listen_health_event(env, e));
    }
    fn room_leg(&self, snap: Option<crate::quick::RoomLegSnap>) {
        // `both` 房间腿运行时事实：写 `tray_state.room_leg`（变化时触发发布），听源行据此显示「只听电脑声音」。
        self.state.services().quick.set_room_leg(snap);
    }
    fn listen_status(&self, snap: Option<crate::quick::ListenStatusSnap>) {
        // #153：权限 / 来源腿 / 帧事实写进 `tray_state`（权限缺失时同一条横幅走既有 `TrayState.banner`）。
        self.state.services().quick.set_listen_status(snap);
    }
    fn tts_skipped(&self, utt_id: u64, reason: &'static str) {
        self.out(|env| ev::tts_skipped_event(env, utt_id, reason));
    }
    fn subtitle_unread(&self, e: crate::listen::ports::UnreadEvent) {
        self.out(|env| ev::subtitle_unread_event(env, e));
    }
    fn playback_backlog(&self, depth: usize, rate: f32, skipped_utt_ids: Vec<u64>) {
        self.out(|env| ev::playback_backlog_event(env, depth, rate, skipped_utt_ids));
    }
    fn diar_degraded(&self, reason: &'static str) {
        // 只提示、不改设置：`perf_warning{kind:"diar_degraded"}` + 白话 hint（前端字幕窗显示一行）。
        let hint = match reason {
            "extractor_unavailable" => {
                "说话人区分用不了（缺少说话人模型），现在只能分“我/对方”，请到设置→模型检查"
            }
            _ => "说话人区分出了点问题，已降级为只分“我/对方”；字幕和翻译不受影响",
        };
        let out = self.state.global_out(|env| {
            ev::UiOut::PerfWarning(ev::PerfWarningEvent::new(
                env,
                ev::PerfWarningData {
                    kind: "diar_degraded".into(),
                    value: None,
                    threshold: None,
                    hint: Some(hint.into()),
                },
            ))
        });
        (self.send)(&out);
    }
    fn aec_degraded(&self) {
        // AC-02：VPIO 起不来，房间麦采集本次失败；提示一次，不自动退回不消回声的采集。
        let hint =
            "回声消除没能启用，本次房间麦采集已停止；请关掉「房间麦克风回声消除」或下次启动再试";
        let out = self.state.global_out(|env| {
            ev::UiOut::PerfWarning(ev::PerfWarningEvent::new(
                env,
                ev::PerfWarningData {
                    kind: "aec_degraded".into(),
                    value: None,
                    threshold: None,
                    hint: Some(hint.into()),
                },
            ))
        });
        (self.send)(&out);
    }
    fn asr_backlog(&self, depth: u32) {
        // 只报不挡（ORD-4）：识别积压自动落盘补识别，字幕和翻译不丢；本票不做界面。
        let out = self.state.global_out(|env| {
            ev::UiOut::PerfWarning(ev::PerfWarningEvent::new(
                env,
                ev::PerfWarningData {
                    kind: "asr_backlog".into(),
                    value: Some(f64::from(depth)),
                    threshold: None,
                    hint: Some("识别积压，自动落盘补识别".into()),
                },
            ))
        });
        (self.send)(&out);
    }
    fn tap_caps(&self, c: ptt_platform::TapCaps) {
        // AC-01：探测完成即公布（成功与失败都发），设置页据此刷新裁剪开关；平台事实，走 global 链。
        let out = self.state.global_out(|env| ev::tap_caps_event(env, c));
        (self.send)(&out);
    }
    fn save_paused(&self, paused: bool) {
        // 经 `tray_state.banner` 对外（变化时服务会触发发布）；恢复时撤下。
        let banner = paused.then(|| {
            crate::quick_banner::storage_banner(crate::quick_banner::StorageNotice::SaveFailing)
        });
        self.state.services().quick.set_storage_banner(banner);
    }
}
