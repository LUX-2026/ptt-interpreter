//! 发言链路暴露给 IPC 的命令（普通函数，**不含 Tauri 类型**）。
//!
//! 注册点归协调者（`ipc.rs`/`lib.rs`）：每个 `#[tauri::command]` 薄转发到这里，对应 spec/ipc.md 的命令名：
//!
//! | IPC 命令 | 函数 | 说明 |
//! |---|---|---|
//! | `speak_press` / `speak_release` | [`speak_press`] / [`speak_release`] | hold 模式的按下/松开 |
//! | `speak_toggle` | [`speak_toggle`] | toggle 模式按一次；live 模式开/关连续发言 |
//! | `speak_cancel` | [`speak_cancel`] | 任意阶段取消，不发声 |
//! | `stop_playback` | [`stop_playback`] | 停止正在播的译音 |
//! | `panic_stop` | [`panic_stop`] | 一键全停（协调者另外调 `PipelineHandle::panic_stop` 并发 `output_lock`） |
//! | `confirm_send{text,voice?,rate?}` / `confirm_discard` / `confirm_rerecord` / `retranslate{text}` | [`confirm_send`]（带覆盖用 [`confirm_send_with`]）/ [`confirm_discard`] / [`confirm_rerecord`] / [`retranslate`] | 确认面板按钮 |
//! | `confirm_backtranslate{text}` | [`backtranslate`] | 回译核对（异步，结果走 `confirm_backtranslation` 事件） |
//! | `speak_phrase{id}` | [`speak_phrase`] | 快捷短语：命中缓存直发，否则现翻 |
//! | `speak_undo` | [`speak_undo`] | 撤回窗口内撤回（= 取消本句） |
//! | `replay_last` | [`replay_last`] | 重发我说的上一句 |
//! | `speak_mute{muted}` | [`speak_mute`] | 发言静音（运行态，T-0048） |
//! | `tts_replay{utt_id}` | [`tts_replay`] | 补读/重播某句译音，见下 |
//! | `disclosure_answer{play}` | [`disclosure_answer`] | 回答克隆声预告语询问 |
//! | `voice_test_tone` | [`test_tone`] | 设备试音：只写耳机出口的一小段测试音 |
//!
//! `tts_replay` 的去向：沿用 spec 与 open-questions T-0043 的结论——**发言句重播走虚拟麦（对方会再听到）**，不另加“仅耳机”
//! 路径。发言缓存里没有该句时返回 [`ReplayOutcome::NotInSpeakChain`]，由协调者转给旁听链路
//! （`ptt_tts::playback::ReplayCache`：已读完的整句 PCM 重放 / 被略过句子重新合成，走耳机朗读）。
//!
//! 事件发送端（`phrase_cache`/`backlog_level`/`subtitle_patch`…）见 `events.rs` 的 `SpeakEvents`；
//! 实际 `emit` 在组合根里实现该 trait。

use ptt_core::quick_phrase::PhraseError;
use ptt_core::state::Trigger;
use ptt_core::{Chain, Lang, UtteranceId, VoiceKind};
use std::sync::Arc;

use super::quick_speak::Sent;
use super::runtime::SpeakRuntime;
use super::{Input, PreviewCtx, RetryCtx, SecretText, UttOverride};

pub fn speak_press(rt: &SpeakRuntime) {
    rt.handle.send(Input::HotkeyPressed {
        now_ms: rt.now_ms(),
    });
}

pub fn speak_release(rt: &SpeakRuntime) {
    rt.handle.send(Input::HotkeyReleased {
        now_ms: rt.now_ms(),
    });
}

/// toggle：按一次（开始/结束录音）；live：开/关连续发言；其它模式忽略。
pub fn speak_toggle(rt: &SpeakRuntime) {
    match rt.trigger() {
        Trigger::Toggle => {
            let now_ms = rt.now_ms();
            rt.handle.send(Input::HotkeyPressed { now_ms });
            rt.handle.send(Input::HotkeyReleased { now_ms });
        }
        Trigger::Live => rt.handle.send(Input::LiveToggle),
        Trigger::Hold | Trigger::Off => {}
    }
}

