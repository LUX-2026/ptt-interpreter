//! 按译文语言分槽的出声来源路由（N-1126 / N-1153）。
//!
//! 两个槽 + 其它语种：
//! - `zh` 槽：`voice.zh_engine`（非 auto）→ `voice.engine`（非 auto）→ auto 默认 **melo**；
//! - `en` 槽：`voice.en_engine`（非 auto）→ `voice.engine`（非 auto）→ auto 默认 **vctk**；
//! - `ja`/`ko`/`yue` 等其它语种：恒走 **system**（无本地槽）。
//!
//! 选中来源不支持该语种时退回 system（`vctk` 不读中文）。每句的降级链固定为
//! **当前槽来源 → system → 仅字幕**；失败计数与 60s 探测沿用 [`EngineRouter`] 的口径，
//! 中/英槽各自独立计数（同一引擎被两个槽共用时也各算各的槽）。
//!
//! 音色参数在进入路由前按槽写入请求：vctk 用 `voice.vctk_sid`（pNNN），
//! kokoro 用 `voice.zh_kokoro_voice`/`voice.en_kokoro_voice`（无效 → `voice.fixed_voice` → 均无效则传 `None`，
//! 由 Kokoro 引擎按文本语言兜底：英文主体 → 0，否则目标语言默认；N-1136）；
//! melo 无音色选择。

use std::collections::BTreeMap;
use std::sync::Arc;

use ptt_core::Config;

use super::lazy::UnavailableEngine;
use super::router::{EngineRouter, RouteError, Routed, RouterConfig, Selection, SynthRoute};
use super::types::{main_lang, EngineId, Health, SynthRequest, TtsEngine, UnavailReason};
use crate::playback::Clock;

/// Kokoro 槽的音色默认值（N-1126，新默认）：中文 82「沉稳男声」、英文 0「英文女声」。
pub const KOKORO_DEFAULT_ZH: u8 = 82;
pub const KOKORO_DEFAULT_EN: u8 = 0;

/// 来源偏好（配置 `voice.engine` / `voice.zh_engine` / `voice.en_engine` 的取值）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourcePref {
    Auto,
    Melo,
    Vctk,
    Kokoro,
    System,
}

impl SourcePref {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "melo" => Self::Melo,
            "vctk" => Self::Vctk,
            "kokoro" => Self::Kokoro,
            "system" => Self::System,
            _ => Self::Auto,
        }
    }

    const fn engine(self) -> Option<EngineId> {
        match self {
            Self::Auto => None,
            Self::Melo => Some(EngineId::Melo),
            Self::Vctk => Some(EngineId::Vctk),
            Self::Kokoro => Some(EngineId::Kokoro),
            Self::System => Some(EngineId::System),
        }
    }
}

/// `voice.*` 快照（热更新时整体重建）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceConfig {
    pub engine: SourcePref,
    pub zh_engine: SourcePref,
    pub en_engine: SourcePref,
    pub vctk_sid: u16,
    pub zh_kokoro_voice: String,
    pub en_kokoro_voice: String,
    pub fixed_voice: String,
}

impl Default for VoiceConfig {
    /// 新装默认：auto（zh→melo、en→vctk），vctk p259，Kokoro 槽键 default。
    fn default() -> Self {
        Self {
            engine: SourcePref::Auto,
            zh_engine: SourcePref::Auto,
            en_engine: SourcePref::Auto,
            vctk_sid: super::vctk::DEFAULT_VCTK_SID,
            zh_kokoro_voice: "default".into(),
            en_kokoro_voice: "default".into(),
            fixed_voice: "default".into(),
        }
    }
}

impl VoiceConfig {
    /// 从已校验配置读取；缺键/非法值按默认（与 schema 默认一致）。
    pub fn from_config(cfg: &Config) -> Self {
        let pref = |k: &str| cfg.get_str(k).map_or(SourcePref::Auto, SourcePref::parse);
        let sid = cfg
            .get_i64("voice.vctk_sid")
            .and_then(|n| u16::try_from(n).ok())
            .unwrap_or(super::vctk::DEFAULT_VCTK_SID);
        Self {
            engine: pref("voice.engine"),
            zh_engine: pref("voice.zh_engine"),
            en_engine: pref("voice.en_engine"),
            vctk_sid: sid,
            zh_kokoro_voice: cfg
                .get_str("voice.zh_kokoro_voice")
                .unwrap_or("default")
                .to_string(),
            en_kokoro_voice: cfg
                .get_str("voice.en_kokoro_voice")
                .unwrap_or("default")
                .to_string(),
            fixed_voice: cfg
                .get_str("voice.fixed_voice")
                .unwrap_or("default")
                .to_string(),
        }
    }

