//! 发言识别前处理（spec/audio-pipeline/01 §2c）：裁首尾静音（VAD 边界 + 余量）→ 短音频补零。
//! 以 `AsrEngine` 包装的形式挂在发言识别引擎前，发言 actor 无感；“我”的本地识别（已按句切好）不经它。
//! VAD 不可用/出错/没找到语音 → 原样送识别（绝不因前处理丢话）。

use std::borrow::Cow;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use ptt_asr::{AsrEngine, AsrError};
use ptt_audio::{pad_short, speech_span, SmoothedVad, TrimCfg, VadConfig};

use crate::listen::ports::{DynVad, VadFactory};

const RATE: u32 = 16_000;
/// 补零触发/目标时长（秒）。
const PAD_BELOW_S: f32 = 1.0;
const PAD_TO_S: f32 = 1.25;

/// 纯函数：裁剪 + 补零。`vad` 为 `None` 只补零。返回（处理后的 PCM, 裁掉的样本数）。
pub fn prepare<'a, E: ptt_audio::VadEngine>(
    vad: Option<&mut SmoothedVad<E>>,
    pcm: &'a [f32],
    cfg: &TrimCfg,
) -> (Cow<'a, [f32]>, usize) {
    let mut out: Cow<[f32]> = Cow::Borrowed(pcm);
    let mut cut = 0;
    if let Some(v) = vad {
        if let Ok(Some(r)) = speech_span(v, pcm, RATE, cfg) {
            cut = pcm.len() - (r.end - r.start);
            out = Cow::Owned(pcm[r].to_vec());
        }
    }
    if (out.len() as f32) < PAD_BELOW_S * RATE as f32 {
        let mut v = out.into_owned();
        pad_short(&mut v, RATE, PAD_BELOW_S, PAD_TO_S);
        out = Cow::Owned(v);
    }
    (out, cut)
}

/// 惰性 VAD：第一次用时才建（模型可能晚于启动才下载完）；建失败 5 秒内不重试（期间只补零，不裁）。
struct LazyTrimVad {
    factory: Arc<dyn VadFactory>,
    cfg: VadConfig,
    vad: Option<SmoothedVad<DynVad>>,
    failed_at: Option<Instant>,
}

impl LazyTrimVad {
    fn get(&mut self) -> Option<&mut SmoothedVad<DynVad>> {
        if self.vad.is_none() {
            if self
                .failed_at
                .is_some_and(|t| t.elapsed() < Duration::from_secs(5))
            {
                return None;
            }
            match self.factory.create() {
                Ok(e) => self.vad = Some(SmoothedVad::new(DynVad(e), &self.cfg)),
                Err(_) => {
                    self.failed_at = Some(Instant::now());
                    return None;
                }
            }
        }
        self.vad.as_mut()
    }
}

fn peak_and_rms(samples: &[f32]) -> (f32, f32) {
    if samples.is_empty() {
        return (0.0, 0.0);
    }
    let mut peak = 0.0_f32;
    let mut sq = 0.0_f64;
    for &s in samples {
        peak = peak.max(s.abs());
        sq += f64::from(s) * f64::from(s);
    }
    (peak, (sq / samples.len() as f64).sqrt() as f32)
}

pub struct PrepAsr {
    inner: Arc<Mutex<dyn AsrEngine + Send>>,
    vad: Mutex<LazyTrimVad>,
    trim: TrimCfg,
}

impl PrepAsr {
    pub fn new(
        inner: Arc<Mutex<dyn AsrEngine + Send>>,
        vad: Arc<dyn VadFactory>,
        vad_cfg: VadConfig,
    ) -> Self {
        Self {
            inner,
            vad: Mutex::new(LazyTrimVad {
                factory: vad,
                cfg: vad_cfg,
                vad: None,
                failed_at: None,
            }),
            trim: TrimCfg::default(),
        }
    }
}

impl AsrEngine for PrepAsr {
    fn transcribe(&mut self, samples: &[f32], sample_rate: u32) -> Result<String, AsrError> {
        Ok(self.transcribe_labeled(samples, sample_rate)?.text)
    }

