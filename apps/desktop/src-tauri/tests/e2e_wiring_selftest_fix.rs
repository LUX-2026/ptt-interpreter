//! 组合根装配测试·自测自动修复 + 自动触发（V2-8c：G22 修复、G26 会议探针、G27 触发调度、G25、`TrayState.selftest`）：真实 `compose` + mock 平台。
//! - 自动修复四项各一例（旁听被系统暂停/模型/网络重连/麦克风回落通知）；用户自己点的暂停（D55）绝不自动恢复（负向）；
//! - 触发源（设备变化/唤醒/全停恢复/错误/旁听健康/会议软件/启动）各一行；全停时不触发、不消耗节流额度；节流表驱动；
//! - 自动触发通过 = 只写 `selftest.last`；不通过 → `TrayState.selftest` 带 issues + 图标三角角标；
//! - "不会自动做"的五类（切麦克风、改系统输出、改 BlackHole 采样率、改系统设置、强开性能功能）各有"不会发生"的断言。
//!
//! 模型修复（`models_repair`）的真实下载路径不在这里跑（会碰网络）：引擎级用例见 `selftest/fix/tests.rs`，
//! `repair_required_models` 在无应用数据目录（全内存装配）时直接 `Failed`，不碰网络。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
use common::*;

use std::sync::atomic::Ordering;
use std::time::Duration;

use ptt_app::ipc::Outbound;
use ptt_app::ipc_events::UiOut;
use ptt_app::ipc_selftest::start_inner;
use ptt_app::listen::fakes::wait_until;
use ptt_app::selftest::trigger::{Outcome, Skip, Source};
use ptt_platform::{
    AudioDevice, DeviceId, PermKind, PermState, PermissionManager, Transport, VirtualMicProvider,
    VmicState,
};
use serde_json::json;

fn present(r: &Rig) {
    r.mock.vmic.set_state(VmicState::Present {
        device_id: DeviceId("vmic".into()),
    });
}

fn auto() -> Opts {
    Opts {
        // UX-8 起旁听默认关；触发源用例需要旁听真的 boot（显式打开）。
        patch: json!({"speak": {"passthrough": "auto"}, "onboarding": {"done": true, "guided": true}, "listen": {"enabled": true}}),
        grant_mic: true,
        auto_selftest: true,
        ..Opts::default()
    }
}

fn done(r: &Rig) -> Vec<ptt_app::selftest::SelftestDoneData> {
    r.events()
        .into_iter()
        .filter_map(|o| match o {
            Outbound::Ui(UiOut::SelftestDone(e)) => Some(e.data),
            _ => None,
        })
        .collect()
}

fn fixes(r: &Rig) -> Vec<ptt_app::selftest::SelftestFixData> {
    r.events()
        .into_iter()
        .filter_map(|o| match o {
            Outbound::Ui(UiOut::SelftestFix(e)) => Some(e.data),
            _ => None,
        })
        .collect()
}

fn progress_count(r: &Rig) -> usize {
    r.events()
        .into_iter()
        .filter(|o| matches!(o, Outbound::Ui(UiOut::SelftestProgress(_))))
        .count()
}

fn svc(r: &Rig) -> std::sync::Arc<ptt_app::selftest::service::SelfTestService> {
    r.root.state.services().selftest.get().unwrap().clone()
}

fn trig(r: &Rig) -> std::sync::Arc<ptt_app::selftest::trigger::AutoTrigger> {
    r.root.state.services().auto_selftest.get().unwrap().clone()
}

/// 等第 `n` 次运行结束（done 事件数 ≥ n 且单例槽已释放）。
async fn wait_runs(r: &Rig, n: usize, secs: u64) -> bool {
    wait_until(secs, || done(r).len() >= n && svc(r).running_id().is_none()).await
}

