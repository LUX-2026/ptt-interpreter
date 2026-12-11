//! 运行总闸的纯决策（票 10；`spec/state-machine/01-states-chains.md`「运行总闸」）。
//!
//! `run.enabled` 是所有链路上游的唯一总闸：关着时 speak/listen 两条链路都**不启动**，
//! 不是“先启动再丢弃”。本模块只放不依赖 IO、Tauri 与平台的判定与状态记忆，
//! 由 `SessionCore` / 发言 actor / 前端派生层共用同一口径。
//!
//! 口径：
//! - 运行关 → 两条链路都不启动；
//! - 运行开但消费者全关 → 不采集（U-18）；
//! - 关运行不修改消费者意愿值，重开按关前组合恢复（U-13）；
//! - 运行关着按说话热键：默认不自动开运行、只提示（U-36 / WC-16）；
//!   `hotkeys.auto_open_run=true` 是用户显式打开的唯一例外。

/// 说话热键在运行关着时的处置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyRunGate {
    /// 运行开着：按正常路径执行。
    Proceed,
    /// 用户显式打开「热键自动开运行」：先置 `run.enabled=true` 再执行本次触发。
    EnableThenProceed,
    /// 默认路径：不自动开运行、不执行本次触发，就地提示「运行已关闭 · ⌃⌥R 开始」。
    Refuse,
}

/// 说话热键遇到运行关时的唯一判定（U-36 / WC-16；旧 U-14 已废止）。
pub fn hotkey_run_gate(run_enabled: bool, auto_open_run: bool) -> HotkeyRunGate {
    match (run_enabled, auto_open_run) {
        (true, _) => HotkeyRunGate::Proceed,
        (false, true) => HotkeyRunGate::EnableThenProceed,
        (false, false) => HotkeyRunGate::Refuse,
    }
}

/// 听侧消费者（翻译字幕 / 听译文 / 记录 / 及时总结）。顺序即「在听」原因行的固定顺序。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Consumers {
    /// `listen.enabled`：翻译字幕的手动意愿（intent，默认关，UX-8）。
    pub listen: bool,
    /// `listen.voice`：听译文（默认关）。
    pub listen_voice: bool,
    pub record: bool,
    pub minutes: bool,
}

/// 翻译字幕依赖：听译文 / 及时总结任一在跑就强制打开翻译字幕（反向不成立）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SubtitleDeps {
    pub voice: bool,
    pub minutes: bool,
}

impl SubtitleDeps {
    pub fn any(self) -> bool {
        self.voice || self.minutes
    }
}

/// 翻译字幕的真值：用户手动意愿 ∨ 听译文 ∨ 及时总结（2026-11-25「说话并入字幕」）。
pub fn subtitle_effective(intent: bool, voice: bool, minutes: bool) -> bool {
    intent || voice || minutes
}

/// 用户点「翻译字幕」开关的处置（纯决策）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubtitleToggle {
    /// 直接写入新的手动意愿（依赖全关，或用户要打开）。
    SetIntent(bool),
    /// 依赖（听译文 / 及时总结）仍在跑：不直接关，先就地提示「要一起关吗」。
    NeedsCascade(SubtitleDeps),
}

/// 点「翻译字幕」：关而依赖在跑 → 先给「一起关」；其余直接更新意愿。
///
/// 「强制打开期间用户手动改翻译字幕视为更新意图」：依赖在跑时开关显示为开，用户再点（要关）
/// 走 `NeedsCascade`；确认一起关后意愿写 false、依赖写 false，依赖全关后按最新意愿回落。
pub fn toggle_subtitle_intent(
    _current_intent: bool,
    requested_on: bool,
    deps: SubtitleDeps,
) -> SubtitleToggle {
    if requested_on {
        SubtitleToggle::SetIntent(true)
    } else if deps.any() {
        SubtitleToggle::NeedsCascade(deps)
    } else {
        SubtitleToggle::SetIntent(false)
    }
}

