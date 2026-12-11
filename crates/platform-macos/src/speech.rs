//! `SystemSpeech` 的 macOS 实现（T-0024 固定音色降级链第二档）：`AVSpeechSynthesizer.write(_:toBufferCallback:)`
//! 把合成音频写成缓冲而不直接出声，本层把缓冲拼成单声道 f32 PCM。
//!
//! 结构：`MacSystemSpeech<B: SpeechBackend>`（选音色、语速映射、缓冲拼接/混音、错误语义，纯逻辑可测）+
//! `speech_sys.rs` 的 `NativeSpeechBackend`（仅 macOS，AVFAudio 绑定）。
//! **真机未验证**：缓冲回调的投递线程、是否需要主线程 run loop、各音色的缓冲格式（Int16/Float32）
//! 见 README.md「已知限制」。

use ptt_platform::{PResult, PlatformError, SystemSpeech, SystemVoice, TtsChunk};

/// 后端返回的一块原始音频：各声道样本（已转 f32）与采样率。
#[derive(Debug, Clone, PartialEq)]
pub struct RawChunk {
    pub sample_rate: u32,
    pub channels: Vec<Vec<f32>>,
}

pub trait SpeechBackend: Send + Sync {
    fn voices(&self) -> PResult<Vec<SystemVoice>>;
    /// blocking：按音色 id 合成，返回全部缓冲（不含结束标记）。`rate` 为后端原生语速（AVSpeech：0..=1）。
    fn render(&self, text: &str, voice_id: &str, rate: f32) -> PResult<Vec<RawChunk>>;
    /// 后端原生语速范围 (最小, 默认, 最大)。
    fn rate_range(&self) -> (f32, f32, f32);
}

/// 语言标签归一：`zh_CN` → `zh-cn`。
fn norm(l: &str) -> String {
    l.trim().replace('_', "-").to_ascii_lowercase()
}

/// 为 `lang` 选音色：先精确匹配（`zh-CN`），再同主语言（`zh-*`），都没有返回 `None`。
/// 同级内取列表中最靠前者（AVSpeech 把增强音色排在前面）。
pub fn pick_voice<'a>(lang: &str, voices: &'a [SystemVoice]) -> Option<&'a SystemVoice> {
    let want = norm(lang);
    if want.is_empty() {
        return None;
    }
    let primary = want.split('-').next().unwrap_or("");
    voices.iter().find(|v| norm(&v.lang) == want).or_else(|| {
        voices
            .iter()
            .find(|v| norm(&v.lang).split('-').next() == Some(primary))
    })
}

/// 通用语速（1.0 = 系统默认，2.0 = 两倍）→ 后端原生语速，夹到 [min, max]。
pub fn map_rate(rate: f32, (min, default, max): (f32, f32, f32)) -> f32 {
    let r = if rate.is_finite() && rate > 0.0 {
        rate
    } else {
        1.0
    };
    (default * r).clamp(min, max)
}

/// 多声道 → 单声道（逐样本平均），采样点数取各声道最小长度。
pub fn mix_to_mono(channels: &[Vec<f32>]) -> Vec<f32> {
    let n = channels.iter().map(Vec::len).min().unwrap_or(0);
    match channels.len() {
        0 => Vec::new(),
        1 => channels[0][..n].to_vec(),
        c => (0..n)
            .map(|i| channels.iter().map(|ch| ch[i]).sum::<f32>() / c as f32)
            .collect(),
    }
}

/// 拼接缓冲：采样率必须一致；空音频视为错误（不能把静音当成功）。
pub fn assemble(chunks: &[RawChunk]) -> PResult<TtsChunk> {
    let Some(first) = chunks.first() else {
        return Err(PlatformError::Os("系统朗读没有产出音频".into()));
    };
    let rate = first.sample_rate;
    let mut samples = Vec::new();
    for c in chunks {
        if c.sample_rate != rate {
            return Err(PlatformError::Os(format!(
                "系统朗读缓冲采样率不一致：{rate} vs {}",
                c.sample_rate
            )));
        }
        samples.extend(mix_to_mono(&c.channels));
    }
    if samples.is_empty() || rate == 0 {
        return Err(PlatformError::Os("系统朗读没有产出音频".into()));
    }
    Ok(TtsChunk {
        samples,
        sample_rate: rate,
        is_last: true,
    })
}