/// 虚拟麦在位；`listen`：同时起旁听，并摘掉旁听健康→自动触发的钩子（夹具没有真实采集帧 = 当前没有系统输出，
/// 旁听 actor 3 秒后只会报 `idle`（正常空闲，不触发自测）；这里摘钩子是为了不让夹具环境噪声干扰按次数的断言，
/// 专测该触发源的用例自己装配）。返回此刻已有的自测次数（用例里的次数断言都相对它）。
async fn boot(r: &Rig, listen: bool) -> usize {
    present(r);
    // 夹具没有语音模型：启动/唤醒/起旁听都会报 `E_MODEL_MISSING`（原因键 model）而自动触发一次。先把这一因的额度用掉并等它跑完，
    // 之后同因事件都被节流，用例里的触发就只来自用例自己。
    let t = trig(r);
    for _ in 0..100 {
        if t.notify(Source::Error("model".into())) != Outcome::Skipped(Skip::Running) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(wait_until(20, || svc(r).running_id().is_none()).await);
    if listen {
        let a = r.root.state.listen_boot();
        r.emit_applied(&a);
        r.root
            .state
            .services()
            .quick
            .set_health_hook(std::sync::Arc::new(|_| {}));
    }
    assert!(wait_until(8, || r.writer.floor_samples.load(Ordering::SeqCst) > 0).await);
    assert!(wait_until(20, || svc(r).running_id().is_none()).await);
    done(r).len()
}

fn translate_500() -> wiremock::Mock {
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .respond_with(wiremock::ResponseTemplate::new(500))
}

// ───────────── 自动修复 ─────────────

#[tokio::test]
async fn e2e_wiring_selftest_fix_listen_resume_only_for_system_pause_never_for_user_pause() {
    let r = rig(auto()).await;
    let base = boot(&r, true).await;
    // 系统/故障暂停 → 自动恢复，告知"旁听已自动继续"
    let a = r.root.state.listen_pause_by_system().unwrap();
    r.emit_applied(&a);
    assert!(r.root.state.selftest_listen().1, "确实暂停了");
    assert!(r.root.state.selftest_listen_paused_by_system());
    start_inner(&r.root.state, "manual").unwrap();
    assert!(wait_runs(&r, base + 1, 20).await);
    let d = &done(&r)[base];
    assert!(
        d.fixes.iter().any(|f| f.id == "listen_resume"),
        "{:?}",
        d.fixes
    );
    assert!(!d.issues.iter().any(|i| i.id == "listen_paused"));
    assert!(!r.root.state.selftest_listen().1, "旁听已被自动恢复");
    assert!(fixes(&r).iter().any(|f| f.id == "listen_resume" && f.done));
    // 用户自己点的暂停（D55）：绝不自动恢复，作为"还差一步"[继续]
    let a = r.root.state.listen_pause().unwrap();
    r.emit_applied(&a);
    assert!(!r.root.state.selftest_listen_paused_by_system());
    start_inner(&r.root.state, "manual").unwrap();
    assert!(wait_runs(&r, base + 2, 20).await);
    let d = &done(&r)[base + 1];
    assert!(
        d.issues.iter().any(|i| i.id == "listen_paused"),
        "{:?}",
        d.issues
    );
    assert!(d.fixes.is_empty());
    assert!(r.root.state.selftest_listen().1, "用户暂停保持暂停");
    // 自动触发同样不会替用户恢复
    // 允许丢弃：事件/消息发送，接收端已退出时不视为失败
    let _ = trig(&r).notify(Source::Resume);
    assert!(wait_runs(&r, base + 3, 20).await);
    assert!(r.root.state.selftest_listen().1);
    assert!(done(&r)[base + 2]
        .issues
        .iter()
        .any(|i| i.id == "listen_paused"));
    r.shutdown();
}

#[tokio::test]
async fn e2e_wiring_selftest_fix_net_retry_reconnects_through_the_real_translator() {
    let r = rig(auto()).await;
    let base = boot(&r, false).await;
    // 事件驱动、不靠墙钟：翻译服务对前 3 个请求回 500，之后恢复。
    // 3 = 自测里“一次翻译往返”在翻译器内部的全部尝试（首次 + `RetryPolicy::max_retries`=2 次内部重试，各自打到服务），
    // 所以自测的第一次往返恰好以 Down 结束，随后 `net_retry` 的第 1 次重试（真实 1 秒间隔）必然成功，与调度快慢无关。
    // （旧写法“首个请求后 sleep 1.5s 再恢复”恰与翻译器内部第 3 次尝试 ≈1.3–1.6s 重合，
    // 偶尔让首次往返直接成功，于是没有 net_retry 修复记录——测试时序脆弱，不是重连逻辑的 bug。）
    r.srv.reset().await;
    let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let h = hits.clone();
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path("/v1/chat/completions"))
        .respond_with(move |_: &wiremock::Request| {
            if h.fetch_add(1, Ordering::SeqCst) < 3 {
                wiremock::ResponseTemplate::new(500)
            } else {
                wiremock::ResponseTemplate::new(200)
                    .set_body_raw(ok_body("Hello").into_bytes(), "application/json")
            }
        })
        .mount(&r.srv)
        .await;
    start_inner(&r.root.state, "manual").unwrap();
    assert!(wait_runs(&r, base + 1, 30).await);
    let d = &done(&r)[base];
    assert!(
        !d.issues.iter().any(|i| i.id == "net_down"),
        "重试后应已重连：{:?} {:?}",
        d.issues,
        d.fixes
    );
    assert!(d.fixes.iter().any(|f| f.id == "net_retry"), "{:?}", d.fixes);
    assert!(d.fixes.iter().any(|f| f.message.contains("网络已自动重连")));
    r.shutdown();
}