/// 关闭态一次性三选一面板的选择（票 11）：`Once` 只翻译这一句；`Always` 的 `speak.mode=hold`
/// 已由 IPC 侧写入，这里照常开始这一句；`Keep` 本会话不再弹。
pub fn off_prompt_choose(rt: &SpeakRuntime, choice: super::OffPromptChoice) {
    rt.handle.send(Input::OffPromptChoose(choice));
}

pub fn speak_cancel(rt: &SpeakRuntime) {
    rt.handle.send(Input::Cancel);
}

pub fn stop_playback(rt: &SpeakRuntime) {
    rt.handle.send(Input::StopPlayback);
}

/// 试听（`speak_preview{utt_id,text?}`）：快照由 IPC 侧同步取得并通过 `SpeakHandle::preview_ctx` 校验；
/// `text` 为前端当前编辑后的译文（N-1129），非空时用它合成而不是快照里的旧稿。
/// 异步出声，结果走 `playback{state:"start"/"end",utt_id}`，不占正式发送队列。
pub fn preview(rt: &SpeakRuntime, mut ctx: PreviewCtx, text: Option<String>) {
    if let Some(t) = text.map(|t| t.trim().to_string()).filter(|t| !t.is_empty()) {
        ctx.text = SecretText(t);
    }
    rt.handle.send(Input::Preview(ctx));
}

/// 声音列表试听（`voice_preview{lang,engine,voice?,text?}`）：用指定来源/音色合成一句内置示例，
/// 只写本机耳机（复用 `speak_preview` 的试听出口与「试听优先」暂停/续播），不写虚拟麦、不发往会议。
pub fn voice_preview(
    rt: &SpeakRuntime,
    lang: Lang,
    engine: String,
    voice: Option<String>,
    text: Option<String>,
) {
    let text = text
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| super::preview::sample_text(&lang.0).to_string());
    let ctx = PreviewCtx {
        utt_id: super::preview::VOICE_PREVIEW_UTT_ID,
        text: SecretText(text),
        // 显式来源时 `voice` 字段不参与合成（合成走 `source`）；仍填一个合法值。
        voice: VoiceKind::Fixed,
        speed: None,
        lang: Some(lang),
        source: Some(super::preview::PreviewSource { engine, voice }),
        chain: None,
    };
    rt.handle.send(Input::Preview(ctx));
}

/// 设备试音（`voice_test_tone`）：先作废在途试听并暂停旁听朗读，在当前「朗读输出设备」上放一段约 0.4 秒的温和测试音。
/// 只到耳机/系统输出，绝不写虚拟麦；返回时已播完、旁听朗读已恢复（失败由 IPC 侧给可操作的白话原因）。
pub async fn test_tone(rt: &SpeakRuntime) -> Result<(), super::ports::SpeakError> {
    // 等 actor 真正停掉在途试听、让旁听朗读让路后再写出口，避免两个任务同时写同一个耳机 sink；
    // actor 不在时最多等 200ms 就继续。
    let (ack_tx, mut ack_rx) = tokio::sync::mpsc::unbounded_channel();
    rt.handle.send(Input::ToneStart(ack_tx));
    let _ = tokio::time::timeout(std::time::Duration::from_millis(200), ack_rx.recv()).await;
    let result = super::preview::play_tone(
        rt.handle.preview_sink(),
        rt.handle.gate(),
        Arc::clone(&rt.clock),
    )
    .await;
    rt.handle.send(Input::ToneEnd);
    result
}

