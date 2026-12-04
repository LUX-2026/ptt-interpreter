//! 组合根装配测试·降级：平台事件、固定音色链装配、翻译失败/超时、睡眠唤醒。夹具见 common/mod.rs。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
use common::*;

/// UX-8（2026-11-11）：旁听默认关；这些 e2e 用例沿用“显式开启旁听”的旧路径。
async fn rig(opts: Opts) -> Rig {
    let mut opts = opts;
    let mut patch = opts.patch.clone();
    if let Some(obj) = patch.as_object_mut() {
        let listen = obj.entry("listen").or_insert_with(|| serde_json::json!({}));
        if let Some(l) = listen.as_object_mut() {
            l.insert("enabled".into(), serde_json::json!(true));
        }
    }
    opts.patch = patch;
    common::rig(opts).await
}

use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use ptt_app::ipc::{Outbound, PhaseDto};
use ptt_app::ipc_events::UiOut;
use ptt_app::listen::fakes::{tone_stream, wait_until};
use ptt_app::speak::commands as cmds;
use ptt_app::speak::hotkeys::HK_HOLD;
use ptt_capability::Chip;
use ptt_core::{Lang, VoiceKind};
use ptt_platform::{NetworkKind, NetworkPath, PermKind};
use ptt_tts::engine::{EngineId, Selection};
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, ResponseTemplate};

// ───────────── ⑥ 平台事件 ─────────────

#[tokio::test]
async fn e2e_wiring_platform_events_reach_state_machines_router_and_ipc() {
    let r = rig(Opts::default()).await;
    r.root.state.session_start().unwrap();
    assert!(wait_until(5, || r.mock.capture.is_active()).await);
    // 断网：状态机 `NetworkPath` → `power_event{network, offline}`，路由器离线（云后端不发请求）
    r.mock.power.set_network(NetworkPath {
        online: false,
        kind: NetworkKind::Wifi,
    });
    assert!(
        r.wait(|o| matches!(o, Outbound::Ui(UiOut::Power(e)) if e.data.kind == "network" && e.data.value == "offline"))
            .await,
        "断网应变成 power_event"
    );
    r.mock.perms.revoke(PermKind::Microphone);
    assert!(
        r.wait(|o| matches!(o, Outbound::Ui(UiOut::PermChanged(e)) if e.data.kind == "microphone" && e.data.state == "denied"))
            .await,
        "权限撤销应变成 perm_changed"
    );
    // 睡眠/唤醒：状态机收到 SystemSleep/Wake（旁听暂停采集，唤醒后恢复）
    r.mock.power.sleep();
    assert!(
        r.wait(|o| matches!(o, Outbound::Ui(UiOut::Power(e)) if e.data.kind == "sleep"))
            .await
    );
    r.mock.power.wake();
    assert!(
        r.wait(|o| matches!(o, Outbound::Ui(UiOut::Power(e)) if e.data.kind == "wake"))
            .await
    );
    r.root.state.session_end();
    r.shutdown();
}

// ───────────── ⑥b 采集降级 → 自动重试 → 恢复（A-01：T-04 的真实装配路径） ─────────────
//
// 能真失败：旧实现收到第一条 `Snapshot` 就 `stop_capture(); want_capture=false` —— 平台 worker 随之结束，
// 慢轮询永远不会发生；恢复侧没有事件，健康锁死在 `capture_failed`。这里走真实 `compose()` + mock 平台：
// 注入 Snapshot 后断言采集仍在跑、健康显示“自动重试中”、不弹终态 `E_DEVICE_LOST`；再注入 Recovered 断言自动恢复。

