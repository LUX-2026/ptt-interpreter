//! 组合根装配测试·发言：按住说话/演练、全停热键、麦克风开关与权限、落库、热键闸门/重绑、快捷场景/静音、录入暂停补发松开。夹具见 common/mod.rs。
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

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ptt_app::composition::history_svc as h;
use ptt_app::ipc::{ChainTag, Outbound, PhaseDto};
use ptt_app::ipc_events::UiOut;
use ptt_app::listen::fakes::wait_until;
use ptt_app::listen::ports::{AsrFactory, AsrOut, ListenAsr};
use ptt_app::speak::commands as cmds;
use ptt_app::speak::hotkeys::{HK_HOLD, HK_PANIC};
use ptt_platform::{CaptureEvent, PermKind, PermState, PlatformError};
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, ResponseTemplate};

/// 记录每次识别收到的 PCM：用来断言“按键前的帧确实进了本次录音”。
struct RecorderAsr {
    pcm: Arc<Mutex<Vec<Vec<f32>>>>,
    text: &'static str,
}

struct RecorderEngine {
    pcm: Arc<Mutex<Vec<Vec<f32>>>>,
    text: &'static str,
}

impl ListenAsr for RecorderEngine {
    fn transcribe(&mut self, pcm: &[f32], _sr: u32) -> Result<AsrOut, ptt_asr::AsrError> {
        self.pcm.lock().unwrap().push(pcm.to_vec());
        Ok(AsrOut {
            text: self.text.into(),
            lang: Some("<|zh|>".into()),
        })
    }
}

impl AsrFactory for RecorderAsr {
    fn create(&self) -> Result<Box<dyn ListenAsr>, ptt_asr::AsrError> {
        Ok(Box::new(RecorderEngine {
            pcm: Arc::clone(&self.pcm),
            text: self.text,
        }))
    }
}

// ───────────── N-050：按键前的前导音频要经真实麦克风泵进本次录音 ─────────────

