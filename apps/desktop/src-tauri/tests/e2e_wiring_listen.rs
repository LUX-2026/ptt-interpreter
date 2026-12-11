//! 组合根装配测试·旁听：开始旁听→字幕→全停→解锁、热词、朗读队列/回声门控、串音（PeerBus）、旁听+发言两路联动落库与纪要。夹具见 common/mod.rs。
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
use std::sync::Arc;

use ptt_app::ipc::{Outbound, PhaseDto};
use ptt_app::ipc_events::UiOut;
use ptt_app::listen::fakes::{tone_stream, wait_until};
use ptt_app::speak::commands as cmds;
use ptt_app::speak::hotkeys::HK_HOLD;
use serde_json::json;
use wiremock::matchers::{body_string_contains, method, path};
use wiremock::Mock;

// ───────────── ① 旁听 → 字幕 → 全停 → 解锁 ─────────────

#[tokio::test]
async fn e2e_wiring_listen_subtitle_then_panic_stop_then_unlock() {
    let r = rig(Opts {
        asr_text: "Hello everyone this meeting starts now",
        asr_lang: "en",
        ..Opts::default()
    })
    .await;
    r.root.state.session_start().unwrap();
    assert!(
        wait_until(5, || r.mock.capture.is_active()).await,
        "开始旁听后采集应启动"
    );
    r.play_meeting(&tone_stream(1, 1000, 1000)).await;
    assert!(
        r.wait(|o| matches!(o, Outbound::Ui(UiOut::SubtitleFinal(e)) if e.data.translated.as_deref() == Some("Translated text")))
            .await,
        "字幕定稿应带来自本地假翻译接口的译文：{:?}",
        r.events().len()
    );
    // 翻译确实走了真实后端（HTTP 请求到达假接口，且带配置里的 Key）
    let reqs = r.srv.received_requests().await.unwrap();
    assert!(!reqs.is_empty());
    assert_eq!(
        reqs[0]
            .headers
            .get("authorization")
            .unwrap()
            .to_str()
            .unwrap(),
        "Bearer sk-test-not-a-real-key"
    );
    // 用量落库（StoreUsageSink 经路由器记账）
    assert!(
        wait_until(3, || !r
            .root
            .state
            .services()
            .store
            .lock()
            .unwrap()
            .list_usage()
            .is_empty())
        .await,
        "翻译用量应落库"
    );

    // 一键全停：旁听锁定；发言 actor 宣告锁定 → output_lock{true}、托盘进入紧急停止
    r.root.state.panic_stop();
    assert!(r.wait(is_lock(true)).await, "发言侧应宣告锁定");
    assert!(r.root.state.tray_inputs().emergency_stop);
    // 2026-11-29 裁定：全停停采集与识别，全停后继续说话不再出字幕（字幕窗由上层保持打开）
    let n = r
        .events()
        .iter()
        .filter(|o| matches!(o, Outbound::Ui(UiOut::SubtitleFinal(_))))
        .count();
    r.play_meeting(&tone_stream(1, 1000, 1000)).await;
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    assert_eq!(
        r.events()
            .iter()
            .filter(|o| matches!(o, Outbound::Ui(UiOut::SubtitleFinal(_))))
            .count(),
        n,
        "全停后旁听不再出字幕"
    );

    // PTT 再按：发言 actor 解锁并宣告；旁听同步解锁
    assert!(r.mock.hotkey.press(HK_HOLD, 0));
    assert!(r.wait(is_lock(false)).await, "PTT 再按应解锁");
    assert!(!r.root.state.tray_inputs().emergency_stop);
    r.mock.hotkey.release(HK_HOLD, 0);
    r.root.state.session_end();
    r.shutdown();
}

// ───────────── ①b 旁听：热词、朗读队列事件、回声门控（U3） ─────────────

