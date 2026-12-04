//! 阶段③识别验证（V2-8a-2：G44 TTS 现场合成 + G45 识别入口注入）。
//!
//! 流程：应用自带本地 TTS 现场合成固定短语（中/英各一句，代码常量，无敏感信息）→ 缓存 16 kHz 单声道 PCM 到应用数据 `selftest-cache/`
//! （键 = 应用版本 + 语种 + 文本哈希；**无随包音频、不入 git、不进诊断包**）→ 经注入点 [`RecognitionInjector::inject_test_signal`]
//! 直接送进识别引擎 → 与期望文本比对字符相似度。
//!
//! 约束（用户明确）：**不出声**（合成结果只作为样本，不写任何输出设备）、**不向虚拟麦写样本**、**不开新输入流**、**不碰采集链路**
//! （注入点用识别引擎工厂另起一个一次性引擎实例，不经采集/VAD/发言 actor，故不进字幕/历史）；识别文本**只用于比对，不入日志/诊断包/事件**。
//! 结论：TTS 不可用 → `TtsUnavailable`（无法确认，**不是失败**）；引擎加载失败 → `AsrUnavailable`（没通过：语音模型不可用）；
//! 相似度低于阈值 → `Mismatch`（还差一步：如实标出，不当通过；TTS 质量也可能是原因，故不判失败）。
//! 相似度阈值（[`SIMILARITY_MIN`]）为**占位值，需 3 次回放定标（R20）**。

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ptt_core::{Lang, VoiceKind};
use ptt_platform::BoxFuture;
use tokio_util::sync::CancellationToken;

use crate::listen::ports::AsrFactory;
use crate::speak::ports::{SpeechSynth, SynthReq};

/// 固定短语（语种, 文本）。代码常量，不含任何用户信息。
pub const PHRASES: [(&str, &str); 2] = [("zh", "今天天气很好"), ("en", "Good morning everyone")];
/// 字符相似度下限：占位值，需 3 次回放定标（R20）。
pub const SIMILARITY_MIN: f32 = 0.6;
/// 单句合成上限。
pub const SYNTH_TIMEOUT: Duration = Duration::from_secs(15);
/// 识别入口接受的 `tag`（只允许自测）。
pub const TAG: &str = "selftest";
const ASR_RATE: u32 = 16_000;

/// 阶段③识别验证结论。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecogFact {
    /// 没做识别验证（未装配/旁听没起）：保持旧口径（仅权限 + 采集回调）。
    NotRun,
    /// 通过（识别耗时 ms）。
    Ok { ms: u32 },
    /// 识别结果与期望不符（相似度低于阈值）。
    Mismatch { ms: u32 },
    /// TTS 不可用/合成失败：无法确认。
    TtsUnavailable,
    /// 识别引擎加载/运行失败：语音模型不可用。
    AsrUnavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InjectErr {
    BadTag,
    Engine,
}

/// 识别入口测试注入点（G45，内部接口）：仅自测使用；不出声、不进字幕/历史；返回文本**只供比对**。
pub trait RecognitionInjector: Send + Sync {
    /// `samples` = 16 kHz 单声道 f32；`tag` 必须是 [`TAG`]。
    fn inject_test_signal(
        &self,
        samples: Vec<f32>,
        tag: &'static str,
    ) -> BoxFuture<Result<String, InjectErr>>;
}

/// 真实注入点：用识别引擎工厂另起一次性引擎实例（阻塞调用放 `spawn_blocking`），不经采集链路。
pub struct FactoryInjector {
    pub factory: Arc<dyn AsrFactory>,
}

