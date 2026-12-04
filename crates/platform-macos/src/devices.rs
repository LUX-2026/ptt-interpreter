//! 设备列表 + 默认设备/采样率变化事件源（T-0033/T-0035 平台侧），实现 `AudioOutput` 的枚举与事件部分。
//!
//! - `events()`：`DeviceEvent::{Added, Removed, DefaultChanged}`，由 CoreAudio 属性监听（设备列表、默认输入/输出）
//!   触发后重读快照再 diff 得出；app 层把它喂给 `DeviceCoalescer`（300ms 防抖）→ `DeviceManager::on_batch`
//!   → `DeviceAction`，每批前用 [`MacAudioOutput::inventory`] 重读 `DeviceInventory`。
//! - `rate_events()`：默认输入/输出设备的标称采样率变化（`DeviceRateEvent`），供 `HfpMonitor::observe` 与
//!   `vmic_rate_notice` 使用；`DeviceEvent` 无采样率变体，故单独成通道（避免改动全部匹配方）。
//! - `open()`：仍为 `Unsupported`（朗读输出由 app 层经 `VmicOutput`/播放组件写入，`OutputStream` 无写端，待后续评估）。
//!
//! 监听在首次调用 `events()`/`rate_events()` 时才安装。**真机未验证**，见 README.md「已知限制」。

use crate::vmic_logic::diff_events;
use ptt_platform::device_events::DeviceInventory;
use ptt_platform::{
    AudioDevice, AudioOutput, DeviceEvent, DeviceId, OutFormat, OutputStream, PResult,
    PlatformError, EVENT_CHANNEL_CAP,
};
use std::any::Any;
use std::collections::BTreeMap;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;

/// 系统调用面（真实 = `NativeDeviceSys`，测试 = 假实现）。
pub trait DeviceSys: Send + Sync + 'static {
    fn devices(&self) -> PResult<Vec<AudioDevice>>;
    fn default_input(&self) -> PResult<Option<DeviceId>>;
    fn default_output(&self) -> PResult<Option<DeviceId>>;
    /// 切换系统默认输入（票 16）。默认不支持（测试替身按需覆写）。
    fn set_default_input(&self, _: &DeviceId) -> PResult<()> {
        Err(PlatformError::Unsupported)
    }
    fn sample_rate(&self, id: &DeviceId) -> PResult<u32>;
    /// 安装“有东西变了”的监听；返回守卫，drop 时移除监听。回调可在任意线程，须非阻塞。
    fn install_listeners(
        &self,
        notify: Arc<dyn Fn() + Send + Sync>,
    ) -> PResult<Box<dyn Any + Send>>;
    /// 设备列表变化后由 worker 调用，让后端给新设备补装采样率监听（默认空实现）。
    fn refresh_listeners(&self) {}
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Snapshot {
    pub devices: Vec<AudioDevice>,
    pub default_input: Option<DeviceId>,
    pub default_output: Option<DeviceId>,
    /// 默认输入/输出设备的标称采样率（键 = 设备 id）。
    pub rates: BTreeMap<String, u32>,
}

/// 采样率变化事件（设备 id + 新采样率）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RateChange {
    pub device: DeviceId,
    pub hz: u32,
}

/// 两次快照 → 设备事件 + 采样率变化。首次（old 为 `None`）不产生采样率变化（没有“前值”可比）。
pub fn diff_snapshots(old: &Snapshot, new: &Snapshot) -> (Vec<DeviceEvent>, Vec<RateChange>) {
    let mut ev = diff_events(&old.devices, &new.devices);
    for (o, n) in [
        (&old.default_input, &new.default_input),
        (&old.default_output, &new.default_output),
    ] {
        if o != n {
            if let Some(id) = n {
                ev.push(DeviceEvent::DefaultChanged(id.clone()));
            }
        }
    }
    let rates = new
        .rates
        .iter()
        .filter(|(id, hz)| old.rates.get(*id).is_some_and(|o| o != *hz))
        .map(|(id, hz)| RateChange {
            device: DeviceId(id.clone()),
            hz: *hz,
        })
        .collect();
    (ev, rates)
}

struct Started {
    _guard: Box<dyn Any + Send>,
}

pub struct MacAudioOutput<S: DeviceSys> {
    sys: Arc<S>,
    events: broadcast::Sender<DeviceEvent>,
    rate_events: broadcast::Sender<RateChange>,
    started: Mutex<Option<Started>>,
}

impl<S: DeviceSys> MacAudioOutput<S> {
    pub fn new(sys: S) -> Self {
        Self {
            sys: Arc::new(sys),
            events: broadcast::channel(EVENT_CHANNEL_CAP).0,
            rate_events: broadcast::channel(EVENT_CHANNEL_CAP).0,
            started: Mutex::new(None),
        }
    }

    pub fn snapshot(&self) -> PResult<Snapshot> {
        take_snapshot(&*self.sys)
    }

    /// 重读设备清单与系统默认设备（每批合并后事件之前调用，喂给 `DeviceManager::on_batch`）。
    pub fn inventory(&self) -> PResult<DeviceInventory> {
        let s = self.snapshot()?;
        Ok(DeviceInventory {
            devices: s.devices,
            default_input: s.default_input,
            default_output: s.default_output,
        })
    }