/// 直通让麦克风常开：按键前到达的帧必须经 `SpeakMicSink` → 发言 actor 的前导环，
/// 在 `StartCapture` 时并入本次录音；不能只在 sink 处按“actor 正在采集”丢掉（否则单测绕过 sink 仍会绿）。
#[tokio::test]
async fn e2e_wiring_pre_key_mic_frames_reach_capture_through_pre_roll() {
    let log: Arc<Mutex<Vec<Vec<f32>>>> = Arc::new(Mutex::new(Vec::new()));
    let r = rig(Opts {
        asr: Some(Arc::new(RecorderAsr {
            pcm: Arc::clone(&log),
            text: "大家好",
        })),
        grant_mic: true,
        patch: json!({"speak": {"passthrough": "auto"}}),
        ..Opts::default()
    })
    .await;
    assert!(
        wait_until(8, || r.mock.mic.is_active()).await,
        "直通生效后麦克风常开"
    );

    // 按键前 500ms：0.3 常数帧（前导环只留最近 300ms = 4800 样本）
    for _ in 0..5 {
        assert!(
            r.mock.mic.push_samples(vec![0.3; 1_600]),
            "常开采集才能送帧"
        );
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    tokio::time::sleep(Duration::from_millis(150)).await;

    assert!(r.mock.hotkey.press(HK_HOLD, 0), "按住说话热键已注册");
    assert!(
        wait_until(5, || r.has(r.speak_phase(PhaseDto::Capturing))).await,
        "按下后进入录音"
    );
    // 按键后 300ms：0.6，与按键前区分
    for _ in 0..3 {
        assert!(r.mock.mic.push_samples(vec![0.6; 1_600]));
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(r.mock.hotkey.release(HK_HOLD, 0));
    assert!(
        wait_until(10, || !log.lock().unwrap().is_empty()).await,
        "松开后应进入识别"
    );

    let calls = log.lock().unwrap().clone();
    let pcm = calls.iter().max_by_key(|p| p.len()).expect("至少一次识别");
    assert!(
        pcm.len() >= 9_600,
        "应为前导 300ms + 按键后 300ms（实得 {} 样本）",
        pcm.len()
    );
    assert!(
        pcm[..4_800].iter().all(|s| (s - 0.3).abs() < 1e-3),
        "按键前 300ms 必须并入本次录音（N-050）"
    );
    assert!(
        pcm[4_800..9_600].iter().all(|s| (s - 0.6).abs() < 1e-3),
        "按键后的帧照常追加"
    );
    r.shutdown();
}

// ───────────── ② 按住说话 → 合成 → 虚拟麦；③ 演练模式不出声 ─────────────

#[tokio::test]
async fn e2e_wiring_hold_to_speak_reaches_virtual_mic_and_rehearsal_is_silent() {
    let r = rig(Opts::default()).await;
    let rt = r.root.speak.as_ref().expect("发言运行时应已启动").clone();

    // —— 正常出声 ——
    r.hold_and_speak(600).await;
    assert!(
        wait_until(8, || !r.confirm_requests().is_empty()).await,
        "松开后应出现确认面板事件"
    );
    let cr = r.confirm_requests().remove(0);
    assert_eq!(cr.data.raw, "大家好我们开始开会");
    assert_eq!(cr.data.translated, "Translated text");
    assert_eq!(cr.chain, ChainTag::Speak);
    assert_eq!(
        r.writer.samples.load(Ordering::SeqCst),
        0,
        "确认前虚拟麦无写入"
    );
    cmds::confirm_send(&rt, None, None);
    assert!(
        wait_until(15, || r.writer.samples.load(Ordering::SeqCst) > 0).await,
        "确认后应合成并写进虚拟麦（fake 写入端收到样本）"
    );
    assert!(
        r.wait(r.speak_phase(PhaseDto::Idle)).await,
        "播完后发言链路回到空闲"
    );
    assert!(
        wait_until(8, || r.root.output_stats.vmic_writes.load(Ordering::SeqCst)
            > 0)
        .await
    );
    let written = r.writer.samples.load(Ordering::SeqCst);
    let opens = r.opener.opens.load(Ordering::SeqCst);
    assert_eq!(opens, 1, "写入端惰性打开一次");
    assert_eq!(
        r.hp_writer.samples.load(Ordering::SeqCst),
        0,
        "非演练：发言译音只给会议，不回灌自己耳机"
    );

    // —— 演练模式：同一条链路，虚拟麦 0 样本 ——
    r.root
        .state
        .services()
        .rehearsal
        .store(true, Ordering::SeqCst);
    let meter_before = r.root.output_stats.meter_only.load(Ordering::SeqCst);
    let nreq = r.confirm_requests().len();
    // 等上一句的 Idle 相位稳定后再开始下一句
    tokio::time::sleep(Duration::from_millis(300)).await;
    r.hold_and_speak(600).await;
    assert!(
        wait_until(8, || r.confirm_requests().len() > nreq).await,
        "演练中也走完识别/翻译/确认"
    );
    cmds::confirm_send(&rt, None, None);
    assert!(
        wait_until(15, || r.root.output_stats.meter_only.load(Ordering::SeqCst)
            > meter_before)
        .await,
        "演练中的块只驱动电平（MeterOnly）"
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        r.writer.samples.load(Ordering::SeqCst),
        written,
        "演练模式虚拟麦 0 新增样本"
    );
    assert_eq!(
        r.opener.opens.load(Ordering::SeqCst),
        opens,
        "演练模式不触碰真实虚拟麦"
    );
    assert!(
        wait_until(8, || r.hp_writer.samples.load(Ordering::SeqCst) > 0).await,
        "演练中译音只发到自己耳机试听（T-0056 耳机监听口）"
    );
    r.shutdown();
}

// ───────────── ⑤ 全停热键 / 热键冲突 ─────────────

#[tokio::test]
async fn e2e_wiring_panic_hotkey_goes_through_app_state_and_conflicts_are_reported() {
    let r = rig(Opts {
        conflict_phrase_2: true,
        ..Opts::default()
    })
    .await;
    // 热键冲突：⌃⌥2 已被占用 → E_HOTKEY_CONFLICT 错误事件（启动时发出，经槽位缓冲后补发）
    let conflict = r.events().into_iter().find_map(|o| match o {
        Outbound::Error(e) if e.data.code == "E_HOTKEY_CONFLICT" => Some(e),
        _ => None,
    });
    let conflict = conflict.expect("热键冲突应有错误事件");
    assert_eq!(
        conflict.data.detail.as_deref(),
        Some("hotkey:phrase_2:register_failed"),
        "B380：带原因标签（mock 错误未分类 → register_failed）"
    );
    assert_eq!(conflict.chain, ChainTag::Global);

    r.root.state.session_start().unwrap();
    assert!(wait_until(5, || r.mock.capture.is_active()).await);
    // 全停热键：经 AppState::panic_stop——旁听也被处理（output_lock 由发言 actor 宣告）
    assert!(r.mock.hotkey.press(HK_PANIC, 0));
    assert!(r.wait(is_lock(true)).await, "全停热键应触发全停与输出锁定");
    assert!(r.root.state.tray_inputs().emergency_stop);
    // 发言 actor 只收到一次 PanicStop（热键不再直接投递，避免重复）：锁定事件恰一次
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        r.events().iter().filter(|o| is_lock(true)(o)).count(),
        1,
        "全停热键只产生一次锁定宣告"
    );
    r.shutdown();
}

// ───────────── ⑧ W8：麦克风采集源（按住才开、松开/全停/会话结束必关；权限与设备错误可区分） ─────────────

#[tokio::test]
async fn e2e_wiring_mic_opens_only_while_held_and_closes_on_release_panic_and_session_end() {
    let r = rig(Opts::default()).await;
    assert!(!r.mock.mic.is_active(), "启动后、未按键：不开麦");
    assert_eq!(r.mock.mic.start_count(), 0);
    r.root.state.session_start().unwrap();

    // 松开必关
    r.hold_and_speak(300).await;
    assert_eq!(r.mock.mic.start_count(), 1);
    assert!(
        wait_until(8, || !r.confirm_requests().is_empty()).await,
        "识别→翻译→确认"
    );
    cmds::confirm_discard(r.root.speak.as_ref().unwrap(), None);
    r.settle_idle().await;

    // 按住中一键全停必关
    assert!(r.mock.hotkey.press(HK_HOLD, 0));
    assert!(wait_until(5, || r.mock.mic.is_active()).await);
    r.root.state.panic_stop();
    assert!(
        wait_until(5, || !r.mock.mic.is_active()).await,
        "全停后必须关麦"
    );
    r.mock.hotkey.release(HK_HOLD, 0);
    r.settle_idle().await;
    // 全停后输出被锁：PTT 再按先解锁并开始新一句（再次开麦）；按住中会话结束必关
    assert!(r.mock.hotkey.press(HK_HOLD, 0));
    assert!(r.wait(is_lock(false)).await);
    assert!(wait_until(5, || r.mock.mic.is_active()).await);
    r.root.state.session_end();
    assert!(
        wait_until(5, || !r.mock.mic.is_active()).await,
        "会话结束后必须关麦"
    );
    assert!(
        !r.mock.mic.push_samples(vec![0.3; 1_600]),
        "关麦后设备不再出帧"
    );
    r.shutdown();
}

fn self_last_idle(r: &Rig) -> bool {
    // 必须已经历过一次录音相位，再回到空闲（初始就是空闲，不能直接拿它当“已取消”）
    let evs = r.events();
    let cap = evs.iter().rposition(|o| {
        matches!(o, Outbound::State(e) if e.chain == ChainTag::Speak && e.data.state == PhaseDto::Capturing)
    });
    cap.is_some() && r.last_speak_phase() == Some(PhaseDto::Idle)
}

#[tokio::test]
async fn e2e_wiring_mic_permission_denied_is_perm_mic_error_not_silent_and_cancels_the_utterance() {
    let r = rig(Opts::default()).await;
    // 状态机以为有权限（没收到 PermChanged），但平台开麦被拒：必须是 E_PERM_MIC，而不是静默无声地“录音中”
    r.mock
        .mic
        .fail_next_start(PlatformError::PermissionDenied(PermKind::Microphone));
    assert!(r.mock.hotkey.press(HK_HOLD, 0));
    assert!(
        r.wait(|o| matches!(o, Outbound::Error(e) if e.data.code == "E_PERM_MIC" && e.data.detail.as_deref() == Some("mic_permission_denied")))
            .await,
        "开麦被拒应上报 E_PERM_MIC"
    );
    assert!(!r.mock.mic.is_active());
    assert!(
        wait_until(5, || self_last_idle(&r)).await,
        "开麦失败应取消当前句，不卡在录音"
    );
    r.mock.hotkey.release(HK_HOLD, 0);
    r.settle_idle().await;

    // 设备找不到：另一个错误码，同样可区分
    r.mock
        .mic
        .fail_next_start(PlatformError::DeviceNotFound("x".into()));
    assert!(r.mock.hotkey.press(HK_HOLD, 0));
    assert!(
        r.wait(|o| matches!(o, Outbound::Error(e) if e.data.code == "E_NO_INPUT_DEVICE"))
            .await
    );
    r.mock.hotkey.release(HK_HOLD, 0);
    r.shutdown();
}

// ───────────── 运行时撤销麦克风权限：可见错误 + 停采 + 重新授权后自愈（mic_wiring 装配路径） ─────────────
//
// 走真实 `compose` + mock 平台。这里用「自己识别」装配（记录开 + 发言方式 off + 直通关）——
// 麦克风由 `MicArbiter` 常开，不经过发言 actor 的 `Input::Cancel`，因此只有 `mic_wiring` 自己能停采。
// 能真失败：旧实现只报 `E_PERM_MIC` 而不停采（`r.mock.mic.is_active()` 恒真）；权限恢复后也不会自动重开。
#[tokio::test]
async fn e2e_wiring_mic_permission_revoked_while_capturing_reports_error_stops_capture_and_self_heals(
) {
    let r = rig(Opts {
        patch: json!({"speak": {"mode": "off", "passthrough": "off"}}),
        grant_mic: true,
        ..Opts::default()
    })
    .await;
    r.start_meeting().await;
    assert!(
        wait_until(8, || r.mock.mic.is_active()).await,
        "自己识别应常开麦克风（不按键）"
    );
    let from = r.events().len();

    // 采集中系统撤销麦克风权限：平台持续收到静音 → 报 PermissionLost。
    r.mock.perms.revoke(PermKind::Microphone);
    r.mock.mic.emit(CaptureEvent::PermissionLost);

    assert!(
        r.wait(|o| matches!(o, Outbound::Error(e) if e.data.code == "E_PERM_MIC" && e.data.detail.as_deref() == Some("mic_permission_revoked"))).await,
        "运行时权限撤销必须产生可见错误（不得只记日志）：{:?}",
        r.errors_since(from)
    );
    assert!(
        wait_until(5, || !r.mock.mic.is_active()).await,
        "权限撤销后必须停采（不能继续占着设备假装录音）"
    );
    assert!(
        !r.mock.mic.push_samples(vec![0.3; 1_600]),
        "停采后设备不再出帧"
    );

    // 恢复授权：权限变化事件把麦重新打开（自己识别场景没有按键可用），用户无需任何操作。
    r.mock
        .perms
        .set_state(PermKind::Microphone, PermState::Granted);
    assert!(
        wait_until(8, || r.mock.mic.is_active()).await,
        "恢复授权后应自动重新开麦（自愈）"
    );
    assert!(
        r.mock.mic.push_samples(vec![0.3; 1_600]),
        "自愈后帧应继续送达（识别链路恢复）"
    );
    assert_eq!(
        r.errors_since(from)
            .iter()
            .filter(|e| e.code == "E_PERM_MIC")
            .count(),
        1,
        "恢复后不得再重复报权限错误：{:?}",
        r.errors_since(from)
    );
    r.shutdown();
}

// ───────────── E_TR_RATE 终态文案（票 18 / path-review-1201） ─────────────
//
// 能真失败：发言翻译重试预算耗尽后的横幅仍写「稍后自动重试」——实际不会再自动重试，
// 唯一出口是失败句红点手动重发。这里让假接口恒回 429，走真实 compose + 发言 actor 的终态路径。

#[tokio::test]
async fn e2e_wiring_speak_rate_limit_terminal_banner_promises_manual_retry_only() {
    let r = rig(Opts::default()).await;
    r.srv.reset().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(429).set_body_raw(
            br#"{"error":{"message":"rate limited","type":"rate_limit_error"}}"#.to_vec(),
            "application/json",
        ))
        .mount(&r.srv)
        .await;
    let from = r.events().len();
    r.hold_and_speak(500).await;
    assert!(
        wait_until(15, || r.has_error(from, "E_TR_RATE")).await,
        "限流重试预算耗尽后应出终态横幅：{:?}",
        r.errors_since(from)
    );
    let err = r
        .events()
        .into_iter()
        .find_map(|o| match o {
            Outbound::Error(e) if e.chain == ChainTag::Speak && e.data.code == "E_TR_RATE" => {
                Some(e.data)
            }
            _ => None,
        })
        .expect("发言 E_TR_RATE 终态横幅");
    assert_eq!(
        err.user_message, "翻译接口请求过多，这句没翻成；点红点重试",
        "发言终态只能提示手动重试，不得承诺自动重试"
    );
    assert!(!err.user_message.contains("自动重试"));
    assert!(
        r.has(|o| matches!(
            o,
            Outbound::Ui(UiOut::SpeakFailed(f))
                if f.data.code == "E_TR_RATE" && f.data.retryable && f.data.stage == "translate"
        )),
        "失败句必须保留可点红点重发的出口"
    );
    r.shutdown();
}

