//! GA-3 采集侧回声防护（`spec/audio-pipeline/01-capture-asr.md` §5.1）。
//!
//! 平台采集句柄上报 `effective_exclude_self`：
//! - `true`：tap 已在源头排除本进程输出，播报期间照常采集（不停帧、不出暂停提示）。
//! - `false`：平台做不到进程级排除，退化为"听译文外放期间暂停旁听采集"——播报开始停止向
//!   VAD/识别送帧，播完最后一句 + `audio.cooldown_ms` 后恢复；连续多句之间不中途恢复。
//!
//! 只做纯判定，不碰平台 API、不含时钟（冷却由调用方计时后调 [`CaptureEchoGuard::resume`]）。

/// 采集侧回声防护的判定器。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CaptureEchoGuard {
    /// 平台采集是否真的排除了本进程输出（`CaptureHandle.effective_exclude_self`）。
    exclude_self_effective: bool,
    /// 正在出声的朗读句数（播报可连续多句）。
    playback_depth: u32,
    /// 当前是否因播报暂停了采集（只应在退化路径为 true）。
    paused: bool,
    /// 房间麦 AEC 已启用（`link.listen.aec` + 实际输出非耳机类）：回声由平台消除，
    /// 播报期间不再整帧暂停，否则 AEC 拿不到参考也不该丢对方的话。
    aec_active: bool,
}

impl CaptureEchoGuard {
    pub fn new() -> Self {
        Self::default()
    }

    /// 采集句柄变了（开始/重建）时同步平台结论。拿到进程级排除即立即解除暂停。
    pub fn set_exclude_self_effective(&mut self, effective: bool) {
        self.exclude_self_effective = effective;
        if effective {
            self.paused = false;
        }
    }

    /// 房间麦 AEC 是否已在这个采集实例上启用（AC-02）。启用期间播报不再暂停送帧；
    /// 关掉时恢复到按 `exclude_self_effective` 判定的原行为。
    pub fn set_aec_active(&mut self, active: bool) {
        self.aec_active = active;
        // AEC 可能在一句播放中途被关（设备变更重建采集、输出切成耳机类）：此时 `paused`
        // 还停在 AEC 启用时清掉的 false，若不重算，这句剩下的部分会绕开暂停直接进识别。
        self.paused = self.playback_depth > 0 && !self.exclude_self_effective && !self.aec_active;
    }

    pub fn aec_active(&self) -> bool {
        self.aec_active
    }

    pub fn exclude_self_effective(&self) -> bool {
        self.exclude_self_effective
    }

    /// 一句朗读开始出声。返回 `true` = 本次从“放行”切到“暂停”（调用方据此上报暂停事实）。
    pub fn playback_started(&mut self) -> bool {
        self.playback_depth = self.playback_depth.saturating_add(1);
        if self.playback_depth == 1
            && !self.exclude_self_effective
            && !self.aec_active
            && !self.paused
        {
            self.paused = true;
            return true;
        }
        false
    }

    /// 一句朗读结束。返回 `true` = 最后一句已结束、需要等冷却后调 [`Self::resume`]。
    pub fn playback_finished(&mut self) -> bool {
        self.playback_depth = self.playback_depth.saturating_sub(1);
        self.playback_depth == 0 && self.paused
    }

    /// 冷却到期：恢复采集。仍有一句在播（`playback_depth > 0`）则不恢复。
    /// 返回 `true` = 本次由暂停切回放行（调用方据此清除暂停事实）。
    pub fn resume(&mut self) -> bool {
        if self.playback_depth == 0 && self.paused {
            self.paused = false;
            return true;
        }
        false
    }

