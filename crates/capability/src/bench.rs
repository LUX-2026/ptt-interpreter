//! 真实基准（V2-8b，G24）的纯逻辑：探测编排、结果合并、缓存有效性（30 天 TTL / 硬件变）。
//!
//! 业务 crate：不含平台 API、不含 IO。真实探测（加载模型、合成、采样 CPU）由 app 层实现 [`BenchProbes`]；
//! 本模块只管“按什么顺序测、取消/不可测怎么记、测完怎么判档、缓存什么时候失效”。
//! 契约见 spec/ipc/05-wizard-auto.md（`bench_run`）与 spec/migrations.md §1a。

use crate::{classify, Benchmark, Chip, HardwareInfo, Tier, TierDecision, TierRules};

/// 缓存有效期：30 天（毫秒）。
pub const BENCH_TTL_MS: u64 = 30 * 24 * 3600 * 1000;
/// 时钟异常容忍：记录时间比现在晚超过 1 天视为无效。
const FUTURE_SKEW_MS: u64 = 24 * 3600 * 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BenchOutcome {
    Passed,
    OsUnsupported,
    Cancelled,
    Failed,
}

impl BenchOutcome {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::OsUnsupported => "os_unsupported",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
        }
    }
}

/// 基准步骤（`bench_step` 事件的 `step`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BenchStep {
    Asr,
    Embed,
    Tts,
    Cpu,
}

impl BenchStep {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Asr => "asr",
            Self::Embed => "embed",
            Self::Tts => "tts",
            Self::Cpu => "cpu",
        }
    }
}

/// 单项探测结果。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Probe<T> {
    Value(T),
    /// 测不了（模型未装/引擎没就绪/出错）：记为未测，按最差值判档。
    Unavailable,
    /// 用户取消（或应用退出）：整个基准收尾。
    Cancelled,
}

/// 真实探测端口。每个方法阻塞、自己负责取消检查；实现不得出声。
pub trait BenchProbes {
    fn asr_rtf(&mut self) -> Probe<f64>;
    fn embed_rtf(&mut self) -> Probe<f64>;
    /// 固定音色/系统朗读首句延迟（秒）。
    fn tts_fixed_s(&mut self) -> Probe<f64>;
    /// 识别+嵌入并发压力下的全机 CPU 峰值（0–1）。
    fn cpu_pressure(&mut self) -> Probe<f64>;
    /// 结束时仍可用内存（GB）。
    fn headroom_gb(&mut self) -> Option<f64>;
}

/// 硬件指纹：芯片/内存 GB/物理核数任一变化 = 硬件变了。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HwFingerprint {
    pub chip: Chip,
    pub mem_gb: u32,
    pub cores: u32,
}

impl HwFingerprint {
    pub fn of(hw: &HardwareInfo) -> Self {
        Self {
            chip: hw.chip,
            mem_gb: hw.ram_gb().round() as u32,
            cores: hw.cores,
        }
    }
}

/// 落盘的基准记录（`state.json benchmark`，JSON 编解码在 app 层）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BenchRecord {
    pub measured_at_ms: Option<u64>,
    pub hw: HwFingerprint,
    pub bench: Benchmark,
    pub embed_rtf: Option<f64>,
    pub headroom_gb: Option<f64>,
    /// 有适用项测不了（按最差值判档）。
    pub incomplete: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RerunReason {
    Never,
    Expired,
    HardwareChanged,
    Incomplete,
}

impl RerunReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Never => "never",
            Self::Expired => "expired",
            Self::HardwareChanged => "hardware_changed",
            Self::Incomplete => "incomplete",
        }
    }
}

/// 缓存读取结论。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CacheView {
    /// 可用（`rerun` 为 `Some(Incomplete)` 时仍可用但应补测）。
    Usable {
        record: BenchRecord,
        age_days: u32,
        rerun: Option<RerunReason>,
    },
    Unusable(RerunReason),
}

/// 缓存有效性：硬件变 → `HardwareChanged`；无时间/过期/时钟异常 → `Expired`/`Never`；其余可用。
pub fn assess_cache(rec: Option<&BenchRecord>, hw: &HardwareInfo, now_ms: u64) -> CacheView {
    let Some(r) = rec else {
        return CacheView::Unusable(RerunReason::Never);
    };
    if r.hw != HwFingerprint::of(hw) {
        return CacheView::Unusable(RerunReason::HardwareChanged);
    }
    let Some(at) = r.measured_at_ms else {
        return CacheView::Unusable(RerunReason::Never);
    };
    if at > now_ms.saturating_add(FUTURE_SKEW_MS) || now_ms.saturating_sub(at) > BENCH_TTL_MS {
        return CacheView::Unusable(RerunReason::Expired);
    }
    let age_days = u32::try_from(now_ms.saturating_sub(at) / (24 * 3600 * 1000)).unwrap_or(0);
    CacheView::Usable {
        record: *r,
        age_days,
        rerun: r.incomplete.then_some(RerunReason::Incomplete),
    }
}