    /// 09c：语种标签随同一次识别一起透传（前处理只改 PCM，不改判定结果）。
    fn transcribe_labeled(
        &mut self,
        samples: &[f32],
        sample_rate: u32,
    ) -> Result<ptt_asr::Transcription, AsrError> {
        // 只处理 16k（发言链路恒 16k）；其它采样率原样透传。
        if sample_rate != RATE {
            return self
                .inner
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .transcribe_labeled(samples, sample_rate);
        }
        let t0 = Instant::now();
        let (in_peak, in_rms) = peak_and_rms(samples);
        let (pcm, cut) = {
            let mut g = self.vad.lock().unwrap_or_else(PoisonError::into_inner);
            prepare(g.get(), samples, &self.trim)
        };
        let (out_peak, out_rms) = peak_and_rms(&pcm);
        tracing::info!(
            target: "ptt::speak",
            stage = "latency_speak_asr_trim",
            ms = u32::try_from(t0.elapsed().as_millis()).unwrap_or(u32::MAX),
            cut_ms = u32::try_from(cut * 1000 / RATE as usize).unwrap_or(u32::MAX),
            kept_ms = u32::try_from(pcm.len() * 1000 / RATE as usize).unwrap_or(u32::MAX),
            in_peak,
            in_rms,
            out_peak,
            out_rms,
            "latency"
        );
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .transcribe_labeled(&pcm, RATE)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::listen::fakes::{EnergyVad, EnergyVadFactory};

    fn vcfg() -> VadConfig {
        VadConfig {
            smooth_frames: 1,
            ..VadConfig::default()
        }
    }

    fn sig(silence_a: f32, speech: f32, silence_b: f32) -> Vec<f32> {
        let n = |s: f32| (s * 16_000.0) as usize;
        let mut v = vec![0.0; n(silence_a)];
        v.extend(std::iter::repeat_n(0.3, n(speech)));
        v.extend(vec![0.0; n(silence_b)]);
        v
    }

    #[test]
    fn long_silence_is_cut_with_margins_kept() {
        let pcm = sig(1.5, 2.0, 1.5);
        let mut v = SmoothedVad::new(EnergyVad, &vcfg());
        let (out, cut) = prepare(Some(&mut v), &pcm, &TrimCfg::default());
        // 保留 2.0s 语音 + 0.30 头 + 0.20 尾（帧粒度 32ms 内）
        let kept = out.len() as f32 / 16_000.0;
        assert!((2.45..=2.60).contains(&kept), "kept={kept}");
        assert_eq!(cut + out.len(), pcm.len());
    }

    #[test]
    fn no_vad_or_no_speech_passes_through_unchanged_when_long_enough() {
        let pcm = sig(0.0, 2.0, 0.0);
        let (out, cut) = prepare::<EnergyVad>(None, &pcm, &TrimCfg::default());
        assert_eq!((out.len(), cut), (pcm.len(), 0));
        let silent = vec![0.0_f32; 32_000];
        let mut v = SmoothedVad::new(EnergyVad, &vcfg());
        let (out, cut) = prepare(Some(&mut v), &silent, &TrimCfg::default());
        assert_eq!((out.len(), cut), (32_000, 0), "全静音不裁");
    }

    #[test]
    fn short_clip_is_zero_padded_to_1_25s() {
        let pcm = sig(0.0, 0.5, 0.0);
        let (out, _) = prepare::<EnergyVad>(None, &pcm, &TrimCfg::default());
        assert_eq!(out.len(), 20_000);
        // 裁完变短也补：4s 里只有 0.4s 语音 → 裁到 ~0.9s → 补到 1.25s
        let pcm = sig(2.0, 0.4, 1.6);
        let mut v = SmoothedVad::new(EnergyVad, &vcfg());
        let (out, cut) = prepare(Some(&mut v), &pcm, &TrimCfg::default());
        assert!(cut > 0);
        assert_eq!(out.len(), 20_000);
    }

    /// 真实包装：内部引擎收到的是裁剪后的 PCM，结果原样返回；非 16k 透传。
    #[test]
    fn wrapper_feeds_trimmed_pcm_to_the_engine() {
        struct Len(Arc<Mutex<Vec<usize>>>);
        impl AsrEngine for Len {
            fn transcribe(&mut self, s: &[f32], _: u32) -> Result<String, AsrError> {
                self.0.lock().unwrap().push(s.len());
                Ok("ok".into())
            }
        }
        let seen = Arc::new(Mutex::new(Vec::new()));
        let inner: Arc<Mutex<dyn AsrEngine + Send>> = Arc::new(Mutex::new(Len(seen.clone())));
        let mut p = PrepAsr::new(inner, Arc::new(EnergyVadFactory), vcfg());
        let pcm = sig(1.5, 2.0, 1.5);
        assert_eq!(p.transcribe(&pcm, 16_000).unwrap(), "ok");
        p.transcribe(&pcm, 48_000).unwrap();
        let v = seen.lock().unwrap().clone();
        assert!(v[0] < pcm.len() && v[0] > 2 * 16_000);
        assert_eq!(v[1], pcm.len(), "非 16k 透传");
    }

    /// 09c：前处理只改 PCM，引擎给的语种标签必须原样带到下游（否则发言侧永远拿不到标签）。
    #[test]
    fn wrapper_keeps_the_engine_language_label() {
        struct Lab;
        impl AsrEngine for Lab {
            fn transcribe(&mut self, _: &[f32], _: u32) -> Result<String, AsrError> {
                Ok("text".into())
            }
            fn transcribe_labeled(
                &mut self,
                _: &[f32],
                _: u32,
            ) -> Result<ptt_asr::Transcription, AsrError> {
                Ok(ptt_asr::Transcription {
                    text: "text".into(),
                    lang: Some("<|en|>".into()),
                })
            }
        }
        let inner: Arc<Mutex<dyn AsrEngine + Send>> = Arc::new(Mutex::new(Lab));
        let mut p = PrepAsr::new(inner, Arc::new(EnergyVadFactory), vcfg());
        let t = p.transcribe_labeled(&sig(1.5, 2.0, 1.5), 16_000).unwrap();
        assert_eq!(t.text, "text");
        assert_eq!(t.lang.as_deref(), Some("<|en|>"), "标签不被前处理吞掉");
    }

    #[test]
    fn unavailable_vad_falls_back_to_untrimmed() {
        use crate::listen::fakes::FlakyVadFactory;
        // 第 0 次推理起永远失败：speech_span 出错 → 原样
        let f = FlakyVadFactory::new(0, u32::MAX);
        let eng = f.create().unwrap();
        let mut v = SmoothedVad::new(DynVad(eng), &vcfg());
        let pcm = sig(1.5, 2.0, 1.5);
        let (out, cut) = prepare(Some(&mut v), &pcm, &TrimCfg::default());
        assert_eq!((out.len(), cut), (pcm.len(), 0));
    }
}
