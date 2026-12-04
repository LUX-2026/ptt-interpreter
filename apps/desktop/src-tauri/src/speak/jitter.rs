//! 句级流水线的句首抖动缓冲与欠载自适应（audio-pipeline 02 §7.5/§7.9，`audio.jitter_buffer_ms`，N-745）。
//!
//! - **句首预缓冲**：流水线句（首块即播）开播前，先等已就绪音频累计 ≥ 目标毫秒（默认
//!   `audio.jitter_buffer_ms`=120），**并且**（仅当按所选引擎的实测 RTF 判断第二块赶不上时）等第二块也已
//!   渲染，或整句已到齐，或等了 [`MAX_WAIT_MS`]（防首句停滞）。目标已含前导静音。
//!   「等第二块」起源于 N-1148（首块 ≤24 单位、第二块可达 48 单位，Kokoro RTF≈0.6–1.0 时首块边界会抽干
//!   设备缓冲），但当时写死 `MIN_CHUNKS_BEFORE_START=2`，是按 Kokoro 标定的；2026-11-20 中英默认改 melo/vctk
//!   （RTF 0.09–0.16）后，第二块总能在首块播完前合成好，再硬等就纯属空转。门槛现在由
//!   [`needs_second_chunk`] 按引擎实测 RTF 计算，Kokoro/系统朗读的保守行为不变。
//! - **欠载计数**：开播后下一块没到、已渲染的音频放完（句中停顿）算一次欠载（一次停顿只数一次）。
//! - **自适应**：同一句欠载超过 [`BOOST_AFTER`] 次 → 本会话把预缓冲目标提到 [`BOOST_MS`]（400）；`reset_session` 恢复。
//! - **不补静音**：欠载时不往虚拟麦写零（§7.9④：虚拟麦自然静音；写零只会把停顿拉长）。
//!
//! 纯逻辑、无时钟、无 IO；播放任务里持 `Arc<Mutex<JitterGate>>`。

use ptt_tts::engine::{ChunkConfig, EngineId};

use super::pacing::WRITE_AHEAD_MS;

/// 预缓冲最多等多久（毫秒）：首块之后的块迟迟不来也要开播。
pub const MAX_WAIT_MS: u64 = 500;
/// 单句欠载超过这么多次就提高预缓冲。
pub const BOOST_AFTER: u32 = 2;
/// 提高后的预缓冲目标（毫秒）。
pub const BOOST_MS: u32 = 400;

/// 首块就绪后是否仍需等第二块：**仅当**「第二块预计合成时长 > 首块可播放时长 − 写出领先量」。
///
/// - 第二块预计合成时长 = 引擎实测 RTF 上界（[`EngineId::rtf_upper_bound`]）× 第二块音频时长；
/// - 第二块最长音频按分块器自己的常量估：`later_max_units / first_max_units` × 首块时长
///   （N-1132 的 48/24 单位，不是为这里新标的参数）；
/// - 没有实测 RTF 的引擎（系统朗读）保守地仍需第二块，与 N-1148 的旧行为一致。
pub fn needs_second_chunk(engine: EngineId, first_ms: u64) -> bool {
    let Some(rtf) = engine.rtf_upper_bound() else {
        return true;
    };
    let cfg = ChunkConfig::default();
    let longest_second = cfg.later_max_units as f64 / cfg.first_max_units as f64;
    let predicted_synth_ms = f64::from(rtf) * longest_second * first_ms as f64;
    let runway_ms = first_ms.saturating_sub(WRITE_AHEAD_MS) as f64;
    predicted_synth_ms > runway_ms
}

#[derive(Debug, Clone)]
pub struct JitterGate {
    base_ms: u32,
    boosted: bool,
}

impl JitterGate {
    /// `base_ms`：`audio.jitter_buffer_ms`（40–500）。
    pub fn new(base_ms: u32) -> Self {
        Self {
            base_ms: base_ms.clamp(40, 500),
            boosted: false,
        }
    }

    /// 配置热更新（保留已有的自适应状态）。
    pub fn set_base(&mut self, base_ms: u32) {
        self.base_ms = base_ms.clamp(40, 500);
    }

    /// 当前预缓冲目标（毫秒）。
    pub fn target_ms(&self) -> u32 {
        if self.boosted {
            self.base_ms.max(BOOST_MS)
        } else {
            self.base_ms
        }
    }

    /// 是否可以开播：整句到齐 / 等够了（防首句停滞）/ 已就绪音频够了，且（不需要第二块或已拿到第二块）。
    ///
    /// `second_required` 由 [`needs_second_chunk`] 按本句所选引擎的 RTF 算出：低 RTF 引擎（melo/vctk）
    /// 首块即开播；Kokoro/系统朗读仍等第二块（N-1148，不变）。超时/整句到齐仍然放行，不让首字无限等。
    pub fn ready(
        &self,
        buffered_ms: u64,
        all_arrived: bool,
        chunks: u32,
        waited_ms: u64,
        second_required: bool,
    ) -> bool {
        if all_arrived || waited_ms >= MAX_WAIT_MS {
            return true;
        }
        if buffered_ms < u64::from(self.target_ms()) {
            return false;
        }
        chunks >= 2 || !second_required
    }