    pub fn sample_rate(&self, id: &DeviceId) -> PResult<u32> {
        self.sys.sample_rate(id)
    }

    /// 默认输入/输出设备的采样率变化事件（首次调用时安装监听）。
    pub fn rate_events(&self) -> broadcast::Receiver<RateChange> {
        let rx = self.rate_events.subscribe();
        let _ = self.start();
        rx
    }

    /// 安装监听并启动 worker（幂等；失败下次重试）。
    pub fn start(&self) -> PResult<()> {
        let mut g = self
            .started
            .lock()
            .map_err(|_| PlatformError::Os("device state poisoned".into()))?;
        if g.is_some() {
            return Ok(());
        }
        let mut last = take_snapshot(&*self.sys)?;
        let (tx, rx) = mpsc::channel::<()>();
        let tx = Mutex::new(tx); // Sender 在旧版本 Rust 上非 Sync；Mutex 包一层最稳
        let notify: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            if let Ok(t) = tx.lock() {
                let _ = t.send(());
            }
        });
        let guard = self.sys.install_listeners(notify)?;
        let (sys, ev_tx, rate_tx) = (
            self.sys.clone(),
            self.events.clone(),
            self.rate_events.clone(),
        );
        let spawned = std::thread::Builder::new()
            .name("ptt-device-events".into())
            .spawn(move || {
                // 守卫 drop → notify 被释放 → tx 关闭 → recv 报错 → 线程退出
                while rx.recv().is_ok() {
                    while rx.try_recv().is_ok() {} // 合并连发
                    sys.refresh_listeners();
                    let Ok(now) = take_snapshot(&*sys) else {
                        let _ = ev_tx.send(DeviceEvent::Snapshot); // 读不到：让订阅者自己重读
                        continue;
                    };
                    let (evs, rates) = diff_snapshots(&last, &now);
                    last = now;
                    for e in evs {
                        let _ = ev_tx.send(e);
                    }
                    for r in rates {
                        let _ = rate_tx.send(r);
                    }
                }
            });
        if spawned.is_err() {
            return Err(PlatformError::Os("spawn device event thread failed".into()));
        }
        *g = Some(Started { _guard: guard });
        Ok(())
    }
}

fn take_snapshot(sys: &dyn DeviceSys) -> PResult<Snapshot> {
    let devices = sys.devices()?;
    let default_input = sys.default_input()?;
    let default_output = sys.default_output()?;
    let mut rates = BTreeMap::new();
    for id in default_input.iter().chain(default_output.iter()) {
        if let Ok(hz) = sys.sample_rate(id) {
            rates.insert(id.0.clone(), hz);
        }
    }
    Ok(Snapshot {
        devices,
        default_input,
        default_output,
        rates,
    })
}

impl<S: DeviceSys> ptt_platform::DefaultInputControl for MacAudioOutput<S> {
    fn default_input(&self) -> PResult<Option<DeviceId>> {
        self.sys.default_input()
    }
    fn set_default_input(&self, id: &DeviceId) -> PResult<()> {
        self.sys.set_default_input(id)
    }
}