/// 字幕行内「听」（`subtitle_listen{utt_id, chain, text}`）：把这一句的译文**只合成到本机耳机**
/// （复用试听出口与回声门控），不重发、不写虚拟麦、不产生新字幕；点即合成，不落盘。
/// 目标语言按链路：listen → `lang.mine`（旁听译文的语言），speak → `lang.peer`（发言译文的语言）。
pub fn subtitle_listen(rt: &SpeakRuntime, utt_id: u64, chain: Chain, text: String) {
    let ctx = PreviewCtx {
        utt_id,
        text: SecretText(text),
        // 两条链路现在都用固定音色；`voice` 只决定路由，不改变语言槽。
        voice: VoiceKind::Fixed,
        speed: None,
        lang: None,
        source: None,
        chain: Some(chain),
    };
    rt.handle.send(Input::Preview(ctx));
}

/// 整句重发（`speak_retry{utt_id,src?,dst?}`）：失败句上下文由 IPC 侧同步取得并通过
/// `SpeakHandle::retry_ctx` 校验；非当前失败句必须由调用方返回 `rejected:speak_retry_state`。
pub fn retry_failed(rt: &SpeakRuntime, ctx: RetryCtx) {
    rt.handle.send(Input::RetryFailed(ctx));
}

/// 把用户编辑后的 `src`/`dst` 合并进失败快照（`speak_retry` 的编辑语义）：
/// - `src` 去空白后与快照不同 → 原文已改：采用新原文，**丢弃翻译**（重发时先重翻）；
/// - `src` 未改 → 采用传入的 `dst`（含用户改过的译文）；`dst` 为空 = 无译文（重走翻译）。
pub fn merge_edits(mut base: RetryCtx, src: Option<&str>, dst: Option<&str>) -> RetryCtx {
    let edited_src = src.map(str::trim).filter(|s| !s.is_empty());
    let src_changed = edited_src.is_some_and(|s| s != base.src.0);
    if let Some(s) = edited_src.filter(|_| src_changed) {
        base.src = SecretText(s.to_string());
    }
    if src_changed {
        base.dst = None;
    } else if let Some(d) = dst {
        let d = d.trim();
        base.dst = (!d.is_empty()).then(|| SecretText(d.to_string()));
    }
    base
}

/// 校验 `utt_id` 是当前失败句后合并编辑并返回重发上下文；非当前失败句返回 `None`
/// （调用方据此返回 `rejected:speak_retry_state`）。
pub fn retry_edited(
    rt: &SpeakRuntime,
    utt_id: u64,
    src: Option<&str>,
    dst: Option<&str>,
) -> Option<RetryCtx> {
    Some(merge_edits(rt.handle.retry_ctx(utt_id)?, src, dst))
}

pub fn panic_stop(rt: &SpeakRuntime) {
    rt.handle.send(Input::PanicStop);
}

/// 确认发送；`text_dst=Some` 为用户在面板里编辑后的译文。
pub fn confirm_send(rt: &SpeakRuntime, utt_id: Option<u64>, text_dst: Option<String>) {
    rt.handle.send(Input::Confirm {
        utt_id: utt_id.map(UtteranceId),
        text_dst,
    });
}

pub fn confirm_discard(rt: &SpeakRuntime, utt_id: Option<u64>) {
    rt.handle.send(Input::Discard {
        utt_id: utt_id.map(UtteranceId),
    });
}

/// 确认发送并带上本句音色/语速覆盖（先投递覆盖、再投递确认，同一信道保序）。
pub fn confirm_send_with(
    rt: &SpeakRuntime,
    utt_id: Option<u64>,
    text_dst: Option<String>,
    over: UttOverride,
) {
    rt.handle.send(Input::SetUttOverride(over));
    rt.handle.send(Input::Confirm {
        utt_id: utt_id.map(UtteranceId),
        text_dst,
    });
}

/// 回译核对：把（可能被编辑过的）译文译回我方语言，结果经 `confirm_backtranslation` 事件。
pub fn backtranslate(rt: &SpeakRuntime, utt_id: u64, text: String) {
    rt.handle.send(Input::Backtranslate {
        utt_id,
        text: SecretText(text),
    });
}

/// 确认窗“重录”：丢弃本句并回到待说话/再次取音。
pub fn confirm_rerecord(rt: &SpeakRuntime, utt_id: Option<u64>) {
    rt.handle.send(Input::Rerecord {
        utt_id: utt_id.map(UtteranceId),
    });
}

