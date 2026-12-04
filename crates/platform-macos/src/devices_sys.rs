//! `DeviceSys` 的 CoreAudio 真实实现：设备枚举（复用 `MacDeviceTable`）、默认设备、标称采样率与属性监听。
//! **真机未验证**，见 README.md「已知限制」。
#![allow(unsafe_code)]

use crate::coreaudio::{addr, get_prop, os_err, system_object};
use crate::coreaudio_vmic::MacDeviceTable;
use crate::devices::DeviceSys;
use crate::vmic::DeviceTable;
use objc2_core_audio::*;
use ptt_platform::{AudioDevice, DeviceId, PResult, PlatformError};
use std::any::Any;
use std::collections::HashSet;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub struct NativeDeviceSys {
    /// 已装采样率监听的设备 → 监听上下文（与系统监听同生命周期）。
    rate_watch: Arc<Mutex<Option<Arc<Context>>>>,
}

impl NativeDeviceSys {
    pub fn new() -> Self {
        Self {
            rate_watch: Arc::new(Mutex::new(None)),
        }
    }
}
impl Default for NativeDeviceSys {
    fn default() -> Self {
        Self::new()
    }
}

/// 监听回调的上下文：通知闭包 + 已装采样率监听的设备集合。
struct Context {
    notify: Arc<dyn Fn() + Send + Sync>,
    rate_devices: Mutex<HashSet<AudioObjectID>>,
    /// 守卫已开始摘除监听：此后到达（或因摘除失败而残留的）回调一律不再通知（评审 P2 #12）。
    closed: AtomicBool,
}

/// 摘除监听的返回码是否算“已摘除”。设备对象已不存在（拔出）时系统返回 BadObject/BadDevice：
/// 该设备上的监听随对象一起消失，不应被当成失败（否则上下文被永久泄漏，且不再有机会释放）。
fn removal_done(st: i32, per_device: bool) -> bool {
    st == 0
        || (per_device
            && (st == kAudioHardwareBadObjectError || st == kAudioHardwareBadDeviceError))
}

unsafe extern "C-unwind" fn on_change(
    _obj: AudioObjectID,
    _n: u32,
    _addrs: NonNull<AudioObjectPropertyAddress>,
    client: *mut c_void,
) -> i32 {
    // 回调在 CoreAudio 内部线程：只做非阻塞通知，且不让 panic 穿出 FFI。
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let ctx = &*(client as *const Context);
        if !ctx.closed.load(Ordering::SeqCst) {
            (ctx.notify)();
        }
    }));
    0
}

fn rate_addr() -> AudioObjectPropertyAddress {
    addr(kAudioDevicePropertyNominalSampleRate)
}

fn global_addrs() -> [AudioObjectPropertyAddress; 3] {
    [
        addr(kAudioHardwarePropertyDevices),
        addr(kAudioHardwarePropertyDefaultInputDevice),
        addr(kAudioHardwarePropertyDefaultOutputDevice),
    ]
}

fn default_dev(selector: u32) -> PResult<Option<DeviceId>> {
    let mut dev: AudioObjectID = kAudioObjectUnknown;
    let st = unsafe { get_prop(system_object(), selector, None, &mut dev) };
    if st != 0 {
        return Err(os_err("get default device", st));
    }
    Ok((dev != kAudioObjectUnknown).then(|| DeviceId(dev.to_string())))
}

/// 监听守卫：drop 时移除全部监听，随后释放上下文。
struct Guard {
    ctx: *const Context,
    owner: Arc<Mutex<Option<Arc<Context>>>>,
}
unsafe impl Send for Guard {}
impl Drop for Guard {
    fn drop(&mut self) {
        unsafe {
            let ctx = &*self.ctx;
            let client = self.ctx as *mut c_void;
            // 先置“已关闭”：之后的回调（含摘除失败而残留的监听）不再通知；
            // 任何一项摘除失败都继续摘其余项（不提前返回）。
            ctx.closed.store(true, Ordering::SeqCst);
            let mut all_removed = true;
            for a in global_addrs() {
                let st = AudioObjectRemovePropertyListener(
                    system_object(),
                    NonNull::from(&a),
                    Some(on_change),
                    client,
                );
                all_removed &= removal_done(st, false);
            }
            if let Ok(set) = ctx.rate_devices.lock() {
                for dev in set.iter() {
                    let a = rate_addr();
                    let st = AudioObjectRemovePropertyListener(
                        *dev,
                        NonNull::from(&a),
                        Some(on_change),
                        client,
                    );
                    all_removed &= removal_done(st, true);
                }
            }
            if all_removed {
                if let Ok(mut o) = self.owner.lock() {
                    *o = None;
                }
                drop(Arc::from_raw(self.ctx)); // 释放安装时 into_raw 的那一份
            }
            // 有一个没移除成功：宁可泄漏上下文也不让回调访问已释放内存
        }
    }
}