#[tokio::test]
async fn e2e_wiring_selftest_fix_net_retry_gives_up_after_three_tries() {
    let r = rig(auto()).await;
    let base = boot(&r, false).await;
    r.srv.reset().await;
    translate_500().mount(&r.srv).await;
    start_inner(&r.root.state, "manual").unwrap();
    assert!(wait_runs(&r, base + 1, 40).await);
    let d = &done(&r)[base];
    assert!(
        d.issues.iter().any(|i| i.id == "net_down"),
        "{:?}",
        d.issues
    );
    assert!(d.fixes.is_empty());
    assert_eq!(d.verdict, "fail");
    r.shutdown();
}

#[tokio::test]
async fn e2e_wiring_selftest_fix_mic_fallback_is_announced_and_revert_is_user_only() {
    let usb = || AudioDevice {
        id: DeviceId("usbin".into()),
        uid: "uid-usb".into(),
        name: "USB Mic".into(),
        is_input: true,
        is_output: false,
        transport: Transport::Usb,
    };
    let mut o = auto();
    o.patch = json!({"speak": {"passthrough": "auto"}, "onboarding": {"done": true, "guided": true},
        "devices": {"mic_uid": "uid-usb"}});
    let r = rig(o).await;
    // 允许丢弃：等待后台任务/线程结束，结果不参与断言
    let _ = boot(&r, false).await;
    // 插上所选麦克风，再拔掉：设备变化（去抖 3 秒）与 E_DEVICE_LOST 都会自动触发自测（trigger=device/error，哪个先到都行）
    r.mock.output.add_device(usb());
    tokio::time::sleep(Duration::from_millis(1_200)).await;
    r.mock.output.remove_device(&DeviceId("usbin".into()));
    // 夹具启动时所选麦克风还没插：那一次自动自测也会通知（但不知道原设备名）；这里只认知道名字的那条。
    let notice = |d: &ptt_app::selftest::SelftestDoneData| {
        d.fixes
            .iter()
            .find(|f| f.id == "device_fallback_notice" && f.message.contains("USB Mic"))
            .cloned()
    };
    assert!(
        wait_until(25, || done(&r).iter().any(|d| notice(d).is_some())).await,
        "拔掉所选麦克风后自动触发的自测应通知回落"
    );
    let f = done(&r).iter().find_map(notice).unwrap();
    assert!(f.message.contains("USB Mic"), "{}", f.message);
    assert_eq!(f.can_revert, None, "原设备还没回来：没有 [改回]");
    assert!(svc(&r).last().is_some());
    // [改回] 只在用户点按钮时才动作；原设备不在时点了也什么都不会发生（"原设备回来后给 [改回]"的事实判定见
    // `crates/platform` 的 `device_events_mic_fallback_*` 与 `selftest/fix/tests.rs`；本夹具的设备清单没有"系统默认输入"，
    // 原设备一回来管理器就直接选回它，走不到"回来了但没改回"）。
    assert!(wait_until(20, || svc(&r).running_id().is_none()).await);
    let mic_now = r.root.pump.current_mic();
    assert!(!svc(&r).device_revert(), "没有可改回的：返回 false");
    assert_eq!(r.root.pump.current_mic(), mic_now);
    r.shutdown();
}

