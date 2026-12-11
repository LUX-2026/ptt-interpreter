//! 脚本化的 `MockEngine`（T-0024）：测试与 app 层 fake 用，不依赖任何模型。

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard};

use super::types::{EngineError, EngineId, Health, SynthAudio, SynthRequest, TtsEngine};

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// 记录下来的调用（不含文本，只记字符数）。
#[derive(Debug, Clone, PartialEq)]
pub struct MockCall {
    pub text_chars: usize,
    pub lang: String,
    pub voice: Option<String>,
    pub speed: f32,
}

/// 默认：每字符合成 `ms_per_char` 毫秒静音（24kHz，与 Kokoro 一致）；`script` 里的结果按调用顺序先于默认行为消费。
pub struct MockEngine {
    id: EngineId,
    health: Mutex<Health>,
    langs: Vec<String>,
    speed_native: bool,
    sample_rate: u32,
    ms_per_char: u32,
    script: Mutex<VecDeque<Result<SynthAudio, EngineError>>>,
    calls: Mutex<Vec<MockCall>>,
}

impl MockEngine {
    pub fn new(id: EngineId) -> Self {
        Self {
            id,
            health: Mutex::new(Health::Ready),
            langs: Vec::new(),
            speed_native: true,
            sample_rate: 24_000,
            ms_per_char: 50,
            script: Mutex::new(VecDeque::new()),
            calls: Mutex::new(Vec::new()),
        }
    }

    /// 只支持这些主语言（空表示全部支持）。
    pub fn with_langs(mut self, langs: &[&str]) -> Self {
        self.langs = langs.iter().map(|s| (*s).to_string()).collect();
        self
    }

    pub fn with_native_speed(mut self, yes: bool) -> Self {
        self.speed_native = yes;
        self
    }

    pub fn set_health(&self, h: Health) {
        *lock(&self.health) = h;
    }

    /// 追加一条脚本结果（按调用顺序消费）。
    pub fn push_result(&self, r: Result<SynthAudio, EngineError>) {
        lock(&self.script).push_back(r);
    }

    /// 之后 `n` 次调用都失败。
    pub fn fail_next(&self, n: usize, e: EngineError) {
        for _ in 0..n {
            self.push_result(Err(e.clone()));
        }
    }

    pub fn calls(&self) -> Vec<MockCall> {
        lock(&self.calls).clone()
    }

    pub fn call_count(&self) -> usize {
        lock(&self.calls).len()
    }

    /// 最近一次调用收到的音色参数（槽解析断言用）。
    pub fn last_voice(&self) -> Option<Option<String>> {
        lock(&self.calls).last().map(|c| c.voice.clone())
    }
}

impl TtsEngine for MockEngine {
    fn id(&self) -> EngineId {
        self.id
    }

    fn health(&self) -> Health {
        *lock(&self.health)
    }

    fn supports_lang(&self, lang: &str) -> bool {
        self.langs.is_empty() || self.langs.contains(&super::types::main_lang(lang))
    }

    fn supports_speed(&self) -> bool {
        self.speed_native
    }

    fn synth(&self, req: &SynthRequest) -> Result<SynthAudio, EngineError> {
        lock(&self.calls).push(MockCall {
            text_chars: req.text.chars().count(),
            lang: req.lang.clone(),
            voice: req.voice.clone(),
            speed: req.speed,
        });
        if let Some(r) = lock(&self.script).pop_front() {
            return r;
        }
        let n = req.text.chars().count() * (self.sample_rate / 1000 * self.ms_per_char) as usize;
        Ok(SynthAudio {
            samples: vec![0.0; n],
            sample_rate: self.sample_rate,
        })
    }
}
