//! 发言链路端到端：麦克风 → ASR → 翻译 → TTS → 虚拟麦（mock 写 wav）。
//! 断言 wav 时长、采样率、声道与内容无截断/乱序。全 fake、离线；时间为虚拟时间。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ptt_app::speak::audio::{render_progressive, Loudness};
use ptt_app::speak::fakes::{read_wav_f32, FakeSynth};
use ptt_app::speak::ports::{SpeechSynth, SynthReq};
use ptt_app::speak::testkit::Harness;
use ptt_app::speak::{Input, Notice, SecretText, SpeakCfg};
use ptt_core::{Lang, Phase, UiEvent, VoiceKind};
use ptt_translate::fake::Step;
use tokio_util::sync::CancellationToken;

#[tokio::test(start_paused = true)]
async fn speak_chain_writes_complete_wav_to_virtual_mic() {
    let cfg = SpeakCfg::new("zh", "en");
    let lead_in_ms = cfg.lead_in_ms;
    let mut h = Harness::new(
        cfg,
        vec![Ok("你好，大家好")],
        vec![Step::ok("Hello everyone")],
        FakeSynth::new(24_000, 1_500),
    );
    h.speak(800);
    h.wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    // 默认不自动发送：确认前虚拟麦无任何写入
    h.settle().await;
    assert!(h.sink.samples().is_empty());
    h.h.send(Input::Confirm {
        utt_id: None,
        text_dst: None,
    });
    h.wait_phase(Phase::Idle).await;

    let path = std::env::temp_dir().join(format!("ptt_e2e_speak_{}.wav", std::process::id()));
    h.sink.write_wav(&path).unwrap();
    let (fmt, samples) = read_wav_f32(&path).unwrap();
    // 允许丢弃：临时文件/目录清理，失败不影响断言
    let _ = std::fs::remove_file(&path);

    // 采样率与声道取自虚拟麦格式（48kHz 立体声），不是 TTS 的 24kHz
    assert_eq!(fmt.sample_rate, 48_000);
    assert_eq!(fmt.channels, 2);
    // 时长 = 前导静音 + 1.5s 语音，误差 0（整块写入）
    let frames = samples.len() / 2;
    let expect_frames = 48_000 * (u64::from(lead_in_ms) + 1_500) as usize / 1000;
    assert_eq!(frames, expect_frames);
    // 内容与离线渲染一致：无截断、无丢块、无乱序
    let chunks = FakeSynth::new(24_000, 1_500)
        .synth(
            SynthReq {
                text: String::new(),
                voice: VoiceKind::Fixed,
                lang: Lang::new("en"),
                speed: None,
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let expected = render_progressive(&chunks, fmt, lead_in_ms, Loudness::default());
    assert_eq!(samples, expected);
    // 尾部不是静音（未被截断）：最后 50ms 有能量
    let tail = &samples[samples.len() - 4_800..];
    assert!(tail.iter().any(|s| s.abs() > 0.01));
    // 双声道一致
    assert!(samples.chunks(2).all(|f| f[0] == f[1]));
    // 播放结束后回声门控已释放播放态
    assert!(!h.h.gate().is_playing());
}

fn read_back(h: &Harness, tag: &str) -> (ptt_platform::OutFormat, Vec<f32>) {
    let path = std::env::temp_dir().join(format!("ptt_e2e_{tag}_{}.wav", std::process::id()));
    h.sink.write_wav(&path).unwrap();
    let r = read_wav_f32(&path).unwrap();
    // 允许丢弃：临时文件/目录清理，失败不影响断言
    let _ = std::fs::remove_file(&path);
    r
}

async fn offline_render(text: &str, fmt: ptt_platform::OutFormat, lead_in_ms: u32) -> Vec<f32> {
    let chunks = FakeSynth::new(24_000, 1_500)
        .with_text_tone()
        .synth(
            SynthReq {
                text: text.into(),
                voice: VoiceKind::Fixed,
                lang: Lang::new("en"),
                speed: None,
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
    render_progressive(&chunks, fmt, lead_in_ms, Loudness::default())
}

/// 票 06 前：发送中再按说话会打断播放，只留 20ms 淡出尾。
/// 票 06 起：发送中再按说话被忽略（`hotkey_busy{processing}`），不开始新录音、不取消播放；
/// 本用例验证整段音频完整写完、无截断/无补尾，且播放结束后不再写入。
#[tokio::test(start_paused = true)]
async fn press_during_playback_is_ignored_and_playback_completes_without_tail() {
    let cfg = SpeakCfg::new("zh", "en");
    let lead_in_ms = cfg.lead_in_ms;
    let mut h = Harness::new(
        cfg,
        vec![Ok("你好")],
        vec![Step::ok("Hello everyone")],
        FakeSynth::new(24_000, 1_500).with_text_tone(),
    );
    h.speak(800);
    h.wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    h.h.send(Input::Confirm {
        utt_id: None,
        text_dst: None,
    });
    h.wait_phase(Phase::Outputting).await;
    h.settle().await;
    let captures = h.count(|n| *n == Notice::Phase(Phase::Capturing));
    h.press(); // 忽略，不打断
    h.wait_for(|n| matches!(n, Notice::Ui(UiEvent::HotkeyBusy { .. })))
        .await;
    h.settle().await;
    assert_eq!(
        h.count(|n| *n == Notice::Phase(Phase::Capturing)),
        captures,
        "发送中按说话不得开始新录音"
    );
    assert_eq!(h.sink.clear_count(), 0, "未打断，不得清空已写音频");
    // 时间流逝：旧播放继续写完，整段等于离线渲染，没有截断也没有额外尾巴。
    tokio::time::advance(std::time::Duration::from_secs(10)).await;
    h.settle().await;
    h.wait_phase(Phase::Idle).await;
    let (fmt, samples) = read_back(&h, "press-ignored");
    let full = offline_render("Hello everyone", fmt, lead_in_ms).await;
    assert_eq!(samples, full, "播放完整写完，不截断、不补淡出尾");
    let len = samples.len();
    tokio::time::advance(std::time::Duration::from_secs(10)).await;
    h.settle().await;
    assert_eq!(h.sink.samples().len(), len, "播放结束后不再写入");
}

/// 票 06 前：`confirm=false` 的按住说话会进 Holding 撤回窗口，窗口内不得写入。
/// 票 06 起：按住说话的自动发送不再提供撤回窗口，撤回窗口只保留给常用语直发；
/// 这里改用常用语入口验证同一道撤回闸门（窗口内无写入、窗口内撤回后仍无写入）。
#[tokio::test(start_paused = true)]
async fn nothing_is_written_inside_the_undo_window() {
    let mut cfg = SpeakCfg::new("zh", "en");
    cfg.step.confirm = false;
    let window = u64::from(cfg.step.undo_window_ms);
    assert!(window >= 800);
    let mut h = Harness::new(cfg, Vec::new(), Vec::new(), FakeSynth::new(24_000, 1_500));
    h.h.send(Input::Phrase {
        text_src: SecretText("你好".into()),
        text_dst: SecretText("Hello everyone".into()),
        risk: None,
    });
    h.wait_phase(Phase::Holding).await;
    for _ in 0..4 {
        tokio::time::advance(std::time::Duration::from_millis(window / 5)).await;
        h.settle().await;
        assert!(h.sink.samples().is_empty(), "撤回窗口内不得有任何写入");
    }
    // 窗口内撤回：之后仍无任何写入，wav 为空数据段
    h.h.send(Input::Cancel);
    h.wait_phase(Phase::Idle).await;
    tokio::time::advance(std::time::Duration::from_secs(10)).await;
    h.settle().await;
    let (_, samples) = read_back(&h, "undo");
    assert!(samples.is_empty());
}

#[tokio::test(start_paused = true)]
async fn edited_translation_is_what_gets_synthesized() {
    let cfg = SpeakCfg::new("zh", "en");
    let lead_in_ms = cfg.lead_in_ms;
    let mut h = Harness::new(
        cfg,
        vec![Ok("你好，大家好")],
        vec![Step::ok("Hello everyone")],
        FakeSynth::new(24_000, 1_500).with_text_tone(),
    );
    h.speak(800);
    h.wait_for(|n| matches!(n, Notice::ConfirmRequest { .. }))
        .await;
    h.h.send(Input::Confirm {
        utt_id: None,
        text_dst: Some("Hi folks, welcome".into()),
    });
    h.wait_phase(Phase::Idle).await;
    let (fmt, samples) = read_back(&h, "edited");
    let edited = offline_render("Hi folks, welcome", fmt, lead_in_ms).await;
    let original = offline_render("Hello everyone", fmt, lead_in_ms).await;
    assert_eq!(samples, edited, "wav 必须是编辑后译文的合成");
    assert_ne!(samples, original, "不得是原译文的合成");
}

// ───────── P0：一切发声出口统一过 Rehearsal::gate（演练模式不出声）─────────

mod rehearsal_gate {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use ptt_app::speak::fakes::{FakeAsr, FakeVmicOpener, TokioSleeper, WavSink};
    use ptt_app::speak::gate::{EchoGate, GateCfg};
    use ptt_app::speak::outputs::{GatedOutput, LevelMeter};
    use ptt_app::speak::synth::{EngineSynth, MonoClock};
    use ptt_app::speak::vmic::PcmSink;
    use ptt_app::speak::{spawn, Input, MonotonicClock, Notice, SpeakCfg, SpeakDeps, SpeakHandle};
    use ptt_asr::AsrEngine;
    use ptt_core::Phase;
    use ptt_platform::{mock, OutFormat};
    use ptt_translate::fake::{FakeTranslator, Step};

    struct Meter(Mutex<Vec<f32>>);
    impl LevelMeter for Meter {
        fn level(&self, p: f32) {
            self.0.lock().unwrap().push(p);
        }
    }

    async fn wait(h: &mut SpeakHandle, pred: impl Fn(&Notice) -> bool) {
        loop {
            match tokio::time::timeout(Duration::from_secs(60), h.notices.recv()).await {
                Ok(Some(n)) if pred(&n) => return,
                Ok(Some(_)) => {}
                other => panic!("wait failed: {other:?}"),
            }
        }
    }

    async fn say(h: &mut SpeakHandle, t: &mut u64) {
        *t += 1_000;
        h.send(Input::HotkeyPressed { now_ms: *t });
        h.send(Input::MicFrame {
            samples: (0..16_000)
                .map(|k| 0.3 * (2.0 * std::f32::consts::PI * 220.0 * k as f32 / 16_000.0).sin())
                .collect::<Vec<f32>>()
                .into(),
            sample_rate: 16_000,
            channels: 1,
        });
        *t += 800;
        h.send(Input::HotkeyReleased { now_ms: *t });
        wait(h, |n| matches!(n, Notice::ConfirmRequest { .. })).await;
        h.send(Input::Confirm {
            utt_id: None,
            text_dst: None,
        });
        wait(h, |n| *n == Notice::Phase(Phase::Idle)).await;
    }

    #[tokio::test(start_paused = true)]
    async fn rehearsal_never_calls_real_vmic_even_with_real_synth_and_system_speech() {
        // 真实合成链（引擎路由 → 系统朗读兜底，平台 mock）+ 真实出口（PcmSink）+ 演练门控。
        let (svc, _mock) = mock::build();
        let synth =
            EngineSynth::from_engines(vec![], svc.speech.clone(), Arc::new(MonoClock::new()));
        let opener = Arc::new(FakeVmicOpener::new());
        let monitor = Arc::new(WavSink::new(OutFormat {
            sample_rate: 24_000,
            channels: 1,
        }));
        let meter = Arc::new(Meter(Mutex::new(Vec::new())));
        let flag = Arc::new(AtomicBool::new(true)); // 演练开启
        let out = GatedOutput::new(
            Arc::new(PcmSink::new(opener.clone())),
            Arc::new(flag.clone()),
        )
        .with_monitor(monitor.clone())
        .with_meter(meter.clone());
        let clock = Arc::new(MonotonicClock::new());
        let tr = Arc::new(
            FakeTranslator::new(vec![Step::ok("Hello everyone"), Step::ok("Hello again")])
                .with_sleeper(Box::new(TokioSleeper)),
        );
        let asr: Arc<Mutex<dyn AsrEngine + Send>> =
            Arc::new(Mutex::new(FakeAsr::new(vec![Ok("你好"), Ok("再来")])));
        let mut h = spawn(
            SpeakDeps {
                asr,
                translator: tr,
                tts: Arc::new(synth),
                sink: Arc::new(out),
                preview: monitor.clone(),
                clock,
                gate: Arc::new(EchoGate::new(GateCfg::default())),
                cutter: None,
                cloud: None,
                cloud_gate: None,
            },
            SpeakCfg::new("zh", "en"),
        );
        let mut t = 0;

        // 演练中：整句说完，真实虚拟麦一个样本都没收到、设备都没被打开；声音只在自己耳机监听口，电平条有数据。
        say(&mut h, &mut t).await;
        assert_eq!(opener.pushed_samples(), 0, "演练中虚拟麦不得有任何写入");
        assert_eq!(opener.opens(), 0, "演练中不得打开真实虚拟麦设备");
        assert!(!monitor.samples().is_empty(), "演练中声音只给自己耳机");
        assert!(!meter.0.lock().unwrap().is_empty(), "电平条应收到数据");

        // 演练结束：同一条链路立即恢复向虚拟麦出声，不再回灌自己耳机。
        flag.store(false, Ordering::SeqCst);
        let monitor_len = monitor.samples().len();
        tokio::time::sleep(Duration::from_secs(1)).await;
        say(&mut h, &mut t).await;
        assert!(opener.pushed_samples() > 0, "非演练必须真的写进虚拟麦");
        assert_eq!(monitor.samples().len(), monitor_len);
    }
}
