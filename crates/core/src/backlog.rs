//! 积压阶梯 BacklogLevel（state-machine.md「积压阶梯」，ADR-0008）。
//! 纯函数式、时间由调用方以毫秒单调时钟传入。升档需条件持续 2s，降档需恢复持续 5s。

/// 积压档位 L0–L5。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum BacklogLevel {
    #[default]
    L0,
    L1,
    L2,
    L3,
    L4,
    L5,
}

pub const UP_DEBOUNCE_MS: u64 = 2_000;
pub const DOWN_DEBOUNCE_MS: u64 = 5_000;
/// L5 恢复：`lag_sub < L5_RECOVER_LAG_S` 持续 `L5_RECOVER_MS`。
pub const L5_RECOVER_LAG_S: f32 = 4.0;
pub const L5_RECOVER_MS: u64 = 10_000;

/// 输入量（state-machine.md）：朗读队列深度、翻译待处理数、字幕/朗读滞后秒数。
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct BacklogInput {
    pub q_s: u32,
    pub q_t: u32,
    pub lag_sub_s: f32,
    pub lag_tts_s: f32,
}

impl BacklogInput {
    fn cond_l2(&self) -> bool {
        self.q_s >= 3 || self.lag_tts_s > 8.0
    }
    fn cond_l4(&self) -> bool {
        self.q_t >= 5 || self.lag_sub_s >= 10.0
    }
    /// 瞬时档位（不含 L5 与防抖）。
    pub fn raw_level(&self) -> BacklogLevel {
        if self.cond_l4() {
            BacklogLevel::L4
        } else if self.q_t >= 3 || self.lag_sub_s >= 6.0 {
            BacklogLevel::L3
        } else if self.cond_l2() {
            BacklogLevel::L2
        } else if self.q_s >= 2 {
            BacklogLevel::L1
        } else {
            BacklogLevel::L0
        }
    }
}

impl BacklogInput {
    /// 滞回保持条件：已处于 `lvl` 档时，只要仍满足低于进入阈值的“保持阈值”就不降档，
    /// 避免阈值边缘抖动（进入 q_s≥2 / 保持 q_s≥1 等）。
    fn holds(&self, lvl: BacklogLevel) -> bool {
        match lvl {
            BacklogLevel::L0 | BacklogLevel::L5 => true,
            BacklogLevel::L1 => self.q_s >= 1,
            BacklogLevel::L2 => self.q_s >= 2 || self.lag_tts_s > 6.0,
            BacklogLevel::L3 => self.q_t >= 2 || self.lag_sub_s >= 4.5,
            BacklogLevel::L4 => self.q_t >= 3 || self.lag_sub_s >= 7.5,
        }
    }
    /// 带滞回的目标档位：不低于“当前档仍保持的最高档”。
    pub fn target_level(&self, cur: BacklogLevel) -> BacklogLevel {
        let raw = self.raw_level();
        let mut held = BacklogLevel::L0;
        for l in [
            BacklogLevel::L1,
            BacklogLevel::L2,
            BacklogLevel::L3,
            BacklogLevel::L4,
        ] {
            if l <= cur && self.holds(l) {
                held = l;
            }
        }
        raw.max(held)
    }
}

/// 带防抖的积压档位跟踪器。
#[derive(Debug, Clone)]
pub struct BacklogTracker {
    level: BacklogLevel,
    pause_after_ms: u64,
    /// 候选迁移：(方向 +1/-1, 候选档位, 起始时刻)
    cand: Option<(i8, BacklogLevel, u64)>,
    l5_since: Option<u64>,
    l5_recover_since: Option<u64>,
}

impl BacklogTracker {
    /// `pause_after_s` = L5 档“L2 与 L4 同时持续”的秒数；生产用固定常量 30（`voice.catchup.pause_after_s`
    /// 是历史键、不生效，见 spec/state-machine/03）。L5 只影响只读最新/倍速，不暂停朗读。
    pub fn new(pause_after_s: u32) -> Self {
        Self {
            level: BacklogLevel::L0,
            pause_after_ms: u64::from(pause_after_s) * 1000,
            cand: None,
            l5_since: None,
            l5_recover_since: None,
        }
    }

    pub fn level(&self) -> BacklogLevel {
        self.level
    }

