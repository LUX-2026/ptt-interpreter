//! 功能开关（ADR-0011 §2）：每个可选子系统的总开关集中从 config 读取。
//!
//! 规则：关闭（或取最小值）时核心链路（听→译→字幕、说→译→发声）行为不变、无额外开销；
//! 可选子系统故障只影响自身；不使用运行期远程开关。默认值 = config.schema.json 的 `default`。

use crate::config::Config;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskMode {
    Cloud,
    Local,
    PrimaryFallback,
}

impl TaskMode {
    fn parse(s: Option<&str>, dv: TaskMode) -> TaskMode {
        match s {
            Some("cloud") => TaskMode::Cloud,
            Some("local") => TaskMode::Local,
            Some("primary_fallback") => TaskMode::PrimaryFallback,
            _ => dv,
        }
    }
}

/// `perf.diarization`：说话人区分档位，`Off` 即关闭。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Diarization {
    High,
    Mid,
    Low,
    Off,
}

impl Diarization {
    pub fn is_enabled(self) -> bool {
        self != Diarization::Off
    }
}

/// `speak.disclosure`：对会议方披露“AI 同传”的方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Disclosure {
    Ask,
    Auto,
    Off,
}

/// ADR-0011 §2 列出的开关全集。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeatureFlags {
    /// `llm.tasks.minutes.enabled`（默认关：纪要）。
    pub minutes_enabled: bool,
    /// `llm.tasks.background.enabled`（背景摘要）。
    pub background_enabled: bool,
    /// `llm.tasks.translate.mode`。
    pub translate_mode: TaskMode,
    /// `llm.tasks.minutes.mode`。
    pub minutes_mode: TaskMode,
    /// `llm.tasks.background.mode`。
    pub background_mode: TaskMode,
    /// `listen.voice` 是否朗读（听译文）；状态机侧由 `StepCfg.listen_output` 承载。
    pub listen_speaks: bool,
    /// `perf.diarization`。
    pub diarization: Diarization,
    /// `perf.adaptive`（自适应降级）。
    pub adaptive: bool,
    /// `perf.self_recognition`（「我」的本地识别，记录开 + 不翻译时旁路识别自己的话）。
    pub self_recognition: bool,
    /// `power.prevent_idle_sleep`。
    pub prevent_idle_sleep: bool,
    /// `speak.disclosure`。
    pub disclosure: Disclosure,
}

impl Default for FeatureFlags {
    /// 与 config.schema.json 默认值一致（测试 `feature_flags_defaults_match_schema` 守护）。
    fn default() -> Self {
        Self {
            minutes_enabled: false,
            background_enabled: true,
            translate_mode: TaskMode::Cloud,
            minutes_mode: TaskMode::Cloud,
            background_mode: TaskMode::Cloud,
            listen_speaks: false,
            diarization: Diarization::High,
            adaptive: true,
            self_recognition: true,
            prevent_idle_sleep: true,
            disclosure: Disclosure::Ask,
        }
    }
}

impl FeatureFlags {
    pub fn from_config(cfg: &Config) -> Self {
        let d = Self::default();
        let b = |p: &str, dv: bool| cfg.get_bool(p).unwrap_or(dv);
        Self {
            minutes_enabled: b("llm.tasks.minutes.enabled", d.minutes_enabled),
            background_enabled: b("llm.tasks.background.enabled", d.background_enabled),
            translate_mode: TaskMode::parse(
                cfg.get_str("llm.tasks.translate.mode"),
                d.translate_mode,
            ),
            minutes_mode: TaskMode::parse(cfg.get_str("llm.tasks.minutes.mode"), d.minutes_mode),
            background_mode: TaskMode::parse(
                cfg.get_str("llm.tasks.background.mode"),
                d.background_mode,
            ),
            listen_speaks: b("listen.voice", d.listen_speaks),
            diarization: match cfg.get_str("perf.diarization") {
                Some("high") => Diarization::High,
                Some("mid") => Diarization::Mid,
                Some("low") => Diarization::Low,
                Some("off") => Diarization::Off,
                _ => d.diarization,
            },
            adaptive: b("perf.adaptive", d.adaptive),
            self_recognition: b("perf.self_recognition", d.self_recognition),
            prevent_idle_sleep: b("power.prevent_idle_sleep", d.prevent_idle_sleep),
            disclosure: match cfg.get_str("speak.disclosure") {
                Some("auto") => Disclosure::Auto,
                Some("off") => Disclosure::Off,
                Some("ask") => Disclosure::Ask,
                _ => d.disclosure,
            },
        }
    }
}

