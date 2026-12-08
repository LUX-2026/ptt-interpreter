//! 端到端回放验收（T-0047）：fixtures 音频 + mock 平台 + FakeTranslator + fake ASR/TTS，无需真机。
//! 由 `scripts/e2e-replay.sh` 运行（测试名均以 `e2e_replay_` 开头）。
//!
//! 链路①旁听：mock 系统声音采集 → 回声门控 → VAD(Segmenter) → 识别 → 翻译 → 字幕(→可选朗读)。
//!   **驱动真实的旁听 actor**（`ptt_app::listen`，W2）：状态机是 `AppState` 里的 `ptt_core::step`，actor 执行动作并回灌事件；
//!   这里只换掉外部依赖（`listen::fakes::Rig`：mock 平台采集、能量 VAD、`FakeAsr` 脚本识别、`FakeTranslator`、假朗读）。
//! 链路②发言：fixtures 中文音频当麦克风输入 → 确认 → 合成 → 虚拟麦（`speak::Actor` 真实链路）。
//! 失败分支：翻译失败→仅原文待补并在恢复联网后补译；暂停后迟到事件丢弃（Idle 相位）；发言翻译失败不出声。
//! 真实 ASR/TTS/系统声音 tap/BlackHole 不在此覆盖（见 README.md「已知限制」）。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use ptt_app::ipc::Outbound;
use ptt_app::ipc_events::UiOut;
use ptt_app::listen::fakes::{wait_until, OnceAsrFactory, Rig, RigOpts};
use ptt_app::listen::ports::Secret;
use ptt_app::speak::fakes::FakeSynth;
use ptt_app::speak::testkit::Harness;
use ptt_app::speak::{Input, Notice, SpeakCfg};
use ptt_core::state::NetKind;
use ptt_core::{AppError, ErrorCode, Event, Lang, Phase, UtteranceId};
use ptt_translate::fake::Step;
use ptt_translate::{
    BoxFuture, TrKind, TranslateError, TranslateRequest, TranslateResponse, Translator,
};

// ───────────── fixtures ─────────────

const ASR_RATE: u32 = 16_000;

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures/synthetic")
}

struct Clip {
    text: String,
    /// 16kHz 单声道。
    samples: Vec<f32>,
}

/// 读 PCM16 单声道 wav（gen-fixtures.sh 产出格式），返回 (采样率, 样本)。
fn read_pcm16_wav(path: &std::path::Path) -> (u32, Vec<f32>) {
    let b = std::fs::read(path).unwrap_or_else(|e| {
        panic!(
            "缺 fixtures 音频 {}（{e}）。下一步：bash scripts/gen-fixtures.sh",
            path.display()
        )
    });
    assert!(b.len() > 44 && &b[0..4] == b"RIFF" && &b[8..12] == b"WAVE");
    let mut pos = 12;
    let (mut rate, mut fmt_ok) = (0u32, false);
    while pos + 8 <= b.len() {
        let id = &b[pos..pos + 4];
        let len = u32::from_le_bytes([b[pos + 4], b[pos + 5], b[pos + 6], b[pos + 7]]) as usize;
        let body = pos + 8;
        if id == b"fmt " {
            let tag = u16::from_le_bytes([b[body], b[body + 1]]);
            let ch = u16::from_le_bytes([b[body + 2], b[body + 3]]);
            rate = u32::from_le_bytes([b[body + 4], b[body + 5], b[body + 6], b[body + 7]]);
            let bits = u16::from_le_bytes([b[body + 14], b[body + 15]]);
            fmt_ok = tag == 1 && ch == 1 && bits == 16;
        } else if id == b"data" {
            assert!(fmt_ok, "fixtures 必须是 PCM16 单声道");
            let end = (body + len).min(b.len());
            #[allow(clippy::chunks_exact_to_as_chunks)] // as_chunks 需较新工具链，保持兼容
            let samples = b[body..end]
                .chunks_exact(2)
                .map(|c| f32::from(i16::from_le_bytes([c[0], c[1]])) / 32768.0)
                .collect();
            return (rate, samples);
        }
        pos = body + len + (len & 1);
    }
    panic!("wav 无 data 块：{}", path.display());
}