    /// 喂入一次观测；档位变化时返回新档位（对应发 `backlog_level` / `Event::BacklogChanged`）。
    pub fn observe(&mut self, now_ms: u64, inp: BacklogInput) -> Option<BacklogLevel> {
        let raw = inp.target_level(self.level);
        if self.level == BacklogLevel::L5 {
            if inp.lag_sub_s < L5_RECOVER_LAG_S {
                let since = *self.l5_recover_since.get_or_insert(now_ms);
                if now_ms.saturating_sub(since) >= L5_RECOVER_MS {
                    self.l5_recover_since = None;
                    self.l5_since = None;
                    self.cand = None;
                    // 不得 L5→L0 瞬跳：先回 L4，之后按常规降档防抖逐步下降。
                    self.level = BacklogLevel::L4;
                    return Some(BacklogLevel::L4);
                }
            } else {
                self.l5_recover_since = None;
            }
            return None;
        }
        // L5：L2 与 L4 条件同时持续 > pause_after
        if inp.cond_l2() && inp.cond_l4() {
            let since = *self.l5_since.get_or_insert(now_ms);
            if now_ms.saturating_sub(since) > self.pause_after_ms {
                self.l5_since = None;
                self.cand = None;
                self.l5_recover_since = None;
                self.level = BacklogLevel::L5;
                return Some(BacklogLevel::L5);
            }
        } else {
            self.l5_since = None;
        }
        // 防抖
        if raw == self.level {
            self.cand = None;
            return None;
        }
        let dir: i8 = if raw > self.level { 1 } else { -1 };
        let (cdir, clevel, since) = match self.cand {
            Some((d, l, s)) if d == dir => (d, if dir > 0 { l.min(raw) } else { l.max(raw) }, s),
            _ => (dir, raw, now_ms),
        };
        self.cand = Some((cdir, clevel, since));
        let need = if dir > 0 {
            UP_DEBOUNCE_MS
        } else {
            DOWN_DEBOUNCE_MS
        };
        if now_ms.saturating_sub(since) >= need {
            self.level = clevel;
            self.cand = None;
            return Some(clevel);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use BacklogLevel::*;

    fn inp(q_s: u32, q_t: u32, lag_sub_s: f32, lag_tts_s: f32) -> BacklogInput {
        BacklogInput {
            q_s,
            q_t,
            lag_sub_s,
            lag_tts_s,
        }
    }

    #[test]
    fn raw_level_table() {
        let cases = [
            (inp(0, 0, 0.0, 0.0), L0),
            (inp(1, 2, 5.9, 8.0), L0),
            (inp(2, 0, 0.0, 0.0), L1),
            (inp(3, 0, 0.0, 0.0), L2),
            (inp(0, 0, 0.0, 8.1), L2),
            (inp(0, 3, 0.0, 0.0), L3),
            (inp(0, 0, 6.0, 0.0), L3),
            (inp(0, 5, 0.0, 0.0), L4),
            (inp(0, 0, 10.0, 0.0), L4),
            (inp(3, 3, 0.0, 0.0), L3),
            (inp(3, 5, 0.0, 0.0), L4),
        ];
        for (i, want) in cases {
            assert_eq!(i.raw_level(), want, "{i:?}");
        }
    }

    #[test]
    fn hysteresis_holds_level_near_threshold() {
        let mut t = BacklogTracker::new(30);
        t.observe(0, inp(2, 0, 0.0, 0.0));
        assert_eq!(t.observe(2000, inp(2, 0, 0.0, 0.0)), Some(L1));
        // q_s 在 1/2 之间抖动：保持 L1，永不降档、不发事件
        for i in 0..40u64 {
            let q = if i % 2 == 0 { 1 } else { 2 };
            assert_eq!(t.observe(3000 + i * 1000, inp(q, 0, 0.0, 0.0)), None);
        }
        assert_eq!(t.level(), L1);
        // 真正归零才降档（5s）
        assert_eq!(t.observe(50_000, inp(0, 0, 0.0, 0.0)), None);
        assert_eq!(t.observe(55_000, inp(0, 0, 0.0, 0.0)), Some(L0));
    }

    #[test]
    fn hysteresis_target_levels() {
        assert_eq!(inp(0, 2, 0.0, 0.0).target_level(L3), L3);
        assert_eq!(inp(0, 0, 4.5, 0.0).target_level(L3), L3);
        assert_eq!(inp(0, 1, 4.4, 0.0).target_level(L3), L0);
        assert_eq!(inp(0, 3, 0.0, 0.0).target_level(L4), L4);
        assert_eq!(inp(0, 2, 0.0, 0.0).target_level(L4), L3);
        assert_eq!(inp(2, 0, 0.0, 0.0).target_level(L0), L1);
    }

    #[test]
    fn descends_gradually_one_level_per_debounce() {
        let mut t = BacklogTracker::new(30);
        t.observe(0, inp(0, 5, 0.0, 0.0));
        assert_eq!(t.observe(2000, inp(0, 5, 0.0, 0.0)), Some(L4));
        // 回落到仅 L2 条件：5s 后到 L2（逐级，不跳 L0）
        let l2 = inp(3, 0, 0.0, 0.0);
        t.observe(3000, l2);
        assert_eq!(t.observe(8000, l2), Some(L2));
        assert_eq!(t.level(), L2);
    }

    #[test]
    fn levels_ordered() {
        assert!(L0 < L1 && L1 < L2 && L2 < L3 && L3 < L4 && L4 < L5);
    }

    #[test]
    fn up_needs_two_seconds() {
        let mut t = BacklogTracker::new(30);
        let hot = inp(2, 0, 0.0, 0.0);
        assert_eq!(t.observe(0, hot), None);
        assert_eq!(t.observe(1999, hot), None);
        assert_eq!(t.observe(2000, hot), Some(L1));
        assert_eq!(t.level(), L1);
    }

    #[test]
    fn blip_does_not_promote() {
        let mut t = BacklogTracker::new(30);
        assert_eq!(t.observe(0, inp(2, 0, 0.0, 0.0)), None);
        assert_eq!(t.observe(1000, inp(0, 0, 0.0, 0.0)), None);
        assert_eq!(t.observe(2500, inp(2, 0, 0.0, 0.0)), None);
        assert_eq!(t.observe(3400, inp(2, 0, 0.0, 0.0)), None);
        assert_eq!(t.observe(4500, inp(2, 0, 0.0, 0.0)), Some(L1));
    }

    #[test]
    fn up_uses_lowest_sustained_level() {
        let mut t = BacklogTracker::new(30);
        t.observe(0, inp(0, 5, 0.0, 0.0)); // L4
        t.observe(1000, inp(0, 3, 0.0, 0.0)); // L3 sustained
        assert_eq!(t.observe(2000, inp(0, 3, 0.0, 0.0)), Some(L3));
    }

    #[test]
    fn down_needs_five_seconds() {
        let mut t = BacklogTracker::new(30);
        t.observe(0, inp(3, 0, 0.0, 0.0));
        assert_eq!(t.observe(2000, inp(3, 0, 0.0, 0.0)), Some(L2));
        let calm = inp(0, 0, 0.0, 0.0);
        assert_eq!(t.observe(3000, calm), None);
        assert_eq!(t.observe(7999, calm), None);
        assert_eq!(t.observe(8000, calm), Some(L0));
    }

    #[test]
    fn l5_after_pause_and_recovery() {
        let mut t = BacklogTracker::new(30);
        let hot = inp(3, 5, 12.0, 0.0);
        let mut now = 0;
        let mut got = None;
        while now <= 31_000 {
            if let Some(l) = t.observe(now, hot) {
                got = Some(l);
                if l == L5 {
                    break;
                }
            }
            now += 500;
        }
        assert_eq!(got, Some(L5));
        assert!(now > 30_000, "L5 only after >30s, got {now}");
        // 滞后仍高：不恢复
        assert_eq!(t.observe(now + 20_000, inp(0, 0, 5.0, 0.0)), None);
        assert_eq!(t.level(), L5);
        // lag<4 持续 10s 恢复
        let base = now + 21_000;
        let calm = inp(0, 0, 1.0, 0.0);
        assert_eq!(t.observe(base, calm), None);
        assert_eq!(t.observe(base + 9_999, calm), None);
        assert_eq!(t.observe(base + 10_000, calm), Some(L4));
        // 之后需经降档防抖（5s）才到 L0，不得瞬跳
        assert_eq!(t.observe(base + 10_001, calm), None);
        assert_eq!(t.observe(base + 15_000, calm), None);
        assert_eq!(t.observe(base + 15_001, calm), Some(L0));
    }

    #[test]
    fn l5_requires_both_conditions_continuously() {
        let mut t = BacklogTracker::new(30);
        for s in 0..40u64 {
            // 交替：L2 与 L4 条件不同时成立
            let i = if s % 2 == 0 {
                inp(3, 0, 0.0, 0.0)
            } else {
                inp(0, 5, 0.0, 0.0)
            };
            t.observe(s * 1000, i);
        }
        assert_ne!(t.level(), L5);
    }

    #[test]
    fn l5_recovery_steps_through_l4_not_l0() {
        let mut t = BacklogTracker::new(0);
        let hot = inp(3, 5, 12.0, 0.0);
        t.observe(0, hot);
        assert_eq!(t.observe(1, hot), Some(L5));
        let calm = inp(0, 0, 1.0, 0.0);
        t.observe(100, calm);
        assert_eq!(t.observe(10_100, calm), Some(L4));
        assert_eq!(t.level(), L4);
    }
}