impl Config {
    /// 读取全部功能开关（ADR-0011 §2）。
    pub fn feature_flags(&self) -> FeatureFlags {
        FeatureFlags::from_config(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{step, Action, ChainState, Event, OutputMode, StepCfg};
    use crate::types::{Chain, Lang, PcmRef, UtteranceId};
    use serde_json::{json, Value};

    fn cfg_with(patch: Value) -> Config {
        let mut v = Config::default().as_value().clone();
        merge(&mut v, &patch);
        Config::from_value(v).expect("patched config valid")
    }

    fn merge(dst: &mut Value, patch: &Value) {
        if let (Some(d), Some(p)) = (dst.as_object_mut(), patch.as_object()) {
            for (k, pv) in p {
                match d.get_mut(k) {
                    Some(dv) if dv.is_object() && pv.is_object() => merge(dv, pv),
                    _ => {
                        d.insert(k.clone(), pv.clone());
                    }
                }
            }
        }
    }

    /// 听→译→字幕 一条句子的动作序列（thermal 事件另测）。
    fn listen_run(cfg: &StepCfg) -> Vec<Vec<Action>> {
        let u = UtteranceId(1);
        let evs = [
            Event::VadSentenceEnd {
                utt_id: u,
                pcm_ref: PcmRef(1),
            },
            Event::AsrOk {
                utt_id: u,
                text: "hello".into(),
                lang: Lang::new("en"),
            },
            Event::TrOk {
                utt_id: u,
                text: "你好".into(),
                risk: None,
            },
        ];
        let mut s = ChainState::new(Chain::Listen);
        let mut out = Vec::new();
        for e in evs {
            let t = step(&s, e, cfg);
            s = t.state;
            out.push(t.actions);
        }
        out
    }

    #[test]
    fn feature_flags_defaults_match_schema() {
        assert_eq!(Config::default().feature_flags(), FeatureFlags::default());
    }

    #[test]
    fn feature_flags_read_every_key() {
        let c = cfg_with(json!({
            "llm": {"tasks": {
                "minutes": {"enabled": true, "mode": "local"},
                "background": {"enabled": false, "mode": "primary_fallback"},
                "translate": {"mode": "local"}
            }},
            "listen": {"voice": true},
            "perf": {"diarization": "off", "adaptive": false},
            "power": {"prevent_idle_sleep": false},
            "speak": {"disclosure": "off"}
        }));
        let f = c.feature_flags();
        assert!(f.minutes_enabled && !f.background_enabled);
        assert_eq!(f.minutes_mode, TaskMode::Local);
        assert_eq!(f.background_mode, TaskMode::PrimaryFallback);
        assert_eq!(f.translate_mode, TaskMode::Local);
        assert!(f.listen_speaks);
        assert_eq!(f.diarization, Diarization::Off);
        assert!(!f.diarization.is_enabled());
        assert!(!f.adaptive && !f.prevent_idle_sleep);
        assert_eq!(f.disclosure, Disclosure::Off);
    }

    #[test]
    fn feature_flags_optional_subsystems_off_leave_step_cfg_and_events_unchanged() {
        let base_cfg = Config::default();
        let base = base_cfg.step_cfg();
        let base_run = listen_run(&base);
        // 纪要/背景/说话人区分/防休眠/披露 均不进入状态机配置：任意取值 step 决策与基线一致。
        for patch in [
            json!({"llm": {"tasks": {"minutes": {"enabled": true}}}}),
            json!({"llm": {"tasks": {"background": {"enabled": false}}}}),
            json!({"perf": {"diarization": "off"}}),
            json!({"power": {"prevent_idle_sleep": false}}),
            json!({"speak": {"disclosure": "off"}}),
        ] {
            let sc = cfg_with(patch.clone()).step_cfg();
            assert_eq!(sc, base, "{patch}");
            assert_eq!(listen_run(&sc), base_run, "{patch}");
        }
    }

    #[test]
    fn feature_flags_adaptive_off_keeps_core_chain_and_only_suppresses_degrade() {
        let on = Config::default().step_cfg();
        let off = cfg_with(json!({"perf": {"adaptive": false}})).step_cfg();
        assert!(on.adaptive && !off.adaptive);
        // 核心链路事件序列一致
        assert_eq!(listen_run(&on), listen_run(&off));
        // 关闭后不再产生 Degrade，其余状态不变
        let s = ChainState::new(Chain::Listen);
        let ev = Event::ThermalChanged { level: 3 };
        let t_on = step(&s, ev.clone(), &on);
        let t_off = step(&s, ev, &off);
        assert!(t_on.actions.iter().any(|a| matches!(a, Action::Degrade(_))));
        assert!(!t_off
            .actions
            .iter()
            .any(|a| matches!(a, Action::Degrade(_))));
        assert_eq!(t_off.state.degrade_step, s.degrade_step);
    }

    #[test]
    fn feature_flags_listen_voice_off_is_core_baseline() {
        let sc = Config::default().step_cfg();
        assert_eq!(sc.listen_output, OutputMode::Subtitle);
        let both = cfg_with(json!({"listen": {"enabled": true, "voice": true}}));
        assert!(both.feature_flags().listen_speaks);
        assert_eq!(both.step_cfg().listen_output, OutputMode::Both);
        // 听译文开、翻译字幕意愿关：状态机仍知道要出声（仅朗读组合在 UI 被强制，但配置层可表达）
        let voice_only = cfg_with(json!({"listen": {"voice": true}}));
        assert!(voice_only.feature_flags().listen_speaks);
        assert_eq!(voice_only.step_cfg().listen_output, OutputMode::Voice);
    }
}