    /// 解析目标语言的槽来源（已处理“不支持该语种退回 system”）。
    pub fn resolve_source(&self, lang: &str) -> EngineId {
        let chosen = self.requested_source(lang);
        // vctk 只读英文：中文槽选了 vctk 时退回系统声音。
        if chosen == EngineId::Vctk && main_lang(lang) == "zh" {
            return EngineId::System;
        }
        chosen
    }

    /// 槽配置“想要”的来源（尚未做 vctk 只读英文的退让）。用于把降级原因说清楚。
    pub fn requested_source(&self, lang: &str) -> EngineId {
        let base = main_lang(lang);
        if !matches!(base.as_str(), "zh" | "en") {
            return EngineId::System;
        }
        let slot = if base == "zh" {
            self.zh_engine
        } else {
            self.en_engine
        };
        match slot {
            SourcePref::Auto => match self.engine {
                SourcePref::Auto if base == "zh" => EngineId::Melo,
                SourcePref::Auto => EngineId::Vctk,
                other => other.engine().unwrap_or(EngineId::System),
            },
            other => other.engine().unwrap_or(EngineId::System),
        }
    }

    /// Kokoro 槽的音色 id 字符串：槽键有效 → `fixed_voice` 有效 → `None`。
    ///
    /// 返回 `None` 表示两条配置都没给出有效音色：**不要在这里补 82/0**——把 `None` 传给 Kokoro 引擎，
    /// 由引擎按待合成文本的语言决定（英文主体 → 0，否则目标语言默认；N-1136）。
    pub fn kokoro_voice_for(&self, lang: &str) -> Option<String> {
        let slot = if main_lang(lang) == "zh" {
            &self.zh_kokoro_voice
        } else {
            &self.en_kokoro_voice
        };
        valid_kokoro_id(slot)
            .or_else(|| valid_kokoro_id(&self.fixed_voice))
            .map(|id| id.to_string())
    }
}

/// 有效 Kokoro 音色：数字且落在 0–102。
fn valid_kokoro_id(v: &str) -> Option<u8> {
    let n = v.trim().parse::<i32>().ok()?;
    let id = u8::try_from(n).ok()?;
    (id < super::voices::KOKORO_VOICE_COUNT).then_some(id)
}

/// 当前真实生效的音色（见 [`EngineHub::effective_voice`]）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveVoice {
    pub source: EngineId,
    /// VCTK 的 `pNNN` 数字串或 Kokoro 音色 id；melo/system/默认音色为 None。
    pub voice: Option<String>,
    pub degraded: bool,
    /// 降级原因码：`unsupported_lang` | `vctk_for_zh` | `model_missing`。
    pub reason: Option<&'static str>,
}

/// 按槽构建的引擎路由（每槽独立失败计数）。
pub struct EngineHub {
    voice: VoiceConfig,
    zh: Arc<EngineRouter>,
    en: Arc<EngineRouter>,
    /// 其它语种 + 显式系统声音；同一份 system-only 链。
    system: Arc<EngineRouter>,
    /// 各来源的引擎句柄（`voice_preview` 按显式来源合成、可用性探测用）。
    sources: BTreeMap<EngineId, Arc<dyn TtsEngine>>,
    router_cfg: RouterConfig,
    clock: Arc<dyn Clock>,
}