impl<S: DeviceSys> AudioOutput for MacAudioOutput<S> {
    fn list_devices(&self) -> PResult<Vec<AudioDevice>> {
        self.sys.devices()
    }
    fn open(&self, _dev: &DeviceId, _fmt: OutFormat) -> PResult<OutputStream> {
        Err(PlatformError::Unsupported)
    }
    fn events(&self) -> broadcast::Receiver<DeviceEvent> {
        let rx = self.events.subscribe();
        let _ = self.start();
        rx
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ptt_platform::Transport;
    use std::time::Duration;

    fn dev(id: &str, input: bool) -> AudioDevice {
        AudioDevice {
            id: DeviceId(id.into()),
            uid: format!("uid-{id}"),
            name: id.into(),
            is_input: input,
            is_output: !input,
            transport: Transport::BuiltIn,
        }
    }

    type Notify = Arc<dyn Fn() + Send + Sync>;

    #[derive(Default)]
    struct State {
        devices: Vec<AudioDevice>,
        din: Option<DeviceId>,
        dout: Option<DeviceId>,
        rates: BTreeMap<String, u32>,
    }
    #[derive(Clone, Default)]
    struct Fake {
        st: Arc<Mutex<State>>,
        notify: Arc<Mutex<Option<Notify>>>,
    }
    impl DeviceSys for Fake {
        fn devices(&self) -> PResult<Vec<AudioDevice>> {
            Ok(self.st.lock().unwrap().devices.clone())
        }
        fn default_input(&self) -> PResult<Option<DeviceId>> {
            Ok(self.st.lock().unwrap().din.clone())
        }
        fn default_output(&self) -> PResult<Option<DeviceId>> {
            Ok(self.st.lock().unwrap().dout.clone())
        }
        fn sample_rate(&self, id: &DeviceId) -> PResult<u32> {
            self.st
                .lock()
                .unwrap()
                .rates
                .get(&id.0)
                .copied()
                .ok_or_else(|| PlatformError::DeviceNotFound(id.0.clone()))
        }
        fn install_listeners(
            &self,
            n: Arc<dyn Fn() + Send + Sync>,
        ) -> PResult<Box<dyn Any + Send>> {
            *self.notify.lock().unwrap() = Some(n);
            Ok(Box::new(()))
        }
    }

    fn snap(devs: &[&str], din: &str, dout: &str, rate: u32) -> Snapshot {
        Snapshot {
            devices: devs.iter().map(|d| dev(d, true)).collect(),
            default_input: Some(DeviceId(din.into())),
            default_output: Some(DeviceId(dout.into())),
            rates: BTreeMap::from([(din.to_string(), rate), (dout.to_string(), rate)]),
        }
    }

    #[test]
    fn diff_reports_hotplug_default_and_rate_changes() {
        let a = snap(&["mic", "spk"], "mic", "spk", 48_000);
        let b = snap(&["mic", "spk", "bt"], "bt", "spk", 48_000);
        let (ev, rate) = diff_snapshots(&a, &b);
        assert!(ev.contains(&DeviceEvent::Added(DeviceId("bt".into()))));
        assert!(ev.contains(&DeviceEvent::DefaultChanged(DeviceId("bt".into()))));
        assert!(rate.is_empty(), "新默认设备没有前值，不算采样率变化");
        // 蓝牙切到 HFP：16k
        let c = snap(&["mic", "spk", "bt"], "bt", "spk", 16_000);
        let (ev, rate) = diff_snapshots(&b, &c);
        assert!(ev.is_empty());
        assert_eq!(rate.len(), 2);
        assert!(rate.iter().all(|r| r.hz == 16_000));
        let (ev, rate) = diff_snapshots(&c, &c);
        assert!(ev.is_empty() && rate.is_empty());
    }

    #[test]
    fn inventory_and_listing_come_from_system() {
        let f = Fake::default();
        {
            let mut s = f.st.lock().unwrap();
            s.devices = vec![dev("mic", true), dev("spk", false)];
            s.din = Some(DeviceId("mic".into()));
            s.dout = Some(DeviceId("spk".into()));
            s.rates.insert("mic".into(), 48_000);
            s.rates.insert("spk".into(), 44_100);
        }
        let o = MacAudioOutput::new(f);
        let inv = o.inventory().unwrap();
        assert_eq!(inv.devices.len(), 2);
        assert_eq!(inv.default_output, Some(DeviceId("spk".into())));
        assert_eq!(o.list_devices().unwrap().len(), 2);
        assert_eq!(o.sample_rate(&DeviceId("spk".into())), Ok(44_100));
        assert_eq!(
            o.open(
                &DeviceId("spk".into()),
                OutFormat {
                    sample_rate: 24_000,
                    channels: 1
                }
            )
            .unwrap_err(),
            PlatformError::Unsupported
        );
    }

    #[test]
    fn listener_notification_produces_events_once_started_lazily() {
        let f = Fake::default();
        {
            let mut s = f.st.lock().unwrap();
            s.devices = vec![dev("mic", true), dev("spk", false)];
            s.din = Some(DeviceId("mic".into()));
            s.dout = Some(DeviceId("spk".into()));
            s.rates.insert("mic".into(), 48_000);
            s.rates.insert("spk".into(), 48_000);
        }
        let o = MacAudioOutput::new(f.clone());
        assert!(f.notify.lock().unwrap().is_none(), "构造不得装监听");
        let mut ev = o.events();
        let mut rates = o.rate_events();
        let notify = f.notify.lock().unwrap().clone().unwrap();
        {
            let mut s = f.st.lock().unwrap();
            s.devices.push(dev("bt", true));
            s.din = Some(DeviceId("bt".into()));
            s.rates.insert("bt".into(), 16_000);
        }
        notify();
        std::thread::sleep(Duration::from_millis(150));
        let mut got = Vec::new();
        while let Ok(e) = ev.try_recv() {
            got.push(e);
        }
        assert!(
            got.contains(&DeviceEvent::Added(DeviceId("bt".into()))),
            "{got:?}"
        );
        assert!(
            got.contains(&DeviceEvent::DefaultChanged(DeviceId("bt".into()))),
            "{got:?}"
        );
        // 采样率：spk 不变，bt 为新默认（无前值）→ 无变化事件
        assert!(rates.try_recv().is_err());
        // 蓝牙 HFP：bt 16k → 8k
        f.st.lock().unwrap().rates.insert("bt".into(), 8_000);
        notify();
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(
            rates.try_recv().unwrap(),
            RateChange {
                device: DeviceId("bt".into()),
                hz: 8_000
            }
        );
    }

    /// 真机：枚举设备并读取默认设备与采样率（只读）。
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "真机未验证：读取真实 CoreAudio 设备"]
    fn native_inventory_reads_real_devices() {
        let o = crate::native_audio_output();
        let inv = o.inventory().unwrap();
        assert!(!inv.devices.is_empty());
        if let Some(d) = inv.default_output.as_ref() {
            assert!(o.sample_rate(d).unwrap() >= 8_000);
        }
    }
}
