//! 系统 TTS 适配：把 `ptt_platform::SystemSpeech`（平台能力，真实实现在 platform-macos）包成 `TtsEngine`。
//! 业务 crate 里没有任何平台 API；这里只做类型/错误映射。

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use ptt_platform::{PResult, PlatformError, SystemSpeech, SystemVoice};

use super::types::{
    main_lang, EngineError, EngineId, Health, SynthAudio, SynthRequest, TtsEngine, UnavailReason,
};

/// 音色清单缓存有效期：`supports_lang`/`synth` 在期内复用；`health`（探活）总是重新查询并刷新缓存（X-22）。
const VOICES_TTL: std::time::Duration = std::time::Duration::from_secs(30);

/// 没有本地 TTS 后端的语言（`spec/languages.json` 中 `tts: []`）：系统也没装对应语言音色时，
/// 回落到系统中文声，绝不静音（X14）。若连中文声都不可用才落到仅字幕。
const ZH_FALLBACK_LANGS: [&str; 3] = ["ja", "ko", "yue"];

pub struct SystemEngine {
    speech: Arc<dyn SystemSpeech>,
    voices: Mutex<Option<(Instant, Vec<SystemVoice>)>>,
}

impl SystemEngine {
    pub fn new(speech: Arc<dyn SystemSpeech>) -> Self {
        Self {
            speech,
            voices: Mutex::new(None),
        }
    }

    /// 重新查询并刷新缓存（只缓存成功结果）。
    fn refresh_voices(&self) -> PResult<Vec<SystemVoice>> {
        let v = self.speech.list_voices()?;
        *self.voices.lock().unwrap_or_else(PoisonError::into_inner) =
            Some((Instant::now(), v.clone()));
        Ok(v)
    }

    /// 缓存期内直接返回缓存，否则重新查询。
    fn voices(&self) -> PResult<Vec<SystemVoice>> {
        if let Some((at, v)) = self
            .voices
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
        {
            if at.elapsed() < VOICES_TTL {
                return Ok(v.clone());
            }
        }
        self.refresh_voices()
    }
}

/// 平台错误 → 引擎错误（只保留类别，不带文本）。
fn map_err(e: PlatformError) -> EngineError {
    match e {
        PlatformError::Unsupported => EngineError::LangUnsupported,
        PlatformError::Os(_) | PlatformError::DeviceLost => EngineError::Failed("os".into()),
        PlatformError::PermissionDenied(_) => EngineError::Failed("permission".into()),
        PlatformError::DeviceNotFound(_)
        | PlatformError::DriverMissing
        | PlatformError::DeviceNotReady => EngineError::Failed("voice_missing".into()),
        // 系统翻译专用错误不该出现在 TTS 路径；归为通用失败（不回显内部字符串）。
        PlatformError::SystemMtPack
        | PlatformError::SystemMtUnsupported
        | PlatformError::SystemMtUnavailable(_)
        | PlatformError::AecUnavailable => EngineError::Failed("platform".into()),
    }
}

impl TtsEngine for SystemEngine {
    fn id(&self) -> EngineId {
        EngineId::System
    }

    fn health(&self) -> Health {
        match self.refresh_voices() {
            Ok(v) if !v.is_empty() => Health::Ready,
            Ok(_) => Health::Unavailable(UnavailReason::ModelMissing),
            Err(_) => Health::Unavailable(UnavailReason::LoadFailed),
        }
    }

    fn supports_lang(&self, lang: &str) -> bool {
        let want = main_lang(lang);
        self.voices().is_ok_and(|v| {
            v.iter().any(|x| main_lang(&x.lang) == want)
                || (ZH_FALLBACK_LANGS.contains(&want.as_str())
                    && v.iter().any(|x| main_lang(&x.lang) == "zh"))
        })
    }

    /// 系统语音的 rate 与倍率换算不精确，按“不原生支持”处理，由播放端拉伸。
    fn supports_speed(&self) -> bool {
        false
    }

    fn synth(&self, req: &SynthRequest) -> Result<SynthAudio, EngineError> {
        let voices = self.voices().map_err(map_err)?;
        let want = main_lang(&req.lang);
        let native = voices.iter().any(|x| main_lang(&x.lang) == want);
        let fallback_zh = !native
            && ZH_FALLBACK_LANGS.contains(&want.as_str())
            && voices.iter().any(|x| main_lang(&x.lang) == "zh");
        if !native && !fallback_zh {
            return Err(EngineError::LangUnsupported);
        }
        // ja/ko/yue 没有系统音色时用系统中文声兜底（绝不静音，X14）。
        // 其余情况：降级链上 `req.voice` 往往是上游引擎（Kokoro）的音色名，不是系统音色 id：
        // 只有命中 list_voices 的 id 才透传，否则用语言默认音色（None）。
        let (lang, voice) = if fallback_zh {
            ("zh".to_string(), None)
        } else {
            let voice = req
                .voice
                .as_deref()
                .filter(|v| voices.iter().any(|x| x.id == *v));
            (req.lang.clone(), voice)
        };
        let chunk = self
            .speech
            .synthesize(&req.text, voice, &lang, 1.0)
            .map_err(map_err)?;
        Ok(SynthAudio {
            samples: chunk.samples,
            sample_rate: chunk.sample_rate,
        })
    }
}