    /// 当前采集帧是否应送 VAD/识别/草稿（`false` = 播报期暂停）。
    pub fn accepts_frames(&self) -> bool {
        self.aec_active || !self.paused
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 正常路径：平台已进程级排除 → 本进程输出不进采集；播报不暂停采集、不出暂停事实。
    #[test]
    fn excluded_self_keeps_capture_running() {
        let mut g = CaptureEchoGuard::new();
        g.set_exclude_self_effective(true);
        assert!(!g.playback_started(), "已排除时不得暂停采集");
        assert!(g.accepts_frames());
        assert!(!g.is_paused());
        assert!(!g.playback_finished(), "已排除时播完无需等冷却");
        assert!(g.accepts_frames());
    }

    /// 退化路径：未排除 → 播报期间暂停、播完等冷却再恢复。
    #[test]
    fn degraded_pauses_during_playback_and_resumes_after() {
        let mut g = CaptureEchoGuard::new();
        g.set_exclude_self_effective(false);
        assert!(g.playback_started(), "未排除时播报开始要暂停采集");
        assert!(!g.accepts_frames(), "暂停期间帧不得进 VAD/识别");
        assert!(g.playback_finished(), "最后一句播完要等冷却");
        assert!(!g.accepts_frames(), "冷却期间仍不得送帧");
        assert!(g.resume(), "冷却到期恢复采集");
        assert!(g.accepts_frames());
        assert!(!g.is_paused());
    }

    /// AEC 启用：房间麦听得到的回声由平台消除，播报期间照常送帧（AC-02）。
    #[test]
    fn aec_keeps_capture_running_during_playback() {
        let mut g = CaptureEchoGuard::new();
        g.set_exclude_self_effective(false);
        g.set_aec_active(true);
        assert!(!g.playback_started(), "AEC 启用时不得暂停采集");
        assert!(g.accepts_frames(), "AEC 启用时播报期间帧仍要进 VAD/识别");
        assert!(!g.is_paused());
        assert!(!g.playback_finished(), "AEC 启用时播完无需等冷却");
        assert!(g.accepts_frames());
        // 关掉 AEC（下一次采集实例）恢复原退化行为。
        g.set_aec_active(false);
        assert!(g.playback_started());
        assert!(!g.accepts_frames());
    }

    /// 播报期间 AEC 被关（设备变更重建采集、输出切成耳机类）：剩下的播放必须重新按退化路径
    /// 暂停送帧，否则这句的后半段会把自己的外放采回来。
    #[test]
    fn turning_aec_off_mid_playback_pauses_the_rest_of_the_sentence() {
        let mut g = CaptureEchoGuard::new();
        g.set_exclude_self_effective(false);
        g.set_aec_active(true);
        assert!(!g.playback_started(), "AEC 启用时播报不暂停采集");
        assert!(g.accepts_frames());
        g.set_aec_active(false);
        assert!(g.is_paused(), "AEC 关掉后剩余播报必须暂停采集");
        assert!(!g.accepts_frames());
        assert!(g.playback_finished(), "最后一句播完仍要等冷却");
        assert!(!g.accepts_frames());
        assert!(g.resume());
        assert!(g.accepts_frames());
    }

    /// 连续多句：句与句之间不中途恢复（不能把下一句的开头自采回来）。
    #[test]
    fn consecutive_sentences_stay_paused_without_gap() {
        let mut g = CaptureEchoGuard::new();
        g.set_exclude_self_effective(false);
        assert!(g.playback_started());
        assert!(g.playback_finished());
        // 下一句在冷却到期前开始。
        assert!(!g.playback_started(), "已处于暂停，不重复上报");
        assert!(!g.resume(), "还在播报，冷却到期也不得恢复");
        assert!(!g.accepts_frames());
        assert!(g.playback_finished());
        assert!(g.resume());
        assert!(g.accepts_frames());
    }

    /// 运行中拿到进程级排除：立即解除暂停。
    #[test]
    fn gaining_exclusion_resumes_immediately() {
        let mut g = CaptureEchoGuard::new();
        g.set_exclude_self_effective(false);
        assert!(g.playback_started());
        assert!(!g.accepts_frames());
        g.set_exclude_self_effective(true);
        assert!(g.accepts_frames());
        assert!(!g.is_paused());
    }
}
