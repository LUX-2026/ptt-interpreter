//! 按键提示音（`speak.cue_sound`，N-381；功能设计 §14）：开始录音一声高音、结束录音一声低音。
//!
//! **只走自己耳机、绝不进虚拟麦**：写入端是装配时给的“耳机 `PcmSink`”（与演练监听/旁听朗读同一设备，独立实例），
//! 虚拟麦的唯一写入者仍是译音/直通出口。开关每次相位变化时现读配置（热更新即时生效）；不含任何文本。
//! **耳机类设备守卫（N-367，票 71）**：装配末尾注入一个 `block` 钩子；它返回 true 表示“这次别响”，并负责把
//! `speak.cue_sound` 关掉、发一次 Toast。钩子是唯一读设备类型的地方，本模块不碰平台 API。

use std::sync::Arc;

use ptt_core::{Config, Phase};

use super::ports::VirtualMicSink;

/// 开始录音提示音频率（Hz）。
pub const START_HZ: f32 = 880.0;
/// 结束录音提示音频率（Hz）。
pub const END_HZ: f32 = 587.33;
/// 单声提示音时长（毫秒）。
pub const CUE_MS: u32 = 70;

/// 耳机守卫：返回 true = 这次不响（钩子内部负责关配置与说明）；返回 false = 正常响。
pub type CueBlockHook = Arc<dyn Fn() -> bool + Send + Sync>;

/// 合成一声短提示音（正弦 + 首尾 8ms 淡入淡出免爆音，音量 −18 dBFS 左右），按 `channels` 交错。
pub fn tone(hz: f32, sample_rate: u32, channels: u16) -> Vec<f32> {
    let n = (u64::from(sample_rate) * u64::from(CUE_MS) / 1000) as usize;
    let ch = usize::from(channels.max(1));
    let fade = (u64::from(sample_rate) * 8 / 1000).max(1) as usize;
    let mut out = Vec::with_capacity(n * ch);
    for i in 0..n {
        let t = i as f32 / sample_rate as f32;
        let env = (i.min(n - 1 - i) as f32 / fade as f32).min(1.0);
        let s = (2.0 * std::f32::consts::PI * hz * t).sin() * 0.125 * env;
        out.extend(std::iter::repeat_n(s, ch));
    }
    out
}

/// 提示音播放器：挂在发言相位钩子上。
pub struct CuePlayer {
    sink: Arc<dyn VirtualMicSink>,
    config: Arc<dyn Fn() -> Config + Send + Sync>,
    block: Option<CueBlockHook>,
}

impl CuePlayer {
    pub fn new(
        sink: Arc<dyn VirtualMicSink>,
        config: Arc<dyn Fn() -> Config + Send + Sync>,
    ) -> Self {
        Self {
            sink,
            config,
            block: None,
        }
    }

    /// 注入耳机守卫（票 71）。返回 true 时本次不响；钩子负责通知用户与关配置。
    pub fn with_block(mut self, block: CueBlockHook) -> Self {
        self.block = Some(block);
        self
    }