impl EngineHub {
    /// `engines` 里同 id 取第一个；缺 system 时装配一条不可用占位链（仍能给出原因码）。
    pub fn new(
        engines: Vec<Arc<dyn TtsEngine>>,
        voice: VoiceConfig,
        router_cfg: RouterConfig,
        clock: Arc<dyn Clock>,
    ) -> Self {
        let mut sources: BTreeMap<EngineId, Arc<dyn TtsEngine>> = BTreeMap::new();
        for e in engines {
            sources.entry(e.id()).or_insert(e);
        }
        let build = |primary: EngineId| -> Arc<EngineRouter> {
            let mut chain: Vec<Arc<dyn TtsEngine>> = Vec::new();
            if primary != EngineId::System {
                chain.push(sources.get(&primary).cloned().unwrap_or_else(|| {
                    Arc::new(UnavailableEngine::new(primary, UnavailReason::ModelMissing))
                }));
            }
            match sources.get(&EngineId::System) {
                Some(sys) => chain.push(Arc::clone(sys)),
                None => chain.push(Arc::new(UnavailableEngine::new(
                    EngineId::System,
                    UnavailReason::ModelMissing,
                ))),
            }
            Arc::new(EngineRouter::new(
                chain,
                router_cfg.clone(),
                Arc::clone(&clock),
            ))
        };
        let zh = build(voice.resolve_source("zh"));
        let en = build(voice.resolve_source("en"));
        let system = build(EngineId::System);
        Self {
            voice,
            zh,
            en,
            system,
            sources,
            router_cfg,
            clock,
        }
    }

    fn router_for(&self, lang: &str) -> &Arc<EngineRouter> {
        match main_lang(lang).as_str() {
            "zh" => &self.zh,
            "en" => &self.en,
            _ => &self.system,
        }
    }

    /// 目标语言解析出的槽来源（诊断/预热用；不合成）。
    pub fn resolved_source(&self, lang: &str) -> EngineId {
        self.voice.resolve_source(lang)
    }

    /// 需要预热的本地来源（中/英槽解析结果，去重，排除 system）。
    pub fn warm_ids(&self) -> Vec<EngineId> {
        let mut out = Vec::new();
        for lang in ["zh", "en"] {
            let id = self.voice.resolve_source(lang);
            if id != EngineId::System && !out.contains(&id) {
                out.push(id);
            }
        }
        out
    }

    /// 显式系统声音的链（`VoiceKind::System`）。
    pub fn system_route(&self) -> Arc<dyn SynthRoute> {
        Arc::clone(&self.system) as Arc<dyn SynthRoute>
    }

    /// 某个来源的引擎句柄；装配时没给出该来源 → 一个可给出原因码的占位引擎。
    fn source_engine(&self, source: EngineId) -> Arc<dyn TtsEngine> {
        self.sources.get(&source).cloned().unwrap_or_else(|| {
            Arc::new(UnavailableEngine::new(source, UnavailReason::ModelMissing))
        })
    }

    /// 当前真实生效的音色（`voice_effective_get`）：槽键解析 + 引擎可用性探测。
    ///
    /// 解析出的来源模型缺失时，正式合成本来就会沿路由链退到系统声音；这里如实返回
    /// `source=system` 与 `reason=model_missing`，不把配置里的期望值冒充成生效值。
    pub fn effective_voice(&self, lang: &str) -> EffectiveVoice {
        let base = main_lang(lang);
        if !matches!(base.as_str(), "zh" | "en") {
            return EffectiveVoice {
                source: EngineId::System,
                voice: None,
                degraded: true,
                reason: Some("unsupported_lang"),
            };
        }
        let wanted = self.voice.requested_source(lang);
        if wanted == EngineId::Vctk && base == "zh" {
            return EffectiveVoice {
                source: EngineId::System,
                voice: None,
                degraded: true,
                reason: Some("vctk_for_zh"),
            };
        }
        let source = self.voice.resolve_source(lang);
        if !self.source_ready(source, lang) {
            return EffectiveVoice {
                source: EngineId::System,
                voice: None,
                degraded: true,
                reason: Some("model_missing"),
            };
        }
        let voice = match source {
            EngineId::Vctk => Some(self.voice.vctk_sid.to_string()),
            EngineId::Kokoro => self.voice.kokoro_voice_for(lang),
            EngineId::Melo | EngineId::System => None,
        };
        EffectiveVoice {
            source,
            voice,
            degraded: false,
            reason: None,
        }
    }