impl Consumers {
    /// 翻译字幕的实际取值（手动意愿被依赖强制打开）。
    pub fn subtitle_effective(self) -> bool {
        subtitle_effective(self.listen, self.listen_voice, self.minutes)
    }

    /// 消费者并集是否非空。
    pub fn any(self) -> bool {
        self.subtitle_effective() || self.record
    }
}

/// 链路是否允许启动：运行闸是唯一条件（`run.enabled=false` 时不启动，不是启动后丢弃）。
pub fn chain_may_start(run_enabled: bool) -> bool {
    run_enabled
}

/// 是否实际采集：运行开 ∧ 消费者并集非空（U-18）。
pub fn capture_allowed(run_enabled: bool, consumers: Consumers) -> bool {
    run_enabled && consumers.any()
}

/// 引导期采集闸：引导完成（`onboarding.done`）或本次引导流程已走完才放行（WA-13）。
/// `done-degraded` 不写完成标记，但本次流程走完同样放行；重启后回到只看完成标记。
pub fn onboarding_capture_gate(onboarding_done: bool, flow_finished: bool) -> bool {
    onboarding_done || flow_finished
}

/// 采集闸的完整口径：引导期放行 ∧ 运行开 ∧ 消费者并集非空。
pub fn capture_allowed_gated(
    run_enabled: bool,
    consumers: Consumers,
    onboarding_released: bool,
) -> bool {
    onboarding_released && capture_allowed(run_enabled, consumers)
}

/// 运行开关 + 关前消费者组合的记忆（U-13）。
///
/// 关运行时只记下当时的组合、不修改调用方持有的意愿值；重开时返回关前组合。
/// 「一直说」不属于本结构：重开运行后一直说保持关闭（WD-13）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunSwitch {
    enabled: bool,
    consumers: Consumers,
    saved: Option<Consumers>,
}

impl Default for RunSwitch {
    fn default() -> Self {
        Self::new(true, Consumers::default())
    }
}

