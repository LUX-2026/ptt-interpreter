//! 测试脚手架（单测与 tests/e2e_speak.rs 共用）：用 fake 组装整条发言链路。
//! 所有等待都带 tokio 超时（防挂）；配合 `#[tokio::test(start_paused = true)]` 时间是虚拟的。

// 测试支撑模块：失败即 panic 是预期行为。
#![allow(clippy::panic, clippy::expect_used, clippy::unwrap_used)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use ptt_asr::AsrEngine;
use ptt_core::Phase;
use ptt_platform::OutFormat;
use ptt_translate::fake::{FakeTranslator, Step};

use super::fakes::{FakeAsr, FakeSynth, TokioSleeper, WavSink};
use super::gate::{EchoGate, GateCfg};
use super::live::SentenceCutter;
use super::ports::VirtualMicSink;
use super::{spawn, Input, MonotonicClock, Notice, SpeakCfg, SpeakDeps, SpeakHandle};

/// 单次等待上限（虚拟时间）。
const WAIT: Duration = Duration::from_secs(30);

pub struct Harness {
    pub h: SpeakHandle,
    pub sink: Arc<WavSink>,
    /// 试听出口（`speak_preview`）：与 `sink`（虚拟麦）分开，断言“试听不写虚拟麦”。
    pub preview: Arc<WavSink>,
    pub synth: Arc<FakeSynth>,
    pub tr: Arc<FakeTranslator>,
    pub asr: Arc<Mutex<FakeAsr>>,
    pub clock: Arc<MonotonicClock>,
    pub seen: Vec<Notice>,
    cursor: usize,
    t: u64,
}

/// `Harness::build` 的可选替身（缺省 = 默认假实现）。
#[derive(Default)]
struct Extras {
    cutter: Option<Box<dyn SentenceCutter>>,
    output: Option<(Arc<WavSink>, Arc<dyn VirtualMicSink>)>,
    translator: Option<Arc<dyn ptt_translate::Translator>>,
    /// 自带（已按内容绑定脚本的）fake 翻译器；同时作为 `Harness.tr` 的调用计数来源。
    fake_tr: Option<FakeTranslator>,
    tts: Option<Arc<dyn super::ports::SpeechSynth>>,
    engine: Option<Arc<Mutex<dyn AsrEngine + Send>>>,
}

impl Harness {
    pub fn new(
        cfg: SpeakCfg,
        asr: Vec<Result<&str, &str>>,
        tr: Vec<Step>,
        synth: FakeSynth,
    ) -> Self {
        Self::with_asr(cfg, FakeAsr::new(asr), tr, synth)
    }

    /// 自带 ASR 引擎（如 `FakeAsr::with_block()`）。
    pub fn with_asr(cfg: SpeakCfg, asr: FakeAsr, tr: Vec<Step>, synth: FakeSynth) -> Self {
        Self::build(cfg, asr, tr, synth, Extras::default())
    }

    /// 自带识别引擎与切句器（增量识别测试：记录每次送识别的 PCM 长度）。
    pub fn with_engine(
        cfg: SpeakCfg,
        engine: Arc<Mutex<dyn AsrEngine + Send>>,
        tr: Vec<Step>,
        synth: FakeSynth,
        cutter: Box<dyn SentenceCutter>,
    ) -> Self {
        let x = Extras {
            cutter: Some(cutter),
            engine: Some(engine),
            ..Extras::default()
        };
        Self::build(cfg, FakeAsr::new(vec![]), tr, synth, x)
    }

    /// 自带翻译器（如流式假后端 `FakeStreamTranslator`）；`tr` 字段是个没用上的空脚本替身。
    pub fn with_translator(
        cfg: SpeakCfg,
        asr: Vec<Result<&str, &str>>,
        translator: Arc<dyn ptt_translate::Translator>,
        synth: FakeSynth,
        tts: Option<Arc<dyn super::ports::SpeechSynth>>,
    ) -> Self {
        let x = Extras {
            translator: Some(translator),
            tts,
            ..Extras::default()
        };
        Self::build(cfg, FakeAsr::new(asr), vec![], synth, x)
    }

    /// live 模式：带 VAD 切句器。
    pub fn with_cutter(
        cfg: SpeakCfg,
        asr: Vec<Result<&str, &str>>,
        tr: Vec<Step>,
        synth: FakeSynth,
        cutter: Box<dyn SentenceCutter>,
    ) -> Self {
        let x = Extras {
            cutter: Some(cutter),
            ..Extras::default()
        };
        Self::build(cfg, FakeAsr::new(asr), tr, synth, x)
    }

    /// live 模式 + 自带按内容绑定的 fake 识别/翻译：并发句的识别、翻译调用顺序由调度器决定，
    /// 按调用顺序取脚本会把文本/译文绑到别的句上；本构造让两者按内容绑定，断言只反映产品行为。
    pub fn with_cutter_parts(
        cfg: SpeakCfg,
        asr: FakeAsr,
        tr: FakeTranslator,
        synth: FakeSynth,
        cutter: Box<dyn SentenceCutter>,
    ) -> Self {
        let x = Extras {
            cutter: Some(cutter),
            fake_tr: Some(tr),
            ..Extras::default()
        };
        Self::build(cfg, asr, vec![], synth, x)
    }