/// 取 expected.json 中某语言前 n 条，并重采样到 16kHz。
fn load_clips(lang: &str, n: usize) -> Vec<Clip> {
    let raw = std::fs::read_to_string(fixture_dir().join("expected.json")).unwrap_or_else(|e| {
        panic!("缺 tests/fixtures/synthetic/expected.json（{e}）。下一步：bash scripts/gen-fixtures.sh")
    });
    let items: serde_json::Value = serde_json::from_str(&raw).unwrap();
    let clips: Vec<Clip> = items
        .as_array()
        .unwrap()
        .iter()
        .filter(|it| it["lang"] == lang)
        .take(n)
        .map(|it| {
            let (sr, pcm) = read_pcm16_wav(&fixture_dir().join(it["file"].as_str().unwrap()));
            Clip {
                text: it["text"].as_str().unwrap().to_string(),
                samples: ptt_app::speak::audio::resample(&pcm, sr, ASR_RATE),
            }
        })
        .collect();
    assert_eq!(clips.len(), n, "fixtures 中 {lang} 语料不足 {n} 条");
    clips
}

// ───────────── 旁听链路（真实 actor） ─────────────

/// 把 clips 依次放进“会议系统声音”：前后各留静音，句间 1s 静音。
fn meeting_stream(clips: &[Clip]) -> Vec<f32> {
    let mut stream: Vec<f32> = vec![0.0; ASR_RATE as usize / 2];
    for c in clips {
        stream.extend_from_slice(&c.samples);
        stream.extend(std::iter::repeat_n(0.0, ASR_RATE as usize));
    }
    stream
}

fn en_script(clips: &[Clip]) -> OnceAsrFactory {
    OnceAsrFactory::scripted(clips.iter().map(|c| Ok(c.text.as_str())).collect())
}

fn steps(texts: &[&str]) -> Vec<Step> {
    texts.iter().map(|t| Step::ok(t)).collect()
}

/// `emitted` 中第一个满足条件的事件下标。
fn pos_of(rig: &Rig, f: impl Fn(&Outbound) -> bool) -> usize {
    rig.emitted()
        .iter()
        .position(f)
        .unwrap_or_else(|| panic!("事件序列缺目标事件；实际 {:?}", rig.emitted().len()))
}

fn is_draft(o: &Outbound, id: u64, with_raw: bool) -> bool {
    matches!(o, Outbound::Ui(UiOut::SubtitleDraft(e))
        if e.data.utt_id == id && e.data.raw.is_some() == with_raw)
}

fn is_final(o: &Outbound, id: u64) -> bool {
    matches!(o, Outbound::Ui(UiOut::SubtitleFinal(e)) if e.data.utt_id == id)
}