#[tokio::test]
async fn e2e_wiring_capture_degrade_keeps_retrying_then_recovers_without_user_action() {
    use ptt_app::quick::ListenHealth;
    let r = rig(Opts::default()).await;
    r.root.state.session_start().unwrap();
    assert!(wait_until(5, || r.mock.capture.is_active()).await);
    let health = || r.root.state.services().quick.health();
    assert_eq!(health(), ListenHealth::Ok);
    let from = r.events().len();

    // 平台退避用尽 → 进入降级慢轮询：广播 Snapshot。
    r.mock.capture.emit(ptt_platform::CaptureEvent::Snapshot);
    assert!(
        wait_until(5, || health() == ListenHealth::CaptureFailed).await,
        "降级期间健康应进入“暂时失败、正在自动重试”：{:?}",
        health()
    );
    // 采集不得停：停了平台 worker 就结束，慢轮询（真实恢复路径）永远不会发生。
    assert!(
        r.mock.capture.is_active(),
        "降级只是暂时失败：不得停采集（停了 30s 慢轮询就没了）"
    );
    assert!(
        !r.has_error(from, "E_DEVICE_LOST"),
        "降级不是终态故障，不得弹“采集失败”终态错误：{:?}",
        r.errors_since(from)
    );
    assert_eq!(r.listen_phase(), PhaseDto::Capturing);

    // 慢轮询重新打开成功 → 平台发 Recovered：提示自动清除、采集继续、字幕链路照常，无需用户操作。
    r.mock.capture.emit(ptt_platform::CaptureEvent::Recovered);
    assert!(
        wait_until(5, || health() == ListenHealth::Ok).await,
        "恢复后健康应自动回到正常（无需用户点“重新检测”）：{:?}",
        health()
    );
    assert!(
        r.mock.capture.is_active(),
        "恢复后采集应继续（本是同一条采集流，没有停过）"
    );
    assert_eq!(r.listen_phase(), PhaseDto::Capturing);
    assert!(
        !r.has_error(from, "E_DEVICE_LOST"),
        "整个降级/恢复过程都不得弹终态错误：{:?}",
        r.errors_since(from)
    );
    let n = r.listen_finals().len();
    r.play_meeting(&tone_stream(1, 1_000, 1_200)).await;
    assert!(
        wait_until(8, || r.listen_finals().len() > n).await,
        "恢复后字幕链路应照常出句（证明采集/识别/翻译没被降级打断）"
    );

    r.root.state.session_end();
    r.shutdown();
}

// ───────────── ⑦ 固定音色合成仍能出声 ─────────────