#[tokio::test]
async fn e2e_wiring_rehearsal_still_captures_mic_but_is_silent() {
    let r = rig(Opts::default()).await;
    r.root
        .state
        .services()
        .rehearsal
        .store(true, Ordering::SeqCst);
    r.hold_and_speak(400).await;
    assert_eq!(r.mock.mic.start_count(), 1, "演练模式照常采集");
    assert!(
        wait_until(8, || !r.confirm_requests().is_empty()).await,
        "演练模式照常识别与翻译"
    );
    assert_eq!(
        r.writer.samples.load(Ordering::SeqCst),
        0,
        "演练模式虚拟麦无样本"
    );
    r.shutdown();
}

#[tokio::test]
async fn e2e_wiring_spoken_sentence_is_persisted_to_store_once() {
    let r = rig(Opts::default()).await;
    r.root.state.session_start().unwrap();
    let sid = r
        .root
        .state
        .services()
        .session_marker
        .load(Ordering::SeqCst);
    assert_ne!(sid, 0);
    r.hold_and_speak(500).await;
    assert!(wait_until(8, || !r.confirm_requests().is_empty()).await);
    cmds::confirm_send(r.root.speak.as_ref().unwrap(), None, None);
    assert!(r.wait(r.speak_phase(PhaseDto::Idle)).await);
    let speak_rows = || {
        r.root
            .state
            .services()
            .store
            .lock()
            .unwrap()
            .list_utterances(i64::try_from(sid).unwrap())
            .into_iter()
            .filter(|u| u.chain == ptt_store::ChainKind::Speak)
            .collect::<Vec<_>>()
    };
    assert!(
        wait_until(8, || !speak_rows().is_empty()).await,
        "发言句应落库（chain=speak）"
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    let rows = speak_rows();
    assert_eq!(rows.len(), 1, "同一句只落一行：{rows:?}");
    assert_eq!(rows[0].raw, "大家好我们开始开会");
    assert_eq!(rows[0].translated.as_deref(), Some("Translated text"));
    r.shutdown();
}

#[tokio::test]
async fn e2e_wiring_vmic_write_failure_marks_send_failed_and_history_reads_it() {
    // N-1330/fix-02：真实 `compose()` + mock 平台——确认后写虚拟麦的 `open` 失败，
    // 句级 `send_failed` 必须落库；历史详情（`session_detail`）与中断片段（`list_interruptions`）都读得到。
    let r = rig(Opts::default()).await;
    r.root.state.session_start().unwrap();
    let sid = r
        .root
        .state
        .services()
        .session_marker
        .load(Ordering::SeqCst);
    assert_ne!(sid, 0);
    // 已打开的流也判失效（`dead`）+ 重开失败（`fail`）：模拟发送过程中设备消失，整句写不进去。
    r.writer.dead.store(true, Ordering::SeqCst);
    r.opener.fail.store(true, Ordering::SeqCst);
    r.hold_and_speak(500).await;
    assert!(wait_until(8, || !r.confirm_requests().is_empty()).await);
    let actor_utt = r.confirm_requests()[0].data.utt_id;
    cmds::confirm_send(r.root.speak.as_ref().unwrap(), None, None);
    assert!(r.wait(r.speak_phase(PhaseDto::Idle)).await);

    let store = || {
        r.root
            .state
            .services()
            .store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    };
    assert!(
        wait_until(8, || {
            h::session_detail(&**store(), i64::try_from(sid).unwrap())
                .is_ok_and(|d| d.lines.iter().any(|l| l.send_failed))
        })
        .await,
        "写入失败后历史详情必须读到 send_failed=true：{:?}",
        h::session_detail(&**store(), i64::try_from(sid).unwrap()).map(|d| d
            .lines
            .iter()
            .map(|l| (l.id, l.raw.clone(), l.send_failed))
            .collect::<Vec<_>>())
    );
    let detail = h::session_detail(&**store(), i64::try_from(sid).unwrap()).unwrap();
    let line = detail
        .lines
        .iter()
        .find(|l| l.send_failed)
        .expect("应有一句发送失败");
    assert_eq!(line.raw, "大家好我们开始开会");
    let interruptions = h::list_interruptions(&**store(), Some(i64::try_from(sid).unwrap()));
    assert!(
        interruptions
            .iter()
            .any(|i| i.kind == "send_failed" && i.utterance_id == Some(line.id)),
        "历史「中断记录」应列出这条发送失败：{interruptions:?}"
    );

    // 设备恢复后重发同一条：`SendOk` 清标记（标记 = 这一句现在是否送达，不做一次性终态）。
    let rt = r.root.speak.as_ref().unwrap();
    let ctx = rt
        .handle
        .retry_ctx(actor_utt)
        .expect("失败句应保留重发上下文");
    r.writer.dead.store(false, Ordering::SeqCst);
    r.opener.fail.store(false, Ordering::SeqCst);
    cmds::retry_failed(rt, ctx);
    assert!(
        wait_until(8, || {
            h::session_detail(&**store(), i64::try_from(sid).unwrap())
                .is_ok_and(|d| d.lines.iter().all(|l| !l.send_failed))
        })
        .await,
        "重发成功后 send_failed 应清除：{:?}",
        h::session_detail(&**store(), i64::try_from(sid).unwrap()).map(|d| d
            .lines
            .iter()
            .map(|l| (l.id, l.send_failed))
            .collect::<Vec<_>>())
    );
    r.shutdown();
}

#[tokio::test]
async fn e2e_wiring_hotkey_gate_covers_speak_and_scene_keys() {
    // 组合根里发言常驻键与场景热键都必须经暂停门注册：暂停后应用键全部注销，恢复后数量不变。
    // 若接线绕开了门（直接用平台服务注册），暂停后仍会有键注册着，本测试变红。
    let r = rig(Opts::default()).await;
    let before = r.mock.hotkey.registered();
    assert!(before >= 2, "发言键与 scene_next 已注册");
    let gate = r
        .root
        .state
        .services()
        .hotkey_gate
        .get()
        .cloned()
        .expect("暂停门已装配");
    gate.set_ui_suspended(true);
    assert_eq!(r.mock.hotkey.registered(), 0, "暂停后所有应用键都注销");
    gate.set_ui_suspended(false);
    assert_eq!(r.mock.hotkey.registered(), before, "恢复后数量不变");
    r.shutdown();
}

#[tokio::test]
async fn e2e_wiring_hotkey_config_change_rebinds_live_without_restart() {
    let r = rig(Opts::default()).await;
    assert!(r.mock.hotkey.press(HK_HOLD, 0), "默认键位已注册");
    r.mock.hotkey.release(HK_HOLD, 0);
    // 运行中改 hotkeys.hold：经配置分发 → 发言运行时重新注册；总数不变、新键位生效、无冲突事件
    let before = r.mock.hotkey.registered();
    r.root
        .state
        .services()
        .config
        .set_patch(&json!({"hotkeys": {"hold": "Ctrl+Alt+K"}}))
        .unwrap();
    r.root.state.services().pipeline.configure(&r.root.config());
    assert_eq!(r.mock.hotkey.registered(), before);
    assert!(
        r.mock.hotkey.press(HK_HOLD, 0),
        "新键位注册后同一 id 仍可用"
    );
    assert!(!r.has(|o| matches!(o, Outbound::Error(e) if e.data.code == "E_HOTKEY_CONFLICT")));
    r.mock.hotkey.release(HK_HOLD, 0);
    r.shutdown();
}

// ───────────── 快捷操作体系（T-0048）：套场景 → 会话开始 → 撤销；静音；场景热键 ─────────────

#[tokio::test]
async fn e2e_wiring_quick_apply_scene_then_session_start_then_undo() {
    let r = rig(Opts::default()).await;
    let st = &r.root.state;
    // 套内置场景（听+朗读）：配置立即变，给回执
    let run = st.quick_run("scene.builtin.listen_voice", None);
    assert!(run.result.ok);
    let op = run.result.toast.unwrap().undo.unwrap().op_id;
    assert_eq!(r.root.config().get_bool("listen.voice"), Some(true));
    assert_eq!(
        st.tray_state().scene.current_id.as_deref(),
        Some("builtin.listen_voice")
    );
    // 开会：沿用已套用的场景，旁听照常起
    let start = st.quick_run("cmd.session.start", None);
    assert!(start.result.ok);
    assert!(wait_until(5, || r.mock.capture.is_active()).await);
    assert_eq!(st.tray_state().status.id, "listening");
    // 会中撤销（10 秒内）：配置回到套用前
    let (u, _) = st.quick_undo(op).unwrap();
    assert!(u.ok);
    assert_eq!(r.root.config().get_bool("listen.voice"), Some(false));
    // 一次点击结束（不再二次确认，会议会保存）
    let end = st.quick_run("cmd.session.end", None);
    assert!(end.result.ok && end.result.needs_confirm.is_none());
    assert!(!st.meeting_active());
    r.shutdown();
}

#[tokio::test]
async fn e2e_wiring_speak_mute_blocks_ptt_with_muted_busy_and_scene_next_hotkey_works() {
    let r = rig(Opts::default()).await;
    let st = &r.root.state;
    st.quick_run("cmd.session.start", None);
    // 静音：真实发言 actor 持有标志，镜像随 Notice 回到 tray_state
    assert!(st.quick_run("cmd.speak.mute_toggle", None).result.ok);
    assert!(wait_until(5, || st.tray_state().speak.muted).await);
    assert!(r.mock.hotkey.press(HK_HOLD, 0));
    r.mock.hotkey.release(HK_HOLD, 0);
    assert!(
        r.wait(|o| matches!(o, Outbound::Ui(UiOut::HotkeyBusy(e)) if e.data.reason == "muted"))
            .await,
        "静音时按说话键应提示 muted"
    );
    assert_eq!(
        r.root.config().get_str("preset"),
        Some("careful"),
        "静音不改配置/预设"
    );
    assert!(!r.mock.mic.is_active(), "静音不开麦");
    // 恢复
    st.quick_run("cmd.speak.mute_toggle", None);
    assert!(wait_until(5, || !st.tray_state().speak.muted).await);
    // 场景热键 ⌃⌥G：循环到下一个场景（用户场景在前，内置预设在后）
    assert!(r
        .mock
        .hotkey
        .press(ptt_app::quick_hotkeys::HK_SCENE_NEXT, 0));
    assert!(
        wait_until(5, || r.root.config().get_str("last_scene")
            == Some("builtin.subtitle_only"))
        .await,
        "scene_next 热键应套用下一个场景"
    );
    // 再按一次：沿稳定循环顺序走到下一个内置预设，且 scene_changed 带出角标要显示的当前名称（bl-08）
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(r
        .mock
        .hotkey
        .press(ptt_app::quick_hotkeys::HK_SCENE_NEXT, 0));
    assert!(
        wait_until(5, || r.root.config().get_str("last_scene")
            == Some("builtin.listen_voice"))
        .await,
        "第二次按下应按循环顺序切到下一个内置预设"
    );
    // 配置在热键线程里先写、`scene_changed` 随后才由同一线程发出（state → 事件的既有顺序），
    // 所以不能只等 `last_scene` 就断言事件流；等第二个事件本身到齐再收集（不改变断言的严格全等）。
    assert!(
        r.wait(|o| matches!(o, Outbound::Ui(UiOut::SceneChanged(e))
            if e.data.current_id.as_deref() == Some("builtin.listen_voice")))
            .await,
        "第二次切换必须发出带当前场景的 scene_changed"
    );
    let scene_names: Vec<String> = r
        .events()
        .iter()
        .filter_map(|o| match o {
            Outbound::Ui(UiOut::SceneChanged(e)) => e.data.name.clone(),
            _ => None,
        })
        .collect();
    assert_eq!(
        scene_names,
        vec!["只看字幕".to_string(), "听+朗读".to_string()],
        "切换顺序与角标文本都来自 scene_changed.name"
    );
    r.shutdown();
}

// ───────────── C-03：发言运行时启动失败不得连带掐掉麦克风/直通 ─────────────

/// 热键规格非法 → `SpeakRuntime::start` 失败。旧实现 `speak=None` 连带 `mic_pump`/`arbiter`/`PassPoller`
/// 全不建：原声直通、自我识别、麦克风采集整条链路静默消失（只有一行 warn 日志）。
/// 这里断言：直通仍开麦、原声仍写进虚拟麦，且界面收到可见错误 `unavailable:speak`。
#[tokio::test]
async fn e2e_wiring_speak_start_failure_keeps_mic_passthrough_alive_and_reports_visible_error() {
    let r = rig(Opts {
        patch: json!({
            "speak": {"passthrough": "auto"},
            "hotkeys": {"confirm_send": "这不是快捷键"},
        }),
        grant_mic: true,
        ..Opts::default()
    })
    .await;
    assert!(r.root.speak.is_none(), "非法确认键应让发言运行时启动失败");
    assert!(
        r.events().iter().any(|o| matches!(o, Outbound::Error(e)
            if e.data.detail.as_deref() == Some("unavailable:speak"))),
        "启动失败必须推可见错误事件，而不是只打日志：{:?}",
        r.events().len()
    );
    assert!(
        wait_until(8, || r.mock.mic.is_active()).await,
        "发言运行时缺失不得连带关掉麦克风/直通"
    );
    for _ in 0..3 {
        r.mock.mic.push_samples(vec![0.3; 1_600]);
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        wait_until(8, || r.writer.samples.load(Ordering::SeqCst) > 0).await,
        "直通应仍把原声写进虚拟麦（arbiter/PassPoller 仍存活）"
    );
    r.shutdown();
}

// ───────────── ⑥ 录入热键暂停期间按住的键：补发松开，录音不卡死、已录的话不丢 ─────────────
//
// 能真失败：`GatedHotkeys` 暂停时不补发松开 → 发言一直停在录音态、麦克风不关（断言红）。

#[tokio::test]
async fn e2e_wiring_pausing_hotkeys_while_holding_releases_the_key_and_keeps_the_utterance() {
    let r = rig(Opts::default()).await;
    let gate = r
        .root
        .state
        .services()
        .hotkey_gate
        .get()
        .cloned()
        .expect("暂停门已装配");
    assert!(r.mock.hotkey.press(HK_HOLD, 0));
    assert!(wait_until(5, || r.mock.mic.is_active()).await);
    for _ in 0..6 {
        assert!(r.mock.mic.push_samples(vec![0.3; 1_600]));
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // 用户此刻打开“录入快捷键”：应用键全部注销（按住的这个键永远不会再收到松开）
    gate.set_ui_suspended(true);
    assert_eq!(r.mock.hotkey.registered(), 0);
    assert!(
        wait_until(5, || !r.mock.mic.is_active()).await,
        "暂停时必须补发松开：麦克风关闭"
    );
    assert!(
        wait_until(5, || r.speak_phase_now() != PhaseDto::Capturing).await,
        "发言不得卡在录音态"
    );
    assert!(
        wait_until(8, || !r.confirm_requests().is_empty()).await,
        "已经录到的一句照常识别、翻译、进确认面板（补发的松开不丢话）"
    );
    cmds::confirm_discard(r.root.speak.as_ref().unwrap(), None);
    r.settle_idle().await;
    // 退出录入：键位恢复，PTT 再次可用
    gate.set_ui_suspended(false);
    assert!(r.mock.hotkey.registered() >= 2);
    assert!(r.mock.hotkey.press(HK_HOLD, 0));
    assert!(wait_until(5, || r.mock.mic.is_active()).await);
    assert!(r.mock.hotkey.release(HK_HOLD, 0));
    r.shutdown();
}

/// N-038/S1：真实 compose + mock 麦克风——按下发言键后先有 `mic_ready{ready:false}`（“准备中”），
/// 麦克风出第一个采样块后才有 `mic_ready{ready:true}`（前端据此开始计时）；一次采集只一条 true。
#[tokio::test]
async fn e2e_wiring_mic_ready_event_follows_first_mic_block() {
    let r = rig(Opts::default()).await;
    let ready = |r: &Rig| -> Vec<bool> {
        r.events()
            .into_iter()
            .filter_map(|o| match o {
                Outbound::Ui(UiOut::MicReady(e)) => Some(e.data.ready),
                _ => None,
            })
            .collect()
    };
    assert!(r.mock.hotkey.press(HK_HOLD, 0));
    assert!(
        wait_until(5, || r.mock.mic.is_active()).await,
        "按下后麦克风被打开"
    );
    assert!(
        wait_until(5, || ready(&r) == vec![false]).await,
        "麦克风还没出样本：只有“准备中”（ready=false）"
    );
    for _ in 0..4 {
        assert!(r.mock.mic.push_samples(vec![0.3; 1_600]));
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        wait_until(5, || ready(&r) == vec![false, true]).await,
        "第一个采样块到达后才 ready=true，且只一次：{:?}",
        ready(&r)
    );
    assert!(r.mock.hotkey.release(HK_HOLD, 0));
    r.shutdown();
}