impl RecognitionInjector for FactoryInjector {
    fn inject_test_signal(
        &self,
        samples: Vec<f32>,
        tag: &'static str,
    ) -> BoxFuture<Result<String, InjectErr>> {
        let f = Arc::clone(&self.factory);
        Box::pin(async move {
            if tag != TAG {
                return Err(InjectErr::BadTag);
            }
            tokio::task::spawn_blocking(move || {
                // 自检两句（中/英）都要认：用 auto 语种的角色，不能吃旁听“固定对方语言”（audio-pipeline §2c）。
                let mut e = f
                    .create_for(crate::listen::ports::AsrRole::Shared)
                    .map_err(|_| InjectErr::Engine)?;
                e.transcribe(&samples, ASR_RATE)
                    .map(|o| o.text)
                    .map_err(|_| InjectErr::Engine)
            })
            .await
            .map_err(|_| InjectErr::Engine)?
        })
    }
}

/// 只保留字母/数字/汉字并转小写（忽略标点与空白差异）。
fn norm(s: &str) -> Vec<char> {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// 字符相似度 = 最长公共子序列长度 / 较长串长度（0..=1；任一为空 = 0）。
pub fn similarity(expected: &str, got: &str) -> f32 {
    let (a, b) = (norm(expected), norm(got));
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let mut prev = vec![0usize; b.len() + 1];
    for x in &a {
        let mut cur = vec![0usize; b.len() + 1];
        for (j, y) in b.iter().enumerate() {
            cur[j + 1] = if x == y {
                prev[j] + 1
            } else {
                prev[j + 1].max(cur[j])
            };
        }
        prev = cur;
    }
    prev[b.len()] as f32 / a.len().max(b.len()) as f32
}

/// TTS 现场合成 + 缓存（G44）。
pub struct TtsProbe {
    synth: Arc<dyn SpeechSynth>,
    cache_dir: Option<PathBuf>,
    /// 真实合成次数（测试断言"缓存命中不重复合成"）。
    pub synth_calls: AtomicU64,
}

impl TtsProbe {
    pub fn new(synth: Arc<dyn SpeechSynth>, cache_dir: Option<PathBuf>) -> Self {
        Self {
            synth,
            cache_dir,
            synth_calls: AtomicU64::new(0),
        }
    }

    fn key(lang: &str, text: &str) -> String {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (env!("CARGO_PKG_VERSION"), lang, text).hash(&mut h);
        format!("{lang}-{:016x}.f32", h.finish())
    }

    fn read_cache(&self, key: &str) -> Option<Vec<f32>> {
        let bytes = std::fs::read(self.cache_dir.as_ref()?.join(key)).ok()?;
        if bytes.is_empty() || bytes.len() % 4 != 0 {
            return None;
        }
        Some(
            bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|c| f32::from_le_bytes(*c))
                .collect(),
        )
    }

    fn write_cache(&self, key: &str, pcm: &[f32]) {
        let Some(dir) = &self.cache_dir else {
            return;
        };
        if std::fs::create_dir_all(dir).is_err() {
            return;
        }
        let bytes: Vec<u8> = pcm.iter().flat_map(|s| s.to_le_bytes()).collect();
        // 缓存是尽力而为：写失败不影响自测。
        let _ = std::fs::write(dir.join(key), bytes);
    }

    /// 取固定短语的 16 kHz 单声道 PCM：命中缓存直接返回，否则现场合成后写缓存。失败 = `None`（调用方记"无法确认"）。
    pub async fn phrase_16k(&self, lang: &str, text: &str) -> Option<Vec<f32>> {
        let key = Self::key(lang, text);
        if let Some(p) = self.read_cache(&key) {
            return Some(p);
        }
        self.synth_calls.fetch_add(1, Ordering::SeqCst);
        let cancel = CancellationToken::new();
        let req = SynthReq {
            text: text.to_string(),
            voice: VoiceKind::Fixed,
            lang: Lang::new(lang),
            speed: None,
        };
        let chunks = match tokio::time::timeout(
            SYNTH_TIMEOUT,
            self.synth.synth(req, cancel.clone()),
        )
        .await
        {
            Ok(Ok(c)) => c,
            _ => {
                cancel.cancel();
                return None;
            }
        };
        let mut pcm: Vec<f32> = Vec::new();
        for c in &chunks {
            if c.sample_rate == 0 {
                return None;
            }
            pcm.extend(crate::speak::audio::resample(
                &c.samples,
                c.sample_rate,
                ASR_RATE,
            ));
        }
        if pcm.is_empty() || pcm.iter().all(|s| s.abs() < 1e-6) {
            return None; // 合成出来是静音：不能当有效输入
        }
        self.write_cache(&key, &pcm);
        Some(pcm)
    }
}