    /// 自带出口（如 `GatedOutput` 包装的 `WavSink`）：返回的 `sink` 字段仍是被包住的那个。
    pub fn with_output(
        cfg: SpeakCfg,
        asr: Vec<Result<&str, &str>>,
        tr: Vec<Step>,
        synth: FakeSynth,
        sink: Arc<WavSink>,
        out: Arc<dyn VirtualMicSink>,
    ) -> Self {
        let x = Extras {
            output: Some((sink, out)),
            ..Extras::default()
        };
        Self::build(cfg, FakeAsr::new(asr), tr, synth, x)
    }

    fn build(cfg: SpeakCfg, asr: FakeAsr, tr: Vec<Step>, synth: FakeSynth, x: Extras) -> Self {
        let Extras {
            cutter,
            output,
            translator,
            fake_tr,
            tts,
            engine,
        } = x;
        let (sink, out): (Arc<WavSink>, Arc<dyn VirtualMicSink>) = output.unwrap_or_else(|| {
            let s = Arc::new(WavSink::new(OutFormat {
                sample_rate: 48_000,
                channels: 2,
            }));
            (s.clone(), s)
        });
        let preview = Arc::new(WavSink::new(OutFormat {
            sample_rate: 48_000,
            channels: 2,
        }));
        let synth = Arc::new(synth);
        let tr = Arc::new(
            fake_tr
                .unwrap_or_else(|| FakeTranslator::new(tr))
                .with_sleeper(Box::new(TokioSleeper)),
        );
        let asr = Arc::new(Mutex::new(asr));
        let clock = Arc::new(MonotonicClock::new());
        let asr_dyn: Arc<Mutex<dyn AsrEngine + Send>> = engine.unwrap_or_else(|| asr.clone());
        let deps = SpeakDeps {
            asr: asr_dyn,
            translator: translator.unwrap_or_else(|| tr.clone()),
            tts: tts.unwrap_or_else(|| synth.clone()),
            sink: out,
            preview: preview.clone() as Arc<dyn VirtualMicSink>,
            clock: clock.clone(),
            gate: Arc::new(EchoGate::new(GateCfg::default())),
            cutter,
            cloud: None,
            cloud_gate: None,
        };
        Self {
            h: spawn(deps, cfg),
            sink,
            preview,
            synth,
            tr,
            asr,
            clock,
            seen: Vec::new(),
            cursor: 0,
            t: 1_000,
        }
    }

    /// 等到满足条件的下一条通知（从上次匹配处继续扫描）；超时即 panic（测试失败）。
    pub async fn wait_for(&mut self, pred: impl Fn(&Notice) -> bool) -> Notice {
        loop {
            while self.cursor < self.seen.len() {
                let n = self.seen[self.cursor].clone();
                self.cursor += 1;
                if pred(&n) {
                    return n;
                }
            }
            match tokio::time::timeout(WAIT, self.h.notices.recv()).await {
                Ok(Some(n)) => self.seen.push(n),
                Ok(None) => panic!("notice channel closed; seen={:?}", self.seen),
                Err(_) => panic!("wait timed out; seen={:?}", self.seen),
            }
        }
    }

    pub async fn wait_phase(&mut self, p: Phase) {
        self.wait_for(|n| *n == Notice::Phase(p)).await;
    }

    /// 让出调度若干次，使链路任务处理完已投递的输入；随后收取已有通知。
    pub async fn settle(&mut self) {
        for _ in 0..30 {
            tokio::task::yield_now().await;
        }
        while let Ok(n) = self.h.notices.try_recv() {
            self.seen.push(n);
        }
    }

    pub fn clock_ms(&self) -> u64 {
        use ptt_translate::Clock;
        self.clock.now_ms()
    }

    pub fn saw(&self, pred: impl Fn(&Notice) -> bool) -> bool {
        self.seen.iter().any(pred)
    }

    pub fn count(&self, pred: impl Fn(&Notice) -> bool) -> usize {
        self.seen.iter().filter(|n| pred(n)).count()
    }

    pub fn press(&mut self) {
        self.t += 50;
        self.h.send(Input::HotkeyPressed { now_ms: self.t });
    }

    /// 推进输入侧时钟（不发事件）。
    pub fn skip(&mut self, ms: u64) {
        self.t += ms;
    }

    /// 当前输入侧时钟（毫秒），与 `press/release` 同源。
    pub fn input_now(&self) -> u64 {
        self.t
    }

    pub fn release(&mut self, held_ms: u64) {
        self.t += held_ms;
        self.h.send(Input::HotkeyReleased { now_ms: self.t });
    }

    /// 16kHz 单声道正弦（幅度 0.3），`ms` 毫秒。
    pub fn tone_frame(ms: u32) -> Input {
        let n = (16 * ms) as usize;
        let samples: Vec<f32> = (0..n)
            .map(|k| 0.3 * (2.0 * std::f32::consts::PI * 220.0 * k as f32 / 16_000.0).sin())
            .collect();
        Input::MicFrame {
            samples: samples.into(),
            sample_rate: 16_000,
            channels: 1,
        }
    }

    /// 按下 → 送 1 秒声音 → 按住 `held_ms` 后松开。
    pub fn speak(&mut self, held_ms: u64) {
        self.press();
        self.h.send(Self::tone_frame(1000));
        self.release(held_ms);
    }
}
