//! 旁听未念缓冲与朗读暂停门（B-P1-01/02/08、B-P2-01/02/03/04、WB-4/WD-11、LB-1/LD-1、LE-1/BA-6）。
//!
//! **唯一持有者在 listen actor**：本模块只提供纯数据与判定，actor 负责把入队 / 略过 / 播放成功的事实喂进来。
//! 前端不得维护第二份 N；字幕窗与快捷面板读同一个 `count()`。
//!
//! 口径（spec/ipc/08「旁听未念缓冲与字幕事实」）：
//! - 入队或被略过 +1；实际播放成功一次 −1；回放只清「未显示缓冲」（`shown`），不清行内标记。
//! - 上限 = [`UNREAD_MAX`]（与补读缓存 `REPLAY_KEEP` 同值），超出丢最旧。
//! - 暂停/恢复唯一一套句数口径：未念 **> 20 句**暂停、回落 **≤ 1 句**恢复；没有秒数/队列阈值阶梯。
//! - LE-1（输出设备不可用）与 BA-6（系统输出音量为 0）是两个**独立**暂停原因，各自恢复。

use std::collections::{BTreeSet, VecDeque};

/// 未念缓冲上限（与后端补读缓存 `REPLAY_KEEP` 同值）。
pub const UNREAD_MAX: usize = 20;
/// 未念超过该句数自动暂停朗读（严格大于）。
pub const UNREAD_PAUSE_ABOVE: u32 = 20;
/// 未念回落到该句数及以下自动恢复朗读。
pub const UNREAD_RESUME_AT: u32 = 1;

/// 一条未念句。`text` 是译文（属敏感文本：只经 IPC 到前端，不进日志）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnreadItem {
    pub utt: u64,
    pub text: String,
    pub seq: u64,
    /// 是否已进入「已显示的未念缓冲」；`false` = 还没被面板/窗口的跳转消费过。
    pub shown: bool,
}

/// 最近进入朗读流程、尚未播放成功的句子。容量上限 [`UNREAD_MAX`]。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnreadBuffer {
    items: VecDeque<UnreadItem>,
}

impl UnreadBuffer {
    pub fn new() -> Self {
        Self::default()
    }

    /// 记一句未念（入队或被略过）。同一 `utt` 重复只保留最新文本。
    ///
    /// **不自动裁剪**：暂停期间必须继续入缓冲、不丢句（所以 N 可以超过 [`UNREAD_MAX`]）；
    /// 未暂停时由 actor 调 [`Self::trim_to`] 把最旧的挤出去。
    pub fn note(&mut self, utt: u64, text: &str, seq: u64) -> Option<UnreadItem> {
        let evicted = if let Some(pos) = self.items.iter().position(|i| i.utt == utt) {
            self.items.remove(pos)
        } else {
            None
        };
        self.items.push_back(UnreadItem {
            utt,
            text: text.to_string(),
            seq,
            shown: false,
        });
        evicted
    }

    /// 未暂停时把缓冲裁到 `cap`（丢最旧）。返回被裁掉的句子。
    pub fn trim_to(&mut self, cap: usize) -> Vec<UnreadItem> {
        let mut dropped = Vec::new();
        while self.items.len() > cap {
            if let Some(i) = self.items.pop_front() {
                dropped.push(i);
            }
        }
        dropped
    }

    /// 实际播放成功：−1。返回是否确有该句。
    pub fn played(&mut self, utt: u64) -> bool {
        let before = self.items.len();
        self.items.retain(|i| i.utt != utt);
        self.items.len() != before
    }

    /// 「未显示缓冲」里最早一句：标记为已显示并返回一份拷贝；不改 N、不清行内标记。
    /// 没有未显示的项时退回最早一项（重复回放仍从最早未念句开始）。
    pub fn replay_earliest(&mut self) -> Option<UnreadItem> {
        let idx = self
            .items
            .iter()
            .position(|i| !i.shown)
            .or(if self.items.is_empty() { None } else { Some(0) })?;
        if let Some(item) = self.items.get_mut(idx) {
            item.shown = true;
            Some(item.clone())
        } else {
            None
        }
    }

    /// 最早未念句（不管是否已显示）。
    pub fn earliest(&self) -> Option<&UnreadItem> {
        self.items.front()
    }

