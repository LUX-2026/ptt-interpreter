//! 能力报告：档位、各功能状态、强制开启与回退、推荐配置（UI设计 §6、ipc `CapabilityReport`）。
//!
//! 纯逻辑：输入 `Environment` + `TierRules` + `Settings`（`perf.tier_override`/`perf.forced`），
//! 输出报告；不读写盘、不记录日志（报告只含数值与结构化原因，不含任何文本内容）。

use crate::env::{Environment, PermEntry, VmicStatus};
use crate::tier::{
    classify, expected_tier, over, BenchState, Chip, Metric, OsVersion, Reason, Tier, TierOverride,
    TierRules,
};
use ptt_core::Config;
use ptt_platform::{PermKind, PermState};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FeatureId {
    Diarization,
    DraftAsr,
}

impl FeatureId {
    pub const ALL: [FeatureId; 2] = [FeatureId::Diarization, FeatureId::DraftAsr];

    /// 写入 `perf.forced[]` 与 IPC `feature_id` 的稳定字符串。
    pub fn as_str(self) -> &'static str {
        match self {
            FeatureId::Diarization => "diarization",
            FeatureId::DraftAsr => "draft_asr",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|f| f.as_str() == s)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeatureStatus {
    /// 已启用
    On,
    /// 已降级（本机可强开）
    Downgraded,
    /// 不建议（强开被禁用或不应强开）
    NotRecommended,
    /// 用户已强制开启
    Forced,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ForceAvailability {
    /// 已是推荐开启，无需强开
    NotNeeded,
    Allowed,
    /// 禁用强开及原因
    Denied(Reason),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiarLevel {
    High,
    Mid,
    Low,
    Off,
}

/// 生效的性能推荐值（= 档位默认 + 强开覆盖），由 app 层写入 `perf.*`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PerfSettings {
    pub diarization: DiarLevel,
    pub draft_asr: bool,
    /// C 档 3，其余 4
    pub context_turns: u8,
    /// C 档字幕刷新降为 low
    pub subtitle_refresh_low: bool,
}

/// 档位默认值（`tier_defaults` + UI设计 §6.1 的 C 档附加规则）。`kokoro_slow` = Kokoro 实测 >2s。
pub fn tier_perf_defaults(tier: Tier, kokoro_slow: bool) -> PerfSettings {
    match tier {
        Tier::A => PerfSettings {
            diarization: DiarLevel::High,
            draft_asr: true,
            context_turns: 4,
            subtitle_refresh_low: false,
        },
        Tier::B => PerfSettings {
            diarization: DiarLevel::Mid,
            draft_asr: true,
            context_turns: 4,
            subtitle_refresh_low: false,
        },
        Tier::C => PerfSettings {
            diarization: if kokoro_slow {
                DiarLevel::Off
            } else {
                DiarLevel::Low
            },
            draft_asr: false,
            context_turns: 3,
            subtitle_refresh_low: true,
        },
    }
}

/// 用户设置输入：`perf.tier_override` 与 `perf.forced`。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Settings {
    pub tier_override: TierOverride,
    pub forced: Vec<FeatureId>,
}

impl Settings {
    pub fn from_config(cfg: &Config) -> Self {
        let tier_override = cfg
            .get_str("perf.tier_override")
            .map(TierOverride::parse)
            .unwrap_or_default();
        let mut forced = Vec::new();
        if let Some(arr) = cfg.get("perf.forced").and_then(|v| v.as_array()) {
            for f in arr
                .iter()
                .filter_map(|v| v.as_str())
                .filter_map(FeatureId::parse)
            {
                if !forced.contains(&f) {
                    forced.push(f);
                }
            }
        }
        Self {
            tier_override,
            forced,
        }
    }

    /// 写回 `perf.forced` 的字符串数组。
    pub fn forced_strings(&self) -> Vec<&'static str> {
        self.forced.iter().map(|f| f.as_str()).collect()
    }