// ───────────── 触发源 ─────────────

#[tokio::test]
async fn e2e_wiring_selftest_trigger_resume_after_panic_and_nothing_while_stopped() {
    let r = rig(auto()).await;
    let base = boot(&r, true).await;
    let progress0 = progress_count(&r);
    let a = r.root.state.panic_stop();
    r.emit_applied(&a);
    assert!(wait_until(8, || r.root.state.stopped()).await);
    // 全停期间：全部触发源都不跑、不发事件（也不消耗节流额度）
    let t = trig(&r);
    for s in [
        Source::Meeting("zoom".into()),
        Source::Error("device_lost".into()),
        Source::Resume,
        Source::Device,
        Source::Wake,
    ] {
        assert_eq!(t.notify(s), Outcome::Skipped(Skip::Stopped));
    }
    // 真实事件源（唤醒/设备变化）同样不触发
    r.mock.power.wake();
    r.mock.output.add_device(AudioDevice {
        id: DeviceId("x".into()),
        uid: "uid-x".into(),
        name: "X".into(),
        is_input: true,
        is_output: false,
        transport: Transport::Usb,
    });
    tokio::time::sleep(Duration::from_millis(4_500)).await;
    assert!(
        done(&r).len() == base && progress_count(&r) == progress0,
        "全停期间自动触发一次都不能跑（一键全停=真停）"
    );
    assert_eq!(
        start_inner(&r.root.state, "device")
            .unwrap()
            .rejected
            .as_deref(),
        Some("stopped")
    );
    // 从全停恢复：自动触发一次，trigger=resume
    let (res, a) = r.root.state.panic_resume();
    r.emit_applied(&a);
    assert!(res.resumed);
    assert!(wait_runs(&r, base + 1, 20).await, "恢复后应自动测一次");
    assert_eq!(svc(&r).last().unwrap().trigger, "resume");
    // 全停期间没有消耗节流额度：同一软件现在还能触发
    assert!(matches!(
        t.notify(Source::Meeting("zoom".into())),
        Outcome::Fired("meeting") | Outcome::Skipped(Skip::Running)
    ));
    r.shutdown();
}