#[tokio::test]
async fn e2e_wiring_fixed_voice_synthesis_works() {
    let r = rig(Opts {
        hardware: hw(Chip::AppleSilicon, 32),
        ..Opts::default()
    })
    .await;
    // 固定音色合成仍能出声（Kokoro 或系统朗读兜底）。
    let chunks = r
        .root
        .tts
        .synth()
        .synth(
            ptt_app::speak::ports::SynthReq {
                text: "hello".into(),
                voice: ptt_core::VoiceKind::Fixed,
                lang: ptt_core::Lang::new("en"),
                speed: None,
            },
            tokio_util::sync::CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(!chunks.is_empty());
    r.shutdown();
}

// ───────────── ② 翻译失败：只出原文 + 白话错误 + 不卡死；断网即 offline；恢复后补译 ─────────────
//
// 能真失败：翻译错误不进字幕（译文待补）→ 第一个断言红；“联网事件→补译”接线被拆 → patch 永远不来；
// 路由器不看网络状态 → 离线时仍向接口发请求（请求计数红）；断网状态不进托盘 → `tray_state().offline` 红。

#[tokio::test]
async fn e2e_wiring_translate_server_error_shows_source_only_then_offline_then_self_heals() {
    let r = rig(Opts {
        patch: json!({"translate": {"max_retries": 0}}),
        asr: Some(Arc::new(ConstAsr {
            text: "Hello everyone this meeting starts now",
            lang: "en",
        })),
        ..Opts::default()
    })
    .await;
    // 接口 500
    r.srv.reset().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&r.srv)
        .await;
    let sid = r.start_meeting().await;
    let from = r.events().len();

    r.peer_says_one_sentence().await;
    assert!(
        wait_until(10, || r.listen_finals().len() == 1).await,
        "翻译失败也要出字幕"
    );
    let f = &r.listen_finals()[0];
    assert_eq!(f.raw, "Hello everyone this meeting starts now");
    assert!(f.translated.is_none(), "译文待补：只显示原文");
    assert!(
        wait_until(5, || r
            .rows(sid, ptt_store::ChainKind::Listen)
            .first()
            .is_some_and(|(_, t)| t.is_none()))
        .await,
        "原文已落库、译文为空（待补）"
    );
    assert!(
        !r.has_error(from, "E_TR_SERVER"),
        "旁听的瞬时翻译失败只标“译文待补”，不弹横幅（spec/state-machine 事件×状态矩阵）"
    );
    // 没卡死：第二句（这次是密钥无效 401）照常出字幕；密钥类错误才给横幅，并带“下一步”按钮
    r.srv.reset().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&r.srv)
        .await;
    r.peer_says_one_sentence().await;
    assert!(wait_until(10, || r.listen_finals().len() == 2).await);
    assert!(wait_until(5, || r.has_error(from, "E_TR_AUTH")).await);
    let e = r
        .errors_since(from)
        .into_iter()
        .find(|e| e.code == "E_TR_AUTH")
        .unwrap();
    assert!(!e.buttons.is_empty(), "错误必须给下一步按钮（不许死胡同）");
    assert!(!e.user_message.contains("E_"), "文案是白话，不带错误码");
    assert_eq!(r.listen_phase(), PhaseDto::Capturing);

    // 接口恢复，但网络先断：托盘进入离线、新句只出原文且不向接口发请求
    r.srv.reset().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ok_json_reply("Translated text"))
        .mount(&r.srv)
        .await;
    r.mock.power.set_network(NetworkPath {
        online: false,
        kind: NetworkKind::Wifi,
    });
    assert!(
        wait_until(5, || r.root.state.tray_state().offline).await,
        "断网应立刻体现在托盘/横幅状态里"
    );
    r.peer_says_one_sentence().await;
    assert!(wait_until(10, || r.listen_finals().len() == 3).await);
    assert!(r.listen_finals()[2].translated.is_none());
    assert_eq!(
        r.srv.received_requests().await.unwrap().len(),
        0,
        "离线时不得向翻译接口发请求"
    );
    assert_eq!(r.listen_phase(), PhaseDto::Capturing, "断网不影响旁听");

    // 恢复联网：自愈——三句都被补译（字幕补丁 + 回写库），横幅撤掉
    r.mock.power.set_network(NetworkPath {
        online: true,
        kind: NetworkKind::Wifi,
    });
    assert!(
        wait_until(15, || r
            .patches()
            .iter()
            .filter(|p| p.field == "translated" && p.text == "Translated text")
            .count()
            >= 3)
        .await,
        "恢复联网后应补译全部待补句：{:?}",
        r.patches()
    );
    assert!(!r.root.state.tray_state().offline);
    assert!(
        wait_until(5, || r
            .rows(sid, ptt_store::ChainKind::Listen)
            .iter()
            .all(|(_, t)| t.as_deref() == Some("Translated text")))
        .await,
        "补译结果回写会话库"
    );
    r.shutdown();
}

