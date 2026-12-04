//! 发言送出的前置门（WC-18 / 说话条 §8.4）：判定**按通路分**、顺序固定。
//!
//! 同一时刻只解决一个前置问题，顺序固定（前面的没解决，后面的不判定）：
//! **麦克风权限 / 设备 → 翻译服务 / 模型 → 同传箱麦克风**。
//!
//! 按通路分的含义（WC-18）：打字不需要麦克风，因此打字通路不判定麦克风；
//! 按住说话 / 一直说需要麦克风，被拒时进对应的受限态，但**不得全局拦**住打字。
//! 同传箱麦克风没装时，任何送出方式都发不出去（不提供「打字发」这类假替代）。
//!
//! 触发时机（§8.3）：单次路在第一次真要发送时判定；一直说路在第一次开启一直说、
//! 开始采集之前判定（避免说到一半被拦下丢句）。

/// 判定发生在哪条通路上。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateRoute {
    /// 按住说话 / 话筒连续路：需要麦克风。
    Press,
    /// 打字：不需要麦克风。
    Typing,
    /// 一直说连续路的开启：需要麦克风，且在开始采集之前判定。
    LiveStart,
    /// 单次路的送出（确认发送 / 自动发送 / 打字那条已成形句子的送出）。
    Send,
}

/// 前置门在这一条通路上要检查哪几项（顺序即 §8.4 的固定顺序）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateCheck {
    Mic,
    Service,
    VirtualMic,
}

/// 判定时机（§8.3）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateTrigger {
    /// 单次路：句子已成形、第一次真要发送时。
    AtSend,
    /// 一直说路：开启时、开始采集之前。
    BeforeCapture,
}

impl GateRoute {
    /// 这条通路是否依赖麦克风（打字不依赖）。
    pub const fn needs_mic(self) -> bool {
        !matches!(self, GateRoute::Typing | GateRoute::Send)
    }

    /// 这条通路要按顺序检查的项目。
    pub const fn checks(self) -> &'static [GateCheck] {
        match self {
            // 开始采集前：拿不到声音，后面的都没有意义。
            GateRoute::Press => &[GateCheck::Mic],
            // 打字提交只是“开始翻译”：麦克风被拒不拦，服务/虚拟麦留到真正送出时再判。
            GateRoute::Typing => &[],
            // 一直说开启：采集前把三道门一次判定完。
            GateRoute::LiveStart => &[GateCheck::Mic, GateCheck::Service, GateCheck::VirtualMic],
            // 单次送出：句子已成形，只判定“送不送得出去”。
            GateRoute::Send => &[GateCheck::Service, GateCheck::VirtualMic],
        }
    }

    /// 判定时机：一直说在开始采集前，其余在第一次真要发送时。
    pub const fn trigger(self) -> GateTrigger {
        match self {
            GateRoute::LiveStart => GateTrigger::BeforeCapture,
            GateRoute::Press | GateRoute::Typing | GateRoute::Send => GateTrigger::AtSend,
        }
    }
}

/// 判定所需的运行时事实（全部是后端探测结果，前端不得本地模拟）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GateFacts {
    /// 麦克风权限 + 设备可用。
    pub mic_granted: bool,
    /// 翻译服务 / 模型可用。
    pub service_ready: bool,
    /// 同传箱麦克风（虚拟麦）已安装且可写。
    pub virtual_mic_ready: bool,
}

impl GateFacts {
    fn ready(&self, check: GateCheck) -> bool {
        match check {
            GateCheck::Mic => self.mic_granted,
            GateCheck::Service => self.service_ready,
            GateCheck::VirtualMic => self.virtual_mic_ready,
        }
    }
}

/// 第一道没通过的前置门。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateBlock {
    Mic,
    Service,
    VirtualMic,
}

/// 判定结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateDecision {
    Allow,
    Block(GateBlock),
}

impl GateDecision {
    pub const fn blocked(self) -> Option<GateBlock> {
        match self {
            GateDecision::Allow => None,
            GateDecision::Block(b) => Some(b),
        }
    }
}

/// 按 §8.4 的固定顺序判定：返回第一道没通过的门（前面的优先）。
pub fn evaluate(route: GateRoute, facts: &GateFacts) -> GateDecision {
    for check in route.checks() {
        if !facts.ready(*check) {
            return GateDecision::Block(match check {
                GateCheck::Mic => GateBlock::Mic,
                GateCheck::Service => GateBlock::Service,
                GateCheck::VirtualMic => GateBlock::VirtualMic,
            });
        }
    }
    GateDecision::Allow
}