    /// 某来源在该语种下现在能不能合成（`voice_preview` 的同步可用性探测，不合成）。
    ///
    /// 只看引擎自报的 `health()` 与 `supports_lang`：模型缺失的来源在装配期即为
    /// `UnavailableEngine`，因此能在这里直接报不可用，而不是悄悄退到系统声音。
    /// 惰性引擎未加载（`NotLoaded`）仍是“可用”（首次合成时才加载）；加载失败（`Unavailable`）才报不可用（T2）。
    pub fn source_ready(&self, source: EngineId, lang: &str) -> bool {
        let e = self.source_engine(source);
        matches!(e.health(), Health::Ready | Health::NotLoaded) && e.supports_lang(lang)
    }

    /// 按显式来源/音色合成一块（`voice_preview`）：不读槽配置，也不带系统兜底——
    /// 用户点的是列表里那一个声音，缺模型就要如实报不可用，不能换成别的声。
    /// 每次新建一次性路由，不累计失败、不影响正式合成的逐槽降级计数。
    pub fn synth_explicit(
        &self,
        source: EngineId,
        voice: Option<&str>,
        req: &SynthRequest,
    ) -> Result<Routed, RouteError> {
        let mut r = req.clone();
        r.voice = match source {
            // melo 无音色选择；系统声音忽略音色参数。
            EngineId::Melo | EngineId::System => None,
            EngineId::Vctk | EngineId::Kokoro => voice.map(str::to_string),
        };
        let router = EngineRouter::new(
            vec![self.source_engine(source)],
            self.router_cfg.clone(),
            Arc::clone(&self.clock),
        );
        router.synth(&r)
    }

    /// 进入路由前按槽写入音色参数（vctk 的 pNNN / kokoro 的槽音色）。
    fn with_slot_voice(&self, req: &SynthRequest) -> SynthRequest {
        let mut r = req.clone();
        r.voice = match self.voice.resolve_source(&req.lang) {
            EngineId::Vctk => Some(self.voice.vctk_sid.to_string()),
            // 槽键与 `fixed_voice` 都没有有效音色时传 `None`：由引擎按文本语言兜底（N-1136）。
            EngineId::Kokoro => self.voice.kokoro_voice_for(&req.lang),
            _ => None,
        };
        r
    }
}

impl SynthRoute for EngineHub {
    fn synth(&self, req: &SynthRequest) -> Result<Routed, RouteError> {
        self.router_for(&req.lang).synth(&self.with_slot_voice(req))
    }

    fn select(&self, lang: &str) -> Selection {
        self.router_for(lang).select(lang)
    }