#[tokio::test]
async fn e2e_wiring_selftest_trigger_error_meeting_and_listen_health_are_throttled_per_cause() {
    let r = rig(auto()).await;
    let base = boot(&r, false).await;
    // "没声音没字幕"类错误 → trigger=error；同因 10 分钟 ≤ 1 次
    let code = ptt_core::ErrorCode::parse("E_DEVICE_LOST").unwrap();
    // 允许丢弃：测试装配返回值不参与断言
    let _ = r.root.state.error_out(code, None);
    assert!(wait_runs(&r, base + 1, 20).await);
    assert_eq!(svc(&r).last().unwrap().trigger, "error");
    // 允许丢弃：测试装配返回值不参与断言
    let _ = r.root.state.error_out(code, None);
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(done(&r).len(), base + 1, "同因 10 分钟内不再触发");
    // 翻译慢这类错误不属于"没声音没字幕"：不触发
    // 允许丢弃：测试装配返回值不参与断言
    let _ = r
        .root
        .state
        .error_out(ptt_core::ErrorCode::parse("E_TR_TIMEOUT").unwrap(), None);
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(done(&r).len(), base + 1);
    // 会议软件启动（G26 探针事件）：同软件 10 分钟 ≤ 1 次，不同软件各自一次
    let t = trig(&r);
    assert_eq!(
        t.notify(Source::Meeting("zoom".into())),
        Outcome::Fired("meeting")
    );
    assert!(wait_runs(&r, base + 2, 20).await);
    assert_eq!(svc(&r).last().unwrap().trigger, "meeting");
    assert_eq!(
        t.notify(Source::Meeting("zoom".into())),
        Outcome::Skipped(Skip::Throttled)
    );
    assert_eq!(
        t.notify(Source::Meeting("teams".into())),
        Outcome::Fired("meeting")
    );
    assert!(wait_runs(&r, base + 3, 20).await);
    r.shutdown();
}

#[tokio::test]
async fn e2e_wiring_selftest_trigger_listen_health_fault_is_throttled_per_cause() {
    let r = rig(auto()).await;
    // 不摘旁听健康钩子：它本身就是触发源。夹具没有真实采集帧 = 当前没有系统输出，旁听 actor 只会报 `idle`（正常空闲）。
    present(&r);
    let a = r.root.state.listen_boot();
    r.emit_applied(&a);
    let errors = |r: &Rig| {
        trig(r)
            .fired_log()
            .iter()
            .filter(|t| **t == "error")
            .count()
    };
    // 一次“没声音没字幕”类错误（缺模型）→ trigger=error 一次，作为后续按因节流的基准。
    // e2e 夹具的识别/VAD 是替身，不会自己报模型缺失，这里经真实错误出口造一次。
    // 允许丢弃：测试装配的事件返回值不参与断言
    let _ = r
        .root
        .state
        .error_out(ptt_core::ErrorCode::parse("E_MODEL_MISSING").unwrap(), None);
    assert!(
        wait_until(25, || errors(&r) >= 1).await,
        "{:?}",
        trig(&r).fired_log()
    );
    assert!(wait_until(25, || svc(&r).running_id().is_none()).await);
    let q = &r.root.state.services().quick;
    let n = errors(&r);
    // 没有系统输出（actor 报 idle）不是故障：不得因此触发自测
    tokio::time::sleep(Duration::from_millis(4_000)).await;
    assert_eq!(
        errors(&r),
        n,
        "idle 不得触发自测：{:?}",
        trig(&r).fired_log()
    );
    // 真故障才触发：疑似“系统音频录制”失效 → 原因键 listen_perm_lost，算一次
    q.set_health(ptt_app::quick::ListenHealth::PermLost);
    assert!(wait_until(15, || errors(&r) == n + 1).await);
    assert!(wait_until(25, || svc(&r).running_id().is_none()).await);
    let m = errors(&r);
    // 同因 10 分钟内不再触发：来回切换健康状态也只算一次
    q.set_health(ptt_app::quick::ListenHealth::Ok);
    q.set_health(ptt_app::quick::ListenHealth::PermLost);
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(errors(&r), m);
    // 共享屏幕时字幕窗被藏不算故障；"太安静"是另一因，可再触发
    q.set_health(ptt_app::quick::ListenHealth::SharingHidden);
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(errors(&r), m);
    q.set_health(ptt_app::quick::ListenHealth::TooQuiet);
    assert!(wait_until(15, || errors(&r) == m + 1).await);
    r.shutdown();
}

