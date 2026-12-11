//! 设备切换与降质恢复的纯逻辑层（T-0033，spec/platform-abstraction「设备标识」、state-machine「设备热插拔」、
//! research ux-reliability R-01/02/03/29）。
//!
//! 全部时间由调用方以毫秒数注入（`now: Ms`），无系统 API、无睡眠/定时器，可用假时钟测试。
//! 输出只含设备 ID、错误码与枚举原因，**不含音频与文本**。platform 不依赖 core，
//! 故产出本层自有的 [`DeviceAction`]，由 app 层一对一转成 core 事件/横幅。
//!
//! 组成：
//! 1. [`DeviceCoalescer`]：300ms 防抖，把一次插拔的 3–5 个事件合并为一个 [`DeviceBatch`]；
//! 2. [`DeviceManager`]：按 UID 固定/跟随系统、内置麦优先、PTT 中途切换保护、朗读输出非耳机提示、BlackHole 异常；
//! 3. [`HfpMonitor`]：蓝牙 HFP 降质检测与恢复滞回；
//! 4. [`RebuildBackoff`]/[`FrameWatchdog`]：借 hyprnote recovery.rs 的 5s 无帧/1-2-4s 退避/30s 健康清零。

use crate::notice::*;
use crate::{AudioDevice, DeviceEvent, DeviceId, Transport};
use std::collections::{HashMap, HashSet};

/// 单调毫秒时钟刻度（由调用方注入）。
pub type Ms = u64;

// ───────── ① 事件抖动合并 ─────────

#[derive(Debug, Clone, Copy)]
pub struct CoalesceConfig {
    /// 安静多久后才吐出一批（research R-02：300ms）。
    pub quiet_ms: Ms,
    /// 持续有事件时，自首个事件起最长等待（防饿死）。
    pub max_wait_ms: Ms,
}
impl Default for CoalesceConfig {
    fn default() -> Self {
        Self {
            quiet_ms: 300,
            max_wait_ms: 1_500,
        }
    }
}

/// 合并后的净变化。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceBatch {
    /// 净新增（窗口内“先加后拔”的抖动已抵消）。
    pub added: Vec<DeviceId>,
    /// 净移除。
    pub removed: Vec<DeviceId>,
    /// 窗口内“先拔后加”：设备闪断，其上的流需要重建。
    pub reappeared: Vec<DeviceId>,
    /// 默认设备变化，只保留最后一个。
    pub default_changed: Option<DeviceId>,
    /// 出现过通道溢出合并出的快照事件：调用方必须重读设备清单。
    pub snapshot: bool,
}
impl DeviceBatch {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty()
            && self.removed.is_empty()
            && self.reappeared.is_empty()
            && self.default_changed.is_none()
            && !self.snapshot
    }
}

#[derive(Debug, Default)]
pub struct DeviceCoalescer {
    cfg: CoalesceConfig,
    pending: Vec<DeviceEvent>,
    first_at: Option<Ms>,
    last_at: Ms,
}

impl DeviceCoalescer {
    pub fn new(cfg: CoalesceConfig) -> Self {
        Self {
            cfg,
            ..Self::default()
        }
    }

    pub fn push(&mut self, now: Ms, ev: DeviceEvent) {
        if self.first_at.is_none() {
            self.first_at = Some(now);
        }
        self.last_at = now;
        self.pending.push(ev);
    }

    /// 下一次需要调用 [`poll`](Self::poll) 的时刻（供调用方设定时器）；无待处理事件返回 `None`。
    pub fn next_deadline(&self) -> Option<Ms> {
        let first = self.first_at?;
        Some((self.last_at + self.cfg.quiet_ms).min(first + self.cfg.max_wait_ms))
    }

    /// 到期则吐出合并结果；全部抵消（净无变化）时清空并返回 `None`。
    pub fn poll(&mut self, now: Ms) -> Option<DeviceBatch> {
        if now < self.next_deadline()? {
            return None;
        }
        let events = std::mem::take(&mut self.pending);
        self.first_at = None;
        let batch = Self::fold(events);
        (!batch.is_empty()).then_some(batch)
    }

    fn fold(events: Vec<DeviceEvent>) -> DeviceBatch {
        let mut b = DeviceBatch::default();
        for ev in events {
            match ev {
                DeviceEvent::Added(id) => {
                    if let Some(p) = b.removed.iter().position(|x| *x == id) {
                        b.removed.remove(p);
                        push_unique(&mut b.reappeared, id);
                    } else {
                        push_unique(&mut b.added, id);
                    }
                }
                DeviceEvent::Removed(id) => {
                    if let Some(p) = b.added.iter().position(|x| *x == id) {
                        b.added.remove(p); // 先加后拔：抵消
                    } else {
                        b.reappeared.retain(|x| *x != id);
                        push_unique(&mut b.removed, id);
                    }
                }
                DeviceEvent::DefaultChanged(id) => b.default_changed = Some(id),
                DeviceEvent::Snapshot => b.snapshot = true,
            }
        }
        b
    }
}

fn push_unique(v: &mut Vec<DeviceId>, id: DeviceId) {
    if !v.contains(&id) {
        v.push(id);
    }
}

// ───────── ② 设备选择与切换策略 ─────────

/// `devices.*` 配置（空字符串=跟随系统默认；麦克风按 UID 匹配，朗读输出 UID 优先、名称回落）。
#[derive(Debug, Clone, Default)]
pub struct DeviceConfig {
    pub mic_prefer_builtin: bool,
    pub mic_uid: String,
    pub sys_out_uid: String,
    pub tts_out_uid: String,
    /// 朗读输出设备名（`devices.tts_out`）：`tts_out_uid` 不在清单里时按名称回落（N-055/N-1058）。
    pub tts_out: String,
    pub virtual_mic_uid: String,
    /// 虚拟麦目标名（`devices.virtual_mic`）：`virtual_mic_uid` 为空时按名称匹配。
    pub virtual_mic: String,
}

/// 设备清单快照（由调用方在每批事件后重读 `AudioOutput::list_devices` 与系统默认设备得到）。
#[derive(Debug, Clone, Default)]
pub struct DeviceInventory {
    pub devices: Vec<AudioDevice>,
    pub default_input: Option<DeviceId>,
    pub default_output: Option<DeviceId>,
}
impl DeviceInventory {
    fn get(&self, id: &DeviceId) -> Option<&AudioDevice> {
        self.devices.iter().find(|d| d.id == *id)
    }
    /// 按方向找设备：输入看 `is_input`、输出看 `is_output`（双工设备两边都命中）。
    fn by_uid(&self, uid: &str, side: Side) -> Option<&AudioDevice> {
        if uid.is_empty() {
            return None;
        }
        self.devices
            .iter()
            .find(|d| d.uid == uid && on_side(d, side))
    }
    /// 按名称找设备（大小写不敏感、精确匹配；与 `PreferredOutput::find` 同一口径）。
    fn by_name(&self, name: &str, side: Side) -> Option<&AudioDevice> {
        if name.is_empty() {
            return None;
        }
        let want = name.to_lowercase();
        self.devices
            .iter()
            .find(|d| on_side(d, side) && d.name.to_lowercase() == want)
    }
}

/// 设备方向：输入看 `is_input`，输出看 `is_output`。双工设备两者都为 true，不能互相替代。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Input,
    Output,
}

fn on_side(d: &AudioDevice, side: Side) -> bool {
    match side {
        Side::Input => d.is_input,
        Side::Output => d.is_output,
    }
}

fn name_says_headphone(name: &str) -> bool {
    let n = name.to_lowercase();
    [
        "headphone",
        "headset",
        "airpods",
        "earphone",
        "earbud",
        "耳机",
        "耳麦",
    ]
    .iter()
    .any(|k| n.contains(k))
}

/// 名字明示“外放”类设备（音箱/显示器/低音炮/回音壁）。
fn name_says_speaker(name: &str) -> bool {
    let n = name.to_lowercase();
    [
        "speaker",
        "monitor",
        "subwoofer",
        "soundbar",
        "扬声器",
        "音箱",
        "喇叭",
    ]
    .iter()
    .any(|k| n.contains(k))
}