#[tokio::test]
async fn e2e_wiring_translate_timeout_does_not_hang_listen_or_speak_and_never_sends_source_as_translation(
) {
    let r = rig(Opts {
        patch: json!({
            "translate": {"max_retries": 0},
            "llm": {"tasks": {"translate": {"timeout_s": 3}}}
        }),
        asr: Some(Arc::new(MeanAsr {
            sys: "Hello everyone this meeting starts now",
            mic: "大家好我们开始开会",
        })),
        ..Opts::default()
    })
    .await;
    r.srv.reset().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ok_json_reply("too late").set_delay(Duration::from_secs(9)))
        .mount(&r.srv)
        .await;
    // 允许丢弃：等待后台任务/线程结束，结果不参与断言
    let _ = r.start_meeting().await;

    // 旁听：超时 → 只出原文（译文待补），不卡死；瞬时失败不弹横幅
    r.peer_says_one_sentence().await;
    assert!(
        wait_until(8, || r.listen_finals().len() == 1).await,
        "翻译超时也要在超时时限附近出字幕，不能一直挂着"
    );
    assert!(r.listen_finals()[0].translated.is_none());
    assert_eq!(r.listen_phase(), PhaseDto::Capturing);

    // 发言：超时 → 白话错误提示（秒数取发言翻译的总预算 12，N-744）+ 回到空闲，既不出确认面板也不把原文当译文发出去
    let from = r.events().len();
    r.hold_and_speak(500).await;
    assert!(
        // 发言 actor 自己对“超时”最多再重试 2 次（退避 400/1200ms），每次 3 秒：总时长约 12 秒，之后才报错回空闲。
        wait_until(30, || r.has_error(from, "E_TR_TIMEOUT")).await,
        "发言侧翻译超时应有提示：{:?}",
        r.errors_since(from)
    );
    let e = r
        .errors_since(from)
        .into_iter()
        .find(|e| e.code == "E_TR_TIMEOUT")
        .unwrap();
    // N-744：发言翻译是“流式 + 降级重试、总预算封顶 12 s”，横幅 `{X}` 填这个预算（不随 `timeout_s` 配置；旁听/其它链路仍取配置值）。
    assert!(
        e.user_message.contains("12"),
        "发言超时文案的秒数应取发言翻译总预算 12：{}",
        e.user_message
    );
    assert!(!e.buttons.is_empty(), "要给“重试/换备用”之类的下一步");
    assert!(
        wait_until(5, || r.speak_phase_now() == PhaseDto::Idle).await,
        "发言链路回到空闲，不卡在翻译中"
    );
    assert!(r.confirm_requests().is_empty(), "没有译文就不弹确认面板");
    assert_eq!(
        r.writer.samples.load(Ordering::SeqCst),
        0,
        "绝不把原文当译文说出去"
    );
    r.shutdown();
}

// ───────────── ③ 睡眠 → 唤醒 ─────────────
//
// 能真失败：电源事件不进状态机 → 睡眠后采集/麦克风仍开；唤醒不恢复 → 旁听不再出字幕；热键服务在睡眠后失效 → 唤醒后按键无反应。

#[tokio::test]
async fn e2e_wiring_sleep_wake_stops_capture_and_mic_then_resumes_without_stuck_recording() {
    let r = rig(Opts::default()).await;
    // 生产路径：旁听由启动常开（`listen_boot`）独立于记录启动；休眠停记录不影响旁听继续。
    let boot = r.root.state.listen_boot();
    r.emit_applied(&boot);
    let sid = r.start_meeting().await;
    // 按住说话的过程中电脑睡眠
    assert!(r.mock.hotkey.press(HK_HOLD, 0));
    assert!(wait_until(5, || r.mock.mic.is_active()).await);
    r.mock.power.sleep();
    assert!(
        r.wait(|o| matches!(o, Outbound::Ui(UiOut::Power(e)) if e.data.kind == "sleep"))
            .await
    );
    assert!(
        wait_until(5, || !r.mock.capture.is_active()).await,
        "睡眠时旁听必须停采集"
    );
    assert!(
        wait_until(5, || !r.mock.mic.is_active()).await,
        "睡眠时发言录音取消、麦克风关闭"
    );
    assert!(
        wait_until(5, || r.speak_phase_now() == PhaseDto::Idle).await,
        "发言不得卡在录音态"
    );
    // GE-2：休眠与锁屏共用同一处理——停记录、保留内容、不自动续录。
    assert!(
        wait_until(5, || !r.root.state.record_state().on).await,
        "休眠应停记录"
    );
    assert_eq!(r.root.state.snapshot().session_id, None, "记录已结束");
    assert_ne!(sid, 0);
    // 醒来后才收到“松开”事件：不得引起任何异常
    r.mock.hotkey.release(HK_HOLD, 0);

    r.mock.power.wake();
    assert!(
        r.wait(|o| matches!(o, Outbound::Ui(UiOut::Power(e)) if e.data.kind == "wake"))
            .await
    );
    assert!(
        wait_until(8, || r.mock.capture.is_active()).await,
        "唤醒后旁听自动恢复采集"
    );
    assert!(
        !r.root.state.record_state().on,
        "GE-2：唤醒不自动续录，记录保持关闭"
    );
    assert_eq!(r.listen_phase(), PhaseDto::Capturing);

    // 唤醒后：旁听仍出字幕，热键仍可用，说话链路完整走通
    r.peer_says_one_sentence().await;
    assert!(wait_until(8, || !r.listen_finals().is_empty()).await);
    tokio::time::sleep(Duration::from_millis(400)).await;
    r.hold_and_speak(500).await;
    assert!(
        wait_until(8, || !r.confirm_requests().is_empty()).await,
        "唤醒后按住说话仍能走到确认面板"
    );
    cmds::confirm_discard(r.root.speak.as_ref().unwrap(), None);
    r.settle_idle().await;
    r.emit_applied(&r.root.state.session_end());
    r.shutdown();
}