/// B93/V2-10：`hotwords.peer` 经真实 `compose()` 进旁听链路——识别后校正（英文热词统一写法）、命中的热词按“词 → 期望译法”
/// 注入翻译提示词（真实 genai 后端打到本地假接口的请求体里可见）。
#[tokio::test]
async fn e2e_wiring_listen_hotwords_correct_recognition_and_reach_translation_prompt() {
    let r = rig(Opts {
        asr_text: "we deploy on kubernetes today",
        asr_lang: "en",
        patch: json!({"hotwords": {"peer": [{"term": "Kubernetes", "target": "K8s 集群"}]}}),
        ..Opts::default()
    })
    .await;
    r.root.state.session_start().unwrap();
    assert!(wait_until(5, || r.mock.capture.is_active()).await);
    r.play_meeting(&tone_stream(1, 1000, 1000)).await;
    assert!(
        r.wait(|o| matches!(o, Outbound::Ui(UiOut::SubtitleFinal(e)) if e.data.raw == "we deploy on Kubernetes today"))
            .await,
        "字幕原文应是热词校正后的写法"
    );
    let reqs = r.srv.received_requests().await.unwrap();
    let body = String::from_utf8_lossy(&reqs[0].body).to_string();
    assert!(body.contains("K8s 集群"), "命中的热词应注入翻译提示词");
    r.root.state.session_end();
    r.shutdown();
}

/// 票 10：定稿句一次调用返回 `{translation, fixes}`——字幕只显示 translation（不显示 JSON 标记），
/// 请求体带纠错指令；解析失败回落纯文本由 translate crate 单测覆盖，这里验真实装配链路。
#[tokio::test]
async fn e2e_wiring_listen_fixes_json_reply_reaches_subtitle_cleanly() {
    let r = rig(Opts {
        asr_text: "we ship Morpo today",
        asr_lang: "en",
        translate_reply: Some(
            r#"{"translation": "我们今天发 Nova", "fixes": [{"from": "Morpo", "to": "Nova", "confidence": 0.9}]}"#,
        ),
        ..Opts::default()
    })
    .await;
    let sid = r.start_meeting().await;
    // 会中数据源（票 10）：标题 + 实时纪要条目（不是会后总结）。
    // 第一条故意超过 220 字：若按“拼接后头部截断”，后面的新条目永远进不了提示词。
    let long_item = format!(
        "讨论了质押与 Nova 接入{}{}",
        "甲".repeat(240),
        "讨论了质押与 Nova 接入"
    );
    {
        let sid = i64::try_from(sid).unwrap();
        let mut store = r.root.state.services().store.lock().unwrap();
        store.rename_session(sid, Some("季度复盘")).unwrap();
        let mid = store.ensure_minutes(sid, 1).unwrap();
        store
            .commit_minutes_round(ptt_store::store::MinutesCommit {
                minutes_id: mid,
                new_cursor: 0,
                topics: None,
                items: vec![ptt_store::NewItem {
                    kind: ptt_store::ItemKind::Point,
                    text: long_item,
                    src_utt_ids: vec![],
                }],
                round: 1,
                now: 1,
                delete_item_ids: Vec::new(),
            })
            .unwrap();
    }
    r.play_meeting(&tone_stream(1, 1000, 1000)).await;
    assert!(
        r.wait(|o| matches!(o, Outbound::Ui(UiOut::SubtitleFinal(e)) if e.data.translated.as_deref() == Some("我们今天发 Nova")))
            .await,
        "字幕只显示 translation，不显示 JSON：{:?}",
        r.events().len()
    );
    let reqs = r.srv.received_requests().await.unwrap();
    let body0 = String::from_utf8_lossy(&reqs[0].body).to_string();
    assert!(body0.contains("translation"), "定稿请求应要求 JSON 形状");
    assert!(body0.contains("季度复盘"), "标题应进入请求：{body0}");
    assert!(
        body0.contains("讨论了质押与 Nova 接入"),
        "会中纪要应进入请求"
    );

    // 会中新增一条纪要后再来一句：注入内容必须变化并包含最新条目（P1 回归）。
    {
        let sid = i64::try_from(sid).unwrap();
        let mut store = r.root.state.services().store.lock().unwrap();
        let mid = store.minutes_for_session(sid).unwrap().id;
        store
            .commit_minutes_round(ptt_store::store::MinutesCommit {
                minutes_id: mid,
                new_cursor: 1,
                topics: None,
                items: vec![ptt_store::NewItem {
                    kind: ptt_store::ItemKind::Point,
                    text: "新增：决定下季度上线".into(),
                    src_utt_ids: vec![],
                }],
                round: 2,
                now: 2,
                delete_item_ids: Vec::new(),
            })
            .unwrap();
    }
    r.play_meeting(&tone_stream(1, 1000, 1000)).await;
    assert!(
        wait_until(8, || {
            r.events()
                .iter()
                .filter(|o| matches!(o, Outbound::Ui(UiOut::SubtitleFinal(_))))
                .count()
                >= 2
        })
        .await,
        "第二句应再次出定稿字幕"
    );
    let reqs = r.srv.received_requests().await.unwrap();
    assert!(reqs.len() >= 2, "第二句应发出翻译请求：{}", reqs.len());
    let body1 = String::from_utf8_lossy(&reqs[1].body).to_string();
    assert!(
        body1.contains("新增：决定下季度上线"),
        "新增纪要必须进入后续请求：{body1}"
    );
    assert!(
        !body0.contains("新增：决定下季度上线"),
        "新增纪要不得出现在旧请求里（注入应随时间变化）"
    );
    r.root.state.session_end();
    r.shutdown();
}