/// 耳机类判断（state-machine：蓝牙视为耳机；USB 仅当名称明示外放时才不算耳机；内置仅当名称明示耳机才算）。
///
/// USB 设备的名称由厂商自定（`USB Audio Device`、`Scarlett 2i2 USB`…），名字里没有“耳机”并不代表它是外放：
/// 外接 USB 声卡接耳机时按旧逻辑会被误判成外放并暂停直通（N-055）。因此 USB 只在名字**明示外放**时才算扬声器，
/// 名字中性时按耳机类处理（宁可不误停；真有外放风险时用户可设“始终开”）；虚拟/聚合设备的拒绝由调用方的
/// `headphone_reject_reason` 负责，不在这里重复。
pub fn is_headphone(d: &AudioDevice) -> bool {
    match d.transport {
        Transport::Bluetooth => true,
        Transport::Usb => name_says_headphone(&d.name) || !name_says_speaker(&d.name),
        Transport::BuiltIn => name_says_headphone(&d.name),
        _ => false,
    }
}

fn is_virtual_mic_target(d: &AudioDevice, cfg: &DeviceConfig) -> bool {
    let target = crate::vmic_guide::VirtualMicTarget {
        uid: cfg.virtual_mic_uid.clone(),
        name: cfg.virtual_mic.clone(),
    };
    crate::vmic_guide::find_target(
        &target,
        std::slice::from_ref(d),
        crate::vmic_guide::DeviceSide::Output,
    )
    .is_some()
}

/// 解析“我说”麦克风：固定 UID（存在时）→ 跟随系统默认；`mic_prefer_builtin` 且蓝牙在用时强制内置麦。
pub fn resolve_mic(cfg: &DeviceConfig, inv: &DeviceInventory) -> Option<DeviceId> {
    if let Some(d) = inv.by_uid(&cfg.mic_uid, Side::Input) {
        return Some(d.id.clone());
    }
    let default_in = inv
        .default_input
        .as_ref()
        .and_then(|id| inv.get(id))
        .filter(|d| d.is_input);
    if cfg.mic_prefer_builtin {
        let bt_in = default_in.is_some_and(|d| d.transport == Transport::Bluetooth);
        let bt_out = inv
            .default_output
            .as_ref()
            .and_then(|id| inv.get(id))
            .is_some_and(|d| d.transport == Transport::Bluetooth);
        if bt_in || bt_out {
            if let Some(b) = inv
                .devices
                .iter()
                .find(|d| d.is_input && d.transport == Transport::BuiltIn)
            {
                return Some(b.id.clone());
            }
        }
    }
    default_in.map(|d| d.id.clone()).or_else(|| {
        inv.devices
            .iter()
            .find(|d| d.is_input)
            .map(|d| d.id.clone())
    })
}

/// 解析朗读输出：固定 UID（存在时）→ 名称回落（存在时）→ **只有两个键都空才跟随系统默认**。
/// 输出设备按 `is_output` 判定（有输出流即可，双工设备也算），**不是** `!is_input`：
/// BlackHole、蓝牙耳机、USB 声卡等双工设备同时有输入流，按旧口径会被误判成“不是输出”。
/// 偏好非空但都解析不到时返回 `None`（**不回落**）：默认输出若是外放，回落会把译文外放给整个会议室
/// （WD-3/LE-1，2026-11-27）。上层据此暂停朗读并提示，不静默改道。
/// 只按 UID 会丢掉 N-055 的“UID 优先、名称回落”：只设了 `devices.tts_out` 名称的用户会掉回默认外放，
/// 从而误发 `PauseSpeakQueue`（N-1058①）。
pub fn resolve_tts_out(cfg: &DeviceConfig, inv: &DeviceInventory) -> Option<DeviceId> {
    let preferred = !cfg.tts_out_uid.is_empty() || !cfg.tts_out.is_empty();
    if let Some(d) = inv.by_uid(&cfg.tts_out_uid, Side::Output) {
        return Some(d.id.clone());
    }
    if let Some(d) = inv.by_name(&cfg.tts_out, Side::Output) {
        return Some(d.id.clone());
    }
    if preferred {
        return None;
    }
    inv.default_output
        .clone()
        .filter(|id| inv.get(id).is_some_and(|d| d.is_output))
}

/// 设备层给上层的动作（app 层转成 core 事件/横幅）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceAction {
    /// 切换/重建麦克风流；`from == to` 表示原设备闪断后原地重建。
    /// `keep_recorded`：PTT 录音中切换，必须保留已录音频（state-machine sm_22），重建 ≤1s。
    SwitchMic {
        from: Option<DeviceId>,
        to: Option<DeviceId>,
        keep_recorded: bool,
    },
    /// 切换朗读输出并重建；播放中音频丢弃不补。
    SwitchTtsOut {
        from: Option<DeviceId>,
        to: Option<DeviceId>,
    },
    /// 系统默认输出变化或设备快照：重建旁听 tap/聚合设备（ADR-0005）。
    RebuildCapture,
    /// 暂停朗读队列（E_DEVICE_SAME 同时发出，字幕不丢）。
    PauseSpeakQueue,
    Notice(Notice),
}

#[derive(Debug)]
pub struct DeviceManager {
    cfg: DeviceConfig,
    inv: DeviceInventory,
    cur_mic: Option<DeviceId>,
    cur_tts: Option<DeviceId>,
    ptt_active: bool,
    mic_switch_deferred: bool,
    pinned_missing: HashSet<String>,
    same_warned: bool,
    /// 朗读输出偏好已设但解析不到：已把 `SwitchTtsOut{to:None}` 上报过（LE-1）；设备回来后复位。
    tts_out_missing_warned: bool,
    vmic_present: Option<bool>,
    default_virtual_warned: bool,
    /// 见过的输入设备名（uid → 名；只增不删，设备被拔后仍能说出"原来的是哪个"，V2-8c 回落通知用）。
    input_names: std::collections::HashMap<String, String>,
}

/// 麦克风回落事实（V2-8c `device_fallback_notice`）：所选（固定）麦克风不在了，应用改用了别的设备；或原设备已回来但没自动改回。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MicFallback {
    /// 现在在用的设备名。
    pub now_using: Option<String>,
    /// 原来所选设备的名字（见过才知道）。
    pub original: Option<String>,
    /// 原设备已经回来了（可给 [改回]）。
    pub original_back: bool,
}

impl DeviceManager {
    pub fn new(cfg: DeviceConfig, inv: DeviceInventory) -> Self {
        let cur_mic = resolve_mic(&cfg, &inv);
        let cur_tts = resolve_tts_out(&cfg, &inv);
        let vmic_present = Some(inv.devices.iter().any(|d| is_virtual_mic_target(d, &cfg)));
        let mut pinned_missing = HashSet::new();
        if !cfg.mic_uid.is_empty() && inv.by_uid(&cfg.mic_uid, Side::Input).is_none() {
            pinned_missing.insert(cfg.mic_uid.clone());
        }
        Self {
            cfg,
            inv,
            cur_mic,
            cur_tts,
            ptt_active: false,
            mic_switch_deferred: false,
            pinned_missing,
            same_warned: false,
            tts_out_missing_warned: false,
            vmic_present,
            default_virtual_warned: false,
            input_names: HashMap::new(),
        }
        .with_names_noted()
    }

    fn with_names_noted(mut self) -> Self {
        self.note_names();
        self
    }

    fn note_names(&mut self) {
        for d in self.inv.devices.iter().filter(|d| d.is_input) {
            self.input_names.insert(d.uid.clone(), d.name.clone());
        }
    }

    /// 当前是否处于"所选麦克风被拔掉/没自动改回"：没固定麦克风（跟随系统默认）= `None`。只读。
    pub fn mic_fallback(&self) -> Option<MicFallback> {
        if self.cfg.mic_uid.is_empty() {
            return None;
        }
        let name_of = |id: &DeviceId| self.inv.get(id).map(|d| d.name.clone());
        let now_using = self
            .cur_mic
            .as_ref()
            .and_then(name_of)
            .or_else(|| self.inv.default_input.as_ref().and_then(name_of));
        match self.inv.by_uid(&self.cfg.mic_uid, Side::Input) {
            None => Some(MicFallback {
                now_using,
                original: self.input_names.get(&self.cfg.mic_uid).cloned(),
                original_back: false,
            }),
            Some(p) if self.cur_mic.as_ref().is_some_and(|c| *c != p.id) => Some(MicFallback {
                now_using,
                original: Some(p.name.clone()),
                original_back: true,
            }),
            Some(_) => None,
        }
    }