/// 阶段③识别验证。
pub struct RecognitionProbe {
    pub tts: TtsProbe,
    pub inject: Arc<dyn RecognitionInjector>,
    pub threshold: f32,
}

impl RecognitionProbe {
    pub fn new(tts: TtsProbe, inject: Arc<dyn RecognitionInjector>) -> Self {
        Self {
            tts,
            inject,
            threshold: SIMILARITY_MIN,
        }
    }

    pub async fn run(&self) -> RecogFact {
        let t0 = Instant::now();
        let (mut ok, mut mismatch, mut tts_fail) = (0u32, 0u32, 0u32);
        for (lang, text) in PHRASES {
            let Some(pcm) = self.tts.phrase_16k(lang, text).await else {
                tts_fail += 1;
                continue;
            };
            match self.inject.inject_test_signal(pcm, TAG).await {
                Err(_) => return RecogFact::AsrUnavailable,
                Ok(got) => {
                    if similarity(text, &got) >= self.threshold {
                        ok += 1;
                    } else {
                        mismatch += 1;
                    }
                }
            }
        }
        let ms = u32::try_from(t0.elapsed().as_millis()).unwrap_or(u32::MAX);
        if mismatch > 0 {
            RecogFact::Mismatch { ms }
        } else if ok > 0 {
            RecogFact::Ok { ms }
        } else {
            let _ = tts_fail;
            RecogFact::TtsUnavailable
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::speak::ports::SpeakError;
    use ptt_platform::TtsChunk;
    use std::sync::Mutex;

    struct FakeSynth {
        calls: AtomicU64,
        fail: bool,
        silent: bool,
    }

    impl SpeechSynth for FakeSynth {
        fn synth(
            &self,
            _req: SynthReq,
            _c: CancellationToken,
        ) -> BoxFuture<Result<Vec<TtsChunk>, SpeakError>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let (fail, silent) = (self.fail, self.silent);
            Box::pin(async move {
                if fail {
                    return Err(SpeakError::Tts("x".into()));
                }
                let v = if silent { 0.0 } else { 0.3 };
                Ok(vec![TtsChunk {
                    samples: vec![v; 24_000],
                    sample_rate: 24_000,
                    is_last: true,
                }])
            })
        }
    }

    struct Inj {
        text: Mutex<Vec<String>>,
        seen: Mutex<Vec<(usize, &'static str)>>,
        engine_err: bool,
    }

    impl RecognitionInjector for Inj {
        fn inject_test_signal(
            &self,
            samples: Vec<f32>,
            tag: &'static str,
        ) -> BoxFuture<Result<String, InjectErr>> {
            self.seen.lock().unwrap().push((samples.len(), tag));
            let r = if self.engine_err {
                Err(InjectErr::Engine)
            } else {
                Ok(self.text.lock().unwrap().remove(0))
            };
            Box::pin(async move { r })
        }
    }

    fn probe(
        synth: FakeSynth,
        inj: Inj,
        dir: Option<PathBuf>,
    ) -> (RecognitionProbe, Arc<FakeSynth>, Arc<Inj>) {
        let (s, i) = (Arc::new(synth), Arc::new(inj));
        let p = RecognitionProbe::new(
            TtsProbe::new(Arc::clone(&s) as Arc<dyn SpeechSynth>, dir),
            Arc::clone(&i) as Arc<dyn RecognitionInjector>,
        );
        (p, s, i)
    }

    fn inj(texts: &[&str]) -> Inj {
        Inj {
            text: Mutex::new(texts.iter().map(|s| (*s).to_string()).collect()),
            seen: Mutex::new(Vec::new()),
            engine_err: false,
        }
    }

    fn fs() -> FakeSynth {
        FakeSynth {
            calls: AtomicU64::new(0),
            fail: false,
            silent: false,
        }
    }

    #[test]
    fn similarity_is_a_normalized_lcs_ratio_ignoring_punctuation_and_case() {
        assert_eq!(similarity("今天天气很好", "今天天气很好。"), 1.0);
        assert_eq!(
            similarity("Good morning everyone", "good morning, everyone!"),
            1.0
        );
        assert!(similarity("今天天气很好", "今天天汽很好") > 0.8);
        assert!(similarity("今天天气很好", "完全不同") < 0.3);
        assert_eq!(similarity("abc", ""), 0.0);
        assert_eq!(similarity("", ""), 0.0);
    }

    #[tokio::test]
    async fn ok_when_both_phrases_are_recognised_and_samples_are_16k_with_selftest_tag() {
        let (p, _, i) = probe(fs(), inj(&["今天天气很好", "good morning everyone"]), None);
        assert!(matches!(p.run().await, RecogFact::Ok { .. }));
        let seen = i.seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 2);
        assert!(
            seen.iter().all(|(n, t)| *n == 16_000 && *t == "selftest"),
            "1 秒 24k 样本重采样到 16k：{seen:?}"
        );
    }

    #[tokio::test]
    async fn mismatch_is_reported_not_passed() {
        let (p, ..) = probe(fs(), inj(&["完全不同的话", "good morning everyone"]), None);
        assert!(matches!(p.run().await, RecogFact::Mismatch { .. }));
    }

    #[tokio::test]
    async fn tts_unavailable_or_silent_synthesis_is_unverified_not_bad() {
        let (p, ..) = probe(FakeSynth { fail: true, ..fs() }, inj(&[]), None);
        assert_eq!(p.run().await, RecogFact::TtsUnavailable);
        let (p, ..) = probe(
            FakeSynth {
                silent: true,
                ..fs()
            },
            inj(&[]),
            None,
        );
        assert_eq!(
            p.run().await,
            RecogFact::TtsUnavailable,
            "合成出静音不能当有效输入"
        );
    }

    #[tokio::test]
    async fn engine_failure_is_asr_unavailable() {
        let mut i = inj(&[]);
        i.engine_err = true;
        let (p, ..) = probe(fs(), i, None);
        assert_eq!(p.run().await, RecogFact::AsrUnavailable);
    }

    #[tokio::test]
    async fn cache_hit_does_not_resynthesize_and_cache_is_runtime_generated_only() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("selftest-cache");
        let (p, s, _) = probe(
            fs(),
            inj(&[
                "今天天气很好",
                "good morning everyone",
                "今天天气很好",
                "good morning everyone",
            ]),
            Some(dir.clone()),
        );
        assert!(matches!(p.run().await, RecogFact::Ok { .. }));
        assert_eq!(s.calls.load(Ordering::SeqCst), 2, "首次：每句合成一次");
        assert!(matches!(p.run().await, RecogFact::Ok { .. }));
        assert_eq!(s.calls.load(Ordering::SeqCst), 2, "缓存命中不重复合成");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
    }

    #[tokio::test]
    async fn factory_injector_rejects_wrong_tag() {
        struct F;
        impl AsrFactory for F {
            fn create(
                &self,
            ) -> Result<Box<dyn crate::listen::ports::ListenAsr>, ptt_asr::AsrError> {
                Err(ptt_asr::AsrError::ModelUnavailable("x".into()))
            }
        }
        let i = FactoryInjector {
            factory: Arc::new(F),
        };
        assert_eq!(
            i.inject_test_signal(vec![0.1], "other").await,
            Err(InjectErr::BadTag)
        );
        assert_eq!(
            i.inject_test_signal(vec![0.1], TAG).await,
            Err(InjectErr::Engine)
        );
    }
}