#[tokio::test]
async fn e2e_wiring_selftest_trigger_wake_and_startup_once() {
    let r = rig(auto()).await;
    // 允许丢弃：等待后台任务/线程结束，结果不参与断言
    let _ = boot(&r, false).await;
    // 系统唤醒：等 3 秒让设备稳定后自测一次
    r.mock.power.wake();
    assert!(
        wait_until(20, || trig(&r).fired_log().contains(&"wake")).await,
        "唤醒应自动触发（trigger=wake）：{:?}",
        trig(&r).fired_log()
    );
    assert!(wait_until(20, || svc(&r).running_id().is_none()).await);
    // 启动：引导已完成 ∧ 上次没通过 → 等 8 秒让服务就绪后测一次；上次通过则不测；本进程只判一次
    let t = trig(&r);
    r.mock
        .perms
        .set_state(PermKind::Microphone, PermState::Denied);
    assert_eq!(t.notify(Source::Resume), Outcome::Fired("resume"));
    assert!(wait_until(20, || svc(&r).running_id().is_none()).await);
    assert_eq!(svc(&r).last().unwrap().done.verdict, "fail");
    assert_eq!(t.notify(Source::Startup), Outcome::Scheduled);
    assert_eq!(t.notify(Source::Startup), Outcome::Skipped(Skip::Throttled));
    assert!(
        wait_until(20, || t.fired_log().contains(&"startup")).await,
        "启动应自动测一次（trigger=startup）：{:?}",
        t.fired_log()
    );
    r.shutdown();
}

// ───────────── 通过静默、不通过上托盘角标 ─────────────

#[tokio::test]
async fn e2e_wiring_selftest_auto_pass_is_silent_and_failure_reaches_tray_state_and_badge() {
    let r = rig(auto()).await;
    let base = boot(&r, false).await;
    let t = trig(&r);
    // 通过 = 只写 selftest.last：无 toast、无角标
    assert_eq!(t.notify(Source::Resume), Outcome::Fired("resume"));
    assert!(wait_runs(&r, base + 1, 20).await);
    let snap = r.root.state.tray_state().selftest.expect("测过后有摘要");
    assert_eq!(
        snap.last_at,
        Some(u64::try_from(done(&r)[base].at).unwrap())
    );
    assert!(
        matches!(snap.verdict.as_deref(), Some("ok" | "unverified")),
        "{snap:?}"
    );
    assert!(snap.issues.is_empty(), "{snap:?}");
    assert!(
        !r.has(|o| matches!(o, Outbound::QuickToast(_))),
        "自动触发通过：无任何弹窗"
    );
    // 通过不改变角标（夹具本身缺模型横幅等，基线可能已有三角：只比"带不带自测摘要"）
    let st = r.root.state.tray_state();
    let mut stripped = st.clone();
    stripped.selftest = None;
    assert_eq!(
        ptt_app::tray::icon_spec_of(&st).0.badge,
        ptt_app::tray::icon_spec_of(&stripped).0.badge,
        "通过不影响角标"
    );
    // 不通过：麦克风权限被关 → TrayState.selftest 带 issues、图标三角
    r.mock
        .perms
        .set_state(PermKind::Microphone, PermState::Denied);
    assert_eq!(t.notify(Source::Resume), Outcome::Fired("resume"));
    assert!(wait_runs(&r, base + 2, 20).await);
    let snap = r.root.state.tray_state().selftest.unwrap();
    assert_eq!(snap.verdict.as_deref(), Some("problem"));
    assert!(snap.issues.contains(&"perm_mic".to_string()), "{snap:?}");
    let (spec, _) = ptt_app::tray::icon_spec_of(&r.root.state.tray_state());
    assert_eq!(spec.badge, ptt_app::tray::IconBadge::Warn);
    r.shutdown();
}

// ───────────── 不会自动做的五类 ─────────────