/// 票 18：纪要术语（`TermsBoard`）→ 旁听定稿句翻译的文档级上下文；真实 compose + 本地假翻译接口。
/// 同一术语已写在用户词表时，只保留用户写法/译法（不重复注入，也不被纪要术语覆盖）。
#[tokio::test]
async fn e2e_wiring_listen_minutes_terms_reach_translation_prompt_user_words_win() {
    let r = rig(Opts {
        asr_text: "we ship Nova today",
        asr_lang: "en",
        patch: json!({"hotwords": {"peer": [{"term": "Nova", "target": "莫福"}]}}),
        ..Opts::default()
    })
    .await;
    let sid = r.start_meeting().await;
    r.root.state.services().terms.publish(
        i64::try_from(sid).unwrap(),
        vec!["Nova".to_string(), "李雷".to_string()],
    );
    assert_eq!(
        r.root
            .state
            .services()
            .terms
            .terms_for(i64::try_from(sid).unwrap()),
        vec!["Nova".to_string(), "李雷".to_string()],
        "术语板应按本场会话可读"
    );
    r.play_meeting(&tone_stream(1, 1000, 1000)).await;
    assert!(
        r.wait(|o| matches!(o, Outbound::Ui(UiOut::SubtitleFinal(_))))
            .await,
        "字幕定稿：{:?}",
        r.events().len()
    );
    let reqs = r.srv.received_requests().await.unwrap();
    let body = String::from_utf8_lossy(&reqs[0].body).to_string();
    assert!(
        body.contains("The user's word list") && body.contains("Nova → 莫福"),
        "用户词表应进入请求：{body}"
    );
    let start = body.find("Names the notes guessed").expect("纪要术语行");
    let end = body[start..]
        .find("\\n")
        .map(|i| start + i)
        .unwrap_or(body.len());
    let notes = &body[start..end];
    assert!(notes.contains("李雷"), "纪要术语应注入：{notes}");
    assert!(
        !notes.contains("Nova"),
        "用户词表已有的术语不得重复注入：{notes}"
    );
    r.root.state.session_end();
    r.shutdown();
}

/// X-04/B90②：一键全停锁定期间到句——字幕照常，朗读不出，经真实装配发出 `tts_skipped{paused}`（前端据此标“未朗读 ▶”）。
#[tokio::test]
async fn e2e_wiring_listen_sentence_during_panic_lock_emits_nothing_and_no_playback() {
    // 2026-11-29 裁定：全停停采集与识别；锁定期间说话不出字幕、不标 tts_skipped、耳机不出声。
    let r = rig(Opts {
        asr_text: "Hello everyone this meeting starts now",
        asr_lang: "en",
        patch: json!({"listen": {"enabled": true, "voice": true}}),
        ..Opts::default()
    })
    .await;
    r.root.state.session_start().unwrap();
    assert!(wait_until(5, || r.mock.capture.is_active()).await);
    r.root.state.panic_stop();
    assert!(r.wait(is_lock(true)).await, "发言侧应宣告锁定");
    r.play_meeting(&tone_stream(1, 1000, 1000)).await;
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    assert!(
        !r.has(|o| matches!(o, Outbound::Ui(UiOut::SubtitleFinal(_)))),
        "锁定期间不出字幕"
    );
    assert!(
        !r.has(|o| matches!(o, Outbound::Ui(UiOut::TtsSkipped(_)))),
        "锁定期间不产生朗读回执"
    );
    assert_eq!(
        r.hp_writer.samples.load(Ordering::SeqCst),
        0,
        "锁定期间耳机不得出声"
    );
    r.root.state.session_end();
    r.shutdown();
}