pub fn retranslate(rt: &SpeakRuntime, utt_id: Option<u64>, text_src: String) {
    rt.handle.send(Input::Retranslate {
        utt_id: utt_id.map(UtteranceId),
        text_src,
    });
}

pub fn speak_phrase(rt: &SpeakRuntime, id: &str) -> Result<Sent, PhraseError> {
    rt.quick.send_phrase(&rt.handle, id)
}

/// 撤回窗口内撤回：与 `speak_cancel` 同为取消本句（状态机在撤回窗口内把 Cancel 记为已撤回）。
pub fn speak_undo(rt: &SpeakRuntime) {
    rt.handle.send(Input::Cancel);
}

pub fn replay_last(rt: &SpeakRuntime) {
    rt.handle.send(Input::Replay);
}

/// 发言静音开关（运行态，T-0048）。`speak_mute` 命令与 `quick_run{cmd.speak.mute_toggle}` 共用。
pub fn speak_mute(rt: &SpeakRuntime, muted: bool) {
    rt.handle.send(Input::SpeakMute { muted });
}

/// 发言静音取反（`quick_run{cmd.speak.mute_toggle}`）：由 actor 按自己的权威值取反。
pub fn speak_mute_toggle(rt: &SpeakRuntime) {
    rt.handle.send(Input::SpeakMuteToggle);
}

/// `tts_replay` 的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplayOutcome {
    /// 发言缓存里有该句，已投递重播（走虚拟麦）。
    Replayed,
    /// 不是发言链路缓存里的句子（旁听句/已被淘汰/会话已结束清空）：协调者转旁听链路。
    NotInSpeakChain,
}

pub fn tts_replay(rt: &SpeakRuntime, utt_id: u64) -> ReplayOutcome {
    if rt.handle.can_replay(utt_id) {
        rt.handle.send(Input::ReplayUtt { utt_id });
        ReplayOutcome::Replayed
    } else {
        ReplayOutcome::NotInSpeakChain
    }
}

pub fn disclosure_answer(rt: &SpeakRuntime, play: bool) {
    rt.handle.send(Input::DisclosureAnswer { play });
}

/// 旁听侧把刚识别出的对方文本喂进来（外放串音比对，仅内存 5s 窗口）。
pub fn peer_text(rt: &SpeakRuntime, text: String) {
    rt.handle.send(Input::PeerText {
        text: SecretText(text),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(src: &str, dst: Option<&str>) -> RetryCtx {
        RetryCtx {
            utt_id: 7,
            src: SecretText(src.to_string()),
            dst: dst.map(|d| SecretText(d.to_string())),
        }
    }

    #[test]
    fn merge_edits_uses_edited_dst_when_source_is_unchanged() {
        let merged = merge_edits(ctx("你好", Some("Hello")), Some("你好"), Some("Hi there"));
        assert_eq!(merged.src.0, "你好");
        assert_eq!(merged.dst.map(|d| d.0), Some("Hi there".to_string()));
    }

    #[test]
    fn merge_edits_drops_translation_when_source_changed() {
        let merged = merge_edits(
            ctx("你好", Some("Hello")),
            Some("  大家好  "),
            Some("stale translation"),
        );
        assert_eq!(merged.src.0, "大家好");
        assert!(
            merged.dst.is_none(),
            "原文改了，旧译文必须丢弃（重发时先重翻）"
        );
    }

    #[test]
    fn merge_edits_keeps_snapshot_when_no_edits_are_supplied() {
        let merged = merge_edits(ctx("你好", Some("Hello")), None, None);
        assert_eq!(merged.src.0, "你好");
        assert_eq!(merged.dst.map(|d| d.0), Some("Hello".to_string()));
    }

    #[test]
    fn merge_edits_empty_dst_means_retranslate() {
        let merged = merge_edits(ctx("你好", Some("Hello")), Some("你好"), Some("   "));
        assert!(merged.dst.is_none());
    }
}
