//! 发声出口统一门控（backlog P0「一切发声前必须过 `Rehearsal::gate`」）。
//!
//! 发言链路唯一的真实出声点是“把 PCM 写进虚拟麦”（`VirtualMicSink::write`）；演练模式下可选的“自己耳机监听”
//! 也在这里。`GatedOutput` 包住真实出口，每个块写入前都向 `Rehearsal::gate` 问一次：
//! - `VirtualMic` → `Pass`（非演练）才写真实虚拟麦；演练中 `MeterOnly`：只把峰值送给电平条，**不写任何样本**；
//! - `OwnHeadphones`（演练中放行）→ 演练时写耳机监听口（UI设计 §21：演练全程只在自己耳机里）；
//! - 非演练时 `speak.self_monitor=true` 且实际输出是耳机类，同一份 PCM 也写耳机监听口（自听，N-1166）；
//! - 其它（`MeetingSend`）一律 `Drop`。
//!
//! 系统朗读（`SystemSpeech`）只是 TTS 引擎（出 PCM，不出声），它的 PCM 同样经本出口，所以无需单独的闸。
//! 演练标志来自 `Services::rehearsal`（`AtomicBool`），经 [`RehearsalState`] 注入；每块都重新读，
//! 演练中途开/关立即生效，已在播放的句子也会在下一个 100ms 块边界静音/恢复。

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use ptt_capability::wizard_steps::{GateDecision, OutputTarget, Rehearsal};
use ptt_platform::OutFormat;

use super::ports::{SpeakError, VirtualMicSink};

/// 演练模式是否开启（每次出声前读）。
pub trait RehearsalState: Send + Sync {
    fn active(&self) -> bool;
}

impl RehearsalState for AtomicBool {
    fn active(&self) -> bool {
        self.load(Ordering::SeqCst)
    }
}

impl RehearsalState for Arc<AtomicBool> {
    fn active(&self) -> bool {
        self.load(Ordering::SeqCst)
    }
}

/// 用闭包读演练标志（组合根里 `Services` 不是 `Arc<AtomicBool>` 时用）。
pub struct FnRehearsal<F: Fn() -> bool + Send + Sync>(pub F);

impl<F: Fn() -> bool + Send + Sync> RehearsalState for FnRehearsal<F> {
    fn active(&self) -> bool {
        (self.0)()
    }
}

/// 恒为“非演练”。
pub struct NeverRehearsal;

impl RehearsalState for NeverRehearsal {
    fn active(&self) -> bool {
        false
    }
}

/// 自听监听是否生效（每次出声前读）。`desired` = 配置 `speak.self_monitor`；`allowed` = 当前实际输出是耳机类
/// （设备守卫，见 `speak::vmic::self_monitor_target`）。两者都真才写耳机监听口：外放时即使配置开着也不出声，
/// 避免译音被物理麦收回会议（N-1166）。
pub trait SelfMonitorState: Send + Sync {
    fn enabled(&self) -> bool;
}

#[derive(Debug, Default)]
pub struct SelfMonitorStatus {
    desired: AtomicBool,
    allowed: AtomicBool,
}

impl SelfMonitorStatus {
    pub fn new(desired: bool) -> Self {
        Self {
            desired: AtomicBool::new(desired),
            allowed: AtomicBool::new(false),
        }
    }

    pub fn set_desired(&self, on: bool) {
        self.desired.store(on, Ordering::SeqCst);
    }

    /// 设备守卫结果（实际输出是否耳机类）。
    pub fn set_allowed(&self, on: bool) {
        self.allowed.store(on, Ordering::SeqCst);
    }

    pub fn desired(&self) -> bool {
        self.desired.load(Ordering::SeqCst)
    }

    pub fn allowed(&self) -> bool {
        self.allowed.load(Ordering::SeqCst)
    }
}

impl SelfMonitorState for SelfMonitorStatus {
    fn enabled(&self) -> bool {
        self.desired() && self.allowed()
    }
}

/// 恒为“自听关闭”（测试/未装配）。
pub struct NeverSelfMonitor;

impl SelfMonitorState for NeverSelfMonitor {
    fn enabled(&self) -> bool {
        false
    }
}

/// 向 `Rehearsal::gate` 询问某出口的去留（唯一的判定入口，避免各处手写 if）。
pub fn decide(state: &dyn RehearsalState, target: OutputTarget) -> GateDecision {
    decide_with(state.active(), target)
}

/// 同 [`decide`]，但用调用方已读到的演练标志快照：一次写入里要对多个出口做判定时先读一次再用它，
/// 避免标志在两次读取之间翻转造成前后矛盾的结果。
pub fn decide_with(rehearsing: bool, target: OutputTarget) -> GateDecision {
    if rehearsing {
        Rehearsal::start().gate(target)
    } else {
        Rehearsal::default().gate(target)
    }
}