/// X-06：采集能否排除本进程声音经真实装配传到回声门控——不能排除（自环风险）时旁听朗读才进门控；能排除时不进。
#[tokio::test]
async fn e2e_wiring_listen_echo_gate_self_loop_flag_follows_capture_exclusion() {
    let r = rig(Opts::default()).await;
    r.root.state.session_start().unwrap();
    assert!(wait_until(5, || r.mock.capture.is_active()).await);
    let gate = Arc::clone(&r.root.state.services().echo_gate);
    assert!(
        wait_until(5, || !gate.listen_self_loop()).await,
        "tap 能排除本进程声音：旁听朗读不进门控"
    );
    r.root.state.session_end();
    assert!(wait_until(5, || !r.mock.capture.is_active()).await);
    r.shutdown();

    let r = rig(Opts::default()).await;
    r.mock.capture.set_exclude_supported(false);
    r.root.state.session_start().unwrap();
    assert!(wait_until(5, || r.mock.capture.is_active()).await);
    let gate = Arc::clone(&r.root.state.services().echo_gate);
    assert!(
        wait_until(5, || gate.listen_self_loop()).await,
        "不能排除：自环风险，旁听朗读出声期间系统声音路径进门控"
    );
    r.root.state.session_end();
    r.shutdown();
}

// ───────────── ④ 旁听文本 → 发言串音检测（PeerBus） ─────────────

#[tokio::test]
async fn e2e_wiring_peer_text_reaches_speak_and_forces_confirm_on_crosstalk() {
    // 旁听识别与我这边麦克风识别都是同一句英文：对方外放被我的麦收进去 → 串音
    let r = rig(Opts {
        asr_text: "Hello everyone this meeting starts now",
        asr_lang: "en",
        ..Opts::default()
    })
    .await;
    r.root.state.session_start().unwrap();
    assert!(wait_until(5, || r.mock.capture.is_active()).await);
    r.play_meeting(&tone_stream(1, 1000, 1000)).await;
    assert!(
        r.wait(|o| matches!(o, Outbound::Ui(UiOut::SubtitleFinal(_))))
            .await
    );
    r.hold_and_speak(600).await;
    assert!(
        wait_until(8, || !r.confirm_requests().is_empty()).await,
        "应出现确认面板"
    );
    let cr = r.confirm_requests().remove(0);
    assert_eq!(
        cr.data.forced.as_deref(),
        Some("cross_talk"),
        "对方刚说的话被我的麦重复：强制确认并标“串音”"
    );
    r.shutdown();
}

// ───────────── ① 旁听 → 识别 → 翻译 → 字幕 → 落库 → 纪要，且发言同时进行（两路联动） ─────────────
//
// 能真失败：拆掉 `bind_peer`/发言 actor 接线 → 发言那一路没有确认面板；把旁听或发言的落库接线断掉 → 对应行为 0；
// 纪要生命周期不进 FanOutPipeline → 纪要始终为空；旁听 actor 在发言录音期间被卡住 → 第二句字幕不出。

