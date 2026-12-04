//! BlackHole 是否被会议软件读取（T-0032 ⑧）。
//!
//! 数据来源：platform trait `VirtualMicProvider::virtual_mic_in_use()`（macOS 上是
//! `kAudioDevicePropertyDeviceIsRunningSomewhere`，**未真机验证**）。该属性只回答“设备上有没有任何 IO 在运行”：
//! - 它**不能**指出是哪个进程；会议软件、录音软件甚至本进程自己的输出流都会让它为真；
//! - 所以界面只允许说“在被读”（有软件在用），**不得**说“会议软件已选择/已连接”；
//! - 本进程自己的输出流打开时，结果无法归因，**不下任何结论**（`own_stream_open`）。
//!
//! 只在状态变化时给出一次提示（边沿触发），“暂时没人读”要持续 `NOT_READ_GRACE_MS` 才提示，避免刚入会时误报。

/// 一次探测的结果（由 app 层把 platform 的 `PResult<bool>` 映射进来）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VmicProbe {
    InUse,
    NotInUse,
    /// 平台未实现（`Unsupported`）：不知道，不提示。
    Unsupported,
    /// 探测出错：不知道，不提示。
    Failed,
}

/// 给界面的提示。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VmicHint {
    /// 有软件在读虚拟麦克风（只说“在被读”）。
    Reading,
    /// 持续一段时间没有软件在读：提醒到会议软件里选虚拟麦克风。
    NotReadYet,
}

impl VmicHint {
    /// 文案键（`zh-CN.json` 的 `vmic.*`）。
    pub const fn text_key(self) -> &'static str {
        match self {
            Self::Reading => "vmic.reading",
            Self::NotReadYet => "vmic.not_read_yet",
        }
    }
}

/// “暂时没人读”要持续多久才提示（ms，自拟初值）。
pub const NOT_READ_GRACE_MS: u64 = 10_000;

#[derive(Debug, Clone, Default)]
pub struct VmicWatcher {
    not_reading_since: Option<u64>,
    last: Option<VmicHint>,
}

impl VmicWatcher {
    pub fn new() -> Self {
        Self::default()
    }

    /// 当前已向界面宣告的状态。
    pub fn current(&self) -> Option<VmicHint> {
        self.last
    }

    /// 喂一次探测。只在提示**变化**时返回 `Some`。
    /// `own_stream_open`：本进程此刻是否持有该设备的输出流（是则本次结果无法归因，忽略）。
    pub fn observe(
        &mut self,
        now_ms: u64,
        probe: VmicProbe,
        own_stream_open: bool,
    ) -> Option<VmicHint> {
        if own_stream_open {
            self.not_reading_since = None;
            return None;
        }
        match probe {
            VmicProbe::InUse => {
                self.not_reading_since = None;
                self.change(VmicHint::Reading)
            }
            VmicProbe::NotInUse => {
                let since = *self.not_reading_since.get_or_insert(now_ms);
                if now_ms.saturating_sub(since) >= NOT_READ_GRACE_MS {
                    self.change(VmicHint::NotReadYet)
                } else {
                    None
                }
            }
            VmicProbe::Unsupported | VmicProbe::Failed => {
                self.not_reading_since = None;
                None
            }
        }
    }

    fn change(&mut self, h: VmicHint) -> Option<VmicHint> {
        if self.last == Some(h) {
            None
        } else {
            self.last = Some(h);
            Some(h)
        }
    }

    /// 会话结束重置。
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}