    /// 发言相位变化：进入录音 → 开始音；离开录音 → 结束音。开关关着什么也不做。
    pub fn on_phase(&self, prev: Phase, now: Phase) {
        let rec = |p| matches!(p, Phase::Capturing | Phase::Locked);
        let (was, is) = (rec(prev), rec(now));
        if was == is || !(self.config)().get_bool("speak.cue_sound").unwrap_or(false) {
            return;
        }
        if self.block.as_ref().is_some_and(|b| b()) {
            return;
        }
        let fmt = self.sink.format();
        let samples = tone(
            if is { START_HZ } else { END_HZ },
            fmt.sample_rate,
            fmt.channels,
        );
        let sink = Arc::clone(&self.sink);
        // 写耳机可能阻塞：放到独立线程，不拖住发言相位通知。
        std::thread::spawn(move || {
            if sink.write(&samples).is_ok() {
                sink.end_utterance();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ptt_platform::OutFormat;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Default)]
    struct Rec(AtomicUsize);
    impl VirtualMicSink for Rec {
        fn format(&self) -> OutFormat {
            OutFormat {
                sample_rate: 24_000,
                channels: 2,
            }
        }
        fn write(&self, s: &[f32]) -> Result<(), super::super::ports::SpeakError> {
            self.0.fetch_add(s.len(), Ordering::SeqCst);
            Ok(())
        }
        fn clear(&self) {}
    }

    #[test]
    fn tone_is_short_quiet_and_interleaved() {
        let t = tone(START_HZ, 24_000, 2);
        assert_eq!(t.len(), 24_000 * 70 / 1000 * 2);
        assert!(t.iter().all(|s| s.abs() <= 0.13));
        assert!(t.iter().any(|s| s.abs() > 0.1), "有可听的幅度");
        assert_eq!(t[0], 0.0, "淡入起点为 0");
    }

    #[test]
    fn plays_only_on_recording_edges_and_only_when_enabled() {
        let rec = Arc::new(Rec::default());
        let mut v = Config::default().as_value().clone();
        v["speak"]["cue_sound"] = serde_json::json!(true);
        let on = Config::from_value(v).unwrap();
        let p = CuePlayer::new(rec.clone(), Arc::new(move || on.clone()));
        p.on_phase(Phase::Idle, Phase::Capturing);
        p.on_phase(Phase::Capturing, Phase::Locked); // 录音内部切换：不响
        p.on_phase(Phase::Locked, Phase::Recognizing);
        for _ in 0..200 {
            if rec.0.load(Ordering::SeqCst) >= 2 * 24_000 * 70 / 1000 * 2 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        std::thread::sleep(std::time::Duration::from_millis(30));
        assert_eq!(rec.0.load(Ordering::SeqCst), 2 * 24_000 * 70 / 1000 * 2);
        let off = Config::default();
        let rec2 = Arc::new(Rec::default());
        let p2 = CuePlayer::new(rec2.clone(), Arc::new(move || off.clone()));
        p2.on_phase(Phase::Idle, Phase::Capturing);
        std::thread::sleep(std::time::Duration::from_millis(30));
        assert_eq!(rec2.0.load(Ordering::SeqCst), 0, "开关关：不响");
    }

    /// 票 71：耳机守卫返回 true 时这次不响；守卫只在开关开着时才被问（关着不打扰设备层）。
    #[test]
    fn headphone_guard_suppresses_cue_only_when_the_switch_is_on() {
        let rec = Arc::new(Rec::default());
        let mut v = Config::default().as_value().clone();
        v["speak"]["cue_sound"] = serde_json::json!(true);
        let on = Config::from_value(v).unwrap();
        let asked = Arc::new(AtomicUsize::new(0));
        let a2 = Arc::clone(&asked);
        let p = CuePlayer::new(rec.clone(), Arc::new(move || on.clone())).with_block(Arc::new(
            move || {
                a2.fetch_add(1, Ordering::SeqCst);
                true
            },
        ));
        p.on_phase(Phase::Idle, Phase::Capturing);
        std::thread::sleep(std::time::Duration::from_millis(30));
        assert_eq!(asked.load(Ordering::SeqCst), 1, "守卫被问一次");
        assert_eq!(rec.0.load(Ordering::SeqCst), 0, "守卫拦住：一个样本都不写");

        // 开关关着：不响，也不问守卫。
        let off = Config::default();
        let rec2 = Arc::new(Rec::default());
        let asked2 = Arc::new(AtomicUsize::new(0));
        let a3 = Arc::clone(&asked2);
        let p2 = CuePlayer::new(rec2.clone(), Arc::new(move || off.clone())).with_block(Arc::new(
            move || {
                a3.fetch_add(1, Ordering::SeqCst);
                true
            },
        ));
        p2.on_phase(Phase::Idle, Phase::Capturing);
        std::thread::sleep(std::time::Duration::from_millis(30));
        assert_eq!(asked2.load(Ordering::SeqCst), 0, "开关关着不问设备");
        assert_eq!(rec2.0.load(Ordering::SeqCst), 0);
    }
}