#[tokio::test]
async fn e2e_wiring_full_chain_listen_and_speak_at_once_persist_and_minutes() {
    let r = rig(Opts {
        asr: Some(Arc::new(MeanAsr {
            sys: "Hello everyone this meeting starts now",
            mic: "大家好我们开始开会",
        })),
        patch: json!({"llm": {"tasks": {"minutes": {"enabled": true, "primary": "mock"}}}}),
        ..Opts::default()
    })
    .await;
    // 纪要请求的提示词里带 <transcript>：优先级更高的假回复；其余（翻译）走默认回复。
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .and(body_string_contains("<transcript>"))
        .respond_with(ok_json_reply(
            r#"[{"op":"add","kind":"todo","text":"周五前发周报"}]"#,
        ))
        .with_priority(1)
        .mount(&r.srv)
        .await;
    let rt = r.root.speak.as_ref().expect("发言运行时应已启动").clone();
    let sid = r.start_meeting().await;

    // 旁听一句：字幕带译文，且落库（原文+译文）
    r.peer_says_one_sentence().await;
    assert!(
        wait_until(8, || r
            .listen_finals()
            .iter()
            .any(|f| f.raw == "Hello everyone this meeting starts now"
                && f.translated.as_deref() == Some("Translated text")))
        .await,
        "旁听字幕应带译文"
    );
    assert!(
        wait_until(8, || !r.rows(sid, ptt_store::ChainKind::Listen).is_empty()).await,
        "旁听句应落库"
    );
    assert_eq!(
        r.rows(sid, ptt_store::ChainKind::Listen)[0],
        (
            "Hello everyone this meeting starts now".to_string(),
            Some("Translated text".to_string())
        )
    );

    // 两路联动：我按住说话的同时，对方又说了一句
    let before = r.listen_finals().len();
    tokio::join!(r.peer_says_one_sentence(), r.hold_and_speak(600),);
    assert!(
        wait_until(8, || r.listen_finals().len() > before).await,
        "发言录音/处理期间旁听字幕不得被阻塞"
    );
    assert!(
        r.wait(r.speak_phase(PhaseDto::AwaitConfirm)).await,
        "发言这一路走到确认面板"
    );
    assert_eq!(r.confirm_requests()[0].data.raw, "大家好我们开始开会");
    assert_eq!(
        r.listen_phase(),
        PhaseDto::Capturing,
        "发言等确认时旁听链路仍在听（状态机一致）"
    );
    assert!(r.mock.capture.is_active(), "旁听采集没有被发言打断");
    cmds::confirm_send(&rt, None, None);
    assert!(
        wait_until(15, || r.writer.samples.load(Ordering::SeqCst) > 0).await,
        "确认后译音进虚拟麦"
    );
    assert!(r.wait(r.speak_phase(PhaseDto::Idle)).await);
    assert_eq!(r.listen_phase(), PhaseDto::Capturing);
    assert!(
        wait_until(8, || !r.rows(sid, ptt_store::ChainKind::Speak).is_empty()).await,
        "发言句也落库（同一场会议里两条链路各一行）"
    );
    assert_eq!(r.rows(sid, ptt_store::ChainKind::Speak).len(), 1);

    // 纪要：手动“立即生成”→ 假 LLM 回复落库为一条待办
    let hub = r
        .root
        .state
        .services()
        .minutes
        .get()
        .cloned()
        .expect("纪要运行时已装配");
    assert!(hub.enabled());
    assert_eq!(hub.live_session(), Some(i64::try_from(sid).unwrap()));
    assert_eq!(
        hub.request_refresh(),
        ptt_app::composition::minutes_svc::RefreshResult::Sent
    );
    let items = || {
        let store = r.root.state.services().store.lock().unwrap();
        store
            .minutes_for_session(i64::try_from(sid).unwrap())
            .map(|m| store.list_items(m.id))
            .unwrap_or_default()
    };
    assert!(
        wait_until(12, || !items().is_empty()).await,
        "会议中生成的纪要应落库"
    );
    assert_eq!(items()[0].text, "周五前发周报");

    // 结束会议：采集停、两条链路回到空闲、会话收尾
    r.emit_applied(&r.root.state.session_end());
    assert!(wait_until(5, || !r.mock.capture.is_active()).await);
    assert!(r.root.state.snapshot().session_id.is_none());
    assert_eq!(r.listen_phase(), PhaseDto::Idle);
    assert_eq!(r.speak_phase_now(), PhaseDto::Idle);
    r.shutdown();
}

// ───────────── N-1056 冷启动：先开采集、再装引擎（首句不被静默丢弃） ─────────────

/// 记录每次 `transcribe` 收到的样本数，用来证明冷启动期间的声音确实被补喂给了识别。
struct RecordingAsr(Arc<std::sync::atomic::AtomicUsize>);
impl ptt_app::listen::ports::ListenAsr for RecordingAsr {
    fn transcribe(
        &mut self,
        pcm: &[f32],
        _: u32,
    ) -> Result<ptt_app::listen::ports::AsrOut, ptt_asr::AsrError> {
        self.0.fetch_add(pcm.len(), Ordering::SeqCst);
        Ok(ptt_app::listen::ports::AsrOut {
            text: "Hello everyone this meeting starts now".into(),
            lang: None,
        })
    }
}