pub struct MacSystemSpeech<B: SpeechBackend> {
    backend: B,
}

impl<B: SpeechBackend> MacSystemSpeech<B> {
    pub fn new(backend: B) -> Self {
        Self { backend }
    }
}

impl<B: SpeechBackend> SystemSpeech for MacSystemSpeech<B> {
    fn list_voices(&self) -> PResult<Vec<SystemVoice>> {
        self.backend.voices()
    }

    fn synthesize(
        &self,
        text: &str,
        voice: Option<&str>,
        lang: &str,
        rate: f32,
    ) -> PResult<TtsChunk> {
        if text.trim().is_empty() {
            return Err(PlatformError::Os("朗读文本为空".into()));
        }
        let voices = self.backend.voices()?;
        let voice_id = match voice {
            Some(id) => voices
                .iter()
                .find(|v| v.id == id)
                .map(|v| v.id.clone())
                .ok_or_else(|| PlatformError::DeviceNotFound(format!("voice {id}")))?,
            None => pick_voice(lang, &voices)
                .map(|v| v.id.clone())
                .ok_or(PlatformError::Unsupported)?, // 无该语言音色（trait 约定）
        };
        let native = map_rate(rate, self.backend.rate_range());
        assemble(&self.backend.render(text, &voice_id, native)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    fn v(id: &str, lang: &str) -> SystemVoice {
        SystemVoice {
            id: id.into(),
            name: id.into(),
            lang: lang.into(),
        }
    }

    struct Fake {
        voices: Vec<SystemVoice>,
        out: PResult<Vec<RawChunk>>,
        seen: Mutex<Vec<(String, String, f32)>>,
    }
    impl SpeechBackend for Fake {
        fn voices(&self) -> PResult<Vec<SystemVoice>> {
            Ok(self.voices.clone())
        }
        fn render(&self, text: &str, voice_id: &str, rate: f32) -> PResult<Vec<RawChunk>> {
            self.seen
                .lock()
                .unwrap()
                .push((text.into(), voice_id.into(), rate));
            self.out.clone()
        }
        fn rate_range(&self) -> (f32, f32, f32) {
            (0.0, 0.5, 1.0)
        }
    }
    fn chunk(rate: u32, ch: Vec<Vec<f32>>) -> RawChunk {
        RawChunk {
            sample_rate: rate,
            channels: ch,
        }
    }
    fn speech(out: PResult<Vec<RawChunk>>) -> MacSystemSpeech<Fake> {
        MacSystemSpeech::new(Fake {
            voices: vec![
                v("com.x.Tingting", "zh-CN"),
                v("com.x.Meijia", "zh-TW"),
                v("com.x.Samantha", "en-US"),
            ],
            out,
            seen: Mutex::new(Vec::new()),
        })
    }

    #[test]
    fn picks_exact_then_primary_language() {
        let vs = vec![v("a", "zh-TW"), v("b", "zh-CN"), v("c", "en-US")];
        assert_eq!(pick_voice("zh-CN", &vs).unwrap().id, "b");
        assert_eq!(pick_voice("zh_cn", &vs).unwrap().id, "b");
        assert_eq!(
            pick_voice("zh-HK", &vs).unwrap().id,
            "a",
            "同主语言回退取靠前者"
        );
        assert_eq!(pick_voice("en", &vs).unwrap().id, "c");
        assert!(pick_voice("ja-JP", &vs).is_none());
        assert!(pick_voice("", &vs).is_none());
    }

    #[test]
    fn rate_mapping_clamps_and_rejects_nonsense() {
        let r = (0.0, 0.5, 1.0);
        assert_eq!(map_rate(1.0, r), 0.5);
        assert_eq!(map_rate(1.5, r), 0.75);
        assert_eq!(map_rate(10.0, r), 1.0);
        assert_eq!(map_rate(0.0, r), 0.5);
        assert_eq!(map_rate(f32::NAN, r), 0.5);
        assert_eq!(map_rate(-2.0, r), 0.5);
    }

    #[test]
    fn mono_mix_and_assembly() {
        assert_eq!(
            mix_to_mono(&[vec![1.0, 3.0], vec![3.0, 5.0]]),
            vec![2.0, 4.0]
        );
        assert_eq!(mix_to_mono(&[vec![1.0, 2.0, 3.0]]), vec![1.0, 2.0, 3.0]);
        assert_eq!(mix_to_mono(&[vec![1.0, 2.0], vec![1.0]]), vec![1.0]);
        assert!(mix_to_mono(&[]).is_empty());
        let t = assemble(&[
            chunk(22_050, vec![vec![0.5, 0.5]]),
            chunk(22_050, vec![vec![0.25]]),
        ])
        .unwrap();
        assert_eq!(t.samples, vec![0.5, 0.5, 0.25]);
        assert_eq!((t.sample_rate, t.is_last), (22_050, true));
        assert!(assemble(&[]).is_err());
        assert!(assemble(&[chunk(22_050, vec![vec![]])]).is_err());
        assert!(assemble(&[
            chunk(22_050, vec![vec![0.1]]),
            chunk(24_000, vec![vec![0.1]])
        ])
        .is_err());
    }

    #[test]
    fn synthesize_selects_voice_maps_rate_and_returns_pcm() {
        let s = speech(Ok(vec![chunk(22_050, vec![vec![0.1, 0.2]])]));
        let t = s.synthesize("你好", None, "zh-CN", 1.0).unwrap();
        assert_eq!(t.samples.len(), 2);
        let seen = s.backend.seen.lock().unwrap().clone();
        assert_eq!(seen, vec![("你好".into(), "com.x.Tingting".into(), 0.5)]);
    }

    #[test]
    fn explicit_voice_unknown_voice_missing_lang_and_empty_text() {
        let s = speech(Ok(vec![chunk(22_050, vec![vec![0.1]])]));
        s.synthesize("hi", Some("com.x.Samantha"), "zh-CN", 1.0)
            .unwrap();
        assert_eq!(s.backend.seen.lock().unwrap()[0].1, "com.x.Samantha");
        assert!(matches!(
            s.synthesize("hi", Some("nope"), "en-US", 1.0),
            Err(PlatformError::DeviceNotFound(_))
        ));
        assert_eq!(
            s.synthesize("hi", None, "ja-JP", 1.0),
            Err(PlatformError::Unsupported)
        );
        assert!(matches!(
            s.synthesize("  \n", None, "en-US", 1.0),
            Err(PlatformError::Os(_))
        ));
        let empty = speech(Ok(vec![]));
        assert!(empty.synthesize("hi", None, "en-US", 1.0).is_err());
        let fail = speech(Err(PlatformError::Os("boom".into())));
        assert_eq!(
            fail.synthesize("hi", None, "en-US", 1.0),
            Err(PlatformError::Os("boom".into()))
        );
    }

    /// 真机：只列音色（只读）。合成需要主线程 run loop，测试线程没有，故用
    /// `cargo run -p ptt-platform-macos --example speech_probe` 验证（本机已跑通：180 个音色，
    /// 一句英文 41144 样本@22050Hz，耗时约 0.5s）。
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "真机未验证：读取系统音色列表"]
    fn native_lists_voices() {
        let vs = crate::native_system_speech().list_voices().unwrap();
        assert!(!vs.is_empty());
    }
}