/// 一次基准的结果。
#[derive(Debug, Clone, PartialEq)]
pub struct BenchRun {
    pub outcome: BenchOutcome,
    /// 至少一项实测成功。
    pub measured: bool,
    pub tier: Tier,
    pub decision: Option<TierDecision>,
    /// 需要落盘的记录（取消/一项没测到 = `None`）。
    pub record: Option<BenchRecord>,
}

/// 跑探测并合并进（同硬件的）旧记录。`prev` 硬件不符时丢弃。
/// 取消 → `Cancelled` + 保守档位 C，不产生记录；一项没测到 → `Passed`、`measured=false`、无记录
/// （调用方回硬件预计档位）。
pub fn run_bench(
    hw: &HardwareInfo,
    rules: &TierRules,
    probes: &mut dyn BenchProbes,
    prev: Option<&BenchRecord>,
    now_ms: u64,
    progress: &mut dyn FnMut(BenchStep, u32, u32),
) -> BenchRun {
    let fp = HwFingerprint::of(hw);
    let base = prev.filter(|p| p.hw == fp).copied();
    let mut bench = base.map(|b| b.bench).unwrap_or_default();
    let mut embed_rtf;
    let mut measured = false;

    let cancelled = || BenchRun {
        outcome: BenchOutcome::Cancelled,
        measured: false,
        tier: Tier::C,
        decision: None,
        record: None,
    };

    let total: u32 = 4;
    let mut idx = 0u32;

    macro_rules! take {
        ($step:expr, $probe:expr, $on_val:expr) => {
            idx += 1;
            progress($step, idx, total);
            match $probe {
                Probe::Cancelled => return cancelled(),
                Probe::Value(v) => {
                    measured = true;
                    $on_val(v);
                }
                Probe::Unavailable => {}
            }
        };
    }

    bench.asr_rtf = None;
    bench.cpu_peak = None;
    bench.kokoro_s = None;
    embed_rtf = None;
    take!(BenchStep::Asr, probes.asr_rtf(), |v| bench.asr_rtf =
        Some(v));
    take!(BenchStep::Embed, probes.embed_rtf(), |v| embed_rtf =
        Some(v));
    take!(BenchStep::Tts, probes.tts_fixed_s(), |v| bench.kokoro_s =
        Some(v));
    take!(BenchStep::Cpu, probes.cpu_pressure(), |v| bench.cpu_peak =
        Some(v));

    let headroom = if measured { probes.headroom_gb() } else { None };

    if !measured {
        return BenchRun {
            outcome: BenchOutcome::Passed,
            measured: false,
            tier: crate::expected_tier(hw, rules),
            decision: None,
            record: None,
        };
    }
    let bench = bench.sanitized();
    let mut decision = classify(hw, Some(&bench), rules);
    // 保险：Intel 永不判“充裕”（classify 已因 ChipNotArm64 排除 A，这里再夹一次防回归）。
    if hw.chip == Chip::Intel && decision.tier == Tier::A {
        decision.tier = Tier::B;
    }
    let record = BenchRecord {
        measured_at_ms: Some(now_ms),
        hw: fp,
        bench,
        embed_rtf,
        headroom_gb: headroom
            .filter(|h| h.is_finite() && *h >= 0.0)
            .or(base.and_then(|b| b.headroom_gb)),
        incomplete: bench.asr_rtf.is_none()
            || embed_rtf.is_none()
            || bench.kokoro_s.is_none()
            || bench.cpu_peak.is_none(),
    };
    BenchRun {
        outcome: BenchOutcome::Passed,
        measured: true,
        tier: decision.tier,
        decision: Some(decision),
        record: Some(record),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::OsVersion;

    const GB: u64 = 1 << 30;
    const DAY: u64 = 24 * 3600 * 1000;

    fn hw(chip: Chip, gb: u64) -> HardwareInfo {
        HardwareInfo {
            chip,
            cores: 8,
            ram_bytes: gb * GB,
            os: OsVersion::new(15, 0, 0),
        }
    }

    #[derive(Default)]
    struct Fake {
        calls: Vec<&'static str>,
        asr: Option<Probe<f64>>,
        embed: Option<Probe<f64>>,
        tts: Option<Probe<f64>>,
        cpu: Option<Probe<f64>>,
        headroom: Option<f64>,
    }

    impl BenchProbes for Fake {
        fn asr_rtf(&mut self) -> Probe<f64> {
            self.calls.push("asr");
            self.asr.unwrap_or(Probe::Value(0.3))
        }
        fn embed_rtf(&mut self) -> Probe<f64> {
            self.calls.push("embed");
            self.embed.unwrap_or(Probe::Value(0.1))
        }
        fn tts_fixed_s(&mut self) -> Probe<f64> {
            self.calls.push("tts");
            self.tts.unwrap_or(Probe::Value(0.4))
        }
        fn cpu_pressure(&mut self) -> Probe<f64> {
            self.calls.push("cpu");
            self.cpu.unwrap_or(Probe::Value(0.5))
        }
        fn headroom_gb(&mut self) -> Option<f64> {
            self.headroom
        }
    }

    fn run(h: &HardwareInfo, p: &mut Fake, prev: Option<&BenchRecord>) -> BenchRun {
        let mut seen = Vec::new();
        let r = run_bench(h, &TierRules::default(), p, prev, DAY, &mut |s, i, t| {
            seen.push((s, i, t))
        });
        assert_eq!(seen.len(), seen.last().map_or(0, |(_, i, _)| *i as usize));
        r
    }

    #[test]
    fn full_run_records_every_metric_and_tier() {
        let mut p = Fake {
            headroom: Some(12.0),
            ..Default::default()
        };
        let r = run(&hw(Chip::AppleSilicon, 16), &mut p, None);
        assert_eq!(p.calls, ["asr", "embed", "tts", "cpu"]);
        assert!(r.measured);
        assert_eq!(r.outcome, BenchOutcome::Passed);
        let rec = r.record.unwrap();
        assert_eq!(rec.bench.asr_rtf, Some(0.3));
        assert_eq!(rec.bench.cpu_peak, Some(0.5));
        assert_eq!(rec.bench.kokoro_s, Some(0.4));
        assert_eq!(rec.embed_rtf, Some(0.1));
        assert_eq!(rec.headroom_gb, Some(12.0));
        assert_eq!(rec.measured_at_ms, Some(DAY));
        assert!(!rec.incomplete);
        assert_eq!(r.tier, Tier::A);
    }

    #[test]
    fn unavailable_item_marks_incomplete_but_still_records() {
        let mut p = Fake {
            tts: Some(Probe::Unavailable),
            ..Default::default()
        };
        let r = run(&hw(Chip::AppleSilicon, 16), &mut p, None);
        assert!(r.measured);
        assert!(r.record.unwrap().incomplete);
    }

    #[test]
    fn nothing_measured_falls_back_to_expected_tier_without_record() {
        let mut p = Fake {
            asr: Some(Probe::Unavailable),
            embed: Some(Probe::Unavailable),
            tts: Some(Probe::Unavailable),
            cpu: Some(Probe::Unavailable),
            ..Default::default()
        };
        let r = run(&hw(Chip::AppleSilicon, 8), &mut p, None);
        assert!(!r.measured);
        assert_eq!(r.tier, Tier::B);
        assert!(r.record.is_none());
    }

    #[test]
    fn cancelled_run_is_conservative_and_unrecorded() {
        let mut p = Fake {
            embed: Some(Probe::Cancelled),
            ..Default::default()
        };
        let r = run(&hw(Chip::AppleSilicon, 32), &mut p, None);
        assert_eq!(r.outcome, BenchOutcome::Cancelled);
        assert_eq!(r.tier, Tier::C);
        assert!(r.record.is_none());
        assert_eq!(p.calls, ["asr", "embed"]);
    }

    #[test]
    fn intel_is_never_a() {
        let mut p = Fake::default();
        let r = run(&hw(Chip::Intel, 32), &mut p, None);
        assert_ne!(r.tier, Tier::A);
    }

    #[test]
    fn cache_validity_expiry_hardware_and_incomplete() {
        let h = hw(Chip::AppleSilicon, 16);
        assert_eq!(
            assess_cache(None, &h, DAY),
            CacheView::Unusable(RerunReason::Never)
        );
        let rec = BenchRecord {
            measured_at_ms: Some(DAY),
            hw: HwFingerprint::of(&h),
            bench: Benchmark::default(),
            embed_rtf: Some(0.1),
            headroom_gb: None,
            incomplete: false,
        };
        match assess_cache(Some(&rec), &h, DAY + 2 * DAY) {
            CacheView::Usable {
                age_days, rerun, ..
            } => {
                assert_eq!(age_days, 2);
                assert_eq!(rerun, None);
            }
            other => panic!("{other:?}"),
        }
        let incomplete = BenchRecord {
            incomplete: true,
            ..rec
        };
        assert!(matches!(
            assess_cache(Some(&incomplete), &h, DAY),
            CacheView::Usable {
                rerun: Some(RerunReason::Incomplete),
                ..
            }
        ));
        assert_eq!(
            assess_cache(Some(&rec), &hw(Chip::AppleSilicon, 32), DAY),
            CacheView::Unusable(RerunReason::HardwareChanged)
        );
        assert_eq!(
            assess_cache(Some(&rec), &h, DAY + BENCH_TTL_MS + 1),
            CacheView::Unusable(RerunReason::Expired)
        );
        let future = BenchRecord {
            measured_at_ms: Some(3 * DAY),
            ..rec
        };
        assert_eq!(
            assess_cache(Some(&future), &h, 0),
            CacheView::Unusable(RerunReason::Expired)
        );
    }

    #[test]
    fn rerun_reason_labels() {
        for (r, s) in [
            (RerunReason::Never, "never"),
            (RerunReason::Expired, "expired"),
            (RerunReason::HardwareChanged, "hardware_changed"),
            (RerunReason::Incomplete, "incomplete"),
        ] {
            assert_eq!(r.as_str(), s);
        }
        assert_eq!(BenchStep::Asr.as_str(), "asr");
        assert_eq!(BenchStep::Cpu.as_str(), "cpu");
    }
}