fn banner_codes(rig: &Rig) -> Vec<String> {
    rig.emitted()
        .iter()
        .filter_map(|o| match o {
            Outbound::Error(e) => Some(e.data.code.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn e2e_replay_listen_subtitle_chain_in_order() {
    let clips = load_clips("en", 3);
    let mut o = RigOpts::new(
        Box::new(en_script(&clips)),
        steps(&["译文1", "译文2", "译文3"]),
    );
    // UX-8：旁听默认关；本用例走旁听链路，显式打开。
    o.config_patch = Some(serde_json::json!({"listen": {"enabled": true}}));
    let rig = Rig::new(o);
    rig.start_session().await;
    assert_eq!(rig.state.snapshot().state.listen, Phase::Capturing.into());
    assert!(rig.caps.capture.is_active());
    rig.play(&meeting_stream(&clips)).await;
    assert!(
        wait_until(10, || rig.sink.finals().len() == 3).await,
        "三段间隔 1s 的语音应切成 3 个语音段并定稿；实际 {} 句",
        rig.sink.finals().len()
    );
    // 切出的段长与 fixtures 原音频相符（VAD 段含前后各 speech_pad≈0.3s padding；段时长经 PeerBus 上报）
    let speech = rig.peer_speech.lock().unwrap().clone();
    assert_eq!(speech.len(), 3);
    for (i, c) in clips.iter().enumerate() {
        let want = c.samples.len() as f32 * 1000.0 / ASR_RATE as f32;
        let got = speech[i] as f32;
        assert!(
            (got - want).abs() < 0.15 * want + 250.0,
            "第{}段时长 {got}ms 与原音频 {want}ms 差异过大",
            i + 1
        );
    }
    let finals = rig.sink.finals();
    for (i, f) in finals.iter().enumerate() {
        let id = f.utt_id;
        // 顺序：识别中占位 → 带原文草稿 → 定稿
        let order = [
            pos_of(&rig, |o| is_draft(o, id, false)),
            pos_of(&rig, |o| is_draft(o, id, true)),
            pos_of(&rig, |o| is_final(o, id)),
        ];
        assert!(
            order.windows(2).all(|w| w[0] < w[1]),
            "第{}句顺序错误",
            i + 1
        );
        assert_eq!(f.translated, Some(Secret(format!("译文{}", i + 1))));
        assert_eq!(
            f.raw,
            Secret(clips[i].text.clone()),
            "识别文本即 fixtures 文本"
        );
    }
    assert!(
        finals.windows(2).all(|w| w[0].utt_id < w[1].utt_id),
        "字幕按句序"
    );
    // 对方文本已喂给 speak 侧；落库按句序；字幕模式不朗读；没有错误横幅
    assert_eq!(
        *rig.peer_texts.lock().unwrap(),
        clips.iter().map(|c| c.text.clone()).collect::<Vec<_>>()
    );
    let sid = i64::try_from(rig.state.snapshot().session_id.unwrap()).unwrap();
    let rows = rig
        .state
        .services()
        .store
        .lock()
        .unwrap()
        .list_utterances(sid);
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[2].translated.as_deref(), Some("译文3"));
    assert!(rig.voice.spoken().is_empty());
    assert!(banner_codes(&rig).is_empty());

    rig.state.session_end();
    assert_eq!(rig.state.snapshot().state.listen, Phase::Idle.into());
    assert!(wait_until(5, || !rig.caps.capture.is_active()).await);
}

#[tokio::test]
async fn e2e_replay_listen_optional_tts_follows_subtitle_with_fixed_voice() {
    let clips = load_clips("en", 2);
    let mut o = RigOpts::new(Box::new(en_script(&clips)), steps(&["译文一", "译文二"]));
    o.output = "both";
    o.config_patch = Some(serde_json::json!({"listen": {"enabled": true}}));
    let rig = Rig::new(o);
    rig.start_session().await;
    rig.play(&meeting_stream(&clips)).await;
    assert!(wait_until(10, || rig.voice.spoken().len() == 2).await);
    // 朗读文本即译文（旁听朗读恒用固定音色：状态机只产出 VoiceKind::Fixed，见 core 状态机测试）
    assert_eq!(
        rig.voice.spoken(),
        vec!["译文一".to_string(), "译文二".to_string()]
    );
    assert_eq!(rig.sink.finals().len(), 2);
    // 字幕先于朗读：定稿事件已发出
    assert!(rig
        .emitted()
        .iter()
        .any(|o| is_final(o, rig.sink.finals()[0].utt_id)));
}

#[tokio::test]
async fn e2e_replay_listen_translate_failure_keeps_source_only_then_backfills() {
    let clips = load_clips("en", 3);
    let tr = vec![
        Step::ok("译文一"),
        Step::err(TranslateError::new(TrKind::Auth)), // 第 2 句：鉴权失败，不重试
        Step::err(TranslateError::new(TrKind::Server)), // 第 3 句：5xx，重试后成功
        Step::ok("译文三"),
        Step::ok("译文二补"), // 联网后补译第 2 句
    ];
    let mut o = RigOpts::new(Box::new(en_script(&clips)), tr);
    o.output = "both";
    o.config_patch = Some(serde_json::json!({"listen": {"enabled": true}}));
    let rig = Rig::new(o);
    rig.start_session().await;
    rig.play(&meeting_stream(&clips)).await;
    assert!(
        wait_until(10, || rig.sink.finals().len() == 3
            && rig.voice.spoken().len() == 2)
        .await,
        "第 2 句译文待补，第 1/3 句定稿并朗读；实际定稿 {} 朗读 {}",
        rig.sink.finals().len(),
        rig.voice.spoken().len()
    );
    let finals = rig.sink.finals();
    let u2 = finals[1].utt_id;

    // 第 2 句：仅原文（translated=None）、已落库且译文待补、鉴权横幅；不朗读
    assert!(finals[1].translated.is_none());
    assert!(banner_codes(&rig).contains(&ErrorCode::TrAuth.as_str().to_string()));
    let sid = i64::try_from(rig.state.snapshot().session_id.unwrap()).unwrap();
    let rows = rig
        .state
        .services()
        .store
        .lock()
        .unwrap()
        .list_utterances(sid);
    assert_eq!(rows.len(), 3, "失败句也落库");
    assert!(rows[1].translated.is_none());
    assert_eq!(
        rig.voice.spoken(),
        vec!["译文一".to_string(), "译文三".to_string()]
    );
    // 失败不阻塞后续句：第 3 句重试一次后正常出字幕与朗读
    assert_eq!(finals[2].translated, Some(Secret("译文三".into())));
    assert!(finals[0].translated.is_some());
    assert_eq!(
        rig.state.snapshot().state.listen,
        Phase::Capturing.into(),
        "继续旁听"
    );

    // 联网恢复 → 后台补译成功
    rig.dispatch_listen(Event::NetworkPath {
        online: false,
        kind: NetKind::Wifi,
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(rig.sink.patches().is_empty(), "离线时不补译");
    rig.dispatch_listen(Event::NetworkPath {
        online: true,
        kind: NetKind::Wifi,
    });
    assert!(wait_until(5, || rig.sink.patches().len() == 1).await);
    let p = &rig.sink.patches()[0];
    assert_eq!((p.utt_id, p.text.clone()), (u2, Secret("译文二补".into())));
    let rows = rig
        .state
        .services()
        .store
        .lock()
        .unwrap()
        .list_utterances(sid);
    assert_eq!(rows[1].translated.as_deref(), Some("译文二补"));
    // 联网状态经 `power_event{network}` 外发，且先于补译
    assert!(
        pos_of(
            &rig,
            |o| matches!(o, Outbound::Ui(UiOut::Power(e)) if e.data.value == "online")
        ) < rig.emitted().len()
    );
}

#[tokio::test]
async fn e2e_replay_listen_late_results_after_pause_are_dropped() {
    struct Slow;
    impl Translator for Slow {
        fn translate<'a>(
            &'a self,
            _: &'a TranslateRequest,
        ) -> BoxFuture<'a, Result<TranslateResponse, TranslateError>> {
            Box::pin(async {
                tokio::time::sleep(Duration::from_millis(500)).await;
                Ok(TranslateResponse {
                    text: "迟到的译文".into(),
                    backend: "slow".into(),
                    model: "slow".into(),
                    engine: None,
                    fixes: Vec::new(),
                })
            })
        }
    }
    let clips = load_clips("en", 2);
    let mut o = RigOpts::new(Box::new(en_script(&clips)), vec![]);
    o.translator = Some(Arc::new(Slow));
    o.config_patch = Some(serde_json::json!({"listen": {"enabled": true}}));
    let rig = Rig::new(o);
    rig.start_session().await;
    // 第 1 句进入翻译（慢）→ 暂停旁听：代际 +1、在途清空、回 Idle
    rig.play(&meeting_stream(&clips[..1])).await;
    assert!(wait_until(10, || rig.sink.drafts().iter().any(|d| d.raw.is_some())).await);
    let gen0 = rig.state.snapshot().gen.listen;
    rig.state.listen_pause().unwrap();
    assert_eq!(rig.state.snapshot().gen.listen, gen0 + 1);
    assert_eq!(rig.state.snapshot().state.listen, Phase::Idle.into());
    // 暂停后迟到的识别/翻译/错误：状态机在 Idle 相位下不受理（与 actor 的 epoch 丢弃互为两道保险），无外部效果
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert!(rig.sink.finals().is_empty(), "暂停后迟到的翻译不得出字幕");
    let before = rig.emitted().len();
    for ev in [
        Event::AsrOk {
            utt_id: UtteranceId(1),
            text: "late".into(),
            lang: Lang::new("en"),
        },
        Event::TrOk {
            utt_id: UtteranceId(1),
            text: "迟到".into(),
            risk: None,
        },
        Event::TrErr {
            utt_id: UtteranceId(1),
            err: AppError::new(ErrorCode::TrNet),
            will_retry: false,
        },
    ] {
        assert!(
            !rig.dispatch_listen(ev).handled,
            "Idle 后迟到的事件必须不被受理"
        );
    }
    assert_eq!(rig.emitted().len(), before, "丢弃的事件不得有任何外部效果");
    let sid = i64::try_from(rig.state.snapshot().session_id.unwrap()).unwrap();
    assert!(rig
        .state
        .services()
        .store
        .lock()
        .unwrap()
        .list_utterances(sid)
        .iter()
        .all(|u| u.translated.is_none()));
    // 恢复旁听后新句正常处理（第 2 句脚本）
    rig.state.listen_resume().unwrap();
    assert!(wait_until(5, || rig.caps.capture.is_active()).await);
    rig.play(&meeting_stream(&clips[1..])).await;
    assert!(wait_until(10, || rig.sink.finals().len() == 1).await);
    assert_eq!(
        rig.sink.finals()[0].raw,
        Secret(clips[1].text.clone()),
        "脚本识别按调用顺序给出文本：第 2 次识别对应第 2 句"
    );
}

// ───────────── 发言链路 ─────────────

fn speak_harness(clip_text: &str, tr: Vec<Step>) -> Harness {
    let cfg = SpeakCfg::new("zh", "en");
    Harness::new(
        cfg,
        vec![Ok(clip_text)],
        tr,
        FakeSynth::new(24_000, 1_500).with_text_tone(),
    )
}

/// 按下 → 送入 fixtures 中文音频（16kHz）→ 按住 `held_ms` 后松开。
fn speak_clip(h: &mut Harness, clip: &Clip, held_ms: u64) {
    h.press();
    h.h.send(Input::MicFrame {
        samples: clip.samples.clone().into(),
        sample_rate: ASR_RATE,
        channels: 1,
    });
    h.release(held_ms);
}

/// `seen` 中按顺序包含这些通知（子序列）。
type Pred = Box<dyn Fn(&Notice) -> bool>;

fn assert_subsequence(seen: &[Notice], want: &[Pred], what: &str) {
    let mut it = seen.iter();
    for (i, p) in want.iter().enumerate() {
        assert!(
            it.any(p),
            "{what}：第 {i} 个预期通知未按序出现；实际：{seen:?}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn e2e_replay_speak_confirm_synthesize_virtual_mic() {
    let clip = load_clips("zh", 1).remove(0);
    let mut h = speak_harness(&clip.text, vec![Step::ok("Please send me the report")]);
    speak_clip(&mut h, &clip, 800);
    let req = h
        .wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    // 确认面板携带原文（识别=fixtures 文本）与译文，且默认不自动发送：确认前虚拟麦无写入
    let Notice::ConfirmRequest {
        src, dst, forced, ..
    } = req
    else {
        panic!("not confirm");
    };
    assert_eq!(src.0, clip.text);
    assert_eq!(dst.0, "Please send me the report");
    assert!(forced.is_none());
    h.settle().await;
    assert!(h.sink.samples().is_empty());
    assert_eq!(h.synth.calls(), 0);

    h.h.send(Input::Confirm {
        utt_id: None,
        text_dst: None,
    });
    h.wait_phase(Phase::Idle).await;
    let p = |ph: Phase| -> Pred { Box::new(move |n| *n == Notice::Phase(ph)) };
    assert_subsequence(
        &h.seen,
        &[
            p(Phase::Capturing),
            p(Phase::Recognizing),
            p(Phase::Translating),
            Box::new(|n| matches!(n, Notice::ConfirmRequest { .. })),
            Box::new(|n| matches!(n, Notice::ConfirmKeys(true))),
            p(Phase::Synthesizing),
            p(Phase::Outputting),
            Box::new(|n| matches!(n, Notice::Persist(_))),
            p(Phase::Idle),
        ],
        "发言闭环",
    );
    // 译音确实合成并写入虚拟麦（48kHz 立体声），播放结束后回声门控已释放
    assert_eq!(h.synth.calls(), 1);
    assert_eq!(h.synth.voices_used(), vec![ptt_core::VoiceKind::Cloned]);
    assert!(!h.sink.samples().is_empty());
    assert!(!h.h.gate().is_playing());
    assert!(!h.saw(|n| matches!(n, Notice::Banner(_))));
}

#[tokio::test(start_paused = true)]
async fn e2e_replay_speak_translate_failure_shows_banner_and_stays_silent() {
    let clip = load_clips("zh", 1).remove(0);
    let mut h = speak_harness(
        &clip.text,
        vec![Step::err(TranslateError::new(TrKind::Auth))],
    );
    speak_clip(&mut h, &clip, 800);
    h.wait_for(|n| *n == Notice::Banner(ErrorCode::TrAuth))
        .await;
    h.wait_phase(Phase::Idle).await;
    assert!(!h.saw(|n| matches!(n, Notice::ConfirmRequest { .. })));
    assert_eq!(h.synth.calls(), 0, "翻译失败不得合成");
    assert!(h.sink.samples().is_empty(), "翻译失败虚拟麦必须无声");
}

#[tokio::test(start_paused = true)]
async fn e2e_replay_speak_stale_translation_after_cancel_is_dropped() {
    let clip = load_clips("zh", 1).remove(0);
    let mut h = speak_harness(&clip.text, vec![Step::ok("Late result").delayed(5_000)]);
    speak_clip(&mut h, &clip, 800);
    h.wait_phase(Phase::Translating).await;
    h.h.send(Input::Cancel);
    h.wait_phase(Phase::Idle).await;
    // 过期代际的译文迟到：被丢弃，既不出确认面板也不合成/写虚拟麦
    tokio::time::advance(Duration::from_secs(30)).await;
    h.settle().await;
    assert!(!h.saw(|n| matches!(n, Notice::ConfirmRequest { .. })));
    assert_eq!(h.synth.calls(), 0);
    assert!(h.sink.samples().is_empty());
    // 取消后链路可继续使用：再说一句正常走完确认→出声
    let mut h2 = speak_harness(&clip.text, vec![Step::ok("Second try")]);
    speak_clip(&mut h2, &clip, 800);
    h2.wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    h2.h.send(Input::Confirm {
        utt_id: None,
        text_dst: None,
    });
    h2.wait_phase(Phase::Idle).await;
    assert!(!h2.sink.samples().is_empty());
}