#[cfg(test)]
mod tests {
    use super::*;

    const OK: GateFacts = GateFacts {
        mic_granted: true,
        service_ready: true,
        virtual_mic_ready: true,
    };

    #[test]
    fn all_ready_allows_every_route() {
        for route in [
            GateRoute::Press,
            GateRoute::Typing,
            GateRoute::LiveStart,
            GateRoute::Send,
        ] {
            assert_eq!(evaluate(route, &OK), GateDecision::Allow);
        }
    }

    // WC-18：麦克风被拒时打字仍可用；按住说话与一直说被拦。
    #[test]
    fn mic_denied_never_blocks_typing() {
        let facts = GateFacts {
            mic_granted: false,
            ..OK
        };
        assert_eq!(evaluate(GateRoute::Typing, &facts), GateDecision::Allow);
        assert_eq!(
            evaluate(GateRoute::Press, &facts),
            GateDecision::Block(GateBlock::Mic)
        );
        assert_eq!(
            evaluate(GateRoute::LiveStart, &facts),
            GateDecision::Block(GateBlock::Mic)
        );
    }

    // 顺序固定：麦克风优先于服务/模型，服务/模型优先于同传箱麦克风。
    #[test]
    fn order_is_mic_then_service_then_virtual_mic() {
        let all_bad = GateFacts {
            mic_granted: false,
            service_ready: false,
            virtual_mic_ready: false,
        };
        assert_eq!(
            evaluate(GateRoute::LiveStart, &all_bad),
            GateDecision::Block(GateBlock::Mic),
            "三样都缺时先解决麦克风"
        );

        let service_and_vmic_bad = GateFacts {
            mic_granted: true,
            service_ready: false,
            virtual_mic_ready: false,
        };
        assert_eq!(
            evaluate(GateRoute::LiveStart, &service_and_vmic_bad),
            GateDecision::Block(GateBlock::Service),
            "服务/模型优先于虚拟麦"
        );
        assert_eq!(
            evaluate(GateRoute::Send, &service_and_vmic_bad),
            GateDecision::Block(GateBlock::Service)
        );

        let vmic_bad = GateFacts {
            virtual_mic_ready: false,
            ..OK
        };
        assert_eq!(
            evaluate(GateRoute::Send, &vmic_bad),
            GateDecision::Block(GateBlock::VirtualMic)
        );
    }

    // 虚拟麦没装：任何送出方式都发不出去（不提供「打字发」假替代）。
    // `Typing` 只是开始翻译、`Press` 只是开始录音，真正“送出”一律走 `Send` / `LiveStart`。
    #[test]
    fn missing_virtual_mic_blocks_every_send_route() {
        let facts = GateFacts {
            virtual_mic_ready: false,
            ..OK
        };
        for route in [GateRoute::LiveStart, GateRoute::Send] {
            assert_eq!(
                evaluate(route, &facts),
                GateDecision::Block(GateBlock::VirtualMic),
                "route {route:?} 应该被虚拟麦门拦住"
            );
        }
        assert_eq!(
            evaluate(GateRoute::Typing, &facts),
            GateDecision::Allow,
            "打字提交不等于送出；虚拟麦门在真正送出时（Send）再判"
        );
    }

    // §8.3 触发时机：单次路在第一次真要发送时；一直说路在开始采集前。
    #[test]
    fn live_start_checks_before_capture_single_paths_check_at_send() {
        assert_eq!(GateRoute::LiveStart.trigger(), GateTrigger::BeforeCapture);
        assert_eq!(GateRoute::Press.trigger(), GateTrigger::AtSend);
        assert_eq!(GateRoute::Typing.trigger(), GateTrigger::AtSend);
        assert_eq!(GateRoute::Send.trigger(), GateTrigger::AtSend);
    }

    #[test]
    fn checks_are_declared_in_fixed_order() {
        assert_eq!(GateRoute::Press.checks(), &[GateCheck::Mic]);
        assert_eq!(GateRoute::Typing.checks(), &[] as &[GateCheck]);
        assert_eq!(
            GateRoute::LiveStart.checks(),
            &[GateCheck::Mic, GateCheck::Service, GateCheck::VirtualMic]
        );
        assert_eq!(
            GateRoute::Send.checks(),
            &[GateCheck::Service, GateCheck::VirtualMic]
        );
    }
}