    /// [改回]：把麦克风切回所选（固定）设备（用户点按钮才调；**自测从不自动调**）。PTT 录音中不动（返回空）。
    pub fn reselect_mic(&mut self) -> Vec<DeviceAction> {
        if self.ptt_active {
            return vec![];
        }
        let desired = resolve_mic(&self.cfg, &self.inv);
        if desired.is_none() || desired == self.cur_mic {
            return vec![];
        }
        self.mic_switch_deferred = false;
        let from = std::mem::replace(&mut self.cur_mic, desired.clone());
        vec![DeviceAction::SwitchMic {
            from,
            to: desired,
            keep_recorded: false,
        }]
    }

    pub fn current_mic(&self) -> Option<&DeviceId> {
        self.cur_mic.as_ref()
    }
    pub fn current_tts_out(&self) -> Option<&DeviceId> {
        self.cur_tts.as_ref()
    }
    /// 是否指定了朗读输出偏好（UID 或名称任一非空）。都空 = 跟随系统默认。
    fn tts_out_pref_set(&self) -> bool {
        !self.cfg.tts_out_uid.is_empty() || !self.cfg.tts_out.is_empty()
    }

    /// 启动 / 配置变更后（还没有设备事件）补发一次朗读输出状态（**解析优先**）：
    /// - 已有当前设备 → 不发；
    /// - 能解析到 → 记为当前设备并 `SwitchTtsOut { from: None, to: Some(to) }`（解除不可用，而不是先误报一次）；
    /// - 偏好已设但解析不到 → `SwitchTtsOut { from: None, to: None }`，让上层发 `device_unavailable`
    ///   暂停原因（LE-1），只报一次；
    /// - 跟随系统默认且解析不到 → 不发（`update_tts` 会在下一批事件里按需切换）。
    ///
    /// 不这样做的话，启动时偏好设备不在，`SwitchTtsOut` 永远不发，朗读只是静默消失。
    pub fn tts_out_initial_action(&mut self) -> Option<DeviceAction> {
        if self.cur_tts.is_some() {
            return None;
        }
        if let Some(to) = resolve_tts_out(&self.cfg, &self.inv) {
            self.cur_tts = Some(to.clone());
            self.tts_out_missing_warned = false;
            return Some(DeviceAction::SwitchTtsOut {
                from: None,
                to: Some(to),
            });
        }
        if self.tts_out_pref_set() && !self.tts_out_missing_warned {
            self.tts_out_missing_warned = true;
            return Some(DeviceAction::SwitchTtsOut {
                from: None,
                to: None,
            });
        }
        None
    }
    pub fn mic_switch_deferred(&self) -> bool {
        self.mic_switch_deferred
    }

    pub fn ptt_started(&mut self) {
        self.ptt_active = true;
    }

    /// PTT 结束：补做录音期间被推迟的“跟随系统默认”切换（此时已无音频需要保留）。
    pub fn ptt_ended(&mut self) -> Vec<DeviceAction> {
        self.ptt_active = false;
        if !std::mem::take(&mut self.mic_switch_deferred) {
            return vec![];
        }
        let desired = resolve_mic(&self.cfg, &self.inv);
        if desired == self.cur_mic {
            return vec![];
        }
        let from = std::mem::replace(&mut self.cur_mic, desired.clone());
        vec![DeviceAction::SwitchMic {
            from,
            to: desired,
            keep_recorded: false,
        }]
    }

    /// 应用一批合并后的事件与最新清单。
    pub fn on_batch(&mut self, batch: &DeviceBatch, inv: DeviceInventory) -> Vec<DeviceAction> {
        let prev_default_out = self.inv.default_output.clone();
        self.inv = inv;
        self.note_names();
        let mut out = Vec::new();
        self.update_mic(batch, &mut out);
        self.update_tts(&mut out);
        self.update_vmic(&mut out);
        if self.inv.default_output != prev_default_out || batch.snapshot {
            out.push(DeviceAction::RebuildCapture);
        }
        out
    }

    fn update_mic(&mut self, batch: &DeviceBatch, out: &mut Vec<DeviceAction>) {
        let pinned_found = self.inv.by_uid(&self.cfg.mic_uid, Side::Input).is_some();
        if !self.cfg.mic_uid.is_empty() {
            if pinned_found {
                // 原固定设备回来：只提示，不自动切回（避免会中突然变动）。
                if self.pinned_missing.remove(&self.cfg.mic_uid) {
                    out.push(DeviceAction::Notice(Notice::info(
                        NoticeReason::OriginalDeviceBack,
                    )));
                }
            } else {
                self.pinned_missing.insert(self.cfg.mic_uid.clone());
            }
        }
        let desired = resolve_mic(&self.cfg, &self.inv);
        let Some(cur) = self.cur_mic.clone() else {
            self.cur_mic = desired;
            return;
        };
        if desired == self.cur_mic {
            self.mic_switch_deferred = false; // 默认设备变回来了，推迟的切换作废
        }
        let cur_present = self.inv.get(&cur).is_some_and(|d| d.is_input);
        if !cur_present {
            // 当前设备被拔：立即回落，保留已录音频，重建 ≤1s（state-machine sm_22）。
            self.mic_switch_deferred = false;
            self.cur_mic = desired.clone();
            out.push(DeviceAction::SwitchMic {
                from: Some(cur),
                to: desired,
                keep_recorded: self.ptt_active,
            });
            out.push(DeviceAction::Notice(Notice::new(
                E_DEVICE_LOST,
                NoticeReason::DeviceRemoved,
            )));
        } else if !pinned_found && desired != self.cur_mic {
            // 跟随系统默认且默认变了：PTT 录音中不动，等松手。
            if self.ptt_active {
                self.mic_switch_deferred = true;
            } else {
                self.cur_mic = desired.clone();
                out.push(DeviceAction::SwitchMic {
                    from: Some(cur),
                    to: desired,
                    keep_recorded: false,
                });
            }
        } else if batch.reappeared.contains(&cur) {
            out.push(DeviceAction::SwitchMic {
                from: Some(cur.clone()),
                to: Some(cur),
                keep_recorded: self.ptt_active,
            });
        }
    }

    fn update_tts(&mut self, out: &mut Vec<DeviceAction>) {
        let desired = resolve_tts_out(&self.cfg, &self.inv);
        let pinned_found = self
            .inv
            .by_uid(&self.cfg.tts_out_uid, Side::Output)
            .is_some()
            || self.inv.by_name(&self.cfg.tts_out, Side::Output).is_some();
        match self.cur_tts.clone() {
            None => {
                if let Some(to) = desired.clone() {
                    // 从「偏好设备不可用」恢复（插回 / 重选）：解除 `device_unavailable` 暂停原因。
                    self.tts_out_missing_warned = false;
                    out.push(DeviceAction::SwitchTtsOut {
                        from: None,
                        to: Some(to),
                    });
                } else if self.tts_out_pref_set() && !self.tts_out_missing_warned {
                    // 偏好非空但解析不到：不回落系统默认；上报一次，让暂停原因如实出现。
                    self.tts_out_missing_warned = true;
                    out.push(DeviceAction::SwitchTtsOut {
                        from: None,
                        to: None,
                    });
                }
                self.cur_tts = desired;
            }
            Some(cur) => {
                let present = self.inv.get(&cur).is_some_and(|d| d.is_output);
                if !present || (!pinned_found && desired != self.cur_tts) {
                    self.cur_tts = desired.clone();
                    if desired.is_none() && self.tts_out_pref_set() {
                        self.tts_out_missing_warned = true;
                    }
                    out.push(DeviceAction::SwitchTtsOut {
                        from: Some(cur),
                        to: desired,
                    });
                    if !present {
                        out.push(DeviceAction::Notice(Notice::new(
                            E_DEVICE_LOST,
                            NoticeReason::DeviceRemoved,
                        )));
                    }
                } else if self.cur_tts.is_some() {
                    self.tts_out_missing_warned = false;
                }
            }
        }
        let non_headphone = self
            .cur_tts
            .as_ref()
            .and_then(|id| self.inv.get(id))
            .is_some_and(|d| !is_headphone(d));
        if non_headphone && !self.same_warned {
            self.same_warned = true;
            out.push(DeviceAction::PauseSpeakQueue);
            out.push(DeviceAction::Notice(Notice::new(
                E_DEVICE_SAME,
                NoticeReason::OutputNotHeadphone,
            )));
        } else if !non_headphone {
            self.same_warned = false;
        }
    }