impl RunSwitch {
    pub fn new(enabled: bool, consumers: Consumers) -> Self {
        Self {
            enabled,
            consumers,
            saved: None,
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn consumers(&self) -> Consumers {
        self.consumers
    }

    /// 消费者意愿值变化（用户开关）。不影响运行闸，也不覆盖关运行前的记忆。
    pub fn set_consumers(&mut self, consumers: Consumers) {
        self.consumers = consumers;
    }

    /// 切换运行。关时记下关前组合，开时恢复；返回恢复后的消费者组合。
    pub fn set_enabled(&mut self, enabled: bool) -> Consumers {
        if self.enabled == enabled {
            return self.consumers;
        }
        if enabled {
            if let Some(saved) = self.saved.take() {
                self.consumers = saved;
            }
        } else {
            self.saved = Some(self.consumers);
        }
        self.enabled = enabled;
        self.consumers
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_on() -> Consumers {
        Consumers {
            listen: true,
            listen_voice: true,
            record: true,
            minutes: true,
        }
    }

    #[test]
    fn subtitle_is_forced_on_by_voice_or_minutes_and_falls_back_to_intent() {
        // 依赖任一在跑 → 翻译字幕真值开，即使手动意愿关。
        assert!(subtitle_effective(false, true, false));
        assert!(subtitle_effective(false, false, true));
        assert!(subtitle_effective(true, false, false));
        assert!(!subtitle_effective(false, false, false));
        // Consumers 的并集：仅翻译字幕意愿、听译文、总结都会拉起采集。
        for c in [
            Consumers {
                listen: true,
                ..Consumers::default()
            },
            Consumers {
                listen_voice: true,
                ..Consumers::default()
            },
            Consumers {
                minutes: true,
                ..Consumers::default()
            },
            Consumers {
                record: true,
                ..Consumers::default()
            },
        ] {
            assert!(c.any(), "{c:?}");
        }
        assert!(!Consumers::default().any());
    }

    #[test]
    fn turning_subtitle_off_with_dependencies_requires_cascade_first() {
        let deps = SubtitleDeps {
            voice: true,
            minutes: false,
        };
        assert_eq!(
            toggle_subtitle_intent(true, false, deps),
            SubtitleToggle::NeedsCascade(deps),
            "听译文还开着：先给「一起关」，不直接关"
        );
        assert_eq!(
            toggle_subtitle_intent(
                false,
                false,
                SubtitleDeps {
                    voice: true,
                    minutes: true
                }
            ),
            SubtitleToggle::NeedsCascade(SubtitleDeps {
                voice: true,
                minutes: true
            })
        );
        // 依赖全关：直接改意愿，真值随意愿。
        assert_eq!(
            toggle_subtitle_intent(true, false, SubtitleDeps::default()),
            SubtitleToggle::SetIntent(false)
        );
        // 强制打开期间用户再点「开」= 更新为手动意愿开。
        assert_eq!(
            toggle_subtitle_intent(false, true, deps),
            SubtitleToggle::SetIntent(true)
        );
        // 一起关后（三个开关都关）真值回到关。
        assert!(!subtitle_effective(false, false, false));
    }

    #[test]
    fn run_off_stops_both_chains() {
        assert!(!chain_may_start(false));
        assert!(chain_may_start(true));
        assert!(
            !capture_allowed(false, all_on()),
            "运行关：消费者全开也不采集"
        );
    }

    #[test]
    fn run_reenable_restores_consumer_combination() {
        let mut s = RunSwitch::new(true, all_on());
        let before = s.consumers();
        s.set_enabled(false);
        assert_eq!(s.consumers(), before, "关运行不修改消费者意愿值");
        // 关着时把设备组之类改掉不影响消费者记忆。
        s.set_enabled(true);
        assert_eq!(s.consumers(), before, "重开按关前组合恢复");
        assert!(s.enabled());
    }

    #[test]
    fn all_consumers_off_means_no_capture() {
        assert!(chain_may_start(true), "运行开：链路允许启动");
        assert!(
            !capture_allowed(true, Consumers::default()),
            "运行开但消费者全关：不采集（U-18）"
        );
    }

    #[test]
    fn onboarding_gate_blocks_capture_after_authorization_until_flow_finishes() {
        // 第 2 步刚授权完（系统声音/麦克风都 granted），但引导还没走完 → 不采集。
        let authorized_but_onboarding = onboarding_capture_gate(false, false);
        assert!(!authorized_but_onboarding);
        assert!(!capture_allowed_gated(
            true,
            all_on(),
            authorized_but_onboarding
        ));
        // 走完本次流程：即使 done 未写（done-degraded）也放行采集。
        assert!(onboarding_capture_gate(false, true));
        assert!(capture_allowed_gated(
            true,
            all_on(),
            onboarding_capture_gate(false, true)
        ));
        // 已写 onboarding.done 同样放行。
        assert!(capture_allowed_gated(
            true,
            all_on(),
            onboarding_capture_gate(true, false)
        ));
        // 引导期闸放行后，运行关/消费者全关仍不采集。
        assert!(!capture_allowed_gated(
            false,
            all_on(),
            onboarding_capture_gate(true, false)
        ));
        assert!(!capture_allowed_gated(
            true,
            Consumers::default(),
            onboarding_capture_gate(true, false)
        ));
    }

    #[test]
    fn hotkey_run_off_does_not_auto_open_by_default() {
        assert_eq!(hotkey_run_gate(true, false), HotkeyRunGate::Proceed);
        assert_eq!(
            hotkey_run_gate(false, false),
            HotkeyRunGate::Refuse,
            "默认：热键不自动开运行"
        );
        assert_eq!(
            hotkey_run_gate(false, true),
            HotkeyRunGate::EnableThenProceed,
            "只有显式打开设置项才自动开运行"
        );
    }
}
