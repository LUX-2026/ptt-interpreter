# 平台抽象层规范·浮层原生窗口样式、会议检测探针

> 主题：浮层原生窗口样式（`platform-macos::window`）、会议检测探针 `MeetingProbe`｜条数：2

## 浮层/悬浮球原生窗口样式
`ptt-platform-macos::window` 提供对 Tauri 窗口 `NSWindow` 的原生设置：`set_level`（浮层 floating=3、悬浮球 status=25）、`set_collection`（`WindowFlags{join_all_spaces, full_screen_auxiliary, stationary, ignores_cycle}` → NSWindowCollectionBehavior 位值）、`set_hidden_from_capture`（`NSWindowSharingNone`，对 ScreenCaptureKit/OBS 不保证）、`set_ignores_mouse`（点击穿透）、`set_no_hide_on_deactivate`。只能在主线程用 `Tauri ns_window()` 指针调用；app 层经 `platform::TauriOverlayPanel`（`OverlayPanel` trait 的真实实现）使用，业务 crate 不接触。`PlatformCaps.supports_nonactivating_overlay` 在 macOS 声明为 true（`supports_click_through` 已随字幕窗去穿透而删除）；`overlay_hidden_from_capture` 仍为 false（不承诺他人看不到）。未引入 tauri-nspanel：悬浮球的非激活由窗口 `focusable(false)` 承担。

## 会议检测探针 `MeetingProbe`（`ptt_platform::meeting`）
```rust
pub trait MeetingProbe: Send + Sync {
    fn running_meeting_apps(&self) -> Option<Vec<MeetingApp>>; // 已知会议软件在运行；读不到=None
    fn default_input_in_use(&self) -> Option<bool>;            // 默认输入被其它进程使用（不含本进程）；读不到=None
}
```
`MeetingApp`：`zoom|teams|feishu|tencent_meeting|webex`，由 `KNOWN_BUNDLES`（bundle id 表，**需真机核对**）匹配。macOS 实现 `MacMeetingProbe`：对每个已知 bundle id 问 `NSRunningApplication.runningApplicationsWithBundleIdentifier`（**不枚举全部进程**），麦克风占用先用设备级 `kAudioDevicePropertyDeviceIsRunningSomewhere` 判有没有流，再由进程级 `kAudioProcessPropertyIsRunningInput`（枚举 `kAudioHardwarePropertyProcessObjectList`，macOS 14.4+）排除本进程 PID，再按 `kAudioProcessPropertyDevices`（input scope）确认它读的是当前默认输入——只有别的进程正在读**当前默认输入**才算占用，`IsRunningInput` 为真但读的是另一只麦不算。**隐私边界**：不读窗口标题/内容、不读摄像头、不读静音状态；读不到一律 `None`，不当“没有”。`Some(false)` = 确定没有别的进程在读（界面可以不下提示）；设备级判为 `false`（完全没有流）时直接得 `Some(false)`，不再枚举进程对象；设备级不是 `false`（为真或读不到）时以进程级为准。`None` = 进程对象列表、任一进程的 `IsRunningInput`、PID 或运行中的输入设备列表读不到，且设备级没有判为 `false`，调用方按“占用中”处理，不下“没人用”的结论。本进程自己的输出流不算占用：排除在探针内部完成；会话/回环期间 app 层仍持有 `meeting_detect::SelfMicGuard`，检测不判定。其它平台用 `UnsupportedMeetingProbe`（恒 `None`）；测试用 `StaticMeetingProbe`。蓝牙耳机麦克风读不到占用，必漏判。