/// 虚拟麦电平条的数据源（演练第 5 步“看虚拟麦克风电平条有波动”）：每个被门控下来的块给一次峰值 0..=1。
pub trait LevelMeter: Send + Sync {
    fn level(&self, peak: f32);
}

/// 不关心电平。
pub struct NoMeter;

impl LevelMeter for NoMeter {
    fn level(&self, _peak: f32) {}
}

/// 出口计数（诊断/测试；不含音频内容）。
#[derive(Debug, Default)]
pub struct OutputStats {
    /// 真实写进虚拟麦的块数。
    pub vmic_writes: AtomicU64,
    /// 演练中被改为“只驱动电平条”的块数。
    pub meter_only: AtomicU64,
    /// 被丢弃的块数。
    pub dropped: AtomicU64,
    /// 写进耳机监听口的块数。
    pub monitor_writes: AtomicU64,
    /// 耳机监听口写入失败次数（不影响链路，仅计数）。
    pub monitor_errors: AtomicU64,
}

/// 门控后的出口：对 actor 来说就是一个 `VirtualMicSink`。
pub struct GatedOutput {
    vmic: Arc<dyn VirtualMicSink>,
    /// 演练/自听时共用的自己耳机监听口；格式须与虚拟麦一致（装配时按 `vmic.format()` 打开）。
    monitor: Option<Arc<dyn VirtualMicSink>>,
    rehearsal: Arc<dyn RehearsalState>,
    /// 自听监听（非演练时按 `speak.self_monitor` + 耳机类设备守卫写监听口）。
    self_monitor: Arc<dyn SelfMonitorState>,
    meter: Arc<dyn LevelMeter>,
    stats: Arc<OutputStats>,
    /// 本轮句子里是否有样本真的写进过虚拟麦（T-10）：`end_utterance` 据此决定要不要冲刷，
    /// 不再重读演练开关——开关在句子中途翻转时，重读会与实际写入情况矛盾。
    vmic_dirty: AtomicBool,
}

impl GatedOutput {
    pub fn new(vmic: Arc<dyn VirtualMicSink>, rehearsal: Arc<dyn RehearsalState>) -> Self {
        Self {
            vmic,
            monitor: None,
            rehearsal,
            self_monitor: Arc::new(NeverSelfMonitor),
            meter: Arc::new(NoMeter),
            stats: Arc::new(OutputStats::default()),
            vmic_dirty: AtomicBool::new(false),
        }
    }

    pub fn with_monitor(mut self, m: Arc<dyn VirtualMicSink>) -> Self {
        self.monitor = Some(m);
        self
    }

    pub fn with_self_monitor(mut self, s: Arc<dyn SelfMonitorState>) -> Self {
        self.self_monitor = s;
        self
    }

    pub fn with_meter(mut self, m: Arc<dyn LevelMeter>) -> Self {
        self.meter = m;
        self
    }

    pub fn stats(&self) -> Arc<OutputStats> {
        Arc::clone(&self.stats)
    }
}

impl VirtualMicSink for GatedOutput {
    fn format(&self) -> OutFormat {
        self.vmic.format()
    }

    fn write(&self, interleaved: &[f32]) -> Result<(), SpeakError> {
        // 只读一次：虚拟麦与自己耳机两处判定共用这个快照。
        let rehearsing = self.rehearsal.active();
        let r = match decide_with(rehearsing, OutputTarget::VirtualMic) {
            GateDecision::Pass => {
                self.stats.vmic_writes.fetch_add(1, Ordering::Relaxed);
                let r = self.vmic.write(interleaved);
                if r.is_ok() {
                    self.vmic_dirty.store(true, Ordering::SeqCst);
                }
                r
            }
            GateDecision::MeterOnly => {
                self.stats.meter_only.fetch_add(1, Ordering::Relaxed);
                let peak = interleaved.iter().fold(0.0_f32, |m, s| m.max(s.abs()));
                self.meter.level(peak.min(1.0));
                Ok(())
            }
            GateDecision::Drop => {
                self.stats.dropped.fetch_add(1, Ordering::Relaxed);
                Ok(())
            }
        };
        // 自己耳机：演练时恒出声；非演练只在自听开启且实际输出是耳机类时出声
        // （外放时不出，避免译音被物理麦收回会议，N-1166）。两路共用同一次演练快照。
        let monitor_on = rehearsing || self.self_monitor.enabled();
        if monitor_on && decide_with(rehearsing, OutputTarget::OwnHeadphones) == GateDecision::Pass
        {
            if let Some(m) = &self.monitor {
                match m.write(interleaved) {
                    Ok(()) => self.stats.monitor_writes.fetch_add(1, Ordering::Relaxed),
                    Err(_) => self.stats.monitor_errors.fetch_add(1, Ordering::Relaxed),
                };
            }
        }
        r
    }

