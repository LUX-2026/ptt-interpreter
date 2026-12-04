//! N-1121：试听与整句重发（`speak_preview` / `speak_retry` / `speak_failed`）。
//!
//! 这里覆盖 actor 级真实装配：失败上下文快照、按句重发、试听失败只报错不自动重发。
//! 命令函数本身（`commands::preview` / `commands::retry_failed`）在 `runtime.rs` 的真实运行时用例里覆盖，
//! 破坏性自检（把命令改空实现）会使那两条用例变红。

use super::*;
use crate::speak::{PreviewCtx, SecretText};

#[tokio::test(start_paused = true)]
async fn speak_failed_translate_stage_keeps_src_and_retry_translates_again() {
    let net = || Step::err(TranslateError::new(TrKind::Net));
    let mut h = Harness::new(
        cfg(),
        vec![Ok("你好")],
        vec![net(), net(), Step::ok("Hello")],
        FakeSynth::new(24_000, 500),
    );
    h.speak(500);
    let failed = h
        .wait_for(|n| {
            matches!(
                n,
                Notice::Ui(UiEvent::SpeakFailed {
                    stage: "translate",
                    ..
                })
            )
        })
        .await;
    let utt = match failed {
        Notice::Ui(UiEvent::SpeakFailed { utt_id, .. }) => utt_id.0,
        _ => unreachable!(),
    };
    h.wait_phase(Phase::Idle).await;
    let ctx = h.h.retry_ctx(utt).expect("翻译终局失败应保留重发上下文");
    assert_eq!(ctx.src.0, "你好");
    assert!(ctx.dst.is_none(), "没有译文时重发要重翻，不是重念空句");
    h.h.send(Input::RetryFailed(ctx));
    // 重翻成功 → 回核对态（不是自动发送，也不是重新识别）
    h.wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    h.settle().await;
    assert_eq!(h.tr.calls(), 3, "重发只重翻一次，不重新识别");
    assert!(h.sink.samples().is_empty(), "核对前不得写虚拟麦");
    assert!(h.h.retry_ctx(utt).is_none(), "重发受理后上下文清掉");
}

#[tokio::test(start_paused = true)]
async fn preview_write_failure_reports_once_and_never_sends() {
    let mut h = harness(vec![Ok("你好")], vec![Step::ok("Hello")]);
    h.speak(500);
    let req = h
        .wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    let utt = match req {
        Notice::ConfirmRequest { utt_id, .. } => utt_id.0,
        _ => unreachable!(),
    };
    h.preview.set_fail(true);
    let ctx = h.h.preview_ctx(utt).expect("核对态应能试听");
    h.h.send(Input::Preview(ctx));
    // 票 80：试听写失败是设备/输出问题（E_DEVICE_LOST），不是合成本身失败（E_TTS_FAIL）。
    h.wait_for(is_banner(ErrorCode::DeviceLost)).await;
    assert!(
        !h.saw(is_banner(ErrorCode::TtsFail)),
        "输出失败不得冒充合成失败"
    );
    h.settle().await;
    // 只报一次错：不自动发送、不写虚拟麦、不重复合成
    assert_eq!(h.synth.calls(), 1);
    assert!(h.sink.samples().is_empty(), "试听失败绝不写虚拟麦");
    assert!(!h.saw(|n| matches!(n, Notice::Persist(_))));
    // 仍在核对态，用户可再试听或发送
    assert!(h.h.preview_ctx(utt).is_some());
}

// ───────────── 字幕行内「听」（subtitle_listen，2026-11-22）─────────────

/// 行内「听」：合成到本机耳机、绝不写虚拟麦；起播通知带着原句 id（旁听侧据此清「未念 ▶」）。
#[tokio::test(start_paused = true)]
async fn subtitle_listen_plays_to_headphone_never_vmic() {
    use ptt_core::{Chain, VoiceKind};

    let mut h = harness(vec![], vec![]);
    let ctx = PreviewCtx {
        utt_id: 7,
        text: SecretText("Hello".into()),
        voice: VoiceKind::Fixed,
        speed: None,
        lang: None,
        source: None,
        chain: Some(Chain::Listen),
    };
    h.h.send(Input::Preview(ctx));
    h.wait_for(|n| matches!(n, Notice::LocalListenStarted { utt_id } if utt_id.0 == 7))
        .await;
    h.settle().await;
    assert!(!h.preview.samples().is_empty(), "只写本机耳机");
    assert!(h.sink.samples().is_empty(), "行内「听」绝不写虚拟麦");
}