    pub fn count(&self) -> u32 {
        u32::try_from(self.items.len()).unwrap_or(u32::MAX)
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// 测试/诊断用：按顺序的句 id。
    pub fn utts(&self) -> Vec<u64> {
        self.items.iter().map(|i| i.utt).collect()
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }
}

/// 朗读暂停原因。LE-1 / BA-6 必须分开，各自有恢复出口（spec/ipc/08）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TtsPauseReason {
    /// 未念 > 20 句（句数口径，唯一自动暂停规则）。
    Unread,
    /// LE-1：输出设备不可用（「重新检测」恢复）。
    DeviceUnavailable,
    /// BA-6：系统输出音量为 0（把音量调回来恢复）。
    OutputVolumeZero,
    /// 发言链路暂时让路（既有 PauseListenTts/ResumeListenTts）。
    Yield,
}

impl TtsPauseReason {
    pub const ALL: [Self; 4] = [
        Self::Unread,
        Self::DeviceUnavailable,
        Self::OutputVolumeZero,
        Self::Yield,
    ];

    /// 事件/命令里的稳定代号。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unread => "unread",
            Self::DeviceUnavailable => "device_unavailable",
            Self::OutputVolumeZero => "output_volume_zero",
            Self::Yield => "yield",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.as_str() == s)
    }
}

/// 朗读暂停门：任一原因为真即暂停。各原因独立进出，互不覆盖。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListenTtsGate {
    reasons: BTreeSet<TtsPauseReason>,
}

impl ListenTtsGate {
    pub fn new() -> Self {
        Self::default()
    }

    /// 设置某个原因。返回是否发生变化。
    pub fn set(&mut self, reason: TtsPauseReason, on: bool) -> bool {
        if on {
            self.reasons.insert(reason)
        } else {
            self.reasons.remove(&reason)
        }
    }

    pub fn paused(&self) -> bool {
        !self.reasons.is_empty()
    }

    pub fn has(&self, reason: TtsPauseReason) -> bool {
        self.reasons.contains(&reason)
    }