#[tokio::test]
async fn e2e_wiring_selftest_fix_never_does_the_five_forbidden_things() {
    // 制造问题：麦克风权限被拒；跑自测（手动 + 自动），之后一切用户可见设置/系统状态原样。
    let r = rig(auto()).await;
    let base = boot(&r, false).await;
    r.mock
        .perms
        .set_state(PermKind::Microphone, PermState::Denied);
    let svc_ = r.root.state.services();
    let cfg0 = svc_.config.get().as_value().clone();
    let mic0 = r.root.pump.current_mic();
    let vmic0 = r.mock.vmic.detect().ok().map(|s| format!("{s:?}"));
    let writes0 = (
        r.writer.samples.load(Ordering::SeqCst),
        r.opener.opens.load(Ordering::SeqCst),
    );
    start_inner(&r.root.state, "manual").unwrap();
    assert!(wait_runs(&r, base + 1, 20).await);
    // 允许丢弃：事件/消息发送，接收端已退出时不视为失败
    let _ = trig(&r).notify(Source::Device);
    // 允许丢弃：事件/消息发送，接收端已退出时不视为失败
    let _ = trig(&r).notify(Source::Wake);
    // 允许丢弃：事件/消息发送，接收端已退出时不视为失败
    let _ = trig(&r).notify(Source::Resume);
    tokio::time::sleep(Duration::from_millis(4_500)).await;
    assert!(wait_until(15, || svc(&r).running_id().is_none()).await);
    let d = &done(&r)[base];
    assert!(
        d.issues.iter().any(|i| i.id == "perm_mic"),
        "{:?}",
        d.issues
    );
    // ① 不切麦克风
    assert_eq!(r.root.pump.current_mic(), mic0, "自测不切换麦克风");
    // ② 不改系统声音输出 / ④ 不改系统设置：平台层没有任何 set 面（`output_device_get` 无 set）；权限原样（不自动申请）
    assert_eq!(
        r.mock.perms.state(PermKind::Microphone),
        PermState::Denied,
        "自测不替用户去授权/改系统权限"
    );
    // ③ 不改 BlackHole（驱动状态/重开写端/写样本）
    assert_eq!(r.mock.vmic.detect().ok().map(|s| format!("{s:?}")), vmic0);
    assert_eq!(
        r.opener.opens.load(Ordering::SeqCst),
        writes0.1,
        "不重开虚拟麦写端"
    );
    assert_eq!(
        r.writer.samples.load(Ordering::SeqCst),
        writes0.0,
        "不向虚拟麦写样本"
    );
    // ⑤ 不强开性能功能：一切用户配置原样（含 perf.*、devices.*、speak.*）。
    // `onboarding.pending/done` 与 `ui.pack_notice` 是系统按事实重算的派生键（票 22），
    // 权限被拒后自测期间的重算会更新它们，不属于“改用户配置”。
    let strip_derived = |v: &serde_json::Value| {
        let mut v = v.clone();
        if let Some(o) = v.get_mut("onboarding").and_then(|x| x.as_object_mut()) {
            o.remove("pending");
            o.remove("done");
        }
        if let Some(u) = v.get_mut("ui").and_then(|x| x.as_object_mut()) {
            u.remove("pack_notice");
        }
        v
    };
    let cfg1 = svc_.config.get().as_value().clone();
    assert_eq!(
        strip_derived(&cfg0),
        strip_derived(&cfg1),
        "自测不改任何用户配置"
    );
    r.shutdown();
}

// ───────────── G25 ─────────────

#[tokio::test]
async fn e2e_wiring_diagnostics_preview_is_static_whitelist_and_matches_the_bundle() {
    let p = ptt_app::ipc_settings::diagnostics_preview().unwrap();
    assert_eq!(
        p.items.len(),
        ptt_core::diagnostics::DiagnosticBundle::manifest().len()
    );
    assert!(p.excluded.iter().any(|e| e.contains("识别出的文字")));
    assert!(p.items.iter().all(|i| i.included));
}