    fn update_vmic(&mut self, out: &mut Vec<DeviceAction>) {
        let present = self
            .inv
            .devices
            .iter()
            .any(|d| is_virtual_mic_target(d, &self.cfg));
        if self.vmic_present == Some(true) && !present {
            out.push(DeviceAction::Notice(Notice::new(
                E_DRIVER_NOT_LOADED,
                NoticeReason::DriverMissing,
            )));
        }
        self.vmic_present = Some(present);
        let default_is_virtual = self
            .inv
            .default_output
            .as_ref()
            .and_then(|id| self.inv.get(id))
            .is_some_and(|d| is_virtual_mic_target(d, &self.cfg));
        if default_is_virtual && !self.default_virtual_warned {
            self.default_virtual_warned = true;
            out.push(DeviceAction::Notice(Notice::info(
                NoticeReason::DefaultOutputIsVirtual,
            )));
        } else if !default_is_virtual {
            self.default_virtual_warned = false;
        }
    }
}

/// BlackHole 标称采样率被外部改动（Audio MIDI Setup）：与建流时记录的不一致即降质。
pub fn vmic_rate_notice(expected_hz: u32, actual_hz: u32) -> Option<Notice> {
    (expected_hz != actual_hz).then_some(Notice::new(E_DEVICE_DEGRADED, NoticeReason::RateChanged))
}

// ───────── ③ HFP 降质检测与恢复滞回 ─────────