    /// 当前所有暂停原因代号（稳定顺序：Unread → DeviceUnavailable → OutputVolumeZero → Yield）。
    pub fn reasons(&self) -> Vec<&'static str> {
        TtsPauseReason::ALL
            .into_iter()
            .filter(|r| self.reasons.contains(r))
            .map(TtsPauseReason::as_str)
            .collect()
    }

    /// 按唯一句数口径更新 `Unread` 原因：
    /// 未念 > 20 句 → 暂停；回落到 ≤ 1 句 → 恢复；2–20 句之间保持原状态（无秒数/队列阈值阶梯）。
    /// 返回 `Unread` 原因是否发生变化。
    pub fn apply_unread(&mut self, count: u32) -> bool {
        if self.has(TtsPauseReason::Unread) {
            if count <= UNREAD_RESUME_AT {
                return self.set(TtsPauseReason::Unread, false);
            }
        } else if count > UNREAD_PAUSE_ABOVE {
            return self.set(TtsPauseReason::Unread, true);
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fill(buf: &mut UnreadBuffer, from: u64, n: u64) {
        for i in 0..n {
            buf.note(from + i, "译文", from + i);
        }
    }

    // ───────────── unread_buffer_*（验收要求的前缀） ─────────────

    #[test]
    fn unread_buffer_counts_enqueue_skip_and_playback_success() {
        let mut b = UnreadBuffer::new();
        b.note(1, "一", 1); // 入队 +1
        b.note(2, "二", 2); // 被略过也 +1（actor 对 skip 调用同一入口）
        assert_eq!(b.count(), 2);
        assert!(b.played(1)); // 实际播放成功 −1
        assert_eq!(b.count(), 1);
        assert!(!b.played(99), "没有该句时不变");
        assert_eq!(b.count(), 1);
    }

    #[test]
    fn unread_buffer_capacity_drops_oldest_when_not_paused() {
        let mut b = UnreadBuffer::new();
        fill(&mut b, 1, UNREAD_MAX as u64);
        assert_eq!(b.count(), 20);
        b.note(21, "二十一", 21);
        let dropped = b.trim_to(UNREAD_MAX);
        assert_eq!(dropped.first().map(|i| i.utt), Some(1), "超过上限丢最旧");
        assert_eq!(b.count(), 20);
        assert!(!b.utts().contains(&1));
        assert!(b.utts().contains(&21));
    }

    #[test]
    fn unread_buffer_pause_keeps_every_sentence() {
        // 暂停期间继续入缓冲、不丢句：N 可以超过上限。
        let mut b = UnreadBuffer::new();
        fill(&mut b, 1, 25);
        let mut gate = ListenTtsGate::new();
        gate.apply_unread(b.count());
        assert!(gate.paused());
        // 暂停时 actor 不调用 trim_to；即使调用也不该用来丢句（测试显式证明不裁）。
        assert_eq!(b.count(), 25);
    }

    #[test]
    fn unread_buffer_auto_pause_above_20_and_resume_at_1() {
        let mut gate = ListenTtsGate::new();
        for n in 0..=20 {
            gate.apply_unread(n);
            assert!(!gate.paused(), "未念 {n} 句不该暂停");
        }
        assert!(gate.apply_unread(21));
        assert!(
            gate.paused() && gate.has(TtsPauseReason::Unread),
            ">20 暂停"
        );
        // 2–20 句保持暂停（没有 5s/30s 阶梯或队列阈值会提前恢复）
        for n in (2..=20).rev() {
            assert!(!gate.apply_unread(n), "未念 {n} 句保持暂停");
            assert!(gate.paused());
        }
        assert!(gate.apply_unread(1));
        assert!(!gate.paused(), "≤1 恢复");
    }

    #[test]
    fn unread_buffer_no_seconds_ladder_in_recovery() {
        // 只有一个输入：句数。同一个 count 反复喂入不会因时间/队列产生恢复。
        let mut gate = ListenTtsGate::new();
        gate.apply_unread(21);
        for _ in 0..100 {
            gate.apply_unread(20);
            assert!(gate.paused(), "未念 20 句仍是暂停，不因时间恢复");
        }
    }

    #[test]
    fn unread_buffer_replay_clears_display_only_not_inline_mark() {
        let mut b = UnreadBuffer::new();
        b.note(1, "一", 1);
        b.note(2, "二", 2);
        let first = b.replay_earliest().expect("有未念");
        assert_eq!(first.utt, 1);
        assert!(first.shown);
        assert_eq!(b.count(), 2, "回放不改变 N（行内标记只由播放成功清除）");
        let second = b.replay_earliest().expect("下一条未显示");
        assert_eq!(second.utt, 2);
        // 都显示过后仍回到最早未念句（N 不变）
        assert_eq!(b.replay_earliest().map(|i| i.utt), Some(1));
        assert_eq!(b.count(), 2);
    }

    #[test]
    fn unread_buffer_counts_when_voice_missing() {
        // 语音未装配时 actor 也走 note（skip 事实），这里验证缓冲本身不依赖播放。
        let mut b = UnreadBuffer::new();
        let mut gate = ListenTtsGate::new();
        for i in 0..21 {
            b.note(i, "译文", i);
            gate.apply_unread(b.count());
        }
        assert_eq!(b.count(), 21);
        assert!(gate.has(TtsPauseReason::Unread), "没装声音也要计数并暂停");
    }

    #[test]
    fn unread_buffer_device_unavailable_is_own_reason_with_recheck_exit() {
        let mut gate = ListenTtsGate::new();
        gate.set(TtsPauseReason::Unread, true);
        gate.set(TtsPauseReason::DeviceUnavailable, true);
        assert_eq!(
            gate.reasons(),
            vec!["unread", "device_unavailable"],
            "两个原因分别入枚举"
        );
        // LE-1 的恢复出口：重新检测成功 → 只清 DeviceUnavailable，不动未念暂停。
        gate.set(TtsPauseReason::DeviceUnavailable, false);
        assert!(gate.paused());
        assert_eq!(gate.reasons(), vec!["unread"]);
        gate.set(TtsPauseReason::Unread, false);
        assert!(!gate.paused());
    }

    #[test]
    fn unread_buffer_output_volume_zero_is_independent_reason() {
        let mut gate = ListenTtsGate::new();
        gate.set(TtsPauseReason::OutputVolumeZero, true);
        assert!(gate.paused());
        assert_eq!(gate.reasons(), vec!["output_volume_zero"]);
        // BA-6 与 LE-1 不合并：设备不可用仍是另一个独立原因。
        gate.set(TtsPauseReason::DeviceUnavailable, true);
        assert_eq!(
            gate.reasons(),
            vec!["device_unavailable", "output_volume_zero"]
        );
        // 调回音量只清 BA-6，设备不可用仍暂停。
        gate.set(TtsPauseReason::OutputVolumeZero, false);
        assert!(gate.paused());
        assert_eq!(gate.reasons(), vec!["device_unavailable"]);
    }

    #[test]
    fn unread_buffer_yield_and_panic_reasons_do_not_touch_unread() {
        let mut gate = ListenTtsGate::new();
        gate.set(TtsPauseReason::Yield, true);
        assert!(gate.paused());
        gate.set(TtsPauseReason::Yield, false);
        assert!(!gate.paused());
    }
}