/// 旁听识别工厂：`create` 慢 2s（模拟真机 SenseVoice 冷启动装载），发言角色秒回（不干扰本用例）。
struct SlowListenAsrFactory {
    seen: Arc<std::sync::atomic::AtomicUsize>,
    creates: Arc<std::sync::atomic::AtomicUsize>,
    delay: std::time::Duration,
}
impl ptt_app::listen::ports::AsrFactory for SlowListenAsrFactory {
    fn create(&self) -> Result<Box<dyn ptt_app::listen::ports::ListenAsr>, ptt_asr::AsrError> {
        self.create_for(ptt_app::listen::ports::AsrRole::Listen)
    }
    fn create_for(
        &self,
        role: ptt_app::listen::ports::AsrRole,
    ) -> Result<Box<dyn ptt_app::listen::ports::ListenAsr>, ptt_asr::AsrError> {
        if role == ptt_app::listen::ports::AsrRole::Speak {
            return Ok(Box::new(RecordingAsr(Arc::new(Default::default()))));
        }
        self.creates.fetch_add(1, Ordering::SeqCst);
        std::thread::sleep(self.delay);
        Ok(Box::new(RecordingAsr(Arc::clone(&self.seen))))
    }
}

/// “能真失败”：旧实现先装模型再开 tap —— 引擎装载的 2s 里采集没开，对方第一句整段落空。
/// 现在必须先开采集（1s 内 `is_active`），装载期间的声音进 actor 缓冲，装好后补喂给识别。
#[tokio::test]
async fn e2e_wiring_cold_start_opens_capture_before_engines_and_keeps_first_audio() {
    let seen = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let creates = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let r = rig(Opts {
        asr: Some(Arc::new(SlowListenAsrFactory {
            seen: Arc::clone(&seen),
            creates: Arc::clone(&creates),
            delay: std::time::Duration::from_millis(2_000),
        })),
        ..Opts::default()
    })
    .await;
    r.root.state.session_start().unwrap();
    assert!(
        wait_until(1, || r.mock.capture.is_active()).await,
        "采集必须在引擎装载完成前就打开（否则冷启动开头整段丢失）"
    );
    // 引擎还在装载：把“对方第一句”先送进去（1.2s 有声 + 0.8s 静音收句）。
    r.play_meeting(&tone_stream(1, 1_200, 1_200)).await;
    assert!(
        wait_until(6, || seen.load(Ordering::SeqCst) > 0).await,
        "引擎就绪后应补喂冷启动缓冲的音频"
    );
    let n = seen.load(Ordering::SeqCst);
    assert!(
        n >= 16_000,
        "首句不得被静默丢弃（至少应喂 1s=16000 样本，实际 {n}）"
    );
    r.root.state.session_end();
    r.shutdown();
}

// ───────────── N-1076 运行中改 VAD 设置立即生效 ─────────────

/// “能真失败”：`on_config` 只换 `self.cfg`、不重建 `Segmenter`（配置在构造时固化）→ 改 `vad.min_silence_s`
/// 要等到暂停/继续才生效。现在改配置当刻重建：先把在说的一段按旧配置收尾（不丢话），新配置立刻用于断句。
#[tokio::test]
async fn e2e_wiring_vad_config_change_takes_effect_while_listening() {
    let r = rig(Opts {
        asr_text: "Hello everyone this meeting starts now",
        asr_lang: "en",
        ..Opts::default()
    })
    .await;
    r.root.state.session_start().unwrap();
    assert!(wait_until(5, || r.mock.capture.is_active()).await);
    // 进入说话（默认 min_silence_s=0.4）。
    r.play_meeting(&tone_stream(1, 1_000, 0)).await;
    let n0 = r.finals().len();
    // 运行中把最短静音拉到 1.0s（默认 0.4s；上限=1.0）。
    r.root
        .state
        .services()
        .config
        .set_patch(&json!({"listen": {"vad": {"min_silence_s": 1.0}}}))
        .unwrap();
    r.root.state.services().pipeline.configure(&r.root.config());
    // 重建时在说的一段按旧配置收尾 → 立刻出定稿（不丢话），也证明真的重建了。
    assert!(
        wait_until(5, || r.finals().len() > n0).await,
        "改 VAD 配置时应收尾在说的那段（说明 Segmenter 已重建）：{:?}",
        r.finals()
    );
    let n1 = r.finals().len();
    r.play_meeting(&tone_stream(1, 1_000, 700)).await;
    assert_eq!(
        r.finals().len(),
        n1,
        "新配置 min_silence_s=1.0 应立即生效：0.7s 静音不该断句（旧配置 0.4s 会断）"
    );
    r.play_meeting(&[0.0_f32; 16_000]).await; // 累计 1.7s 静音
    assert!(
        wait_until(5, || r.finals().len() > n1).await,
        "累计静音超过 1s 后应按新配置断句：{:?}",
        r.finals()
    );
    r.root.state.session_end();
    r.shutdown();
}