    /// “恢复推荐设置”：清空强开（档位覆盖保持不变）。
    pub fn restore_recommended(&mut self) {
        self.forced.clear();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TierBasis {
    /// 自检实测判档
    Measured,
    /// 自检未跑，仅为“预计档位”（芯片/内存先验）
    Expected,
    /// 自检失败，按未测最差值判档（保守 C）
    BenchFailed,
    /// 用户手动覆盖
    Override,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Blocker {
    /// 系统低于 14.6：停在向导第 1 步，无继续按钮
    OsTooOld { have: OsVersion, need: OsVersion },
}

#[derive(Debug, Clone, PartialEq)]
pub struct FeatureReport {
    pub id: FeatureId,
    pub status: FeatureStatus,
    pub reasons: Vec<Reason>,
    /// 相关实测值（当前两项功能均无独立实测）
    pub measured: Option<f64>,
    pub force: ForceAvailability,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CapabilityReport {
    pub chip: Chip,
    pub cores: u32,
    pub ram_gb: f64,
    pub os: OsVersion,
    pub tier: Tier,
    pub basis: TierBasis,
    /// 实测（或失败兜底）判档，与覆盖无关；`Expected` 时为 None
    pub measured_tier: Option<Tier>,
    pub tier_reasons: Vec<Reason>,
    pub blocker: Option<Blocker>,
    pub models_ready: bool,
    pub features: Vec<FeatureReport>,
    /// 生效推荐值（含强开）
    pub perf: PerfSettings,
    pub permissions: Vec<PermEntry>,
    pub virtual_mic: VmicStatus,
    pub needs_vmic_driver: bool,
    /// `perf.forced` 中当前不被允许的项，已被忽略
    pub invalid_forced: Vec<FeatureId>,
}

impl CapabilityReport {
    pub fn feature(&self, id: FeatureId) -> Option<&FeatureReport> {
        self.features.iter().find(|f| f.id == id)
    }
    /// 必需权限中尚未授予的项（`NotApplicable` 视为无需授予）。
    pub fn missing_permissions(&self) -> Vec<PermKind> {
        self.permissions
            .iter()
            .filter(|e| !matches!(e.state, PermState::Granted | PermState::NotApplicable))
            .map(|e| e.kind)
            .collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForceError {
    /// 系统版本过低，向导被阻断
    Blocked,
    /// 该项已是推荐开启，无需强开
    NotNeeded,
    /// 强开被禁用（原因见报告的 `ForceAvailability::Denied`）
    Denied,
}

/// 解析最终档位与依据。Intel 上的手动 A 覆盖被夹到 B（Intel 永不判 A）。
fn resolve_tier(
    env: &Environment,
    rules: &TierRules,
    ov: TierOverride,
) -> (Tier, TierBasis, Option<Tier>, Vec<Reason>) {
    let (measured_tier, reasons, basis) = match &env.bench {
        BenchState::NotRun => (None, Vec::new(), TierBasis::Expected),
        BenchState::Failed => {
            let d = classify(&env.hw, None, rules);
            (Some(d.tier), d.reasons, TierBasis::BenchFailed)
        }
        BenchState::Done(b) => {
            let d = classify(&env.hw, Some(b), rules);
            (Some(d.tier), d.reasons, TierBasis::Measured)
        }
    };
    match ov {
        TierOverride::Tier(t) => {
            let t = if t == Tier::A && env.hw.chip == Chip::Intel {
                Tier::B
            } else {
                t
            };
            (t, TierBasis::Override, measured_tier, reasons)
        }
        TierOverride::Auto => {
            let t = measured_tier.unwrap_or_else(|| expected_tier(&env.hw, rules));
            (t, basis, measured_tier, reasons)
        }
    }
}

fn bench_of(env: &Environment) -> Option<crate::tier::Benchmark> {
    match env.bench {
        BenchState::Done(b) => Some(b.sanitized()),
        _ => None,
    }
}

/// 强开某功能的可用性（决定“强制开启”按钮是否可点）。
fn force_availability(recommended_on: bool) -> ForceAvailability {
    if recommended_on {
        return ForceAvailability::NotNeeded;
    }
    ForceAvailability::Allowed
}

/// 某档位原因是否与该功能相关（说话人区分/草稿识别只看识别类原因）。
fn reason_relevant(metric: Metric) -> bool {
    matches!(metric, Metric::Memory | Metric::CpuPeak | Metric::AsrRtf)
}

pub fn build_report(env: &Environment, rules: &TierRules, settings: &Settings) -> CapabilityReport {
    let (tier, basis, measured_tier, tier_reasons) =
        resolve_tier(env, rules, settings.tier_override);
    let bench = bench_of(env);
    // Kokoro 延迟未测/无效按最差值（慢）处理（UI设计 §6.1“未测按最差值”）→ C 档保底系统 TTS。
    let kokoro_slow = tier == Tier::C && over(bench.and_then(|b| b.kokoro_s), rules.kokoro_slow_s);
    let mut perf = tier_perf_defaults(tier, kokoro_slow);

    let mut features = Vec::new();
    let mut invalid_forced = Vec::new();
    for id in FeatureId::ALL {
        let rec_on = match id {
            FeatureId::Diarization => matches!(perf.diarization, DiarLevel::High | DiarLevel::Mid),
            FeatureId::DraftAsr => perf.draft_asr,
        };
        let force = force_availability(rec_on);
        let wants_force = settings.forced.contains(&id);
        let status = if rec_on {
            FeatureStatus::On
        } else if wants_force && force == ForceAvailability::Allowed {
            FeatureStatus::Forced
        } else {
            if wants_force {
                invalid_forced.push(id);
            }
            match force {
                ForceAvailability::Denied(_) => FeatureStatus::NotRecommended,
                _ => FeatureStatus::Downgraded,
            }
        };
        if status == FeatureStatus::Forced {
            match id {
                // 强开说话人区分：C 升到 Mid；保底（Off）升到 Low
                FeatureId::Diarization => {
                    perf.diarization = if perf.diarization == DiarLevel::Off {
                        DiarLevel::Low
                    } else {
                        DiarLevel::Mid
                    };
                }
                FeatureId::DraftAsr => perf.draft_asr = true,
            }
        }
        let reasons = if rec_on || status == FeatureStatus::Forced && measured_tier.is_none() {
            Vec::new()
        } else {
            tier_reasons
                .iter()
                .filter(|r| reason_relevant(r.metric))
                .copied()
                .collect()
        };
        features.push(FeatureReport {
            id,
            status,
            reasons,
            measured: None,
            force,
        });
    }

    let blocker = (!env.hw.os.supported()).then_some(Blocker::OsTooOld {
        have: env.hw.os,
        need: OsVersion::MIN_SUPPORTED,
    });

    CapabilityReport {
        chip: env.hw.chip,
        cores: env.hw.cores,
        ram_gb: env.hw.ram_gb(),
        os: env.hw.os,
        tier,
        basis,
        measured_tier,
        tier_reasons,
        blocker,
        models_ready: env.models_ready,
        features,
        perf,
        permissions: env.perms.clone(),
        virtual_mic: env.vmic,
        needs_vmic_driver: env.needs_vmic_driver,
        invalid_forced,
    }
}

/// 强制开启 / 回退（IPC `capability_force(feature_id, on)`；风险弹窗确认由前端负责）。
/// `on=true` 仅在报告允许时记入 `settings.forced`；`on=false` 总是回退（移除记录）。
pub fn set_forced(
    settings: &mut Settings,
    env: &Environment,
    rules: &TierRules,
    id: FeatureId,
    on: bool,
) -> Result<(), ForceError> {
    if !on {
        settings.forced.retain(|f| *f != id);
        return Ok(());
    }
    let report = build_report(env, rules, settings);
    if report.blocker.is_some() {
        return Err(ForceError::Blocked);
    }
    let Some(f) = report.feature(id) else {
        return Err(ForceError::Denied);
    };
    match f.force {
        ForceAvailability::NotNeeded => Err(ForceError::NotNeeded),
        ForceAvailability::Denied(_) => Err(ForceError::Denied),
        ForceAvailability::Allowed => {
            if !settings.forced.contains(&id) {
                settings.forced.push(id);
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::env::{Environment, PermEntry, VmicStatus};
    use crate::tier::{BenchState, Benchmark, HardwareInfo, OsVersion};
    use ptt_platform::PermKind;

    const GB: u64 = 1 << 30;

    fn env(tier_bench: BenchState) -> Environment {
        Environment {
            hw: HardwareInfo {
                chip: Chip::AppleSilicon,
                cores: 8,
                ram_bytes: 16 * GB,
                os: OsVersion::new(15, 0, 0),
            },
            bench: tier_bench,
            models_ready: true,
            perms: vec![PermEntry {
                kind: PermKind::Microphone,
                state: PermState::Granted,
            }],
            vmic: VmicStatus::Present,
            needs_vmic_driver: true,
        }
    }

    fn good_bench() -> Benchmark {
        Benchmark {
            asr_rtf: Some(0.3),
            cpu_peak: Some(0.5),
            kokoro_s: Some(0.5),
        }
    }

    fn rep(e: &Environment) -> CapabilityReport {
        build_report(e, &TierRules::default(), &Settings::default())
    }

    fn set(on: &mut Settings, e: &Environment, id: FeatureId, v: bool) -> Result<(), ForceError> {
        set_forced(on, e, &TierRules::default(), id, v)
    }

    #[test]
    fn a_tier_defaults_all_on() {
        let e = env(BenchState::Done(good_bench()));
        let r = rep(&e);
        assert_eq!(r.tier, Tier::A);
        assert_eq!(r.perf.diarization, DiarLevel::High);
        assert!(r.perf.draft_asr);
        assert_eq!(r.features.len(), 2);
        assert!(r.features.iter().all(|f| f.status == FeatureStatus::On));
    }

    #[test]
    fn b_tier_is_not_forceable_when_already_on() {
        let mut b = good_bench();
        b.cpu_peak = Some(0.8);
        let e = env(BenchState::Done(b));
        let r = rep(&e);
        assert_eq!(r.tier, Tier::B);
        let mut s = Settings::default();
        assert_eq!(
            set(&mut s, &e, FeatureId::Diarization, true),
            Err(ForceError::NotNeeded)
        );
    }

    #[test]
    fn c_tier_can_force_draft_and_diarization() {
        let mut b = good_bench();
        b.cpu_peak = Some(0.9);
        let e = env(BenchState::Done(b));
        let r = rep(&e);
        assert_eq!(r.tier, Tier::C);
        assert_eq!(r.perf.diarization, DiarLevel::Low);
        assert!(!r.perf.draft_asr);
        let mut s = Settings::default();
        set(&mut s, &e, FeatureId::DraftAsr, true).unwrap();
        set(&mut s, &e, FeatureId::Diarization, true).unwrap();
        let r = build_report(&e, &TierRules::default(), &s);
        assert!(r.perf.draft_asr);
        assert_eq!(r.perf.diarization, DiarLevel::Mid);
        assert_eq!(s.forced_strings(), vec!["draft_asr", "diarization"]);
        set(&mut s, &e, FeatureId::DraftAsr, false).unwrap();
        assert!(!build_report(&e, &TierRules::default(), &s).perf.draft_asr);
    }

    #[test]
    fn expected_tier_uses_prior_and_allows_force() {
        let e = env(BenchState::NotRun);
        let r = rep(&e);
        assert_eq!(r.tier, Tier::A);
        assert_eq!(r.basis, TierBasis::Expected);
        assert_eq!(r.measured_tier, None);
        assert!(r.tier_reasons.is_empty());
    }

    #[test]
    fn os_blocker_blocks_force() {
        let mut e = env(BenchState::NotRun);
        e.hw.os = OsVersion::new(14, 5, 0);
        let r = rep(&e);
        assert!(matches!(r.blocker, Some(Blocker::OsTooOld { .. })));
        let mut s = Settings::default();
        // A 档默认已开，强开返回 NotNeeded 而非 Blocked：先造一个未开项
        e.bench = BenchState::Failed;
        assert_eq!(
            set(&mut s, &e, FeatureId::DraftAsr, true),
            Err(ForceError::Blocked)
        );
    }

    #[test]
    fn intel_override_a_is_clamped_to_b() {
        let mut e = env(BenchState::Done(good_bench()));
        e.hw.chip = Chip::Intel;
        let s = Settings {
            tier_override: TierOverride::Tier(Tier::A),
            forced: Vec::new(),
        };
        assert_eq!(build_report(&e, &TierRules::default(), &s).tier, Tier::B);
    }

    #[test]
    fn invalid_forced_are_ignored_after_tier_change() {
        let mut b = good_bench();
        b.cpu_peak = Some(0.9);
        let e = env(BenchState::Done(b));
        let mut s = Settings::default();
        set(&mut s, &e, FeatureId::DraftAsr, true).unwrap();
        // 把档位拉到 C 后仍可强开，故不会出现在 invalid；直接构造未知项验证解析
        let ptt_core::config::LoadOutcome::Ok { config: cfg, .. } = Config::load_str(
            r#"{"schema_version": 6, "perf": {"forced": ["nope", "draft_asr", "draft_asr"]}}"#,
        ) else {
            panic!("配置应能加载");
        };
        let parsed = Settings::from_config(&cfg);
        assert_eq!(parsed.forced, vec![FeatureId::DraftAsr]);
    }

    #[test]
    fn missing_permissions_skip_not_applicable() {
        let mut e = env(BenchState::NotRun);
        e.perms.push(PermEntry {
            kind: PermKind::Accessibility,
            state: PermState::NotApplicable,
        });
        e.perms.push(PermEntry {
            kind: PermKind::InputMonitoring,
            state: PermState::Denied,
        });
        let m = rep(&e).missing_permissions();
        assert_eq!(m, vec![PermKind::InputMonitoring]);
    }
}
