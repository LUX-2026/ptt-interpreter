//! `PowerSys` 的 macOS 真实实现（NSWorkspace / NSProcessInfo / SCNetworkReachability）。
//! 只保证编译 + `#[ignore]` 真机测试；真机验收见 README.md「已知限制」。
#![allow(unsafe_code)]

use crate::power::{network_from_flags, thermal_from_raw, PowerSys};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2_app_kit::{
    NSWorkspace, NSWorkspaceDidWakeNotification, NSWorkspaceWillSleepNotification,
};
use objc2_foundation::{
    ns_string, NSActivityOptions, NSNotification, NSNotificationCenter, NSNotificationName,
    NSObjectProtocol, NSProcessInfo, NSProcessInfoThermalStateDidChangeNotification,
};
use objc2_system_configuration::{SCNetworkReachability, SCNetworkReachabilityFlags};
use ptt_platform::{NetworkPath, PResult, PlatformError, PowerAssertion, PowerEvent, ThermalState};
use std::any::Any;
use std::ptr::NonNull;
use std::sync::Arc;

pub struct NativePowerSys;

/// `beginActivity` 返回的活动令牌；drop 时 `endActivity`。令牌是线程安全的不透明对象。
struct ActivityGuard(Retained<ProtocolObject<dyn NSObjectProtocol>>);
unsafe impl Send for ActivityGuard {}
impl PowerAssertion for ActivityGuard {}
impl Drop for ActivityGuard {
    fn drop(&mut self) {
        unsafe { NSProcessInfo::processInfo().endActivity(&self.0) };
    }
}

/// 观察者令牌集合；drop 时从各自的通知中心移除。
type Token = (
    Retained<NSNotificationCenter>,
    Retained<ProtocolObject<dyn NSObjectProtocol>>,
);

struct Observers {
    items: Vec<Token>,
}
unsafe impl Send for Observers {}
impl Drop for Observers {
    fn drop(&mut self) {
        for (center, token) in self.items.drain(..) {
            let obj: &AnyObject = token.as_ref();
            unsafe { center.removeObserver(obj) };
        }
    }
}

fn observe(
    center: &Retained<NSNotificationCenter>,
    name: &NSNotificationName,
    f: impl Fn() + 'static,
) -> Token {
    let block = RcBlock::new(move |_n: NonNull<NSNotification>| f());
    // queue=None：块在发通知的线程上同步执行（NSWorkspace 通知在主线程），块内只做 channel send，不阻塞。
    let token = unsafe {
        center.addObserverForName_object_queue_usingBlock(Some(name), None, None, &block)
    };
    (center.clone(), token)
}

impl PowerSys for NativePowerSys {
    fn thermal(&self) -> PResult<ThermalState> {
        Ok(thermal_from_raw(
            NSProcessInfo::processInfo().thermalState().0 as i64,
        ))
    }

    fn network(&self) -> PResult<NetworkPath> {
        // 0.0.0.0 的可达性 = “系统是否有可用的默认路由”。SCNetworkReachability 已被 Apple 标记弃用
        // （推荐 Network.framework），但仍可用且有 objc2 绑定；NWPathMonitor 暂无成熟绑定（future-topics）。
        let mut addr: libc::sockaddr_in = unsafe { std::mem::zeroed() };
        addr.sin_len = std::mem::size_of::<libc::sockaddr_in>() as u8;
        addr.sin_family = libc::AF_INET as u8;
        #[allow(deprecated)]
        let target =
            unsafe { SCNetworkReachability::with_address(None, NonNull::from(&mut addr).cast()) }
                .ok_or_else(|| PlatformError::Os("create reachability failed".into()))?;
        let mut flags = SCNetworkReachabilityFlags(0);
        #[allow(deprecated)]
        let ok = unsafe { target.flags(NonNull::from(&mut flags)) };
        if !ok {
            return Err(PlatformError::Os("get reachability flags failed".into()));
        }
        Ok(network_from_flags(
            flags.contains(SCNetworkReachabilityFlags::Reachable),
            flags.contains(SCNetworkReachabilityFlags::ConnectionRequired),
            flags.contains(SCNetworkReachabilityFlags::IsWWAN),
        ))
    }

    fn begin_assertion(&self) -> PResult<Box<dyn PowerAssertion>> {
        let token = NSProcessInfo::processInfo().beginActivityWithOptions_reason(
            NSActivityOptions::UserInitiated | NSActivityOptions::IdleSystemSleepDisabled,
            ns_string!("同传箱：会议进行中，防止系统空闲休眠"),
        );
        Ok(Box::new(ActivityGuard(token)))
    }

    fn install_observers(
        &self,
        emit: Arc<dyn Fn(PowerEvent) + Send + Sync>,
    ) -> PResult<Box<dyn Any + Send>> {
        let ws = NSWorkspace::sharedWorkspace().notificationCenter();
        let default = NSNotificationCenter::defaultCenter();
        let mut items = Vec::new();
        let e = emit.clone();
        items.push(observe(
            &ws,
            unsafe { NSWorkspaceWillSleepNotification },
            move || e(PowerEvent::Sleep),
        ));
        let e = emit.clone();
        items.push(observe(
            &ws,
            unsafe { NSWorkspaceDidWakeNotification },
            move || e(PowerEvent::Wake),
        ));
        let e = emit;
        items.push(observe(
            &default,
            unsafe { NSProcessInfoThermalStateDidChangeNotification },
            move || {
                let raw = NSProcessInfo::processInfo().thermalState().0 as i64;
                e(PowerEvent::ThermalChanged(thermal_from_raw(raw)))
            },
        ));
        Ok(Box::new(Observers { items }))
    }
}