    fn chain_ids(&self, lang: &str) -> Vec<EngineId> {
        self.router_for(lang).ids()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::engine::{EngineError, MockEngine};
    use crate::playback::Clock;

    struct ManualClock(std::sync::Mutex<u64>);
    impl ManualClock {
        fn new() -> Self {
            Self(std::sync::Mutex::new(0))
        }
        fn advance(&self, ms: u64) {
            *self.0.lock().unwrap() += ms;
        }
    }
    impl Clock for ManualClock {
        fn now_ms(&self) -> u64 {
            *self.0.lock().unwrap()
        }
    }

    fn cfg(engine: &str, zh: &str, en: &str) -> VoiceConfig {
        VoiceConfig {
            engine: SourcePref::parse(engine),
            zh_engine: SourcePref::parse(zh),
            en_engine: SourcePref::parse(en),
            ..VoiceConfig::default()
        }
    }

    // ───────────── 槽解析矩阵 ─────────────

    #[test]
    fn auto_defaults_are_melo_for_zh_vctk_for_en_system_for_others() {
        let v = cfg("auto", "auto", "auto");
        assert_eq!(v.resolve_source("zh"), EngineId::Melo);
        assert_eq!(v.resolve_source("zh-CN"), EngineId::Melo);
        assert_eq!(v.resolve_source("en"), EngineId::Vctk);
        assert_eq!(v.resolve_source("ja"), EngineId::System);
        assert_eq!(v.resolve_source("ko"), EngineId::System);
        assert_eq!(v.resolve_source("yue"), EngineId::System);
    }

    #[test]
    fn explicit_engine_applies_to_both_slots_and_slot_keys_win() {
        assert_eq!(
            cfg("kokoro", "auto", "auto").resolve_source("zh"),
            EngineId::Kokoro
        );
        assert_eq!(
            cfg("kokoro", "auto", "auto").resolve_source("en"),
            EngineId::Kokoro
        );
        assert_eq!(
            cfg("kokoro", "melo", "auto").resolve_source("zh"),
            EngineId::Melo
        );
        assert_eq!(
            cfg("kokoro", "melo", "auto").resolve_source("en"),
            EngineId::Kokoro
        );
        assert_eq!(
            cfg("melo", "auto", "vctk").resolve_source("en"),
            EngineId::Vctk
        );
        assert_eq!(
            cfg("melo", "auto", "vctk").resolve_source("zh"),
            EngineId::Melo
        );
        assert_eq!(
            cfg("system", "auto", "auto").resolve_source("zh"),
            EngineId::System
        );
    }

    #[test]
    fn vctk_never_reads_chinese_and_other_languages_ignore_explicit_engine() {
        assert_eq!(
            cfg("auto", "vctk", "auto").resolve_source("zh"),
            EngineId::System
        );
        assert_eq!(
            cfg("auto", "vctk", "auto").resolve_source("en"),
            EngineId::Vctk
        );
        // melo 支持英文：显式指定时英文槽可用 melo。
        assert_eq!(
            cfg("melo", "auto", "auto").resolve_source("en"),
            EngineId::Melo
        );
        // ja/ko/yue 没有本地槽，即使全局选了 melo/kokoro 也走 system。
        assert_eq!(
            cfg("melo", "auto", "auto").resolve_source("ja"),
            EngineId::System
        );
        assert_eq!(
            cfg("kokoro", "auto", "auto").resolve_source("ko"),
            EngineId::System
        );
    }

    #[test]
    fn kokoro_voice_resolution_slot_then_fixed_then_none_for_engine_text_fallback() {
        let mut v = cfg("kokoro", "auto", "auto");
        // 两条配置都无效 → None，交给引擎按文本语言兜底（N-1136），不在 hub 里硬塞默认 id。
        assert_eq!(v.kokoro_voice_for("zh"), None);
        assert_eq!(v.kokoro_voice_for("en"), None);
        v.fixed_voice = "25".into();
        assert_eq!(v.kokoro_voice_for("zh").as_deref(), Some("25"));
        assert_eq!(v.kokoro_voice_for("en").as_deref(), Some("25"));
        v.zh_kokoro_voice = "101".into();
        assert_eq!(v.kokoro_voice_for("zh").as_deref(), Some("101"));
        assert_eq!(v.kokoro_voice_for("en").as_deref(), Some("25"));
        v.zh_kokoro_voice = "999".into();
        v.fixed_voice = "default".into();
        assert_eq!(v.kokoro_voice_for("zh"), None);
    }

    // ───────────── 当前真实生效音色（N-332/N-370） ─────────────

    #[test]
    fn effective_voice_reports_slot_sources_and_their_voice() {
        let (hub, _, _, _, _) = hub(cfg("auto", "auto", "auto"));
        let zh = hub.effective_voice("zh");
        assert_eq!(zh.source, EngineId::Melo);
        assert_eq!(zh.voice, None);
        assert!(!zh.degraded);
        assert_eq!(zh.reason, None);
        let en = hub.effective_voice("en-US");
        assert_eq!(en.source, EngineId::Vctk);
        assert_eq!(en.voice.as_deref(), Some("259"));
        assert!(!en.degraded);
    }

    #[test]
    fn effective_voice_names_vctk_for_zh_and_unsupported_lang() {
        let (hub, _, _, _, _) = hub(cfg("auto", "vctk", "auto"));
        let zh = hub.effective_voice("zh");
        assert_eq!(zh.source, EngineId::System);
        assert!(zh.degraded);
        assert_eq!(zh.reason, Some("vctk_for_zh"));
        // 与 resolve_source 的实际退让一致。
        assert_eq!(hub.effective_voice("zh").source, hub.resolved_source("zh"));
        let ja = hub.effective_voice("ja");
        assert_eq!(ja.source, EngineId::System);
        assert!(ja.degraded);
        assert_eq!(ja.reason, Some("unsupported_lang"));
    }

    #[test]
    fn effective_voice_reports_model_missing_instead_of_expected_source() {
        // 装配里没有 vctk：英文槽期望 vctk，但正式合成只能退到系统声音。
        let voice = cfg("auto", "auto", "auto");
        let melo = Arc::new(MockEngine::new(EngineId::Melo).with_langs(&["zh", "en"]));
        let system = Arc::new(MockEngine::new(EngineId::System));
        let clock = Arc::new(ManualClock::new());
        let hub = EngineHub::new(
            vec![
                Arc::clone(&melo) as Arc<dyn TtsEngine>,
                Arc::clone(&system) as Arc<dyn TtsEngine>,
            ],
            voice,
            RouterConfig::default(),
            Arc::clone(&clock) as Arc<dyn Clock>,
        );
        let en = hub.effective_voice("en");
        assert_eq!(en.source, EngineId::System);
        assert_eq!(en.voice, None);
        assert!(en.degraded);
        assert_eq!(en.reason, Some("model_missing"));
    }

    #[test]
    fn effective_voice_kokoro_uses_slot_voice_then_fixed() {
        let mut v = cfg("kokoro", "auto", "auto");
        v.zh_kokoro_voice = "8".into();
        let kokoro = Arc::new(MockEngine::new(EngineId::Kokoro).with_langs(&["zh", "en"]));
        let system = Arc::new(MockEngine::new(EngineId::System));
        let clock = Arc::new(ManualClock::new());
        let hub = EngineHub::new(
            vec![
                Arc::clone(&kokoro) as Arc<dyn TtsEngine>,
                Arc::clone(&system) as Arc<dyn TtsEngine>,
            ],
            v,
            RouterConfig::default(),
            Arc::clone(&clock) as Arc<dyn Clock>,
        );
        let zh = hub.effective_voice("zh");
        assert_eq!(zh.source, EngineId::Kokoro);
        assert_eq!(zh.voice.as_deref(), Some("8"));
        assert!(!zh.degraded);
        let en = hub.effective_voice("en");
        assert_eq!(en.source, EngineId::Kokoro);
        assert_eq!(
            en.voice, None,
            "槽键 default 且无 fixed_voice → 交给引擎按文本兜底"
        );
    }

    // ───────────── 链与降级 ─────────────

    type HubFixture = (
        Arc<EngineHub>,
        Arc<MockEngine>,
        Arc<MockEngine>,
        Arc<MockEngine>,
        Arc<ManualClock>,
    );

    fn hub(v: VoiceConfig) -> HubFixture {
        let melo = Arc::new(MockEngine::new(EngineId::Melo).with_langs(&["zh", "en"]));
        let vctk = Arc::new(MockEngine::new(EngineId::Vctk).with_langs(&["en"]));
        let system = Arc::new(MockEngine::new(EngineId::System));
        let clock = Arc::new(ManualClock::new());
        let hub = EngineHub::new(
            vec![
                Arc::clone(&melo) as Arc<dyn TtsEngine>,
                Arc::clone(&vctk) as Arc<dyn TtsEngine>,
                Arc::clone(&system) as Arc<dyn TtsEngine>,
            ],
            v,
            RouterConfig::default(),
            Arc::clone(&clock) as Arc<dyn Clock>,
        );
        (Arc::new(hub), melo, vctk, system, clock)
    }

    fn req(lang: &str) -> SynthRequest {
        SynthRequest {
            text: "hello".into(),
            lang: lang.into(),
            voice: None,
            speed: 1.0,
        }
    }

    #[test]
    fn auto_routes_zh_to_melo_and_en_to_vctk_with_system_tail() {
        let (h, melo, vctk, _sys, _c) = hub(cfg("auto", "auto", "auto"));
        assert_eq!(h.chain_ids("zh"), vec![EngineId::Melo, EngineId::System]);
        assert_eq!(h.chain_ids("en"), vec![EngineId::Vctk, EngineId::System]);
        assert_eq!(h.chain_ids("ja"), vec![EngineId::System]);
        assert_eq!(h.synth(&req("zh")).unwrap().engine, EngineId::Melo);
        assert_eq!(h.synth(&req("en")).unwrap().engine, EngineId::Vctk);
        assert_eq!(melo.call_count(), 1);
        assert_eq!(vctk.call_count(), 1);
    }

    #[test]
    fn slot_voice_is_injected_for_vctk_and_kokoro() {
        let (h, _m, vctk, _s, _c) = hub(cfg("auto", "auto", "auto"));
        let mut r = req("en");
        h.synth(&r).unwrap();
        assert_eq!(vctk.last_voice(), Some(Some("259".to_string())));
        // kokoro 槽：两条配置都无效 → 不注入音色（None），由引擎按文本语言兜底（N-1136）。
        let k = Arc::new(MockEngine::new(EngineId::Kokoro).with_langs(&["zh", "en"]));
        let clock: Arc<dyn Clock> = Arc::new(ManualClock::new());
        let hk = EngineHub::new(
            vec![Arc::clone(&k) as Arc<dyn TtsEngine>],
            cfg("kokoro", "auto", "auto"),
            RouterConfig::default(),
            clock,
        );
        hk.synth(&req("zh")).unwrap();
        assert_eq!(k.last_voice(), Some(None));
        hk.synth(&req("en")).unwrap();
        assert_eq!(k.last_voice(), Some(None));
        let _ = &mut r;
    }

    #[test]
    fn missing_slot_model_falls_back_to_system_same_call() {
        let melo = Arc::new(UnavailableEngine::new(
            EngineId::Melo,
            UnavailReason::ModelMissing,
        ));
        let sys = Arc::new(MockEngine::new(EngineId::System));
        let clock: Arc<dyn Clock> = Arc::new(ManualClock::new());
        let h = EngineHub::new(
            vec![
                Arc::clone(&melo) as Arc<dyn TtsEngine>,
                Arc::clone(&sys) as Arc<dyn TtsEngine>,
            ],
            cfg("auto", "auto", "auto"),
            RouterConfig::default(),
            clock,
        );
        let out = h.synth(&req("zh")).unwrap();
        assert_eq!(out.engine, EngineId::System);
        assert_eq!(sys.call_count(), 1);
        let d = out.degrade.expect("降级应报告");
        assert_eq!(
            (d.from, d.to, d.reason),
            (
                EngineId::Melo,
                EngineId::System,
                UnavailReason::ModelMissing
            )
        );
    }

    #[test]
    fn slot_failures_degrade_independently_per_language() {
        let (h, melo, _v, _s, clock) = hub(cfg("auto", "auto", "auto"));
        // zh 槽连续两次超时 → 该槽降级到 system；en 槽不受影响。
        melo.fail_next(1, EngineError::Timeout);
        melo.fail_next(1, EngineError::Timeout);
        assert_eq!(h.synth(&req("zh")).unwrap().engine, EngineId::System);
        assert_eq!(h.synth(&req("zh")).unwrap().engine, EngineId::System);
        assert_eq!(h.select("zh"), Selection::Engine(EngineId::System));
        assert_eq!(h.select("en"), Selection::Engine(EngineId::Vctk));
        // 60s 后探测恢复。
        clock.advance(60_000);
        assert_eq!(h.synth(&req("zh")).unwrap().engine, EngineId::Melo);
        assert_eq!(h.select("zh"), Selection::Engine(EngineId::Melo));
    }

    #[test]
    fn warm_ids_cover_both_resolved_slots_only() {
        let (h, ..) = hub(cfg("auto", "auto", "auto"));
        assert_eq!(h.warm_ids(), vec![EngineId::Melo, EngineId::Vctk]);
        let (h, ..) = hub(cfg("system", "auto", "auto"));
        assert!(h.warm_ids().is_empty());
        let (h, ..) = hub(cfg("kokoro", "auto", "auto"));
        assert_eq!(h.warm_ids(), vec![EngineId::Kokoro]);
    }

    #[test]
    fn system_route_is_system_only() {
        let (h, ..) = hub(cfg("auto", "auto", "auto"));
        let sys = h.system_route();
        assert_eq!(sys.chain_ids("zh"), vec![EngineId::System]);
        assert_eq!(sys.synth(&req("zh")).unwrap().engine, EngineId::System);
    }
}