/// 行内「听」绝不重发、不落盘：只合成这一句、发出起播通知，不重新翻译、不提交持久化。
#[tokio::test(start_paused = true)]
async fn subtitle_listen_never_retranslates_or_persists() {
    use ptt_core::{Chain, VoiceKind};

    let mut h = harness(vec![], vec![]);
    h.h.send(Input::Preview(PreviewCtx {
        utt_id: 11,
        text: SecretText("Hello".into()),
        voice: VoiceKind::Fixed,
        speed: None,
        lang: None,
        source: None,
        chain: Some(Chain::Listen),
    }));
    h.wait_for(|n| matches!(n, Notice::LocalListenStarted { utt_id } if utt_id.0 == 11))
        .await;
    h.settle().await;
    assert_eq!(h.tr.calls(), 0, "行内「听」不得重新翻译/重发");
    assert_eq!(h.synth.calls(), 1, "只合成这一句，不重复合成");
    assert!(
        !h.saw(|n| matches!(n, Notice::Persist(_))),
        "行内「听」不落盘"
    );
    assert!(h.sink.samples().is_empty(), "绝不写虚拟麦");
}

/// 行内「听」失败：发句级失败事件（字幕窗就地提示），不弹全局横幅、不清该行文字。
#[tokio::test(start_paused = true)]
async fn subtitle_listen_failure_reports_sentence_not_banner() {
    use ptt_core::{Chain, VoiceKind};

    let mut h = harness(vec![], vec![]);
    h.preview.set_fail(true);
    h.h.send(Input::Preview(PreviewCtx {
        utt_id: 9,
        text: SecretText("Hello".into()),
        voice: VoiceKind::Fixed,
        speed: None,
        lang: None,
        source: None,
        chain: Some(Chain::Speak),
    }));
    h.wait_for(|n| matches!(n, Notice::LocalListenFailed { utt_id } if utt_id.0 == 9))
        .await;
    h.settle().await;
    assert!(
        !h.saw(is_banner(ErrorCode::TtsFail)),
        "行内失败不发全局横幅"
    );
    assert!(h.sink.samples().is_empty(), "失败也绝不写虚拟麦");
}

// ───────────── 声音列表试听（voice_preview，N-1155）─────────────
//
// 白盒断言：显式来源/音色原样透传到合成端口；固定样本先按试听语种归一化；
// 只写耳机出口、不写虚拟麦、不落会话记录、不产生新字幕。

#[tokio::test(start_paused = true)]
async fn voice_preview_normalizes_sample_and_passes_voice_to_headphone_only() {
    use crate::speak::preview::{sample_text, PreviewSource, VOICE_PREVIEW_UTT_ID};
    use ptt_core::{Lang, VoiceKind};

    let mut h = harness(vec![], vec![]);
    let raw = sample_text("zh");
    h.h.send(Input::Preview(PreviewCtx {
        utt_id: VOICE_PREVIEW_UTT_ID,
        text: SecretText(raw.to_string()),
        voice: VoiceKind::Fixed,
        speed: None,
        lang: Some(Lang::new("zh")),
        source: Some(PreviewSource {
            engine: "kokoro".into(),
            voice: Some("46".into()),
        }),
        chain: None,
    }));
    h.wait_for(|n| matches!(n, Notice::Ui(UiEvent::PreviewStarted { utt_id }) if utt_id.0 == VOICE_PREVIEW_UTT_ID))
        .await;
    h.settle().await;

    let calls = h.synth.explicit_calls();
    assert_eq!(calls.len(), 1, "一次试听只合成一次");
    let (source, voice, text) = &calls[0];
    assert_eq!(source, "kokoro", "显式来源原样透传");
    assert_eq!(voice.as_deref(), Some("46"), "音色 id 原样透传");
    assert_ne!(text, raw, "送合成前必须先做数字读法归一化");
    assert!(text.contains('三'), "数字按中文读法归一化：{text}");
    assert!(!text.contains('3'), "送合成前不应再有裸数字：{text}");
    assert!(
        text.contains("人工智能"),
        "英文缩写按中文读法展开（规范化生效）：{text}"
    );

    assert!(!h.preview.samples().is_empty(), "只写本机耳机/系统输出");
    assert!(h.sink.samples().is_empty(), "试听绝不写虚拟麦");
    assert!(
        !h.saw(|n| matches!(n, Notice::Persist(_) | Notice::PersistText { .. })),
        "试听不写会话记录"
    );
    assert!(
        !h.saw(|n| matches!(n, Notice::SpeakSrc { .. } | Notice::SpeakFinal { .. })),
        "试听不产生字幕"
    );
    assert_eq!(h.tr.calls(), 0, "试听不重新翻译");
}