    /// 本句第 `n` 次欠载（从 1 起）。返回 `true` 表示这一次触发了“提高预缓冲”（只在刚越过阈值时返回一次）。
    pub fn on_underrun(&mut self, n: u32) -> bool {
        if n > BOOST_AFTER && !self.boosted {
            self.boosted = true;
            return true;
        }
        false
    }

    /// 新会话：恢复基础预缓冲。
    pub fn reset_session(&mut self) {
        self.boosted = false;
    }

    pub fn is_boosted(&self) -> bool {
        self.boosted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_for_target_unless_done_or_timed_out() {
        let g = JitterGate::new(120);
        assert!(!g.ready(100, false, 2, 10, true));
        assert!(g.ready(120, false, 2, 10, true), "够了");
        assert!(
            g.ready(10, true, 1, 0, true),
            "整句到齐不用等（哪怕只有首块）"
        );
        assert!(
            g.ready(10, false, 1, MAX_WAIT_MS, true),
            "等够了就放行，防首句停滞"
        );
    }

    /// N-1148：Kokoro/系统朗读仍须等第二块——第二块合成慢于「首块 − 写出领先量」时首块边界会欠载。
    #[test]
    fn one_chunk_is_never_enough_until_timeout_when_second_is_required() {
        let g = JitterGate::new(120);
        assert!(!g.ready(5_000, false, 1, 0, true), "首块 5 s 也要等第二块");
        assert!(!g.ready(5_000, false, 1, MAX_WAIT_MS - 1, true));
        assert!(
            g.ready(5_000, false, 2, 0, true),
            "第二块到手且音频够 → 放行"
        );
        assert!(g.ready(5_000, false, 1, MAX_WAIT_MS, true), "超时兜底放行");
    }

    /// melo/vctk 的 RTF 低到第二块必能在首块播完前合成好：首块够目标音频就开播，不再等第二块。
    #[test]
    fn low_rtf_engine_opens_with_the_first_chunk() {
        let g = JitterGate::new(120);
        for engine in [EngineId::Melo, EngineId::Vctk] {
            assert!(
                !needs_second_chunk(engine, 1_000),
                "{} 的 RTF 下第二块赶得上",
                engine.token()
            );
            assert!(
                g.ready(1_000, false, 1, 0, false),
                "{} 首块（1 s > 目标 120 ms）即开播",
                engine.token()
            );
        }
        // 目标音频还没攒够时仍等（与引擎无关）。
        assert!(!g.ready(100, false, 1, 0, false));
    }

    /// Kokoro 的 RTF 接近 1：第二块可能赶不上，仍须等第二块（行为不回退）。
    #[test]
    fn kokoro_still_requires_the_second_chunk() {
        let g = JitterGate::new(120);
        assert!(needs_second_chunk(EngineId::Kokoro, 1_000));
        assert!(!g.ready(1_000, false, 1, 0, true));
        assert!(g.ready(1_000, false, 2, 0, true));
        // 第二块要赶不上才等：短首块反而更危险，长首块也仍不够（RTF≈1 × 2 倍块长）。
        assert!(needs_second_chunk(EngineId::Kokoro, 400));
        assert!(needs_second_chunk(EngineId::Kokoro, 5_000));
    }

    /// 无实测 RTF 的引擎（系统朗读）按保守口径等第二块；不为它编一个常数。
    #[test]
    fn unknown_rtf_stays_conservative() {
        assert_eq!(EngineId::System.rtf_upper_bound(), None);
        assert!(needs_second_chunk(EngineId::System, 1_000));
    }

    #[test]
    fn more_than_two_underruns_in_one_sentence_boosts_once_to_400() {
        let mut g = JitterGate::new(120);
        assert!(!g.on_underrun(1));
        assert!(!g.on_underrun(2));
        assert!(g.on_underrun(3), "第 3 次触发提高");
        assert!(!g.on_underrun(4), "只触发一次");
        assert_eq!(g.target_ms(), 400);
        assert!(!g.ready(300, false, 2, 10, true));
        assert!(g.ready(400, false, 2, 10, true));
        g.reset_session();
        assert_eq!(g.target_ms(), 120);
    }

    #[test]
    fn base_is_clamped_and_never_lowered_by_boost() {
        assert_eq!(JitterGate::new(5).target_ms(), 40);
        let mut g = JitterGate::new(500);
        g.on_underrun(3);
        assert_eq!(g.target_ms(), 500, "提高只取更大者");
        g.set_base(9_999);
        assert_eq!(g.target_ms(), 500);
    }
}