// ───────────── ③b 睡眠时在途翻译作废（票 16 / path-review-1201） ─────────────
//
// 能真失败：`SystemSleep` 只停采集、不取消在途翻译 → 假接口延迟返回的睡前句在睡眠期间仍被定稿落库，
// 唤醒后出旧字幕（旧实现还会把它排进 TTS）。这里让假翻译接口延迟回复，确保请求确实在途时才入睡。

#[tokio::test]
async fn e2e_wiring_sleep_drops_inflight_listen_translation_then_resumes_cleanly() {
    let r = rig(Opts {
        translate_delay: Some(Duration::from_millis(1_200)),
        ..Opts::default()
    })
    .await;
    // 旁听常开（不依赖“开始记录”）：用户只是听会，睡前句的作废必须由 `SystemSleep` 自己完成，
    // 不能靠停记录/结束会话顺手清掉。
    let boot = r.root.state.listen_boot();
    r.emit_applied(&boot);
    assert!(wait_until(5, || r.mock.capture.is_active()).await);

    // 对方说一句 → 等假接口真的收到翻译请求（此刻译文在途），再睡。
    r.peer_says_one_sentence().await;
    let mut requested = 0;
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        requested = r.srv.received_requests().await.unwrap().len();
        if requested >= 1 {
            break;
        }
    }
    assert!(requested >= 1, "睡前翻译请求应已发出（在途）");

    r.mock.power.sleep();
    assert!(
        r.wait(|o| matches!(o, Outbound::Ui(UiOut::Power(e)) if e.data.kind == "sleep"))
            .await
    );
    assert!(
        wait_until(5, || !r.mock.capture.is_active()).await,
        "睡眠必须停采集"
    );
    assert!(
        wait_until(5, || r.listen_phase() == PhaseDto::Idle).await,
        "睡眠后旁听回到空闲"
    );
    // 等过假接口的回复延迟：睡前在途句已被取消，不得定稿、不得出字幕。
    tokio::time::sleep(Duration::from_millis(1_600)).await;
    assert!(
        r.listen_finals().is_empty(),
        "睡前在途句不得在睡眠期间定稿：{:?}",
        r.listen_finals()
    );

    // 唤醒后正常句照常走通（取消只针对睡前在途句，不伤后续链路）。
    r.mock.power.wake();
    assert!(
        r.wait(|o| matches!(o, Outbound::Ui(UiOut::Power(e)) if e.data.kind == "wake"))
            .await
    );
    assert!(
        wait_until(8, || r.mock.capture.is_active()).await,
        "唤醒后旁听恢复采集"
    );
    assert_eq!(r.listen_phase(), PhaseDto::Capturing);
    r.peer_says_one_sentence().await;
    assert!(
        wait_until(10, || r.listen_finals().len() == 1).await,
        "唤醒后的正常句应照常出字幕（旧句不得混进来）：{:?}",
        r.listen_finals()
    );
    let f = &r.listen_finals()[0];
    assert_eq!(f.raw, "大家好我们开始开会");
    assert_eq!(f.translated.as_deref(), Some("Translated text"));
    r.shutdown();
}

// ───────────── ⑦b 声档装配：真实 compose 装出本地固定音色链 ─────────────
//
// v1 合成链只有 Kokoro → 系统朗读 → 仅字幕。
//
// 能真失败：`sherpa` 特性没转发 → Kokoro 不进链（固定链只剩系统朗读）；缺模型整条链消失 → 原因码断言红。

const KOKORO_DIR: &str = "kokoro-int8-multi-lang-v1_1";