#[derive(Debug, Clone, Copy)]
pub struct HfpConfig {
    /// 蓝牙设备采样率 ≤ 此值判为 HFP（research R-01：≤24000）。
    pub hfp_max_hz: u32,
    /// 低采样率需持续多久才判降质（吸收设备切换瞬态）。
    pub enter_ms: Ms,
    /// 恢复高采样率需持续多久才判恢复（滞回，避免 A2DP/HFP 来回抖动反复重建）。
    pub exit_ms: Ms,
}
impl Default for HfpConfig {
    fn default() -> Self {
        Self {
            hfp_max_hz: 24_000,
            enter_ms: 500,
            exit_ms: 10_000,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HfpTransition {
    /// 进入降质：发 E_DEVICE_DEGRADED，建议改用内置麦；需重建重采样器（新建不复用）。
    Degraded { sample_rate: u32 },
    /// 恢复：重建 tap/聚合设备与重采样器回到高采样率。
    Recovered { sample_rate: u32 },
}
impl HfpTransition {
    pub fn notice(&self) -> Option<Notice> {
        match self {
            Self::Degraded { .. } => {
                Some(Notice::new(E_DEVICE_DEGRADED, NoticeReason::BluetoothHfp))
            }
            Self::Recovered { .. } => None,
        }
    }
}

#[derive(Debug)]
pub struct HfpMonitor {
    cfg: HfpConfig,
    degraded: bool,
    since: Option<Ms>,
    last: Option<(Transport, u32)>,
}

impl HfpMonitor {
    pub fn new(cfg: HfpConfig) -> Self {
        Self {
            cfg,
            degraded: false,
            since: None,
            last: None,
        }
    }
    pub fn is_degraded(&self) -> bool {
        self.degraded
    }

    /// 记录一次采样率观测并评估。
    pub fn observe(&mut self, now: Ms, transport: Transport, hz: u32) -> Option<HfpTransition> {
        self.last = Some((transport, hz));
        self.evaluate(now)
    }

    /// 无新观测时用上次观测推进计时（定时器调用）。
    pub fn tick(&mut self, now: Ms) -> Option<HfpTransition> {
        self.evaluate(now)
    }

    fn evaluate(&mut self, now: Ms) -> Option<HfpTransition> {
        let (transport, hz) = self.last?;
        let low = transport == Transport::Bluetooth && hz <= self.cfg.hfp_max_hz;
        // 当前观测与所处状态“一致”（低且未降质 / 高且已降质）才进入计时；否则清零。
        if low == self.degraded {
            self.since = None;
            return None;
        }
        let start = *self.since.get_or_insert(now);
        let need = if low {
            self.cfg.enter_ms
        } else {
            self.cfg.exit_ms
        };
        if now.saturating_sub(start) < need {
            return None;
        }
        self.since = None;
        self.degraded = low;
        Some(if low {
            HfpTransition::Degraded { sample_rate: hz }
        } else {
            HfpTransition::Recovered { sample_rate: hz }
        })
    }
}

// ───────── ④ 重建退避与无帧看门狗 ─────────

#[derive(Debug, Clone, Copy)]
pub struct BackoffConfig {
    pub delays_ms: [Ms; 3],
    /// 重试用尽后的低频重试间隔。
    pub slow_retry_ms: Ms,
    /// 连续健康多久清零重试计数。
    pub healthy_reset_ms: Ms,
    /// 无帧超时。
    pub no_frame_ms: Ms,
}
impl Default for BackoffConfig {
    fn default() -> Self {
        Self {
            delays_ms: [1_000, 2_000, 4_000],
            slow_retry_ms: 30_000,
            healthy_reset_ms: 30_000,
            no_frame_ms: 5_000,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryDecision {
    /// 在此延迟后重试（快速退避阶段）。
    RetryAfter(Ms),
    /// 快速重试已用尽：上抛 E_DEVICE_LOST 横幅，之后仍按低频间隔继续尝试。
    GiveUpLoud { then_retry_after: Ms },
    /// 已在低频阶段（横幅已出过）。
    SlowRetry(Ms),
}

#[derive(Debug)]
pub struct RebuildBackoff {
    cfg: BackoffConfig,
    failures: u32,
    healthy_since: Option<Ms>,
}
impl RebuildBackoff {
    pub fn new(cfg: BackoffConfig) -> Self {
        Self {
            cfg,
            failures: 0,
            healthy_since: None,
        }
    }
    pub fn failures(&self) -> u32 {
        self.failures
    }

    pub fn on_failure(&mut self) -> RetryDecision {
        self.healthy_since = None;
        self.failures += 1;
        let n = self.failures as usize;
        match self.cfg.delays_ms.get(n - 1) {
            Some(d) => RetryDecision::RetryAfter(*d),
            None if n == self.cfg.delays_ms.len() + 1 => RetryDecision::GiveUpLoud {
                then_retry_after: self.cfg.slow_retry_ms,
            },
            None => RetryDecision::SlowRetry(self.cfg.slow_retry_ms),
        }
    }

    /// 重建成功后调用；连续健康满 `healthy_reset_ms` 才清零计数（防“刚好一帧就清零”）。
    pub fn on_healthy(&mut self, now: Ms) {
        let start = *self.healthy_since.get_or_insert(now);
        if now.saturating_sub(start) >= self.cfg.healthy_reset_ms {
            self.failures = 0;
        }
    }
    /// 健康中断（再次无帧/失败）。
    pub fn on_unhealthy(&mut self) {
        self.healthy_since = None;
    }
}

/// 5s 无帧判超时。
#[derive(Debug)]
pub struct FrameWatchdog {
    timeout_ms: Ms,
    last_frame: Ms,
}
impl FrameWatchdog {
    pub fn new(now: Ms, cfg: &BackoffConfig) -> Self {
        Self {
            timeout_ms: cfg.no_frame_ms,
            last_frame: now,
        }
    }
    pub fn on_frame(&mut self, now: Ms) {
        self.last_frame = now;
    }
    pub fn timed_out(&self, now: Ms) -> bool {
        now.saturating_sub(self.last_frame) >= self.timeout_ms
    }
}

/// 开播自检（R-01 方案 4）：建采集后用“帧数/墙钟”核对采样率，偏离 >5% 判错配（应自动重建一次）。
pub fn sample_rate_mismatch(frames: u64, wall_ms: Ms, expected_hz: u32) -> bool {
    if wall_ms == 0 || expected_hz == 0 {
        return false;
    }
    let expected = expected_hz as f64 * wall_ms as f64 / 1000.0;
    ((frames as f64 - expected).abs() / expected) > 0.05
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn id(s: &str) -> DeviceId {
        DeviceId(s.into())
    }
    #[test]
    fn is_headphone_usb_neutral_names_are_not_treated_as_speakers() {
        let hp = |n: &str| is_headphone(&dev("x", false, Transport::Usb, n));
        assert!(hp("USB Headset") && hp("Razer Headphones") && hp("USB 耳机"));
        assert!(hp("AirPods Pro"));
        // N-055：USB 声卡/音频接口名称由厂商自定，中性名不得当成外放。
        assert!(hp("USB Audio Device") && hp("Scarlett 2i2 USB") && hp("USB 声卡"));
        // 名字明示外放仍判扬声器。
        assert!(!hp("USB Speaker") && !hp("Dell Monitor") && !hp("Soundbar"));
        assert!(is_headphone(&dev(
            "b",
            false,
            Transport::Bluetooth,
            "Anything"
        )));
        assert!(!is_headphone(&dev(
            "m",
            false,
            Transport::BuiltIn,
            "MacBook Speakers"
        )));
    }

    fn dev(s: &str, input: bool, t: Transport, name: &str) -> AudioDevice {
        AudioDevice {
            id: id(s),
            uid: format!("uid-{s}"),
            name: name.into(),
            is_input: input,
            is_output: !input,
            transport: t,
        }
    }
    /// 双工设备：同时有输入流与输出流（BlackHole、蓝牙耳机、USB 声卡的真实形态）。
    fn duplex(s: &str, t: Transport, name: &str) -> AudioDevice {
        AudioDevice {
            id: id(s),
            uid: format!("uid-{s}"),
            name: name.into(),
            is_input: true,
            is_output: true,
            transport: t,
        }
    }
    fn builtin_mic() -> AudioDevice {
        dev("mic0", true, Transport::BuiltIn, "MacBook Microphone")
    }
    /// 默认输出夹具用耳机类设备，避免无关用例触发 E_DEVICE_SAME。
    fn builtin_spk() -> AudioDevice {
        dev("spk0", false, Transport::Usb, "USB Headset")
    }
    fn real_speakers() -> AudioDevice {
        dev("spk0", false, Transport::BuiltIn, "MacBook Speakers")
    }
    fn airpods_in() -> AudioDevice {
        dev("apin", true, Transport::Bluetooth, "AirPods")
    }
    fn airpods_out() -> AudioDevice {
        dev("apout", false, Transport::Bluetooth, "AirPods")
    }
    fn usb_in() -> AudioDevice {
        dev("usbin", true, Transport::Usb, "USB Mic")
    }
    fn blackhole() -> AudioDevice {
        dev("bh", false, Transport::Virtual, "BlackHole 2ch")
    }
    fn inv(devs: Vec<AudioDevice>, din: &str, dout: &str) -> DeviceInventory {
        DeviceInventory {
            devices: devs,
            default_input: Some(id(din)),
            default_output: Some(id(dout)),
        }
    }
    fn batch() -> DeviceBatch {
        DeviceBatch::default()
    }

    // ── 抖动合并 ──

    #[test]
    fn device_events_coalesce_burst_into_one_batch_after_quiet() {
        let mut c = DeviceCoalescer::new(CoalesceConfig::default());
        c.push(0, DeviceEvent::Added(id("a")));
        c.push(50, DeviceEvent::DefaultChanged(id("a")));
        c.push(120, DeviceEvent::DefaultChanged(id("b")));
        c.push(200, DeviceEvent::Added(id("b")));
        assert_eq!(c.poll(499), None, "最后事件 200 起需静默 300ms");
        let b = c.poll(500).expect("到期吐出");
        assert_eq!(b.added, vec![id("a"), id("b")]);
        assert_eq!(b.default_changed, Some(id("b")), "默认设备只留最后一个");
        assert_eq!(c.poll(10_000), None, "已清空");
    }

    #[test]
    fn device_events_flapping_add_then_remove_cancels_out() {
        let mut c = DeviceCoalescer::new(CoalesceConfig::default());
        c.push(0, DeviceEvent::Added(id("a")));
        c.push(10, DeviceEvent::Removed(id("a")));
        assert_eq!(c.poll(400), None, "净无变化不吐批");
        assert_eq!(c.next_deadline(), None);
    }

    #[test]
    fn device_events_remove_then_add_is_reappeared_not_removed() {
        let mut c = DeviceCoalescer::new(CoalesceConfig::default());
        c.push(0, DeviceEvent::Removed(id("a")));
        c.push(10, DeviceEvent::Added(id("a")));
        let b = c.poll(400).unwrap();
        assert!(b.removed.is_empty() && b.added.is_empty());
        assert_eq!(b.reappeared, vec![id("a")]);
    }

    #[test]
    fn device_events_max_wait_prevents_starvation() {
        let mut c = DeviceCoalescer::new(CoalesceConfig::default());
        let mut t = 0;
        while t <= 1_400 {
            c.push(t, DeviceEvent::DefaultChanged(id("x")));
            assert_eq!(c.poll(t), None);
            t += 100; // 永远不静默 300ms
        }
        assert_eq!(c.next_deadline(), Some(1_500));
        assert!(c.poll(1_500).is_some(), "持续抖动也在 max_wait 吐出");
    }

    #[test]
    fn device_events_snapshot_flag_survives_coalescing() {
        let mut c = DeviceCoalescer::new(CoalesceConfig::default());
        c.push(0, DeviceEvent::Snapshot);
        let b = c.poll(300).unwrap();
        assert!(b.snapshot);
    }

    // ── 解析 ──

    #[test]
    fn device_events_prefer_builtin_mic_when_bluetooth_in_use() {
        let i = inv(
            vec![builtin_mic(), airpods_in(), airpods_out()],
            "apin",
            "apout",
        );
        let off = DeviceConfig::default();
        assert_eq!(resolve_mic(&off, &i), Some(id("apin")));
        let on = DeviceConfig {
            mic_prefer_builtin: true,
            ..Default::default()
        };
        assert_eq!(resolve_mic(&on, &i), Some(id("mic0")));
        // 蓝牙仅作输出、默认输入是 USB：同样强制内置（避免麦克风被切到 HFP）
        let j = inv(
            vec![builtin_mic(), usb_in(), airpods_out()],
            "usbin",
            "apout",
        );
        assert_eq!(resolve_mic(&on, &j), Some(id("mic0")));
        // 无蓝牙：不干预
        let k = inv(
            vec![builtin_mic(), usb_in(), builtin_spk()],
            "usbin",
            "spk0",
        );
        assert_eq!(resolve_mic(&on, &k), Some(id("usbin")));
    }

    #[test]
    fn device_events_pinned_uid_wins_and_missing_falls_back() {
        let cfg = DeviceConfig {
            mic_uid: "uid-usbin".into(),
            ..Default::default()
        };
        let with = inv(vec![builtin_mic(), usb_in(), builtin_spk()], "mic0", "spk0");
        assert_eq!(resolve_mic(&cfg, &with), Some(id("usbin")));
        let without = inv(vec![builtin_mic(), builtin_spk()], "mic0", "spk0");
        assert_eq!(resolve_mic(&cfg, &without), Some(id("mic0")));
    }

    // ── 管理器：拔出 / PTT 中途 ──

    #[test]
    fn device_events_removed_mic_during_ptt_switches_immediately_keeping_audio() {
        let i0 = inv(
            vec![builtin_mic(), usb_in(), builtin_spk()],
            "usbin",
            "spk0",
        );
        let mut m = DeviceManager::new(DeviceConfig::default(), i0);
        assert_eq!(m.current_mic(), Some(&id("usbin")));
        m.ptt_started();
        let i1 = inv(vec![builtin_mic(), builtin_spk()], "mic0", "spk0");
        let b = DeviceBatch {
            removed: vec![id("usbin")],
            ..batch()
        };
        let acts = m.on_batch(&b, i1);
        assert_eq!(
            acts,
            vec![
                DeviceAction::SwitchMic {
                    from: Some(id("usbin")),
                    to: Some(id("mic0")),
                    keep_recorded: true
                },
                DeviceAction::Notice(Notice::new(E_DEVICE_LOST, NoticeReason::DeviceRemoved)),
            ]
        );
        assert_eq!(m.current_mic(), Some(&id("mic0")));
    }

    #[test]
    fn device_events_default_change_mid_ptt_is_deferred_until_release() {
        let i0 = inv(vec![builtin_mic(), usb_in(), builtin_spk()], "mic0", "spk0");
        let mut m = DeviceManager::new(DeviceConfig::default(), i0);
        m.ptt_started();
        // 用户插入 USB 麦，系统把默认输入改过去：录音中不动
        let i1 = inv(
            vec![builtin_mic(), usb_in(), builtin_spk()],
            "usbin",
            "spk0",
        );
        let b = DeviceBatch {
            default_changed: Some(id("usbin")),
            ..batch()
        };
        let acts = m.on_batch(&b, i1);
        assert!(acts.is_empty(), "录音中不切: {acts:?}");
        assert_eq!(m.current_mic(), Some(&id("mic0")));
        assert!(m.mic_switch_deferred());
        // 松手后补切
        let acts = m.ptt_ended();
        assert_eq!(
            acts,
            vec![DeviceAction::SwitchMic {
                from: Some(id("mic0")),
                to: Some(id("usbin")),
                keep_recorded: false
            }]
        );
        assert!(m.ptt_ended().is_empty(), "只补一次");
    }

    #[test]
    fn device_events_default_change_while_idle_switches_at_once() {
        let i0 = inv(vec![builtin_mic(), usb_in(), builtin_spk()], "mic0", "spk0");
        let mut m = DeviceManager::new(DeviceConfig::default(), i0);
        let i1 = inv(
            vec![builtin_mic(), usb_in(), builtin_spk()],
            "usbin",
            "spk0",
        );
        let acts = m.on_batch(
            &DeviceBatch {
                default_changed: Some(id("usbin")),
                ..batch()
            },
            i1,
        );
        assert!(matches!(
            acts.as_slice(),
            [DeviceAction::SwitchMic {
                keep_recorded: false,
                ..
            }]
        ));
    }

    #[test]
    fn device_events_default_flaps_back_within_ptt_cancels_deferred_switch() {
        let i0 = inv(vec![builtin_mic(), usb_in(), builtin_spk()], "mic0", "spk0");
        let mut m = DeviceManager::new(DeviceConfig::default(), i0.clone());
        m.ptt_started();
        let i1 = inv(
            vec![builtin_mic(), usb_in(), builtin_spk()],
            "usbin",
            "spk0",
        );
        m.on_batch(&batch(), i1);
        assert!(m.mic_switch_deferred());
        m.on_batch(&batch(), i0);
        assert!(!m.mic_switch_deferred(), "默认变回后无需切换");
        assert!(m.ptt_ended().is_empty());
    }

    #[test]
    fn device_events_pinned_returns_notice_only_no_auto_switch_back() {
        let cfg = DeviceConfig {
            mic_uid: "uid-usbin".into(),
            ..Default::default()
        };
        let i0 = inv(vec![builtin_mic(), usb_in(), builtin_spk()], "mic0", "spk0");
        let mut m = DeviceManager::new(cfg, i0);
        assert_eq!(m.current_mic(), Some(&id("usbin")));
        let i1 = inv(vec![builtin_mic(), builtin_spk()], "mic0", "spk0");
        let acts = m.on_batch(
            &DeviceBatch {
                removed: vec![id("usbin")],
                ..batch()
            },
            i1,
        );
        assert!(acts.contains(&DeviceAction::SwitchMic {
            from: Some(id("usbin")),
            to: Some(id("mic0")),
            keep_recorded: false
        }));
        // 设备回来
        let i2 = inv(vec![builtin_mic(), usb_in(), builtin_spk()], "mic0", "spk0");
        let acts = m.on_batch(
            &DeviceBatch {
                added: vec![id("usbin")],
                ..batch()
            },
            i2.clone(),
        );
        assert_eq!(
            acts,
            vec![DeviceAction::Notice(Notice::info(
                NoticeReason::OriginalDeviceBack
            ))]
        );
        assert_eq!(m.current_mic(), Some(&id("mic0")), "不自动切回");
        // 只提示一次
        assert!(m.on_batch(&batch(), i2).is_empty());
    }

    #[test]
    fn device_events_reappeared_current_mic_rebuilds_in_place() {
        let i0 = inv(vec![builtin_mic(), builtin_spk()], "mic0", "spk0");
        let mut m = DeviceManager::new(DeviceConfig::default(), i0.clone());
        let acts = m.on_batch(
            &DeviceBatch {
                reappeared: vec![id("mic0")],
                ..batch()
            },
            i0,
        );
        assert_eq!(
            acts,
            vec![DeviceAction::SwitchMic {
                from: Some(id("mic0")),
                to: Some(id("mic0")),
                keep_recorded: false
            }]
        );
    }

    // ── 朗读输出 / 旁听 / BlackHole ──

    #[test]
    fn device_events_tts_to_speakers_pauses_queue_once_and_rearms_on_headphone() {
        let hp = dev("hp", false, Transport::Usb, "USB Headset");
        let i0 = inv(
            vec![builtin_mic(), hp.clone(), real_speakers()],
            "mic0",
            "hp",
        );
        let mut m = DeviceManager::new(DeviceConfig::default(), i0);
        // 耳机被拔，系统回落到内置扬声器
        let i1 = inv(vec![builtin_mic(), real_speakers()], "mic0", "spk0");
        let b = DeviceBatch {
            removed: vec![id("hp")],
            default_changed: Some(id("spk0")),
            ..batch()
        };
        let acts = m.on_batch(&b, i1.clone());
        assert!(acts.contains(&DeviceAction::PauseSpeakQueue));
        assert!(acts.contains(&DeviceAction::Notice(Notice::new(
            E_DEVICE_SAME,
            NoticeReason::OutputNotHeadphone
        ))));
        assert!(acts.contains(&DeviceAction::RebuildCapture));
        assert!(acts.contains(&DeviceAction::SwitchTtsOut {
            from: Some(id("hp")),
            to: Some(id("spk0"))
        }));
        let again = m.on_batch(&batch(), i1);
        assert!(
            !again.contains(&DeviceAction::PauseSpeakQueue),
            "不重复提示"
        );
        // 耳机回来后再拔，应再次提示
        let i2 = inv(vec![builtin_mic(), hp, real_speakers()], "mic0", "hp");
        m.on_batch(&batch(), i2);
        let i3 = inv(vec![builtin_mic(), real_speakers()], "mic0", "spk0");
        let acts = m.on_batch(&batch(), i3);
        assert!(acts.contains(&DeviceAction::PauseSpeakQueue));
    }

    #[test]
    fn device_events_tts_out_name_falls_back_when_uid_absent() {
        // N-1058①：只设名称（`devices.tts_out`、UID 为空）时必须按名称选中那台耳机，
        // 不得落到系统默认外放（那会误发 PauseSpeakQueue）。
        let hp = dev("hp", false, Transport::Usb, "AirPods Pro");
        let i = inv(
            vec![builtin_mic(), hp.clone(), real_speakers()],
            "mic0",
            "spk0",
        );
        let cfg = DeviceConfig {
            tts_out: "airpods pro".into(), // 大小写不敏感，与 PreferredOutput::find 一致
            ..Default::default()
        };
        assert_eq!(resolve_tts_out(&cfg, &i), Some(id("hp")));
        let mut m = DeviceManager::new(cfg, i.clone());
        assert_eq!(m.current_tts_out(), Some(&id("hp")));
        let acts = m.on_batch(&batch(), i);
        assert!(
            !acts.contains(&DeviceAction::PauseSpeakQueue),
            "名称锁定的耳机仍在：不得暂停朗读；实际 {acts:?}"
        );
        assert!(acts.is_empty(), "清单没变：不该有切换/提示；实际 {acts:?}");
        // UID 优先于名称：两者指向不同设备时按 UID。
        let both = DeviceConfig {
            tts_out_uid: "uid-spk0".into(),
            tts_out: "AirPods Pro".into(),
            ..Default::default()
        };
        let i2 = inv(vec![builtin_mic(), hp, real_speakers()], "mic0", "spk0");
        assert_eq!(resolve_tts_out(&both, &i2), Some(id("spk0")));
    }

    #[test]
    fn device_events_missing_preferred_tts_out_does_not_fall_back_and_reports_once() {
        // WD-3/LE-1（票 80）：偏好非空但解析不到时，绝不回落系统默认输出（默认是外放会把译文外放）。
        let cfg = DeviceConfig {
            tts_out_uid: "uid-gone".into(),
            tts_out: "Unplugged Headset".into(),
            ..Default::default()
        };
        let i0 = inv(vec![builtin_mic(), builtin_spk()], "mic0", "spk0");
        assert_eq!(
            resolve_tts_out(&cfg, &i0),
            None,
            "偏好非空但不在清单里：不得回落默认"
        );
        let mut m = DeviceManager::new(cfg, i0.clone());
        assert_eq!(m.current_tts_out(), None);
        // 启动首轮：就是 SwitchTtsOut{to:None}，且不触发 PauseSpeakQueue（那是“非耳机”的另一个原因）。
        let acts: Vec<_> = m.tts_out_initial_action().into_iter().collect();
        assert_eq!(
            acts,
            vec![DeviceAction::SwitchTtsOut {
                from: None,
                to: None
            }],
            "启动即偏好缺失：首批动作就是 SwitchTtsOut{{to:None}}"
        );
        assert!(!acts.contains(&DeviceAction::PauseSpeakQueue));
        assert!(m.tts_out_initial_action().is_none(), "只补发一次");
        assert!(
            m.on_batch(&batch(), i0).is_empty(),
            "清单未变：不得重复上报、也不得静默切默认"
        );
        assert_eq!(m.current_tts_out(), None);
        // 设备插回：切到它并解除可用性（from 为 None 表示此前不可用）。
        let hp = dev("hp", false, Transport::Usb, "Unplugged Headset");
        let i1 = inv(
            vec![builtin_mic(), hp.clone(), builtin_spk()],
            "mic0",
            "spk0",
        );
        let acts = m.on_batch(
            &DeviceBatch {
                added: vec![id("hp")],
                ..batch()
            },
            i1,
        );
        assert_eq!(
            acts,
            vec![DeviceAction::SwitchTtsOut {
                from: None,
                to: Some(id("hp"))
            }],
            "设备回来后切到偏好设备"
        );
        assert_eq!(m.current_tts_out(), Some(&id("hp")));
    }

    #[test]
    fn device_events_empty_preference_still_follows_system_default() {
        // 对照用例：只有两个键都空才走系统默认（不能因为“不回落”把这条也改了）。
        let i = inv(vec![builtin_mic(), builtin_spk()], "mic0", "spk0");
        assert_eq!(
            resolve_tts_out(&DeviceConfig::default(), &i),
            Some(id("spk0"))
        );
        let mut m = DeviceManager::new(DeviceConfig::default(), i);
        assert_eq!(m.current_tts_out(), Some(&id("spk0")));
        assert!(m.tts_out_initial_action().is_none(), "默认可用：无需上报");
    }

    // ── 双工设备（P1：有输入流 ≠ 不是输出） ──

    #[test]
    fn device_events_duplex_output_resolves_by_uid_name_and_default() {
        // BlackHole、蓝牙耳机、USB 声卡同时有输入流与输出流。把 `is_input=true` 当成“不是输出”
        // 会让朗读输出永远解析不到 → 票 80 的 device_unavailable 永久闸住朗读。
        let bh = duplex("bh", Transport::Virtual, "BlackHole 2ch");
        let i = inv(vec![builtin_mic(), bh, builtin_spk()], "mic0", "spk0");
        let by_uid = DeviceConfig {
            tts_out_uid: "uid-bh".into(),
            ..Default::default()
        };
        assert_eq!(
            resolve_tts_out(&by_uid, &i),
            Some(id("bh")),
            "双工设备按 UID 必须命中输出"
        );
        let by_name = DeviceConfig {
            tts_out: "blackhole 2CH".into(),
            ..Default::default()
        };
        assert_eq!(
            resolve_tts_out(&by_name, &i),
            Some(id("bh")),
            "双工设备按名称（大小写不敏感）必须命中输出"
        );
        // 两个键都空且系统默认输出就是双工设备：兜底必须返回它，而不是 None。
        let j = inv(
            vec![
                builtin_mic(),
                duplex("bh", Transport::Virtual, "BlackHole 2ch"),
            ],
            "mic0",
            "bh",
        );
        assert_eq!(
            resolve_tts_out(&DeviceConfig::default(), &j),
            Some(id("bh")),
            "系统默认输出是双工设备时也必须解析到"
        );
    }

    #[test]
    fn device_events_duplex_current_output_is_not_treated_as_lost() {
        let cfg = DeviceConfig {
            tts_out_uid: "uid-hp".into(),
            ..Default::default()
        };
        let hp = duplex("hp", Transport::Bluetooth, "AirPods");
        let i = inv(vec![builtin_mic(), hp.clone()], "mic0", "hp");
        let mut m = DeviceManager::new(cfg, i.clone());
        assert_eq!(m.current_tts_out(), Some(&id("hp")));
        let acts = m.on_batch(&batch(), i);
        assert!(
            acts.is_empty(),
            "双工当前设备仍在：不得判丢失、不得推 SwitchTtsOut{{to:None}}；实际 {acts:?}"
        );
        assert_eq!(m.current_tts_out(), Some(&id("hp")));
        // 真拔掉才判丢失：偏好仍设，不回落系统默认。
        let gone = inv(vec![builtin_mic(), builtin_spk()], "mic0", "spk0");
        let acts = m.on_batch(
            &DeviceBatch {
                removed: vec![id("hp")],
                ..batch()
            },
            gone,
        );
        assert!(
            acts.contains(&DeviceAction::SwitchTtsOut {
                from: Some(id("hp")),
                to: None
            }),
            "设备真的不在了才切到 None：{acts:?}"
        );
        assert!(acts.contains(&DeviceAction::Notice(Notice::new(
            E_DEVICE_LOST,
            NoticeReason::DeviceRemoved
        ))));
    }

    #[test]
    fn device_events_tts_out_initial_action_resolves_before_reporting_missing() {
        let cfg = DeviceConfig {
            tts_out_uid: "uid-hp".into(),
            ..Default::default()
        };
        let hp = duplex("hp", Transport::Bluetooth, "AirPods");
        let i = inv(vec![builtin_mic(), hp], "mic0", "hp");
        let mut m = DeviceManager::new(cfg, i.clone());
        assert_eq!(m.current_tts_out(), Some(&id("hp")));
        // 模拟“启动瞬间还没解析过”的状态：设备一直可用，必须先解析出目标，而不是先误报一次不可用。
        m.cur_tts = None;
        assert_eq!(
            m.tts_out_initial_action(),
            Some(DeviceAction::SwitchTtsOut {
                from: None,
                to: Some(id("hp"))
            }),
            "可解析时必须先给出可用目标"
        );
        assert_eq!(
            m.current_tts_out(),
            Some(&id("hp")),
            "解析成功要记为当前设备"
        );
        let acts = m.on_batch(&batch(), i);
        assert!(
            !acts
                .iter()
                .any(|a| matches!(a, DeviceAction::SwitchTtsOut { to: None, .. })),
            "设备一直在：不得误报不可用；实际 {acts:?}"
        );
        assert!(
            m.tts_out_initial_action().is_none(),
            "已有当前设备：不再补发"
        );
    }

    #[test]
    fn device_events_blackhole_unloaded_and_default_output_virtual() {
        let i0 = inv(
            vec![builtin_mic(), builtin_spk(), blackhole()],
            "mic0",
            "spk0",
        );
        let cfg = DeviceConfig::default();
        let mut m = DeviceManager::new(cfg, i0);
        // 默认输出被设为 BlackHole：仅提示
        let i1 = inv(
            vec![builtin_mic(), builtin_spk(), blackhole()],
            "mic0",
            "bh",
        );
        let acts = m.on_batch(&batch(), i1);
        assert!(acts.contains(&DeviceAction::Notice(Notice::info(
            NoticeReason::DefaultOutputIsVirtual
        ))));
        // 卸载
        let i2 = inv(vec![builtin_mic(), builtin_spk()], "mic0", "spk0");
        let acts = m.on_batch(
            &DeviceBatch {
                removed: vec![id("bh")],
                ..batch()
            },
            i2.clone(),
        );
        assert!(acts.contains(&DeviceAction::Notice(Notice::new(
            E_DRIVER_NOT_LOADED,
            NoticeReason::DriverMissing
        ))));
        // 之后不重复
        assert!(!m
            .on_batch(&batch(), i2)
            .iter()
            .any(|a| matches!(a, DeviceAction::Notice(_))));
    }

    #[test]
    fn device_events_vmic_rate_changed_is_degraded() {
        assert_eq!(vmic_rate_notice(48_000, 48_000), None);
        assert_eq!(
            vmic_rate_notice(48_000, 44_100),
            Some(Notice::new(E_DEVICE_DEGRADED, NoticeReason::RateChanged))
        );
    }

    // ── HFP 滞回 ──

    #[test]
    fn device_events_hfp_enter_needs_sustained_low_rate() {
        let mut h = HfpMonitor::new(HfpConfig::default());
        assert_eq!(h.observe(0, Transport::Bluetooth, 48_000), None);
        assert_eq!(h.observe(1_000, Transport::Bluetooth, 16_000), None);
        assert_eq!(
            h.observe(1_300, Transport::Bluetooth, 16_000),
            None,
            "<500ms"
        );
        let t = h.tick(1_500).expect("持续 500ms 判降质");
        assert_eq!(
            t,
            HfpTransition::Degraded {
                sample_rate: 16_000
            }
        );
        assert_eq!(
            t.notice(),
            Some(Notice::new(E_DEVICE_DEGRADED, NoticeReason::BluetoothHfp))
        );
        assert!(h.is_degraded());
        assert_eq!(h.tick(9_999), None, "已降质不重复上报");
    }

    #[test]
    fn device_events_hfp_blip_is_ignored_and_non_bluetooth_never_degrades() {
        let mut h = HfpMonitor::new(HfpConfig::default());
        h.observe(0, Transport::Bluetooth, 16_000);
        assert_eq!(h.observe(200, Transport::Bluetooth, 48_000), None);
        assert_eq!(h.tick(5_000), None, "瞬态低采样率不触发");
        assert!(!h.is_degraded());
        let mut u = HfpMonitor::new(HfpConfig::default());
        u.observe(0, Transport::Usb, 16_000);
        assert_eq!(u.tick(60_000), None, "非蓝牙低采样率不判 HFP");
    }

    #[test]
    fn device_events_hfp_recovery_hysteresis_resets_on_relapse() {
        let mut h = HfpMonitor::new(HfpConfig::default());
        h.observe(0, Transport::Bluetooth, 16_000);
        assert!(h.tick(500).is_some());
        // 回到 A2DP，但 10s 内又掉回 HFP：不得恢复，也不得重复上报降质
        h.observe(1_000, Transport::Bluetooth, 48_000);
        assert_eq!(h.tick(9_000), None);
        assert_eq!(h.observe(9_500, Transport::Bluetooth, 16_000), None);
        // 再回 A2DP，计时从头算
        assert_eq!(h.observe(10_000, Transport::Bluetooth, 48_000), None);
        assert_eq!(h.tick(19_999), None);
        assert_eq!(
            h.tick(20_000),
            Some(HfpTransition::Recovered {
                sample_rate: 48_000
            })
        );
        assert!(!h.is_degraded());
        assert_eq!(
            HfpTransition::Recovered {
                sample_rate: 48_000
            }
            .notice(),
            None
        );
    }

    // ── 退避 / 看门狗 ──

    #[test]
    fn device_events_backoff_1_2_4_then_loud_then_slow() {
        let mut b = RebuildBackoff::new(BackoffConfig::default());
        assert_eq!(b.on_failure(), RetryDecision::RetryAfter(1_000));
        assert_eq!(b.on_failure(), RetryDecision::RetryAfter(2_000));
        assert_eq!(b.on_failure(), RetryDecision::RetryAfter(4_000));
        assert_eq!(
            b.on_failure(),
            RetryDecision::GiveUpLoud {
                then_retry_after: 30_000
            }
        );
        assert_eq!(b.on_failure(), RetryDecision::SlowRetry(30_000));
    }

    #[test]
    fn device_events_backoff_resets_only_after_30s_continuous_health() {
        let mut b = RebuildBackoff::new(BackoffConfig::default());
        b.on_failure();
        b.on_failure();
        b.on_healthy(0);
        b.on_healthy(29_999);
        assert_eq!(b.failures(), 2, "未满 30s 不清零");
        b.on_unhealthy();
        b.on_healthy(30_000);
        assert_eq!(b.failures(), 2, "健康中断后重新计时");
        b.on_healthy(60_000);
        assert_eq!(b.failures(), 0);
        assert_eq!(b.on_failure(), RetryDecision::RetryAfter(1_000));
    }

    #[test]
    fn device_events_watchdog_times_out_after_5s_without_frames() {
        let cfg = BackoffConfig::default();
        let mut w = FrameWatchdog::new(0, &cfg);
        assert!(!w.timed_out(4_999));
        assert!(w.timed_out(5_000));
        w.on_frame(5_000);
        assert!(!w.timed_out(9_999));
        assert!(w.timed_out(10_000));
    }

    #[test]
    fn device_events_sample_rate_mismatch_over_5_percent() {
        // 3s 内 48k 应收 144000 帧
        assert!(!sample_rate_mismatch(144_000, 3_000, 48_000));
        assert!(!sample_rate_mismatch(140_000, 3_000, 48_000), "-2.8% 容忍");
        assert!(
            sample_rate_mismatch(132_300, 3_000, 48_000),
            "按 44.1k 喂入=-8%"
        );
        assert!(sample_rate_mismatch(48_000, 3_000, 16_000 * 3));
        assert!(!sample_rate_mismatch(0, 0, 48_000));
    }

    #[test]
    fn device_events_actions_carry_no_audio_or_text_payload() {
        // 构造性约束：动作/提示只含 DeviceId、枚举与 &'static str 错误码。
        let a = DeviceAction::Notice(Notice::new(E_DEVICE_LOST, NoticeReason::DeviceRemoved));
        let dbg = format!("{a:?}");
        assert!(dbg.contains("E_DEVICE_LOST") && !dbg.contains("samples"));
    }

    // ── V2-8c：麦克风回落事实与 [改回] ──

    #[test]
    fn device_events_mic_fallback_is_reported_and_only_reverted_on_request() {
        let cfg = DeviceConfig {
            mic_uid: "uid-usbin".into(),
            ..Default::default()
        };
        let i0 = inv(vec![builtin_mic(), usb_in(), builtin_spk()], "mic0", "spk0");
        let mut m = DeviceManager::new(cfg, i0);
        assert_eq!(m.current_mic(), Some(&id("usbin")));
        assert_eq!(m.mic_fallback(), None, "用着所选设备：没有回落");
        // 拔掉所选麦克风：回落到内置，记得原来的名字
        let gone = inv(vec![builtin_mic(), builtin_spk()], "mic0", "spk0");
        let _ = m.on_batch(
            &DeviceBatch {
                removed: vec![id("usbin")],
                ..batch()
            },
            gone,
        );
        let f = m.mic_fallback().expect("已回落");
        assert_eq!(f.now_using.as_deref(), Some("MacBook Microphone"));
        assert_eq!(f.original.as_deref(), Some("USB Mic"));
        assert!(!f.original_back);
        assert!(m.reselect_mic().is_empty(), "原设备不在：没有可改回的");
        // 原设备回来了：不自动改回（既有行为），但给出可改回的事实
        let back = inv(vec![builtin_mic(), usb_in(), builtin_spk()], "mic0", "spk0");
        let acts = m.on_batch(
            &DeviceBatch {
                added: vec![id("usbin")],
                ..batch()
            },
            back,
        );
        assert!(
            !acts
                .iter()
                .any(|a| matches!(a, DeviceAction::SwitchMic { .. })),
            "原设备回来后不自动改回"
        );
        assert!(m.mic_fallback().is_some_and(|f| f.original_back));
        // 用户点 [改回] 才切
        assert_eq!(
            m.reselect_mic(),
            vec![DeviceAction::SwitchMic {
                from: Some(id("mic0")),
                to: Some(id("usbin")),
                keep_recorded: false
            }]
        );
        assert_eq!(m.mic_fallback(), None);
        // PTT 录音中不动
        m.ptt_started();
        assert!(m.reselect_mic().is_empty());
    }

    #[test]
    fn device_events_follow_system_default_never_counts_as_fallback() {
        let i0 = inv(
            vec![builtin_mic(), usb_in(), builtin_spk()],
            "usbin",
            "spk0",
        );
        let mut m = DeviceManager::new(DeviceConfig::default(), i0);
        let i1 = inv(vec![builtin_mic(), builtin_spk()], "mic0", "spk0");
        let _ = m.on_batch(
            &DeviceBatch {
                removed: vec![id("usbin")],
                ..batch()
            },
            i1,
        );
        assert_eq!(
            m.mic_fallback(),
            None,
            "没固定麦克风（跟随系统默认）不算回落"
        );
    }
}