impl NativeDeviceSys {
    /// 给当前默认输入/输出设备补装采样率监听（已装的跳过）。
    fn sync_rate_listeners(&self) {
        let Ok(owner) = self.rate_watch.lock() else {
            return;
        };
        let Some(ctx) = owner.as_ref() else { return };
        let client = Arc::as_ptr(ctx) as *mut c_void;
        let wanted: Vec<AudioObjectID> = [
            kAudioHardwarePropertyDefaultInputDevice,
            kAudioHardwarePropertyDefaultOutputDevice,
        ]
        .into_iter()
        .filter_map(|s| default_dev(s).ok().flatten())
        .filter_map(|d| d.0.parse().ok())
        .collect();
        let Ok(mut set) = ctx.rate_devices.lock() else {
            return;
        };
        for dev in wanted {
            if set.contains(&dev) {
                continue;
            }
            let a = rate_addr();
            let st = unsafe {
                AudioObjectAddPropertyListener(dev, NonNull::from(&a), Some(on_change), client)
            };
            if st == 0 {
                set.insert(dev);
            }
        }
    }
}

impl DeviceSys for NativeDeviceSys {
    fn devices(&self) -> PResult<Vec<AudioDevice>> {
        MacDeviceTable.devices()
    }
    fn default_input(&self) -> PResult<Option<DeviceId>> {
        default_dev(kAudioHardwarePropertyDefaultInputDevice)
    }
    fn default_output(&self) -> PResult<Option<DeviceId>> {
        default_dev(kAudioHardwarePropertyDefaultOutputDevice)
    }
    /// 票 16：把系统默认输入切到指定设备。CoreAudio 无专属权限，失败按 OS 错误如实返回。
    fn set_default_input(&self, id: &DeviceId) -> PResult<()> {
        let dev: AudioObjectID =
            id.0.parse()
                .map_err(|_| PlatformError::DeviceNotFound(id.0.clone()))?;
        let st = unsafe {
            crate::coreaudio::set_prop(
                system_object(),
                kAudioHardwarePropertyDefaultInputDevice,
                None,
                &dev,
            )
        };
        if st != 0 {
            return Err(os_err("set default input device", st));
        }
        Ok(())
    }
    fn sample_rate(&self, id: &DeviceId) -> PResult<u32> {
        let dev: AudioObjectID =
            id.0.parse()
                .map_err(|_| PlatformError::DeviceNotFound(id.0.clone()))?;
        let mut hz = 0f64;
        let st = unsafe { get_prop(dev, kAudioDevicePropertyNominalSampleRate, None, &mut hz) };
        if st != 0 {
            return Err(os_err("get nominal sample rate", st));
        }
        Ok(hz.round() as u32)
    }

    fn install_listeners(
        &self,
        notify: Arc<dyn Fn() + Send + Sync>,
    ) -> PResult<Box<dyn Any + Send>> {
        let ctx = Arc::new(Context {
            notify,
            rate_devices: Mutex::new(HashSet::new()),
            closed: AtomicBool::new(false),
        });
        let raw = Arc::into_raw(ctx.clone()); // 守卫持有这一份；`rate_watch` 另持一份用于补装
        let client = raw as *mut c_void;
        let mut added: Vec<AudioObjectPropertyAddress> = Vec::new();
        for a in global_addrs() {
            let st = unsafe {
                AudioObjectAddPropertyListener(
                    system_object(),
                    NonNull::from(&a),
                    Some(on_change),
                    client,
                )
            };
            if st != 0 {
                for done in &added {
                    unsafe {
                        AudioObjectRemovePropertyListener(
                            system_object(),
                            NonNull::from(done),
                            Some(on_change),
                            client,
                        );
                    }
                }
                drop(unsafe { Arc::from_raw(raw) });
                return Err(os_err("add device listener", st));
            }
            added.push(a);
        }
        if let Ok(mut o) = self.rate_watch.lock() {
            *o = Some(ctx);
        }
        self.sync_rate_listeners();
        Ok(Box::new(Guard {
            ctx: raw,
            owner: self.rate_watch.clone(),
        }))
    }

    fn refresh_listeners(&self) {
        self.sync_rate_listeners();
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn unplugged_device_removal_counts_as_done_but_global_failures_do_not() {
        assert!(removal_done(0, false) && removal_done(0, true));
        assert!(removal_done(kAudioHardwareBadObjectError, true));
        assert!(removal_done(kAudioHardwareBadDeviceError, true));
        // 系统对象上的失败不能当作“设备已拔出”
        assert!(!removal_done(kAudioHardwareBadObjectError, false));
        assert!(!removal_done(1, true));
    }

    #[test]
    fn closed_context_swallows_callbacks() {
        let hits = Arc::new(AtomicUsize::new(0));
        let h = Arc::clone(&hits);
        let ctx = Context {
            notify: Arc::new(move || {
                h.fetch_add(1, Ordering::SeqCst);
            }),
            rate_devices: Mutex::new(HashSet::new()),
            closed: AtomicBool::new(false),
        };
        let a = rate_addr();
        let call = |ctx: &Context| unsafe {
            on_change(
                0,
                1,
                NonNull::from(&a).cast(),
                ctx as *const Context as *mut c_void,
            )
        };
        assert_eq!(call(&ctx), 0);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        ctx.closed.store(true, Ordering::SeqCst);
        assert_eq!(call(&ctx), 0);
        assert_eq!(hits.load(Ordering::SeqCst), 1, "关闭后不再通知");
    }
}