/// 造本机模型包（装配只看文件在不在，不加载模型）。
fn fake_models(root: &Path, kokoro: bool) {
    if kokoro {
        let dir = root.join(KOKORO_DIR);
        std::fs::create_dir_all(&dir).unwrap();
        for f in [
            "model.int8.onnx",
            "voices.bin",
            "tokens.txt",
            "lexicon-us-en.txt",
            "lexicon-zh.txt",
        ] {
            std::fs::write(dir.join(f), "x").unwrap();
        }
    }
}

/// macOS 才装配真实平台；其它平台本组用例跳过。
fn on_macos() -> bool {
    ptt_app::platform::services().caps.platform == ptt_platform::PlatformId::Macos
}

#[tokio::test]
async fn e2e_wiring_tts_kokoro_config_chain_is_kokoro_then_system_across_tiers() {
    if !on_macos() {
        return;
    }
    for (chip, gb) in [
        (Chip::AppleSilicon, 32),
        (Chip::AppleSilicon, 12),
        (Chip::AppleSilicon, 4),
        (Chip::Intel, 32),
    ] {
        let d = tempfile::tempdir().unwrap();
        let models = d.path().join("models");
        std::fs::create_dir_all(&models).unwrap();
        fake_models(&models, true);
        let r = rig(Opts {
            hardware: hw(chip, gb),
            model_root: Some(models),
            data_dir: Some(d.path().join("data")),
            patch: serde_json::json!({"voice": {"engine": "kokoro"}}),
            real_caps: true,
            ..Opts::default()
        })
        .await;
        assert_eq!(
            r.root.tts.engine_chain(VoiceKind::Fixed, "zh"),
            vec![EngineId::Kokoro, EngineId::System],
            "{chip:?} {gb}GB 中文槽显式 Kokoro 链"
        );
        assert_eq!(
            r.root.tts.engine_chain(VoiceKind::Fixed, "en"),
            vec![EngineId::Kokoro, EngineId::System],
            "{chip:?} {gb}GB 英文槽显式 Kokoro 链"
        );
        assert_eq!(
            r.root.tts.engine_choice(VoiceKind::Fixed, "en"),
            Some(Selection::Engine(EngineId::Kokoro))
        );
        r.shutdown();
    }
}

#[tokio::test]
async fn e2e_wiring_tts_missing_models_fall_back_with_reason_and_still_speak() {
    if !on_macos() {
        return;
    }
    // 本地模型都缺：固定链逐级降到系统朗读，真实 compose 仍能出声并提示“降级但出声”。
    let d = tempfile::tempdir().unwrap();
    let models = d.path().join("models");
    std::fs::create_dir_all(&models).unwrap();
    let r = rig(Opts {
        hardware: hw(Chip::AppleSilicon, 12),
        model_root: Some(models),
        data_dir: Some(d.path().join("data")),
        real_caps: true,
        ..Opts::default()
    })
    .await;
    assert_eq!(
        r.root.tts.engine_chain(VoiceKind::Fixed, "zh"),
        vec![EngineId::Melo, EngineId::System],
        "默认中文槽仍是 melo → 系统"
    );
    assert_eq!(
        r.root.tts.engine_chain(VoiceKind::Fixed, "en"),
        vec![EngineId::Vctk, EngineId::System],
        "默认英文槽仍是 vctk → 系统"
    );
    assert_eq!(
        r.root.tts.engine_choice(VoiceKind::Fixed, "en"),
        Some(Selection::Engine(EngineId::System)),
        "vctk 缺 → 系统朗读接手"
    );
    let chunks = r
        .root
        .tts
        .synth()
        .synth(
            ptt_app::speak::ports::SynthReq {
                text: "hello".into(),
                voice: VoiceKind::Fixed,
                lang: Lang::new("en"),
                speed: None,
            },
            tokio_util::sync::CancellationToken::new(),
        )
        .await
        .expect("系统朗读兜底应能合成");
    assert!(!chunks.is_empty());
    let want = ptt_app::quick::toast_for("tts_degraded", None).text;
    assert!(
        r.wait(|o| matches!(o, Outbound::QuickToast(t) if t.text == want))
            .await,
        "降级到系统朗读应有一行白话：{:?}",
        r.events()
    );
    r.shutdown();
}
