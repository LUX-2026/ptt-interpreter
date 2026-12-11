//! A/B/C 判档（PRODUCT.md §6.1，单一可执行规则）。
//!
//! 判档只看自检基准实测；芯片/内存仅用于实测前的“预计档位”。Intel 永不判 A
//! （作者无 Intel 实机验证，见 docs/pitfalls.md 第 8 条）。

use ptt_core::Config;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Tier {
    A,
    B,
    C,
}

impl Tier {
    pub fn as_str(self) -> &'static str {
        match self {
            Tier::A => "A",
            Tier::B => "B",
            Tier::C => "C",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chip {
    AppleSilicon,
    Intel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct OsVersion {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl OsVersion {
    pub const MIN_SUPPORTED: OsVersion = OsVersion::new(15, 0, 0);
    pub const fn new(major: u32, minor: u32, patch: u32) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }
    pub fn supported(self) -> bool {
        self >= Self::MIN_SUPPORTED
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HardwareInfo {
    pub chip: Chip,
    pub cores: u32,
    pub ram_bytes: u64,
    pub os: OsVersion,
}

impl HardwareInfo {
    pub fn ram_gb(&self) -> f64 {
        self.ram_bytes as f64 / (1u64 << 30) as f64
    }
}

/// 自检基准结果（state.json 的 `benchmark`）。字段为 `None` = 未测，判档时按最差值计。
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Benchmark {
    /// SenseVoice 识别 RTF
    pub asr_rtf: Option<f64>,
    /// 并发压力（识别+嵌入）CPU 峰值 0–1
    pub cpu_peak: Option<f64>,
    /// Kokoro 首句延迟秒
    pub kokoro_s: Option<f64>,
}

/// 自检状态。`NotRun` 时显示“预计档位”；`Failed`（自检失败/超时）按未测最差值判档，即保守 C 档。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BenchState {
    NotRun,
    Failed,
    Done(Benchmark),
}

/// 判档阈值，对应 `device.tier_rules`（可调）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TierRules {
    pub cpu_ok: f64,
    pub cpu_bad: f64,
    pub mem_a_gb: f64,
    pub mem_min_gb: f64,
    pub asr_rtf_ok: f64,
    pub asr_rtf_bad: f64,
    pub kokoro_slow_s: f64,
}

impl Default for TierRules {
    /// 与 spec/config.schema.json `device.tier_rules` 默认值一致（测试核对）。
    fn default() -> Self {
        Self {
            cpu_ok: 0.7,
            cpu_bad: 0.85,
            mem_a_gb: 16.0,
            mem_min_gb: 8.0,
            asr_rtf_ok: 0.5,
            asr_rtf_bad: 0.8,
            kokoro_slow_s: 2.0,
        }
    }
}

impl TierRules {
    /// 从配置读 `device.tier_rules.*`，缺失键回落默认值。
    pub fn from_config(cfg: &Config) -> Self {
        let d = Self::default();
        let g = |k: &str, dv: f64| cfg.get_f64(&format!("device.tier_rules.{k}")).unwrap_or(dv);
        Self {
            cpu_ok: g("cpu_ok", d.cpu_ok),
            cpu_bad: g("cpu_bad", d.cpu_bad),
            mem_a_gb: g("mem_a_gb", d.mem_a_gb),
            mem_min_gb: g("mem_min_gb", d.mem_min_gb),
            asr_rtf_ok: g("asr_rtf_ok", d.asr_rtf_ok),
            asr_rtf_bad: g("asr_rtf_bad", d.asr_rtf_bad),
            kokoro_slow_s: g("kokoro_slow_s", d.kokoro_slow_s),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Metric {
    Memory,
    CpuPeak,
    AsrRtf,
    ChipNotArm64,
}

/// 结构化原因（文案由前端 i18n 渲染，日志/报告不含文本内容）。
/// `measured == None` 表示该项未测（按最差值计）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Reason {
    pub metric: Metric,
    pub measured: Option<f64>,
    pub threshold: Option<f64>,
}

impl Reason {
    fn new(metric: Metric, measured: Option<f64>, threshold: Option<f64>) -> Self {
        Self {
            metric,
            measured,
            threshold,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TierDecision {
    pub tier: Tier,
    /// C：命中的 C 条件；B：未达 A 的原因；A：空。
    pub reasons: Vec<Reason>,
}

/// 识别相关能否撑住（草稿字幕 `draft_asr` 的依据）：**只看识别实测**——内存、并发压力 CPU 峰值、识别 RTF。
/// 未测的识别项按最差值（= 不行）。
pub fn recognition_ok(hw: &HardwareInfo, bench: Option<&Benchmark>, rules: &TierRules) -> bool {
    let b = bench.copied().unwrap_or_default().sanitized();
    hw.ram_gb() >= rules.mem_min_gb
        && !over(b.cpu_peak, rules.cpu_bad)
        && !over(b.asr_rtf, rules.asr_rtf_bad)
}

/// 实测前的预计档位：Apple ≥16GB→A，Apple 8–16GB→B，Intel 或 <8GB→C。仅用于展示，不用于判定。
pub fn expected_tier(hw: &HardwareInfo, rules: &TierRules) -> Tier {
    let m = hw.ram_gb();
    if hw.chip == Chip::Intel || m < rules.mem_min_gb {
        Tier::C
    } else if m >= rules.mem_a_gb {
        Tier::A
    } else {
        Tier::B
    }
}

/// 启动探测的依据（结构化日志 `source` 字段）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TierProbeBasis {
    /// 芯片架构与物理内存都读到了，按 [`expected_tier`] 判定。
    Hardware,
    /// 探测失败（内存读成 0 / 系统版本低于 15.0），一律 C 档。
    ProbeFailed,
}

impl TierProbeBasis {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hardware => "hardware",
            Self::ProbeFailed => "probe_failed",
        }
    }
}

/// 启动探测结果：档位 + 依据。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DetectedTier {
    pub tier: Tier,
    pub basis: TierProbeBasis,
}

/// 启动时探测一次：芯片架构 + 物理内存 → [`expected_tier`]；探测失败一律 C 档（**只降不升**）。
pub fn detect_tier(hw: &HardwareInfo, rules: &TierRules) -> DetectedTier {
    if hw.ram_bytes == 0 || !hw.os.supported() {
        DetectedTier {
            tier: Tier::C,
            basis: TierProbeBasis::ProbeFailed,
        }
    } else {
        DetectedTier {
            tier: expected_tier(hw, rules),
            basis: TierProbeBasis::Hardware,
        }
    }
}

/// 判档：自上而下取第一条命中（C → A → B）。`bench == None`（自检失败）时所有指标按最差值，得 C。
pub fn classify(hw: &HardwareInfo, bench: Option<&Benchmark>, rules: &TierRules) -> TierDecision {
    let b = bench.copied().unwrap_or_default().sanitized();
    let m = hw.ram_gb();

    let mut c_reasons = Vec::new();
    if m < rules.mem_min_gb {
        c_reasons.push(Reason::new(Metric::Memory, Some(m), Some(rules.mem_min_gb)));
    }
    if over(b.cpu_peak, rules.cpu_bad) {
        c_reasons.push(Reason::new(
            Metric::CpuPeak,
            b.cpu_peak,
            Some(rules.cpu_bad),
        ));
    }
    if over(b.asr_rtf, rules.asr_rtf_bad) {
        c_reasons.push(Reason::new(
            Metric::AsrRtf,
            b.asr_rtf,
            Some(rules.asr_rtf_bad),
        ));
    }
    if !c_reasons.is_empty() {
        return TierDecision {
            tier: Tier::C,
            reasons: c_reasons,
        };
    }

    // A 充裕：arm64 且 u≤0.7 且 m≥16 且 r≤0.5
    let mut misses = Vec::new();
    if hw.chip != Chip::AppleSilicon {
        misses.push(Reason::new(Metric::ChipNotArm64, None, None));
    }
    if over(b.cpu_peak, rules.cpu_ok) {
        misses.push(Reason::new(Metric::CpuPeak, b.cpu_peak, Some(rules.cpu_ok)));
    }
    if m < rules.mem_a_gb {
        misses.push(Reason::new(Metric::Memory, Some(m), Some(rules.mem_a_gb)));
    }
    if over(b.asr_rtf, rules.asr_rtf_ok) {
        misses.push(Reason::new(
            Metric::AsrRtf,
            b.asr_rtf,
            Some(rules.asr_rtf_ok),
        ));
    }
    if misses.is_empty() {
        return TierDecision {
            tier: Tier::A,
            reasons: misses,
        };
    }

    TierDecision {
        tier: Tier::B,
        reasons: misses,
    }
}

/// 基准值有效性：仅有限且非负的数才算“已测”；None/NaN/±Inf/负数一律当作未测（最差值）。
pub(crate) fn valid_metric(v: Option<f64>) -> Option<f64> {
    v.filter(|x| x.is_finite() && *x >= 0.0)
}

/// `v > limit`；未测或无效（见 [`valid_metric`]）按 ∞ 视为超限。边界值（==）落在“未超限”一侧。
pub(crate) fn over(v: Option<f64>, limit: f64) -> bool {
    valid_metric(v).is_none_or(|x| x > limit)
}

impl Benchmark {
    /// 把无效数值（NaN/Inf/负数）统一归为未测（None），使原因里的 `measured` 也不带脏值。
    pub fn sanitized(self) -> Self {
        Self {
            asr_rtf: valid_metric(self.asr_rtf),
            cpu_peak: valid_metric(self.cpu_peak),
            kokoro_s: valid_metric(self.kokoro_s),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TierOverride {
    #[default]
    Auto,
    Tier(Tier),
}

impl TierOverride {
    pub fn parse(s: &str) -> Self {
        match s {
            "A" => Self::Tier(Tier::A),
            "B" => Self::Tier(Tier::B),
            "C" => Self::Tier(Tier::C),
            _ => Self::Auto,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1 << 30;

    fn hw(chip: Chip, gb: u64) -> HardwareInfo {
        HardwareInfo {
            chip,
            cores: 8,
            ram_bytes: gb * GB,
            os: OsVersion::new(15, 0, 0),
        }
    }

    fn good() -> Benchmark {
        Benchmark {
            asr_rtf: Some(0.3),
            cpu_peak: Some(0.5),
            kokoro_s: Some(0.5),
        }
    }

    fn tier(h: &HardwareInfo, b: &Benchmark) -> Tier {
        classify(h, Some(b), &TierRules::default()).tier
    }

    #[test]
    fn apple_16gb_all_good_is_a() {
        let d = classify(
            &hw(Chip::AppleSilicon, 16),
            Some(&good()),
            &TierRules::default(),
        );
        assert_eq!(d.tier, Tier::A);
        assert!(d.reasons.is_empty());
    }

    #[test]
    fn intel_is_never_a_even_with_perfect_numbers() {
        for gb in [8, 16, 32, 64] {
            let d = classify(&hw(Chip::Intel, gb), Some(&good()), &TierRules::default());
            assert_ne!(d.tier, Tier::A);
            assert!(d.reasons.iter().any(|r| r.metric == Metric::ChipNotArm64));
        }
        assert_eq!(tier(&hw(Chip::Intel, 16), &good()), Tier::B);
    }

    #[test]
    fn low_memory_and_heavy_load_are_c() {
        let d = classify(
            &hw(Chip::AppleSilicon, 4),
            Some(&good()),
            &TierRules::default(),
        );
        assert_eq!(d.tier, Tier::C);
        assert_eq!(d.reasons[0].metric, Metric::Memory);
        let mut b = good();
        b.cpu_peak = Some(0.86);
        assert_eq!(tier(&hw(Chip::AppleSilicon, 16), &b), Tier::C);
        let mut b = good();
        b.asr_rtf = Some(0.81);
        assert_eq!(tier(&hw(Chip::AppleSilicon, 16), &b), Tier::C);
    }

    #[test]
    fn boundaries_are_inclusive_on_the_better_side() {
        let h = hw(Chip::AppleSilicon, 16);
        let mut b = good();
        b.cpu_peak = Some(0.85);
        b.asr_rtf = Some(0.8);
        assert_ne!(tier(&h, &b), Tier::C);
        let mut b = good();
        b.cpu_peak = Some(0.7);
        b.asr_rtf = Some(0.5);
        assert_eq!(tier(&h, &b), Tier::A);
        b.cpu_peak = Some(0.71);
        assert_eq!(tier(&h, &b), Tier::B);
        assert_eq!(tier(&hw(Chip::AppleSilicon, 8), &good()), Tier::B);
    }

    #[test]
    fn unmeasured_counts_as_worst_and_failed_bench_is_c() {
        let h = hw(Chip::AppleSilicon, 32);
        assert_eq!(classify(&h, None, &TierRules::default()).tier, Tier::C);
        let mut b = good();
        b.cpu_peak = None;
        let d = classify(&h, Some(&b), &TierRules::default());
        assert_eq!(d.tier, Tier::C);
        assert_eq!(d.reasons[0].measured, None);
    }

    #[test]
    fn invalid_metrics_count_as_unmeasured() {
        let h = hw(Chip::AppleSilicon, 32);
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -0.1] {
            assert!(over(Some(bad), 1.0), "{bad}");
            let b = Benchmark {
                cpu_peak: Some(bad),
                ..good()
            };
            let d = classify(&h, Some(&b), &TierRules::default());
            assert_eq!(d.tier, Tier::C, "{bad}");
            assert_eq!(d.reasons[0].metric, Metric::CpuPeak);
            assert_eq!(d.reasons[0].measured, None, "无效值按未测呈现");
            let b = Benchmark {
                asr_rtf: Some(bad),
                ..good()
            };
            assert_eq!(tier(&h, &b), Tier::C, "{bad}");
        }
        assert!(!over(Some(0.0), 1.0));
    }

    #[test]
    fn expected_tier_is_only_a_prior() {
        let r = TierRules::default();
        assert_eq!(expected_tier(&hw(Chip::AppleSilicon, 16), &r), Tier::A);
        assert_eq!(expected_tier(&hw(Chip::AppleSilicon, 8), &r), Tier::B);
        assert_eq!(expected_tier(&hw(Chip::AppleSilicon, 4), &r), Tier::C);
        assert_eq!(expected_tier(&hw(Chip::Intel, 64), &r), Tier::C);
    }

    #[test]
    fn detect_tier_by_chip_and_ram() {
        let r = TierRules::default();
        for (chip, gb, want) in [
            (Chip::AppleSilicon, 32, Tier::A),
            (Chip::AppleSilicon, 16, Tier::A),
            (Chip::AppleSilicon, 15, Tier::B),
            (Chip::AppleSilicon, 8, Tier::B),
            (Chip::AppleSilicon, 4, Tier::C),
            (Chip::Intel, 64, Tier::C),
        ] {
            let d = detect_tier(&hw(chip, gb), &r);
            assert_eq!(
                (d.tier, d.basis),
                (want, TierProbeBasis::Hardware),
                "{chip:?} {gb}GB"
            );
        }
        assert_eq!(TierProbeBasis::Hardware.as_str(), "hardware");
    }

    #[test]
    fn detect_tier_probe_failure_downgrades_to_c_never_up() {
        let r = TierRules::default();
        let d = detect_tier(&hw(Chip::AppleSilicon, 0), &r);
        assert_eq!((d.tier, d.basis), (Tier::C, TierProbeBasis::ProbeFailed));
        let mut low = hw(Chip::AppleSilicon, 32);
        low.os = OsVersion::new(14, 5, 9);
        let d = detect_tier(&low, &r);
        assert_eq!((d.tier, d.basis), (Tier::C, TierProbeBasis::ProbeFailed));
        assert_eq!(TierProbeBasis::ProbeFailed.as_str(), "probe_failed");
    }

    #[test]
    fn detect_tier_follows_configurable_thresholds() {
        let r = TierRules {
            mem_a_gb: 24.0,
            ..TierRules::default()
        };
        assert_eq!(detect_tier(&hw(Chip::AppleSilicon, 16), &r).tier, Tier::B);
        assert_eq!(detect_tier(&hw(Chip::AppleSilicon, 24), &r).tier, Tier::A);
        let r = TierRules {
            mem_min_gb: 12.0,
            ..TierRules::default()
        };
        assert_eq!(detect_tier(&hw(Chip::AppleSilicon, 8), &r).tier, Tier::C);
    }

    #[test]
    fn rules_default_matches_schema_defaults() {
        let cfg = Config::default();
        assert_eq!(TierRules::from_config(&cfg), TierRules::default());
        for k in [
            "cpu_ok",
            "cpu_bad",
            "mem_a_gb",
            "mem_min_gb",
            "asr_rtf_ok",
            "asr_rtf_bad",
            "kokoro_slow_s",
        ] {
            assert!(
                cfg.get_f64(&format!("device.tier_rules.{k}")).is_some(),
                "{k}"
            );
        }
    }

    #[test]
    fn recognition_only_depends_on_asr_metrics() {
        let h = hw(Chip::AppleSilicon, 16);
        assert!(recognition_ok(&h, Some(&good()), &TierRules::default()));
        let mut b = good();
        b.kokoro_s = Some(99.0);
        assert!(recognition_ok(&h, Some(&b), &TierRules::default()));
    }

    #[test]
    fn os_version_gate() {
        assert_eq!(OsVersion::MIN_SUPPORTED, OsVersion::new(15, 0, 0));
        assert!(!OsVersion::new(14, 5, 9).supported());
        assert!(!OsVersion::new(14, 6, 0).supported());
        assert!(!OsVersion::new(14, 9, 9).supported());
        assert!(OsVersion::new(15, 0, 0).supported());
        assert!(OsVersion::new(15, 0, 1).supported());
        assert!(!OsVersion::new(13, 9, 0).supported());
    }

    #[test]
    fn override_parse() {
        assert_eq!(TierOverride::parse("auto"), TierOverride::Auto);
        assert_eq!(TierOverride::parse("B"), TierOverride::Tier(Tier::B));
        assert_eq!(TierOverride::parse("zzz"), TierOverride::Auto);
    }
}
