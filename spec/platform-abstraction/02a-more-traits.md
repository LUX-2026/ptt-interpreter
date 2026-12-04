# 平台抽象层规范（跨平台接口，v1 仅实现 macOS）·Trait 签名草案与文档对应·更多 Trait 签名（续）

> 主题：更多 Trait 签名（续）｜条数：0｜最后整理：2026-11-28


**麦克风路由事实类型（v1 卡 05）**：`AppMicRoute { bundle_id: String, app_name: String, state: AppMicState }`，`AppMicState = Virtual | Other { device: String } | Idle | Unknown`。`Virtual` = 该应用打开了同传箱麦克风输入端；`Other` = 打开了其它输入设备（`device` 为可显示名）；`Idle` = 已知会议软件在运行但没打开输入；`Unknown` = 读到了「正在用输入」但设备名读不到。helper 进程按 bundle id 前缀归并到正在运行的宿主应用（WebKit 归 Safari），本应用自身与 Apple 自带 UI 进程（Safari/FaceTime 除外）不列出；已知会议软件空闲时也列出，其它应用只在读输入时列出。`PlatformServices.mic_routing` 持有该 trait；未实现平台全部 `Unsupported`。

**正在出声的应用（v1 卡 06，A6）**：`AudibleApp { bundle_id: String, name: String }`。`PlatformServices.output_apps: Arc<dyn AudioAppFacts>`（与采集实例分开，采集中也能读）：
```rust
pub trait AudioAppFacts: Send + Sync {
    /// blocking；此刻正在出声（`kAudioProcessPropertyIsRunningOutput`）的应用，helper 归并宿主应用、本应用自身排除。
    /// 系统级读不到 → `Err(Unsupported)`（`readable=false`，不是「没有应用」）；`Ok(vec![])` = 没有应用在出声。
    fn audible_apps(&self) -> PResult<Vec<AudibleApp>>;
}
```
纯归并 `ptt_platform::output_apps::merge`（helper 前缀归并、本应用排除、去重、按名称排序）；macOS 实现读 CoreAudio 进程对象，名称取 `NSWorkspace` 运行应用。设置页只读消费，不轮询。

**系统 TTS（T-0024）**：固定音色降级链第二档是系统自带语音，属平台能力，trait 在 platform crate（真实实现放 `platform-macos` 的 cfg 内，业务 crate 无平台 API）：
```rust
pub trait SystemSpeech: Send + Sync {
    fn list_voices(&self) -> PResult<Vec<SystemVoice>>;   // blocking；SystemVoice{id,name,lang(BCP-47)}
    fn synthesize(&self, text: &str, voice: Option<&str>, lang: &str, rate: f32) -> PResult<TtsChunk>; // blocking，单声道 f32；无该语言音色返回 Unsupported
}
```
`mock` feature 提供 `MockSystemSpeech`。**尚未并入 `PlatformServices`**（真实 macOS 实现——AVSpeechSynthesizer 写缓冲——落地时再加 `system_speech: Option<Arc<dyn SystemSpeech>>` 字段，避免现在改动所有平台的构造）；`ptt_tts::engine::SystemEngine` 把它适配成 `TtsEngine`。

**虚拟麦写入端（W3）**：`VirtualMicWriter`/`VirtualMicOpener` 只有 trait（`crates/platform`），**不并入 `PlatformServices`**（避免改所有平台的构造）；macOS 实现由 app 工厂层在 `apps/desktop/src-tauri/src/speak/vmic.rs` 的 `mac::MacVmicOpener` 用 `platform-macos::VmicOutput`（`VmicWriter` 环形缓冲 + IOProc）薄适配，业务层 `speak::vmic::PcmSink` 经 trait 使用。打断 = 关闭写入端（drop 销毁设备流并丢弃环形缓冲），下一次写再 `open`；`VmicWriter` 本身没有“清缓冲”接口（登记见 backlog）。