    fn clear(&self) {
        // 清缓冲不是出声，无条件下发（打断必须能停掉已排队的声音）。
        self.vmic.clear();
        if let Some(m) = &self.monitor {
            m.clear();
        }
    }

    fn end_utterance(&self) {
        // T-10：以“本轮是否真的写过虚拟麦”为准（写入时置位），不重读演练开关——
        // 句子中途开始/结束演练时，开关的当前值与已写样本不一致，会漏刷或空刷。
        if self.vmic_dirty.swap(false, Ordering::SeqCst) {
            self.vmic.end_utterance();
        }
        if let Some(m) = &self.monitor {
            m.end_utterance();
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::speak::fakes::WavSink;
    use std::sync::Mutex;

    const FMT: OutFormat = OutFormat {
        sample_rate: 24_000,
        channels: 1,
    };

    struct Meter(Mutex<Vec<f32>>);
    impl LevelMeter for Meter {
        fn level(&self, p: f32) {
            self.0.lock().unwrap().push(p);
        }
    }

    fn rig() -> (
        GatedOutput,
        Arc<AtomicBool>,
        Arc<WavSink>,
        Arc<WavSink>,
        Arc<Meter>,
    ) {
        let vmic = Arc::new(WavSink::new(FMT));
        let mon = Arc::new(WavSink::new(FMT));
        let flag = Arc::new(AtomicBool::new(false));
        let meter = Arc::new(Meter(Mutex::new(Vec::new())));
        let g = GatedOutput::new(vmic.clone(), Arc::new(flag.clone()))
            .with_monitor(mon.clone())
            .with_meter(meter.clone());
        (g, flag, vmic, mon, meter)
    }

    /// N-1166：自听只在「配置开着 + 实际输出是耳机类」时写监听口；外放（allowed=false）一个样本都不写，
    /// 虚拟麦照常出声。关闭时同样不写，且不影响虚拟麦。
    #[test]
    fn self_monitor_writes_only_when_enabled_and_allowed() {
        let vmic = Arc::new(WavSink::new(FMT));
        let mon = Arc::new(WavSink::new(FMT));
        let status = Arc::new(SelfMonitorStatus::new(true));
        let g = GatedOutput::new(vmic.clone(), Arc::new(NeverRehearsal))
            .with_monitor(mon.clone())
            .with_self_monitor(status.clone());

        // 配置开、但设备守卫未放行（外放/不可用）→ 不写监听。
        g.write(&[0.3, -0.2]).unwrap();
        assert!(mon.samples().is_empty(), "外放时不得写耳机监听");
        assert_eq!(vmic.samples().len(), 2, "虚拟麦照常出声");

        // 守卫放行 → 同一份 PCM 写监听。
        status.set_allowed(true);
        g.write(&[0.4]).unwrap();
        assert_eq!(mon.samples().len(), 1, "耳机类输出时写监听");
        assert_eq!(vmic.samples().len(), 3);

        // 用户关闭 → 不再写监听，虚拟麦继续。
        status.set_desired(false);
        g.write(&[0.5]).unwrap();
        assert_eq!(mon.samples().len(), 1, "关闭后不写监听");
        assert_eq!(vmic.samples().len(), 4);

        // 演练仍恒写监听（不受自听配置影响）。
        let vmic2 = Arc::new(WavSink::new(FMT));
        let mon2 = Arc::new(WavSink::new(FMT));
        let rehearsal = Arc::new(AtomicBool::new(true));
        let off = Arc::new(SelfMonitorStatus::new(false));
        let g2 = GatedOutput::new(vmic2, Arc::new(rehearsal))
            .with_monitor(mon2.clone())
            .with_self_monitor(off);
        g2.write(&[0.1]).unwrap();
        assert_eq!(mon2.samples().len(), 1, "演练监听不依赖自听配置");
    }

    #[test]
    fn rehearsal_never_calls_real_virtual_mic_only_meter_and_own_headphones() {
        let (g, flag, vmic, mon, meter) = rig();
        flag.store(true, Ordering::SeqCst);
        for _ in 0..5 {
            g.write(&[0.25, -0.5, 0.1]).unwrap();
        }
        assert!(
            vmic.samples().is_empty(),
            "演练中真实虚拟麦一个样本都不能收到"
        );
        assert_eq!(mon.samples().len(), 15, "演练中只在自己耳机里出声");
        assert_eq!(meter.0.lock().unwrap().len(), 5);
        assert!(
            (meter.0.lock().unwrap()[0] - 0.5).abs() < 1e-6,
            "电平条取峰值"
        );
        let s = g.stats();
        assert_eq!(s.vmic_writes.load(Ordering::SeqCst), 0);
        assert_eq!(s.meter_only.load(Ordering::SeqCst), 5);
    }

    /// 评审 P2 #11：演练标志在一次写入里只读一次——标志在两次读取之间翻转时，
    /// 不得出现“真实虚拟麦写了样本、同时自己耳机也写了”这种混合结果。
    #[test]
    fn flag_flipping_between_reads_never_mixes_decisions_in_one_write() {
        struct Flip(AtomicU64);
        impl RehearsalState for Flip {
            fn active(&self) -> bool {
                // 第 1 次读 true，第 2 次读 false，……每读一次翻转。
                self.0.fetch_add(1, Ordering::SeqCst).is_multiple_of(2)
            }
        }
        for _ in 0..4 {
            let vmic = Arc::new(WavSink::new(FMT));
            let mon = Arc::new(WavSink::new(FMT));
            let g = GatedOutput::new(vmic.clone(), Arc::new(Flip(AtomicU64::new(0))))
                .with_monitor(mon.clone());
            g.write(&[0.1, 0.2]).unwrap();
            let (v, m) = (vmic.samples().len(), mon.samples().len());
            assert!(
                !(v > 0 && m > 0),
                "一次写入里不得既写真实虚拟麦又写耳机监听（v={v}, m={m}）"
            );
            g.end_utterance();
        }
    }

    /// T-10：冲刷只看“本轮是否真的写过虚拟麦”，不重读演练开关——
    /// 句子中途开始/结束演练时，开关当前值与已写样本不一致，重读会漏刷（尾巴滞留到下一句）或空刷。
    #[test]
    fn end_utterance_flushes_vmic_by_actual_writes_not_the_current_flag() {
        let (g, flag, vmic, _mon, _meter) = rig();
        // 非演练写过 → 冲刷。
        g.write(&[0.1]).unwrap();
        g.end_utterance();
        assert_eq!(vmic.flush_count(), 1);
        // 演练中只到电平条/耳机，虚拟麦没写过 → 不冲刷。
        flag.store(true, Ordering::SeqCst);
        g.write(&[0.1]).unwrap();
        g.end_utterance();
        assert_eq!(vmic.flush_count(), 1, "演练没写虚拟麦，不冲刷");
        // 写过虚拟麦后**中途开始演练**：开关此刻是 true，但这一轮确实写过 → 仍要冲刷（旧实现会漏刷）。
        flag.store(false, Ordering::SeqCst);
        g.write(&[0.1]).unwrap();
        flag.store(true, Ordering::SeqCst);
        g.end_utterance();
        assert_eq!(vmic.flush_count(), 2, "写过虚拟麦就要冲刷，不看当前开关");
        // 中途结束演练：写过即冲刷。
        g.write(&[0.1]).unwrap();
        flag.store(false, Ordering::SeqCst);
        g.write(&[0.1]).unwrap();
        g.end_utterance();
        assert_eq!(vmic.flush_count(), 3);
    }

    #[test]
    fn normal_mode_writes_vmic_only_never_monitor() {
        let (g, _flag, vmic, mon, meter) = rig();
        g.write(&[0.1, 0.2]).unwrap();
        assert_eq!(vmic.samples().len(), 2);
        assert!(mon.samples().is_empty(), "非演练不回灌自己耳机");
        assert!(meter.0.lock().unwrap().is_empty());
    }

    #[test]
    fn toggling_rehearsal_mid_stream_takes_effect_on_next_block() {
        let (g, flag, vmic, _mon, _meter) = rig();
        g.write(&[0.1]).unwrap();
        flag.store(true, Ordering::SeqCst);
        g.write(&[0.2]).unwrap();
        g.write(&[0.3]).unwrap();
        flag.store(false, Ordering::SeqCst);
        g.write(&[0.4]).unwrap();
        assert_eq!(vmic.samples(), vec![0.1, 0.4]);
    }

    #[test]
    fn meeting_send_is_always_dropped_in_rehearsal_and_clear_always_forwards() {
        let st = AtomicBool::new(true);
        assert_eq!(decide(&st, OutputTarget::MeetingSend), GateDecision::Drop);
        assert_eq!(
            decide(&st, OutputTarget::VirtualMic),
            GateDecision::MeterOnly
        );
        let off = NeverRehearsal;
        assert_eq!(decide(&off, OutputTarget::VirtualMic), GateDecision::Pass);
        let (g, flag, vmic, _m, _t) = rig();
        flag.store(true, Ordering::SeqCst);
        g.clear();
        assert_eq!(vmic.clear_count(), 1);
    }
}
