//! 组合根装配测试·确认窗补完（V2-5）：真实 `compose()`（真实发言 actor + 真实 genai 翻译后端打本地假接口 + 真实合成链/虚拟麦写入）。
//! 覆盖：确认请求里预计时长/音色/语速真实填充、回译核对（异步事件/失败静默/走同一翻译通道）、
//! 真“重录”（丢弃本句并回到免按住的锁定录音，再按一次发言键即出下一句）、本句语速覆盖真的改变合成时长且只影响这一句。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
use common::*;

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use ptt_app::ipc::{Outbound, PhaseDto};
use ptt_app::ipc_events::UiOut;
use ptt_app::listen::fakes::wait_until;
use ptt_app::listen::ports::{AsrFactory, AsrOut, ListenAsr};
use ptt_app::speak::commands as cmds;
use ptt_app::speak::hotkeys::HK_HOLD;
use ptt_app::speak::{Input, SecretText, UttOverride, UttVoice};
use wiremock::matchers::{method, path};
use wiremock::{Mock, ResponseTemplate};

fn backtranslations(r: &Rig) -> Vec<ptt_app::ipc_events::ConfirmBacktranslationData> {
    r.events()
        .into_iter()
        .filter_map(|o| match o {
            Outbound::Ui(UiOut::ConfirmBacktranslation(e)) => Some(e.data),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn e2e_wiring_confirm_request_is_filled_and_backtranslation_flows_through_the_same_translator(
) {
    let r = rig(Opts::default()).await;
    let rt = r.root.speak.as_ref().expect("发言运行时应已启动").clone();
    r.hold_and_speak(600).await;
    assert!(wait_until(8, || !r.confirm_requests().is_empty()).await);
    let cr = r.confirm_requests().remove(0).data;
    // 预计时长/音色标签/语速：不再恒为空
    assert_eq!(
        cr.voice.as_deref(),
        Some("固定音色"),
        "夹具没有声音包 → 固定音色"
    );
    assert_eq!(cr.rate, Some(1.0));
    assert!(
        cr.est_seconds.is_some_and(|s| s > 0.0),
        "{:?}",
        cr.est_seconds
    );

    // 回译：异步事件，文本经同一翻译后端（假接口收到第 2 个请求）
    let before = r.srv.received_requests().await.unwrap().len();
    cmds::backtranslate(&rt, cr.utt_id, "Translated text".into());
    assert!(
        wait_until(8, || !backtranslations(&r).is_empty()).await,
        "应收到 confirm_backtranslation"
    );
    let b = backtranslations(&r).remove(0);
    assert_eq!(b.utt_id, cr.utt_id);
    assert_eq!(b.text.as_deref(), Some("Translated text"));
    assert_eq!(
        r.srv.received_requests().await.unwrap().len(),
        before + 1,
        "回译只走既有翻译通道，一次请求"
    );
    // 回译不改变确认状态：仍在等用户
    assert_eq!(r.last_speak_phase(), Some(PhaseDto::AwaitConfirm));

    // 翻译接口坏了：静默 None，窗口照常可发送
    r.srv.reset().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&r.srv)
        .await;
    cmds::backtranslate(&rt, cr.utt_id, "Translated text".into());
    assert!(
        wait_until(20, || backtranslations(&r).len() >= 2).await,
        "失败也要有一条 text=None 的事件，前端据此静默回退"
    );
    assert_eq!(backtranslations(&r)[1].text, None);
    assert_eq!(r.last_speak_phase(), Some(PhaseDto::AwaitConfirm));
    cmds::confirm_discard(&rt, None);
    r.shutdown();
}

#[tokio::test]
async fn e2e_wiring_confirm_rerecord_discards_and_reopens_a_hands_free_capture() {
    let r = rig(Opts::default()).await;
    let rt = r.root.speak.as_ref().expect("发言运行时应已启动").clone();
    r.hold_and_speak(600).await;
    assert!(wait_until(8, || !r.confirm_requests().is_empty()).await);
    assert!(!r.mock.mic.is_active());

    cmds::confirm_rerecord(&rt, None);
    // 丢弃本句并回到“待说话”：免按住的锁定录音（麦克风重新打开，相位 Locked）
    assert!(
        r.wait(r.speak_phase(PhaseDto::Locked)).await,
        "重录应进入锁定录音：{:?}",
        r.last_speak_phase()
    );
    assert!(
        wait_until(5, || r.mock.mic.is_active()).await,
        "重录后平台麦克风应被打开"
    );
    assert_eq!(
        r.writer.samples.load(Ordering::SeqCst),
        0,
        "被丢弃的那句不能说出口"
    );
    // 说一句，再按一次发言键结束 → 识别/翻译 → 新的确认请求
    for _ in 0..6 {
        assert!(r.mock.mic.push_samples(vec![0.3; 1_600]));
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(r.mock.hotkey.press(HK_HOLD, 0));
    assert!(r.mock.hotkey.release(HK_HOLD, 0));
    assert!(
        wait_until(8, || r.confirm_requests().len() >= 2).await,
        "第二句应出现新的确认请求"
    );
    assert!(
        wait_until(5, || !r.mock.mic.is_active()).await,
        "再按发言键后必须关麦"
    );
    assert_ne!(
        r.confirm_requests()[0].data.utt_id,
        r.confirm_requests()[1].data.utt_id
    );
    cmds::confirm_discard(&rt, None);
    r.shutdown();
}

#[tokio::test]
async fn e2e_wiring_confirm_send_rate_override_changes_that_sentence_only() {
    // #145：基线取配置下限 0.7、覆盖取上限 1.5（两端都合法，差 2.14×）。
    // 1.0 vs 1.5 的样本数分布会重叠（见下），拉开合法区间才让「这句更快 / 下句恢复」稳定可分。
    let opts = Opts {
        patch: serde_json::json!({"voice": {"speed": 0.7}}),
        ..Opts::default()
    };
    let r = rig(opts).await;
    let rt = r.root.speak.as_ref().expect("发言运行时应已启动").clone();
    let written = || r.writer.samples.load(Ordering::SeqCst);

    // 第一句：按设置（语速 0.7）
    r.hold_and_speak(600).await;
    assert!(wait_until(8, || !r.confirm_requests().is_empty()).await);
    cmds::confirm_send(&rt, None, None);
    assert!(wait_until(15, || written() > 0).await);
    r.settle_idle().await;
    let normal = written();
    assert!(normal > 0);

    // 第二句：本句语速 1.5（只影响这一句）
    r.hold_and_speak(600).await;
    assert!(wait_until(8, || r.confirm_requests().len() >= 2).await);
    cmds::confirm_send_with(
        &rt,
        None,
        None,
        UttOverride {
            voice: Some(UttVoice::Fixed),
            rate: Some(1.5),
        },
    );
    assert!(wait_until(15, || written() > normal).await);
    r.settle_idle().await;
    let fast = written() - normal;

    // #145：语速 1.5 的音频必须显著短于按设置（0.7）的一句；第三句恢复后必须回到基线。
    //
    // 阈值由实测分布定：旧断言用 0.8 把「覆盖句 / 基线句」分开。1.0 vs 1.5 的 48+ 轮同机测量
    // 里 fast/normal 最大到 0.864242、third/normal 最小 0.866863——两个分布几乎相接，
    // 取中点 0.862 仍在 20 轮验证里红过一次（fast=30156 normal=34893 = 0.864242），
    // 说明 1.0 vs 1.5 无法稳定分界。`UttOverride::parse_rate` 只接受 0.7–1.5（不能再拉大覆盖），
    // 因此把基线放到配置下限 0.7、覆盖仍取上限 1.5（差 2.14×）。
    // 24 轮同机测量：fast/normal ∈ [0.526875, 0.651078]（p95 = 0.631150），
    // third/normal ∈ [0.906726, 1.133242]（p95 = 1.090248）。间隙中点 0.778902，取 0.78：
    // 高于 fast 最大值 12.89pp，低于 third 最小值 12.67pp。
    assert!(
        fast * 50 < normal * 39, // fast / normal < 0.78
        "本句语速 1.5 的音频必须明显短于按设置的一句：fast={fast} normal={normal} ratio={:.6}",
        fast as f64 / normal as f64
    );

    // 第三句：覆盖已清除，恢复按设置（语速 0.7）
    r.hold_and_speak(600).await;
    assert!(wait_until(8, || r.confirm_requests().len() >= 3).await);
    let before = written();
    cmds::confirm_send(&rt, None, None);
    assert!(wait_until(15, || written() > before).await);
    r.settle_idle().await;
    let third = written() - before;
    assert!(
        third * 50 > normal * 39, // third / normal > 0.78
        "覆盖清除后必须回到设置语速：third={third} normal={normal} ratio={:.6}",
        third as f64 / normal as f64
    );
    r.shutdown();
}

/// 组合矩阵：本地确认态 × 全停 / 会话结束。
/// 契约：`spec/state-machine/01a-speak-table-confirm.md`「删除/清空」——Cancel/PanicStop 清空确认；
/// 确认句不发送、不落库、不进会议记录。此前只有「确认/重录/放弃」的断言，
/// 没有「确认态被杀 ● 全停/会话结束」的装配断言。
#[tokio::test]
async fn e2e_wiring_local_confirm_discarded_by_panic_and_session_end() {
    let r = rig(Opts::default()).await;
    // 生产路径：应用启动即常开旁听（`listen_boot`）——此后记录起止不启停发言链路
    //（「会话只管记录，不卡功能」：`SpeakPipeline::session_ended` 在 `live` 时有意不下发 `Input::SessionEnd`）。
    let boot = r.root.state.listen_boot();
    r.emit_applied(&boot);
    let rt = r.root.speak.as_ref().expect("发言运行时应已启动").clone();
    let (sid, start) = r.root.state.session_start().unwrap();
    r.emit_applied(&start);
    let sid = i64::try_from(sid).unwrap();
    let speak_rows = |sid: i64| {
        r.root
            .state
            .services()
            .store
            .lock()
            .unwrap()
            .list_utterances(sid)
            .into_iter()
            .filter(|u| u.chain == ptt_store::ChainKind::Speak)
            .count()
    };

    // ① 确认态 × 全停：不发送、不落库、不出声；解锁后旧确认键也不得把句子送出去。
    r.hold_and_speak(500).await;
    assert!(
        wait_until(8, || !r.confirm_requests().is_empty()).await,
        "识别→翻译后应进入确认态"
    );
    let utt = r.confirm_requests().last().unwrap().data.utt_id;
    r.root.state.panic_stop();
    assert!(
        wait_until(5, || r.last_speak_phase() == Some(PhaseDto::Idle)).await,
        "全停后确认态应立即结束（确认行撤回）"
    );
    assert!(r.root.state.output_unlock(), "全停锁定应可显式解除");
    cmds::confirm_send(&rt, Some(utt), None);
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(
        speak_rows(sid),
        0,
        "全停丢弃的确认句不得落库（迟到的 confirm_send 也不得复活）"
    );
    assert_eq!(
        r.writer.samples.load(Ordering::SeqCst),
        0,
        "全停丢弃的确认句不得出声"
    );

    // ② 确认态 × 会话结束（常开模式）：结束记录**不打断**确认态；用户仍点发送则照常出声，
    // 但没有记录区间就不落库。契约与代码的偏差（01a/05 字面说 SessionEnd 清确认，常开模式下
    // 不下发）已登记，见 git 历史。
    r.settle_idle().await;
    r.hold_and_speak(500).await;
    assert!(
        wait_until(8, || r.confirm_requests().len() >= 2).await,
        "第二句应再次进入确认态"
    );
    let end = r.root.state.session_end();
    r.emit_applied(&end);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        r.last_speak_phase(),
        Some(PhaseDto::AwaitConfirm),
        "常开模式下结束记录不得打断确认态（会话只管记录）"
    );
    assert_eq!(
        r.writer.samples.load(Ordering::SeqCst),
        0,
        "结束记录不会自行放行暂存译音"
    );
    cmds::confirm_send(&rt, None, None);
    assert!(
        wait_until(8, || r.writer.samples.load(Ordering::SeqCst) > 0).await,
        "结束记录后确认发送仍应正常出声（不卡功能）"
    );
    assert!(
        wait_until(5, || r.last_speak_phase() == Some(PhaseDto::Idle)).await,
        "确认发送完成后应回到空闲"
    );
    assert_eq!(speak_rows(sid), 0, "没有记录区间（会话已结束）就不落库");
    let before3 = r.writer.samples.load(Ordering::SeqCst);

    // ③ 退出路径：新一场仍可用——确认发送照常出声并落库（杀闸门不留下半残状态）。
    let (sid2, start2) = r.root.state.session_start().unwrap();
    r.emit_applied(&start2);
    let sid2 = i64::try_from(sid2).unwrap();
    r.settle_idle().await;
    r.hold_and_speak(500).await;
    assert!(
        wait_until(8, || r.confirm_requests().len() >= 3).await,
        "新一场应能正常进入确认态"
    );
    cmds::confirm_send(&rt, None, None);
    assert!(
        wait_until(8, || speak_rows(sid2) == 1).await,
        "恢复后确认发送应正常落库一行"
    );
    assert!(
        r.writer.samples.load(Ordering::SeqCst) > before3,
        "恢复后确认发送应正常写虚拟麦克风"
    );
}

/// 组合矩阵 N-1318（原登记见 git 历史）：本地确认态 × 静音。
/// 契约：发言静音只拦「开始新的一句」，不打断已在途/待确认的句子；静音中发送仍照常出声并落库。
/// 单层断言（`SpeakMute` 不改相位、确认发送自身能出声）各自配错时仍可全绿，故补这条真实装配组合。
/// 能变红的点：让 `SpeakMute` 在 AwaitConfirm 复位/丢弃 → 相位断言红；
/// 给确认发送加静音拦截 → 出声/落库断言红。
#[tokio::test]
async fn e2e_wiring_local_confirm_survives_mute_then_send_outputs_and_persists() {
    let r = rig(Opts::default()).await;
    let (sid, start) = r.root.state.session_start().unwrap();
    r.emit_applied(&start);
    let sid = i64::try_from(sid).unwrap();
    let rt = r.root.speak.as_ref().expect("发言运行时应已启动").clone();
    let speak_rows = || {
        r.root
            .state
            .services()
            .store
            .lock()
            .unwrap()
            .list_utterances(sid)
            .into_iter()
            .filter(|u| u.chain == ptt_store::ChainKind::Speak)
            .count()
    };

    r.hold_and_speak(500).await;
    assert!(
        wait_until(8, || !r.confirm_requests().is_empty()).await,
        "识别→翻译后应进入确认态"
    );
    let utt = r.confirm_requests().last().unwrap().data.utt_id;

    // 静音：只置标志，不打断待确认句，也不放行暂存译音（静音 ≠ 取消本句）。
    cmds::speak_mute(&rt, true);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        r.last_speak_phase(),
        Some(PhaseDto::AwaitConfirm),
        "静音不得打断待确认句"
    );
    assert_eq!(
        r.writer.samples.load(Ordering::SeqCst),
        0,
        "静音本身不得放行暂存译音"
    );

    // 静音中确认发送：照常出声、落库一行（静音管的是「不能开始新句」，不是「不许发送」）。
    cmds::confirm_send(&rt, Some(utt), None);
    assert!(
        wait_until(15, || r.writer.samples.load(Ordering::SeqCst) > 0).await,
        "静音中确认发送仍应出声"
    );
    assert!(
        wait_until(8, || speak_rows() == 1).await,
        "静音中确认发送仍应落库一行"
    );
    cmds::speak_mute(&rt, false);
    r.shutdown();
}

/// 慢识别：让第一句停在 Recognizing，给测试留出投递 `PhraseLive` 的窗口（把第一句顶进后台槽）。
struct SlowAsr {
    delay: Duration,
}

impl ListenAsr for SlowAsr {
    fn transcribe(&mut self, _pcm: &[f32], _sr: u32) -> Result<AsrOut, ptt_asr::AsrError> {
        std::thread::sleep(self.delay);
        Ok(AsrOut {
            text: "大家好我们开始开会".into(),
            lang: Some("zh".into()),
        })
    }
}

struct SlowAsrFactory {
    delay: Duration,
}

impl AsrFactory for SlowAsrFactory {
    fn create(&self) -> Result<Box<dyn ListenAsr>, ptt_asr::AsrError> {
        Ok(Box::new(SlowAsr { delay: self.delay }))
    }
}

/// 组合矩阵 N-1317（原登记见 git 历史；口径 2026-11-28 裁定，代码不变）：
/// `cancel_all` 对两种「未确认句」待遇不同，本用例把两者钉死——
/// - 后台槽 / `confirm_queue` 里的排队句：已说完、已识别，只是还没轮到 → **落库保内容**（防吞话）；
/// - 当前 `AwaitConfirm` 句：取消是用户对着它按下的明确放弃 → **不落库**（与 `confirm_discard` 同口径）。
/// 造法：慢识别让第一句停在 Recognizing 时投一条常用语现翻，把它顶进后台槽；常用语成为当前待确认句，
/// 第一句译完入确认队列（深度 1）但不晋升。契约见 `spec/state-machine/01a-speak-table-confirm.md`「删除/清空」。
/// 能变红的点：改坏 `cancel_all` 的 Persist 循环 → 排队句不落库，红；把当前句也加进 Persist → 出现常用语行，红。
#[tokio::test]
async fn e2e_wiring_cancel_persists_queued_but_not_current_await_confirm() {
    let r = rig(Opts {
        asr: Some(Arc::new(SlowAsrFactory {
            delay: Duration::from_millis(800),
        })),
        ..Opts::default()
    })
    .await;
    let (sid, start) = r.root.state.session_start().unwrap();
    r.emit_applied(&start);
    let sid_u64 = sid;
    let sid = i64::try_from(sid).unwrap();
    let rt = r.root.speak.as_ref().expect("发言运行时应已启动").clone();
    let speak_rows = || {
        r.root
            .state
            .services()
            .store
            .lock()
            .unwrap()
            .list_utterances(sid)
            .into_iter()
            .filter(|u| u.chain == ptt_store::ChainKind::Speak)
            .count()
    };

    // 第一句按普通发言说（800ms 慢识别），松开后相位停在 Recognizing。
    r.hold_and_speak(400).await;
    assert!(
        wait_until(5, || r.last_speak_phase() == Some(PhaseDto::Recognizing)).await,
        "慢识别期间应停在 Recognizing：{:?}",
        r.last_speak_phase()
    );
    // 此时投常用语现翻 = 「说下一句」：第一句被顶进后台槽，常用语成为当前句并进入确认态。
    rt.handle.send(Input::PhraseLive {
        text: SecretText("这是下一句常用语".into()),
    });
    assert!(
        wait_until(10, || r
            .confirm_requests()
            .iter()
            .any(|c| c.data.raw == "这是下一句常用语"))
        .await,
        "常用语应成为当前待确认句：{:?}",
        r.confirm_requests()
    );
    assert!(
        wait_until(10, || r.has(|o| matches!(
            o,
            Outbound::Ui(UiOut::ConfirmQueue(e)) if e.data.depth >= 1
        )))
        .await,
        "被顶到后台的第一句应在译完后入确认队列"
    );
    assert_eq!(
        r.last_speak_phase(),
        Some(PhaseDto::AwaitConfirm),
        "当前句仍应是常用语待确认"
    );

    // 取消（Esc/取消键 = `cancel_all`）：排队句落库保内容，当前 AwaitConfirm 句按放弃不落库。
    cmds::speak_cancel(&rt);
    assert!(
        wait_until(8, || r.last_speak_phase() == Some(PhaseDto::Idle)).await,
        "取消后应回空闲"
    );
    assert!(
        wait_until(8, || speak_rows() == 1).await,
        "排队未确认句应落库一行：{:?}",
        r.rows(sid_u64, ptt_store::ChainKind::Speak)
    );
    let rows = r.rows(sid_u64, ptt_store::ChainKind::Speak);
    assert_eq!(
        rows[0].0, "大家好我们开始开会",
        "落库的是排队句的已识别内容（不许吞话）"
    );
    assert!(
        rows.iter().all(|(raw, _)| raw != "这是下一句常用语"),
        "当前 AwaitConfirm 句按用户放弃，不落库"
    );
    r.shutdown();
}

#[derive(Clone, Copy)]
enum QueuedEnd {
    PanicStop,
    SessionEnd,
}

/// N-1317 装配补口（组合矩阵 §2.6）：全停（PanicStop）与结束记录（SessionEnd）同样 `cancel_all`，
/// 排队未确认句必须落库；当前 AwaitConfirm 句仍不落库。此前两条路径先清 `session_marker` 再异步下发输入，
/// 装配层 `persist_text` 以 marker 为闸门，排队句被丢。
/// 能变红的点：`persist_text` 的 drain 分支改回只读 marker → 排队句不落库，红。
async fn queued_sentence_persists_on_end_while_current_await_confirm_is_dropped(end: QueuedEnd) {
    let r = rig(Opts {
        asr: Some(Arc::new(SlowAsrFactory {
            delay: Duration::from_millis(800),
        })),
        ..Opts::default()
    })
    .await;
    // 全停的生产形态是「常开 + 记录中」（记录独立，全停会先结束记录并清 marker）；结束记录的形态是非常开。
    if matches!(end, QueuedEnd::PanicStop) {
        let boot = r.root.state.listen_boot();
        r.emit_applied(&boot);
    }
    let (sid, start) = r.root.state.session_start().unwrap();
    r.emit_applied(&start);
    let sid_u64 = sid;
    let sid = i64::try_from(sid).unwrap();
    let rt = r.root.speak.as_ref().expect("发言运行时应已启动").clone();
    let speak_rows = || {
        r.root
            .state
            .services()
            .store
            .lock()
            .unwrap()
            .list_utterances(sid)
            .into_iter()
            .filter(|u| u.chain == ptt_store::ChainKind::Speak)
            .count()
    };

    r.hold_and_speak(400).await;
    assert!(
        wait_until(5, || r.last_speak_phase() == Some(PhaseDto::Recognizing)).await,
        "慢识别期间应停在 Recognizing：{:?}",
        r.last_speak_phase()
    );
    rt.handle.send(Input::PhraseLive {
        text: SecretText("这是下一句常用语".into()),
    });
    assert!(
        wait_until(10, || r
            .confirm_requests()
            .iter()
            .any(|c| c.data.raw == "这是下一句常用语"))
        .await,
        "常用语应成为当前待确认句：{:?}",
        r.confirm_requests()
    );
    assert!(
        wait_until(10, || r.has(|o| matches!(
            o,
            Outbound::Ui(UiOut::ConfirmQueue(e)) if e.data.depth >= 1
        )))
        .await,
        "被顶到后台的第一句应在译完后入确认队列"
    );

    let applied = match end {
        QueuedEnd::PanicStop => r.root.state.panic_stop(),
        QueuedEnd::SessionEnd => r.root.state.session_end(),
    };
    r.emit_applied(&applied);
    assert!(
        wait_until(8, || speak_rows() == 1).await,
        "排队未确认句应落库一行（{}）：{:?}",
        match end {
            QueuedEnd::PanicStop => "全停",
            QueuedEnd::SessionEnd => "结束记录",
        },
        r.rows(sid_u64, ptt_store::ChainKind::Speak)
    );
    let rows = r.rows(sid_u64, ptt_store::ChainKind::Speak);
    assert_eq!(
        rows[0].0, "大家好我们开始开会",
        "落库的是排队句的已识别内容（不许吞话）"
    );
    assert!(
        rows.iter().all(|(raw, _)| raw != "这是下一句常用语"),
        "当前 AwaitConfirm 句按全停/结束丢弃，不落库"
    );
    r.shutdown();
}

/// N-1317 装配补口·全停路径（`AppState::panic_stop`，记录中）。
#[tokio::test]
async fn e2e_wiring_queued_persists_on_panic_stop_current_await_confirm_dropped() {
    queued_sentence_persists_on_end_while_current_await_confirm_is_dropped(QueuedEnd::PanicStop)
        .await;
}

/// N-1317 装配补口·结束记录路径（`AppState::session_end`，非常开）。
#[tokio::test]
async fn e2e_wiring_queued_persists_on_session_end_current_await_confirm_dropped() {
    queued_sentence_persists_on_end_while_current_await_confirm_is_dropped(QueuedEnd::SessionEnd)
        .await;
}
