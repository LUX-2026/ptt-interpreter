//! 平台工厂：唯一允许 `cfg(target_os)` 的位置（铁律）。

use ptt_platform::PlatformId;

pub fn current_platform() -> PlatformId {
    #[cfg(target_os = "macos")]
    {
        ptt_platform_macos::PLATFORM
    }
    #[cfg(target_os = "windows")]
    {
        ptt_platform_windows::PLATFORM
    }
}

/// 进程内唯一的平台服务集合（采集、输出、虚拟麦、热键、权限、电源…）。首次访问时构造（构造不触碰系统，
/// 监听/Carbon 等均为懒启动）；旁听 actor 与命令层共用同一实例，保证采集句柄、广播通道是同一个。
/// 本文件是 `cfg(target_os)` 唯一允许出现的地方（铁律）。
pub fn services() -> &'static ptt_platform::PlatformServices {
    static SERVICES: std::sync::OnceLock<ptt_platform::PlatformServices> =
        std::sync::OnceLock::new();
    SERVICES.get_or_init(|| {
        #[cfg(target_os = "macos")]
        let s = ptt_platform_macos::services();
        #[cfg(target_os = "windows")]
        let s = ptt_platform_windows::services();
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        let s = ptt_platform::mock::services();
        // e2e 钩子 H9：先用覆盖层换掉权限读取。
        let s = crate::e2e_hooks::wrap_perms(s);
        let s = rebuild_mics_for_override(s);
        // e2e 钩子 H3：显式 wav 源覆盖优先（缺省构建原样返回）。
        crate::e2e_hooks::wrap_mic_source(s)
    })
}

/// H9：采集器在构造时捕获了当时的权限闭包（`platform-macos/src/lib.rs` 的 `mic_capture(perms)`），
/// `MacMic::start` 用它判「Denied 不开设备」；只换 `PlatformServices.perms` 管不到采集器内部。
/// 覆盖生效时用同一平台构造器重建麦克风/房间麦，让「开始旁听/开始看对方」的真实采集路径也读到覆盖值。
/// 平台 API 只允许出现在本文件（铁律）；缺省构建与未设覆盖时原样返回。
#[cfg(all(target_os = "macos", feature = "e2e-hooks"))]
fn rebuild_mics_for_override(s: ptt_platform::PlatformServices) -> ptt_platform::PlatformServices {
    rebuild_mics_with(s, crate::e2e_hooks::perm_override())
}

/// [`rebuild_mics_for_override`] 的注入版（测试用）：覆盖值由调用方给出，不读环境变量。
#[cfg(all(target_os = "macos", feature = "e2e-hooks"))]
fn rebuild_mics_with(
    mut s: ptt_platform::PlatformServices,
    forced: Option<ptt_platform::PermState>,
) -> ptt_platform::PlatformServices {
    if forced.is_some() {
        s.mic = std::sync::Arc::new(ptt_platform_macos::mic_capture(std::sync::Arc::clone(
            &s.perms,
        )));
        s.room_mic = std::sync::Arc::new(ptt_platform_macos::mic_capture(std::sync::Arc::clone(
            &s.perms,
        )));
    }
    s
}

#[cfg(not(all(target_os = "macos", feature = "e2e-hooks")))]
fn rebuild_mics_for_override(s: ptt_platform::PlatformServices) -> ptt_platform::PlatformServices {
    s
}

/// 驱动安装/修复的管理员操作（唯一允许 `cfg(target_os)` 的工厂在此）。macOS 走 osascript 提权。
pub fn driver_admin() -> std::sync::Arc<dyn ptt_platform::DriverAdmin> {
    #[cfg(target_os = "macos")]
    {
        std::sync::Arc::new(ptt_platform_macos::MacDriverAdmin::new())
    }
    #[cfg(not(target_os = "macos"))]
    {
        std::sync::Arc::new(ptt_platform::unsupported::Unsupported)
    }
}

/// 进程的 `phys_footprint`（字节，含 Metal/GPU 缓冲，内存口径见 X-07）。非 macOS 或读不到返回 `None`（调用方回退 RSS）。
pub fn process_footprint_bytes(pid: u32) -> Option<u64> {
    #[cfg(target_os = "macos")]
    {
        ptt_platform_macos::process_phys_footprint(pid)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = pid;
        None
    }
}

/// 能力表：读真实平台服务的 `caps`（W2 起不再用 mock 能力表）。
pub fn caps() -> ptt_platform::PlatformCaps {
    services().caps.clone()
}

/// 把 `devices.virtual_mic_uid` / `devices.virtual_mic` 同步到平台虚拟麦探测与写入端。
/// 非 macOS 无操作（Windows 只有占位实现）。不触碰系统，只更新进程内目标。
pub fn set_virtual_mic_target(target: ptt_platform::vmic_guide::VirtualMicTarget) {
    #[cfg(target_os = "macos")]
    {
        ptt_platform_macos::native_virtual_mic().set_target(target);
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = target;
    }
}

/// 当前音频设备清单（含系统默认输入/输出）。阻塞调用（CoreAudio 查询），放 `spawn_blocking`。
/// macOS 取系统默认设备；其它平台只能列设备（无默认设备信息）。读不到返回 `None`。
pub fn audio_inventory() -> Option<ptt_platform::device_events::DeviceInventory> {
    use ptt_platform::device_events::DeviceInventory;
    #[cfg(target_os = "macos")]
    {
        use ptt_platform_macos::{DeviceSys, NativeDeviceSys};
        let sys = NativeDeviceSys::new();
        Some(DeviceInventory {
            devices: sys.devices().ok()?,
            default_input: sys.default_input().ok().flatten(),
            default_output: sys.default_output().ok().flatten(),
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        services()
            .output
            .list_devices()
            .ok()
            .map(|devices| DeviceInventory {
                devices,
                default_input: None,
                default_output: None,
            })
    }
}

/// 在系统文件管理器里定位并选中该文件（macOS 访达 `open -R`；Windows 资源管理器 `/select,`）。
/// 不等待、不读输出；不支持的平台返回 `Unsupported`，调用方降级为“告诉用户路径”。
pub fn reveal_in_file_manager(path: &std::path::Path) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg("-R")
            .arg(path)
            .spawn()
            .map(drop)
    }
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("explorer")
            .arg(format!("/select,{}", path.display()))
            .spawn()
            .map(drop)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = path;
        Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
    }
}

/// 用系统默认浏览器打开一个 URL（虚拟麦驱动官方下载页）。不等待、不读输出。
/// 不接受文件路径，避免把本地路径当链接打开。
pub fn open_url(url: &str) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(url)
            .spawn()
            .map(drop)
    }
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("cmd")
            .args(["/C", "start", ""])
            .arg(url)
            .spawn()
            .map(drop)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = url;
        Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
    }
}

/// 用系统默认方式打开一个文件（macOS `open`；Windows `start` 经 `cmd /C`）。不等待、不读输出。
/// 用于“去安装”虚拟麦：交给系统安装器，由用户自己确认安装与授权（不静默、不代填密码）。
pub fn open_path(path: &std::path::Path) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(path)
            .spawn()
            .map(drop)
    }
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("cmd")
            .args(["/C", "start", ""])
            .arg(path)
            .spawn()
            .map(drop)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = path;
        Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
    }
}

/// 本地 LLM 应用可能的安装位置（纯函数，便于在任何平台测试）。`home` = 用户主目录。
pub fn local_llm_install_paths(
    kind: ptt_translate::local::LocalKind,
    home: Option<&std::path::Path>,
) -> Vec<std::path::PathBuf> {
    use ptt_translate::local::LocalKind;
    use std::path::PathBuf;
    let mut v: Vec<PathBuf> = match kind {
        LocalKind::Ollama => [
            "/Applications/Ollama.app",
            "/usr/local/bin/ollama",
            "/opt/homebrew/bin/ollama",
        ]
        .iter()
        .map(PathBuf::from)
        .collect(),
        LocalKind::LmStudio => vec![PathBuf::from("/Applications/LM Studio.app")],
    };
    if let Some(h) = home {
        match kind {
            LocalKind::Ollama => {
                v.push(h.join("Applications/Ollama.app"));
                v.push(h.join(".ollama"));
            }
            LocalKind::LmStudio => {
                v.push(h.join("Applications/LM Studio.app"));
                v.push(h.join(".lmstudio"));
            }
        }
    }
    v
}

/// 本地 LLM 应用是否已安装（`HttpLocalProbe` 的 `installed` 检查：连接被拒时区分“未安装”与“未运行”）。
/// macOS 按常见安装位置探测；其它平台恒 false（Windows 只预留抽象）。
pub fn local_llm_installed(kind: ptt_translate::local::LocalKind) -> bool {
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
        local_llm_install_paths(kind, home.as_deref())
            .iter()
            .any(|p| p.exists())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = kind;
        false
    }
}

/// macOS 虚拟麦 / 自己耳机写入端的具体装配（原在 `speak::vmic::mac`，波 5 挪入工厂，`speak/` 不再引用平台 crate）。
/// 业务侧只经 `ptt_platform::VirtualMicOpener` 使用它们。
#[cfg(target_os = "macos")]
mod macos_vmic {
    use std::sync::{Arc, PoisonError};

    use crate::speak::vmic::{
        pick_headphone_target, HeadphoneTarget, HeadphoneTargetCache, PreferredOutput,
        HEADPHONE_TARGET_TTL,
    };
    use ptt_platform::{
        DeviceId, PResult, PlatformError, VirtualMicOpener, VirtualMicProvider, VirtualMicWriter,
    };
    use ptt_platform_macos::VmicOutput;

    pub struct MacVmicOpener {
        vmic: Arc<dyn VirtualMicProvider>,
    }

    impl MacVmicOpener {
        pub fn new(vmic: Arc<dyn VirtualMicProvider>) -> Self {
            Self { vmic }
        }
    }

    struct MacWriter(VmicOutput);

    impl VirtualMicWriter for MacWriter {
        fn push_pcm24k(&self, pcm: &[i16]) -> usize {
            self.0.writer().push_pcm24k(pcm)
        }
        fn flush(&self) -> usize {
            self.0.writer().flush()
        }
        fn check_alive(&self) -> PResult<()> {
            self.0.check_format_unchanged()
        }
        fn stats(&self) -> Option<ptt_platform::WriterStats> {
            Some(self.0.writer().stats())
        }
    }

    impl VirtualMicOpener for MacVmicOpener {
        fn open(&self) -> PResult<Arc<dyn VirtualMicWriter>> {
            // 区分「未安装」(DriverMissing) 与「已安装未加载」(DeviceNotReady)，后者不能冒充前者。
            let dev = self.vmic.device_for_open()?;
            Ok(Arc::new(MacWriter(VmicOutput::open(&dev)?)))
        }
    }

    /// 自己耳机（`devices.tts_out` 指定设备；未指定 = 系统默认输出）的写入端打开器：旁听朗读与演练监听共用（T-0056）。
    /// 复用 `VmicOutput`（任意输出设备的 CoreAudio IOProc + 24kHz→设备采样率重采样）；**真机未验证**。
    pub struct MacHeadphoneOpener {
        vmic: Arc<dyn VirtualMicProvider>,
        /// 用户偏好（`devices.tts_out_uid` / `devices.tts_out`）；配置变更时由平台事件泵更新，写入端校验时读取。
        preferred: Arc<std::sync::RwLock<PreferredOutput>>,
    }

    impl MacHeadphoneOpener {
        pub fn new(
            vmic: Arc<dyn VirtualMicProvider>,
            preferred: Arc<std::sync::RwLock<PreferredOutput>>,
        ) -> Self {
            Self { vmic, preferred }
        }

        fn preferred_now(&self) -> PreferredOutput {
            self.preferred
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        }

        fn pick(&self) -> PResult<HeadphoneTarget> {
            use ptt_platform_macos::{DeviceSys, NativeDeviceSys};
            let devices = NativeDeviceSys::new().devices()?;
            if let Some(id) = e2e_tts_target(&devices) {
                return Ok(HeadphoneTarget { id });
            }
            pick_headphone_target(
                current_default_output()?,
                &devices,
                self.vmic.device(),
                Some(&self.preferred_now()),
            )
        }
    }

    fn current_default_output() -> PResult<Option<ptt_platform::DeviceId>> {
        use ptt_platform_macos::{DeviceSys, NativeDeviceSys};
        NativeDeviceSys::new().default_output()
    }

    /// e2e 钩子 H7（`PTT_E2E_TTS_OUT`）：按名字取输出设备，**绕过**耳机类/虚拟设备安全闸。
    /// 只用于测试 app 从回环设备录回朗读音；缺省构建恒 `None`（`e2e_hooks::inert`）。
    /// 不按 `is_input` 过滤：回环设备同时有输入输出，会被标成 input。
    /// 也不排除虚拟麦：M2 要录回的设备只能是 2 声道的虚拟回环（本机即 BlackHole 2ch，正是默认虚拟麦），
    /// 而平台写入端只接受 2 声道；正常构建的“禁止写虚拟麦”规则不受影响（该钩子只存在于 e2e 构建）。
    fn e2e_tts_target(devices: &[ptt_platform::AudioDevice]) -> Option<ptt_platform::DeviceId> {
        let name = crate::e2e_hooks::tts_out_override()?;
        devices
            .iter()
            .find(|d| d.name == name)
            .map(|d| d.id.clone())
    }

    /// 解析“指定偏好”下的目标设备（换设备/插拔后由缓存过期触发重解析）。
    fn resolve_preferred(
        preferred: &Arc<std::sync::RwLock<PreferredOutput>>,
        vmic: &Arc<dyn VirtualMicProvider>,
    ) -> PResult<DeviceId> {
        use ptt_platform_macos::{DeviceSys, NativeDeviceSys};
        let p = preferred
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let devices = NativeDeviceSys::new().devices()?;
        if let Some(id) = e2e_tts_target(&devices) {
            return Ok(id);
        }
        pick_headphone_target(current_default_output()?, &devices, vmic.device(), Some(&p))
            .map(|t| t.id)
    }

    /// 写入端每个音频块调用的目标解析：未指定偏好时只读系统默认输出（低成本，保持原行为）；
    /// 指定偏好时才枚举设备，且经 TTL 缓存，避免实时音频路径上每块枚举 CoreAudio 设备列表。
    struct DesiredTarget {
        preferred: Arc<std::sync::RwLock<PreferredOutput>>,
        cache: HeadphoneTargetCache,
    }

    impl DesiredTarget {
        fn new(
            preferred: Arc<std::sync::RwLock<PreferredOutput>>,
            vmic: Arc<dyn VirtualMicProvider>,
        ) -> Self {
            let p = Arc::clone(&preferred);
            let v = Arc::clone(&vmic);
            let cache = HeadphoneTargetCache::new(
                HEADPHONE_TARGET_TTL,
                Box::new(move || resolve_preferred(&p, &v)),
            );
            Self { preferred, cache }
        }

        fn get(&self) -> PResult<DeviceId> {
            let set = self
                .preferred
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .is_set();
            if !set {
                return current_default_output()?
                    .ok_or_else(|| PlatformError::DeviceNotFound("default output".into()));
            }
            self.cache.get()
        }
    }

    /// 持有设备 id：偏好/默认输出换了（插拔耳机、改设置）→ `check_alive` 报错，上层丢弃重开到新的目标。
    struct MacHeadphoneWriter {
        out: VmicOutput,
        target: DeviceId,
        desired: DesiredTarget,
    }

    impl VirtualMicWriter for MacHeadphoneWriter {
        fn push_pcm24k(&self, pcm: &[i16]) -> usize {
            self.out.writer().push_pcm24k(pcm)
        }
        fn flush(&self) -> usize {
            self.out.writer().flush()
        }
        fn check_alive(&self) -> PResult<()> {
            if self.desired.get()? != self.target {
                return Err(PlatformError::DeviceLost);
            }
            self.out.check_format_unchanged()
        }
    }

    impl VirtualMicOpener for MacHeadphoneOpener {
        fn open(&self) -> PResult<Arc<dyn VirtualMicWriter>> {
            // 指定设备不可用 / 默认输出不可用都直接上抛：绝不静默改道到系统默认（WD-3/LE-1，
            // 默认是外放时会把译文外放给全会议室）。
            let pick = match self.pick() {
                Ok(p) => p,
                Err(e) => {
                    // 只记错误种类/原因码（不含文本、不含设备名以外的内容）。
                    tracing::warn!(target: "ptt::app", source = "tts_out", err = %e, "configured tts output unavailable");
                    return Err(e);
                }
            };
            let out = VmicOutput::open(&pick.id)?;
            let desired = DesiredTarget::new(Arc::clone(&self.preferred), Arc::clone(&self.vmic));
            Ok(Arc::new(MacHeadphoneWriter {
                out,
                target: pick.id,
                desired,
            }))
        }
    }
}

/// 虚拟麦写入端的打开器（发言链路的真实出口 `PcmSink` 经它写入）：macOS 用 CoreAudio IOProc 写 BlackHole；
/// 其它平台恒“驱动未装”。
pub fn vmic_opener() -> std::sync::Arc<dyn ptt_platform::VirtualMicOpener> {
    #[cfg(target_os = "macos")]
    {
        std::sync::Arc::new(macos_vmic::MacVmicOpener::new(std::sync::Arc::clone(
            &services().vmic,
        )))
    }
    #[cfg(not(target_os = "macos"))]
    {
        struct NoVmic;
        impl ptt_platform::VirtualMicOpener for NoVmic {
            fn open(
                &self,
            ) -> ptt_platform::PResult<std::sync::Arc<dyn ptt_platform::VirtualMicWriter>>
            {
                Err(ptt_platform::PlatformError::DriverMissing)
            }
        }
        std::sync::Arc::new(NoVmic)
    }
}

/// 自己耳机（`devices.tts_out` 指定设备，未指定 = 系统默认输出）的写入端打开器：旁听朗读与演练“自己耳机监听”共用（T-0056）。
/// 指定设备不可用时降级到系统默认并记日志；默认输出是虚拟麦本身时拒绝打开（不让朗读灌进会议）。
/// 其它平台恒“设备未找到”（Windows 只预留抽象）。
pub fn headphone_opener(
    preferred: std::sync::Arc<std::sync::RwLock<crate::speak::vmic::PreferredOutput>>,
) -> std::sync::Arc<dyn ptt_platform::VirtualMicOpener> {
    #[cfg(target_os = "macos")]
    {
        std::sync::Arc::new(macos_vmic::MacHeadphoneOpener::new(
            std::sync::Arc::clone(&services().vmic),
            preferred,
        ))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = preferred;
        struct NoHeadphone;
        impl ptt_platform::VirtualMicOpener for NoHeadphone {
            fn open(
                &self,
            ) -> ptt_platform::PResult<std::sync::Arc<dyn ptt_platform::VirtualMicWriter>>
            {
                Err(ptt_platform::PlatformError::DeviceNotFound(
                    "headphone output".into(),
                ))
            }
        }
        std::sync::Arc::new(NoHeadphone)
    }
}

/// 设备清单与采样率变化的来源（喂 `PlatformPump`）。macOS 取 CoreAudio 具体类型的 `inventory()`/`rate_events()`
/// （trait 里没有，见 FT-55）；其它平台只能列设备（无默认设备信息、无采样率事件）。须在 tokio 运行时内调用（起转发任务）。
pub fn device_feed() -> crate::composition::platform_events::DeviceFeed {
    use crate::composition::platform_events::DeviceFeed;
    #[cfg(target_os = "macos")]
    {
        let out = ptt_platform_macos::native_audio_output();
        let inv_src = std::sync::Arc::clone(&out);
        let mut rx = out.rate_events();
        let (tx, rates) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(r) => {
                        if tx.send((r.device, r.hz)).is_err() {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        DeviceFeed {
            inventory: std::sync::Arc::new(move || inv_src.inventory().ok()),
            rates: Some(rates),
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let output = std::sync::Arc::clone(&services().output);
        DeviceFeed {
            inventory: std::sync::Arc::new(move || {
                output.list_devices().ok().map(|devices| {
                    ptt_platform::device_events::DeviceInventory {
                        devices,
                        default_input: None,
                        default_output: None,
                    }
                })
            }),
            rates: None,
        }
    }
}

/// 应用激活策略（T-0026）。macOS：Accessory = 无 Dock 图标/菜单栏常驻，Regular = 普通应用；其它平台无此概念，空操作。
/// 失败只返回错误给调用方记录，不 panic。
pub fn set_activation_policy<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    kind: crate::tray::ActivationPolicyKind,
) -> tauri::Result<()> {
    #[cfg(target_os = "macos")]
    {
        use crate::tray::ActivationPolicyKind::{Accessory, Regular};
        app.set_activation_policy(match kind {
            Accessory => tauri::ActivationPolicy::Accessory,
            Regular => tauri::ActivationPolicy::Regular,
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (app, kind);
        Ok(())
    }
}

// ---------------------------------------------------------------- 快捷面板宿主（票 08，ADR 0019）

/// `tauri-nspanel` 插件：把 `WebviewPanelManager` 注册进 App，`to_panel()` 依赖它在状态里的单例。
/// 非 macOS 返回空插件（面板回落普通置顶窗口）。
pub fn panel_plugin<R: tauri::Runtime>() -> tauri::plugin::TauriPlugin<R> {
    #[cfg(target_os = "macos")]
    {
        tauri_nspanel::init()
    }
    #[cfg(not(target_os = "macos"))]
    {
        tauri::plugin::Builder::new("nspanel").build()
    }
}

/// 单个前台应用判定（macOS）：点击面板外后用它区分“点了自己别的窗口”（收起）与“点了别的 app”（保持打开，ADR 0019）。
pub fn frontmost_is_self() -> bool {
    #[cfg(target_os = "macos")]
    {
        ptt_platform_macos::window::frontmost_pid() == Some(std::process::id() as i32)
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

/// 显示快捷面板：不存在则创建（必须在 setup 之后调用——运行期事件循环已起），然后定位到菜单栏图标下方。
/// 非 macOS：回落普通置顶窗口。
pub fn show_panel<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> tauri::Result<()> {
    #[cfg(target_os = "macos")]
    {
        macos_panel::show(app)
    }
    #[cfg(not(target_os = "macos"))]
    {
        fallback_panel::show(app)
    }
}

/// 收起快捷面板：`hide` 而非 `close`（保留 WebView 与面板内状态；反复开合不重建）。
pub fn hide_panel<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    #[cfg(target_os = "macos")]
    {
        macos_panel::hide(app);
    }
    #[cfg(not(target_os = "macos"))]
    {
        fallback_panel::hide(app);
    }
}

/// 快捷面板此刻是否可见（不存在/非 macOS 回落窗口也照此回答）。
pub fn panel_visible<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> bool {
    #[cfg(target_os = "macos")]
    {
        macos_panel::visible(app)
    }
    #[cfg(not(target_os = "macos"))]
    {
        fallback_panel::visible(app)
    }
}

/// 菜单栏图标矩形（x, y, w, h）。
#[cfg(target_os = "macos")]
type TrayRect = (f64, f64, f64, f64);

/// 一块屏的可用区（逻辑像素、全局坐标：左侧屏的 x 可以是负数）。
/// 直接用 `overlay::Rect`：物理→逻辑的换算只在 `windows::work_area_of` 写一份（PWC-6）。
#[cfg(target_os = "macos")]
type WorkArea = crate::overlay::Rect;

/// 面板与屏幕可用区上下边各留的净空（逻辑像素）：上限 = 可用高 − 48。
#[cfg(target_os = "macos")]
const PANEL_SCREEN_MARGIN: f64 = 48.0;
/// 面板与菜单栏图标之间的竖直留缝（逻辑像素）。
#[cfg(target_os = "macos")]
const PANEL_TRAY_GAP: f64 = 6.0;
/// 取不到图标矩形时距可用区顶部的留缝（逻辑像素）。
#[cfg(target_os = "macos")]
const PANEL_TOP_GAP: f64 = 8.0;

/// 某块屏上的面板尺寸：宽取规格，高取默认与「该屏可用高 − 48」的较小者。
#[cfg(target_os = "macos")]
fn panel_size_on(spec: (f64, f64), screen_h: f64) -> (f64, f64) {
    (spec.0, spec.1.min(panel_max_on(screen_h)))
}

/// 面板高度上限：该屏可用高 − 48（上下各留 24）。
#[cfg(target_os = "macos")]
fn panel_max_on(screen_h: f64) -> f64 {
    (screen_h - PANEL_SCREEN_MARGIN).max(1.0)
}

/// 物理高度 → 逻辑高度：除以**窗口当前所在屏**的比例。换屏后拿目标屏的比例换算，
/// 会把旧屏留下的内容高放大 / 缩小（2× → 1× 会翻倍），首帧就会跳。
#[cfg(target_os = "macos")]
fn current_height_logical(physical_height: f64, window_scale: f64) -> Option<f64> {
    if !physical_height.is_finite() || physical_height <= 0.0 {
        return None;
    }
    let h = physical_height / window_scale.max(0.1);
    (h > 1.0).then_some(h)
}

/// 沿用前端按内容设的高度，但不得超**这块屏**的上限：面板换到矮屏后不能保持旧屏的高。
/// `default_h` 只用于还没有前端高度时（首次创建 / 读不到），不能拿它当上限，否则内容高过默认 640 会被压回。
#[cfg(target_os = "macos")]
fn panel_height_on(existing: Option<f64>, default_h: f64, max_h: f64) -> f64 {
    existing.unwrap_or(default_h).min(max_h)
}

/// 落点（逻辑像素、全局坐标）：菜单栏图标下方居中，水平与竖直都夹进**图标所在屏**的可用区。
/// 取不到图标矩形 → 该屏可用区顶部居中。左侧屏可用区的原点是负数，所以夹取的下界必须是 `work.x`
/// 而不是 0，否则弹窗会被拉回主屏。
#[cfg(target_os = "macos")]
fn panel_position_on(tray: Option<TrayRect>, work: WorkArea, size: (f64, f64)) -> (f64, f64) {
    let (x, y) = match tray {
        Some((tx, ty, tw, th)) => (tx + tw / 2.0 - size.0 / 2.0, ty + th + PANEL_TRAY_GAP),
        None => (work.x + (work.w - size.0) / 2.0, work.y + PANEL_TOP_GAP),
    };
    let max_x = (work.x + work.w - size.0).max(work.x);
    let max_y = (work.y + work.h - size.1).max(work.y);
    (x.clamp(work.x, max_x), y.clamp(work.y, max_y))
}

/// 菜单栏图标矩形（物理像素）。`TrayIcon::rect()` 在 macOS 上给的就是物理坐标，
/// 只有逻辑值才需要按主屏比例放大；物理值不再换算，也不再为它多读一次主屏。
#[cfg(target_os = "macos")]
fn tray_rect_physical<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> Option<TrayRect> {
    let rect = app.tray_by_id("main")?.rect().ok().flatten()?;
    let (x, y) = match rect.position {
        tauri::Position::Physical(p) => (f64::from(p.x), f64::from(p.y)),
        tauri::Position::Logical(p) => {
            let scale = primary_scale(app);
            (p.x * scale, p.y * scale)
        }
    };
    let (w, h) = match rect.size {
        tauri::Size::Physical(s) => (f64::from(s.width), f64::from(s.height)),
        tauri::Size::Logical(s) => {
            let scale = primary_scale(app);
            (s.width * scale, s.height * scale)
        }
    };
    Some((x, y, w, h))
}

#[cfg(target_os = "macos")]
fn primary_scale<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> f64 {
    app.primary_monitor()
        .ok()
        .flatten()
        .map(|m| m.scale_factor().max(0.1))
        .unwrap_or(1.0)
}

/// 一块屏在选屏时需要的全部信息。
#[cfg(target_os = "macos")]
#[derive(Debug, Clone, Copy)]
struct ScreenProbe {
    /// 物理边界（tao 按这块屏自己的 scale 从全局点坐标换算）。
    bounds: TrayRect,
    scale: f64,
    /// 菜单栏逻辑高度：工作区顶与屏顶之差。
    menu_bar: f64,
}

/// 选屏：图标中心落在哪块屏的**逻辑**矩形里，就返回那块屏的下标；不在任何屏内 → None（回退主屏）。
///
/// 图标矩形与屏边界都是「全局点坐标 × 各自屏的缩放」：2× 屏的物理范围会把 1× 屏上的图标也算进去
/// （合成布局 `mixed` 就是这样），所以每块屏先按自己的 scale 还原一份逻辑点再判归属；两块屏都命中时，
/// 用「图标高 / 菜单栏高 ≈ 这块屏的 scale」挑出真正的那块（图标按各自屏缩放，比例一混就分得开），不靠遍历顺序。
#[cfg(target_os = "macos")]
fn pick_monitor_index(screens: &[ScreenProbe], tray: TrayRect) -> Option<usize> {
    let (cx, cy) = (tray.0 + tray.2 / 2.0, tray.1 + tray.3 / 2.0);
    let mut best: Option<(usize, f64)> = None;
    for (i, s) in screens.iter().enumerate() {
        let inv = 1.0 / s.scale.max(0.1);
        let (lx, ly, lw, lh) = (
            s.bounds.0 * inv,
            s.bounds.1 * inv,
            s.bounds.2 * inv,
            s.bounds.3 * inv,
        );
        let inside = cx * inv >= lx && cx * inv < lx + lw && cy * inv >= ly && cy * inv < ly + lh;
        if !inside {
            continue;
        }
        // 图标是按它所在屏的比例缩放的：逻辑高 ≈ 该屏菜单栏高，所以「图标高 / 菜单栏高」应等于这块屏的
        // scale。按这个误差挑，两块屏菜单栏一样高也分得开。菜单栏高度为 0 表示这块屏当前不是菜单栏所在的
        // 那块（那块屏也不画状态项，图标不可能在它上面）：max(1.0) 只保证除法有限，此时误差远大于有菜单栏
        // 的候选屏，它会输给任何有信息的屏，不靠遍历顺序。
        let implied_scale = tray.3 / s.menu_bar.max(1.0);
        let err = (implied_scale - s.scale).abs();
        if best.is_none_or(|(_, e)| err < e) {
            best = Some((i, err));
        }
    }
    best.map(|(i, _)| i)
}

/// 面板该落在哪块屏：菜单栏图标中心点（物理坐标）所在的那块；取不到图标或没命中 → 主屏。
/// 连带返回图标矩形（物理）与这块屏的缩放——换算要用图标所在屏的比例，不是主屏的。
#[cfg(target_os = "macos")]
fn target_screen<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
) -> (Option<tauri::Monitor>, Option<TrayRect>, f64) {
    let tray = tray_rect_physical(app);
    let monitor = tray
        .and_then(|tray| {
            let monitors = app.available_monitors().ok()?;
            let screens: Vec<ScreenProbe> = monitors
                .iter()
                .map(|m| {
                    let p = m.position();
                    let s = m.size();
                    let scale = m.scale_factor().max(0.1);
                    let wa = m.work_area();
                    ScreenProbe {
                        bounds: (
                            f64::from(p.x),
                            f64::from(p.y),
                            f64::from(s.width),
                            f64::from(s.height),
                        ),
                        scale,
                        menu_bar: (f64::from(wa.position.y) - f64::from(p.y)) / scale,
                    }
                })
                .collect();
            let idx = pick_monitor_index(&screens, tray)?;
            monitors.into_iter().nth(idx)
        })
        .or_else(|| app.primary_monitor().ok().flatten());
    let scale = monitor
        .as_ref()
        .map(|m| m.scale_factor().max(0.1))
        .unwrap_or_else(|| primary_scale(app));
    (monitor, tray, scale)
}

/// 面板尺寸：宽取真源 360；高取默认 640 与**所在屏**可用高 − 48 的较小者。
/// 一块屏都拿不到（macOS 实际跑不到，总有主屏）时按规格原样返回，不拿规格高当屏高算限高。
#[cfg(target_os = "macos")]
fn panel_size_for(monitor: Option<&tauri::Monitor>) -> (f64, f64) {
    let spec = crate::windows::WindowKind::Panel.spec();
    match monitor {
        Some(m) => panel_size_on(spec.size, crate::windows::work_area_of(m).h),
        None => spec.size,
    }
}

/// 这块屏的面板高度上限；拿不到屏时不设上限（沿用前端按内容设的高度）。
#[cfg(target_os = "macos")]
fn panel_max_for(monitor: Option<&tauri::Monitor>) -> f64 {
    monitor
        .map(|m| panel_max_on(crate::windows::work_area_of(m).h))
        .unwrap_or(f64::INFINITY)
}

/// 面板落点（逻辑像素、全局坐标）：菜单栏图标下方居中，夹进图标所在屏的可用区；
/// 取不到图标矩形则该屏可用区顶部居中。写回窗口时乘 `scale` 取物理坐标——逻辑坐标会被按窗口
/// 当前屏（首次显示在主屏）换算，跨屏时就落错位置。
#[cfg(target_os = "macos")]
fn panel_position_for(
    tray: Option<TrayRect>,
    monitor: Option<&tauri::Monitor>,
    scale: f64,
    size: (f64, f64),
) -> (f64, f64) {
    let work = monitor
        .map(crate::windows::work_area_of)
        .unwrap_or(WorkArea {
            x: 0.0,
            y: 0.0,
            w: size.0,
            h: size.1,
        });
    let tray = tray.map(|(x, y, w, h)| (x / scale, y / scale, w / scale, h / scale));
    panel_position_on(tray, work, size)
}

#[cfg(target_os = "macos")]
// `tauri_panel!` 的 `panel_event!` 语法要求显式 `-> ()`，clippy 的 unused_unit 在此不可去。
#[allow(clippy::unused_unit)]
mod macos_panel {
    use super::{
        current_height_logical, panel_height_on, panel_max_for, panel_position_for, panel_size_for,
        target_screen,
    };
    use tauri::{Manager, Runtime};
    use tauri_nspanel::{
        tauri_panel, CollectionBehavior, ManagerExt, PanelBuilder, PanelLevel, StyleMask,
    };

    tauri_panel! {
        // 实测配置见 git 历史：可成为 key（Esc/IME 可用）但不是 main、
        // 浮动面板、失焦不隐藏。禁止同时设置 `move_to_active_space`（与 `can_join_all_spaces` 同设会抛异常崩溃）。
        panel!(QuickPanel {
            config: {
                can_become_key_window: true,
                can_become_main_window: false,
                is_floating_panel: true,
                hides_on_deactivate: false
            }
        })
        panel_event!(QuickPanelEvents {
            window_did_resign_key(notification: &NSNotification) -> ()
        })
    }

    fn label() -> &'static str {
        crate::windows::WindowKind::Panel.spec().label
    }

    /// 失焦后 120ms 再判断前台：`windowDidResignKey` 先于 AppKit 完成 App 切换，
    /// 立即读前台会误判“点了别的 app”为“还在自己这里”。只在自己仍是前台（点了自己别的窗口）才收起。
    fn schedule_outside_close<R: Runtime>(app: tauri::AppHandle<R>) {
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(120)).await;
            let h = app.clone();
            let _ = app.run_on_main_thread(move || {
                if super::frontmost_is_self() {
                    hide(&h);
                }
            });
        });
    }

    fn create<R: Runtime>(app: &tauri::AppHandle<R>) -> tauri::Result<()> {
        let spec = crate::windows::WindowKind::Panel.spec();
        let (monitor, _, _) = target_screen(app);
        let (w, h) = panel_size_for(monitor.as_ref());
        // 尺寸写成逻辑值：tauri-nspanel 把 Size::Physical 的数字原样交给 inner_size，
        // 而 inner_size 按逻辑像素处理——在 2× 屏上写物理值会把面板放大一倍。
        let panel = PanelBuilder::<R, QuickPanel<R>>::new(app, label())
            .url(tauri::WebviewUrl::App(spec.url.into()))
            .title(spec.title)
            .size(tauri::Size::Logical(tauri::LogicalSize::new(w, h)))
            .resizable(false)
            // 创建普通窗口的瞬间临时把激活策略设为 Prohibited，避免建窗动作抢走会议软件前台。
            .no_activate(true)
            .level(PanelLevel::Floating)
            .hides_on_deactivate(false)
            .collection_behavior(
                CollectionBehavior::new()
                    .can_join_all_spaces()
                    .full_screen_auxiliary(),
            )
            // 用 add 不用 replace：保留 Tauri 选好的结构样式，只加“非激活面板”。
            .add_style_mask(StyleMask::empty().nonactivating_panel())
            .with_window(|win| {
                win.visible(false)
                    .focused(false)
                    .decorations(false)
                    .transparent(true)
                    // wry 在 WKWebView 上实现 acceptsFirstMouse，第一下点击就直达面板内容（spike §3）。
                    .accept_first_mouse(true)
                    .always_on_top(true)
            })
            .build()?;
        let handler = QuickPanelEvents::new();
        let app_for_handler = app.clone();
        handler.window_did_resign_key(move |_| schedule_outside_close(app_for_handler.clone()));
        panel.set_event_handler(Some(handler.as_ref()));
        Ok(())
    }

    /// 当前窗口高度（逻辑像素）：前端按内容 `setSize` 后的值，再次打开面板时沿用，不能被默认 640 覆盖。
    /// 用**窗口当前所在屏**的比例还原：换屏时目标屏的比例可能不同，不能拿它来换算旧屏的高度。
    fn current_height<R: Runtime>(app: &tauri::AppHandle<R>) -> Option<f64> {
        let win = app.get_webview_window(label())?;
        let physical = f64::from(win.inner_size().ok()?.height);
        current_height_logical(physical, win.scale_factor().ok()?)
    }

    pub fn show<R: Runtime>(app: &tauri::AppHandle<R>) -> tauri::Result<()> {
        if app.get_webview_panel(label()).is_err() {
            create(app)?;
        }
        let panel = app
            .get_webview_panel(label())
            .map_err(|_| tauri::Error::WindowNotFound)?;
        // 一次取屏：尺寸、落点、当前高度都用同一块屏与同一个缩放，不各查一遍。
        let (monitor, tray, scale) = target_screen(app);
        let (w, default_h) = panel_size_for(monitor.as_ref());
        let max_h = panel_max_for(monitor.as_ref());
        // 高度随内容（票 47）：窗口已存在时沿用前端按内容设的高度，但夹到**这块屏**的上限。
        let h = panel_height_on(current_height(app), default_h, max_h);
        if let Some(win) = app.get_webview_window(label()) {
            // 落点是全局逻辑坐标，就按逻辑坐标写：tao 对 Physical 会按窗口**当前**屏的比例换算，
            // 窗口还停在另一块屏时那样换算会落错屏。
            let (x, y) = panel_position_for(tray, monitor.as_ref(), scale, (w, h));
            let _ = win.set_position(tauri::LogicalPosition::new(x, y));
            // 首帧就对（PWC-3）：先按目标屏把尺寸落好再显示，不能带着旧屏尺寸上屏后再跳一帧。
            // `LogicalSize` 直接按点写入，不经过窗口当前屏的缩放换算。
            let _ = win.set_size(tauri::Size::Logical(tauri::LogicalSize::new(w, h)));
        }
        panel.show();
        panel.order_front_regardless();
        Ok(())
    }

    pub fn hide<R: Runtime>(app: &tauri::AppHandle<R>) {
        if let Ok(panel) = app.get_webview_panel(label()) {
            panel.hide();
        }
    }

    pub fn visible<R: Runtime>(app: &tauri::AppHandle<R>) -> bool {
        app.get_webview_panel(label())
            .map(|p| p.is_visible())
            .unwrap_or(false)
    }
}

/// 非 macOS 回落：普通置顶 WebView 窗口（ADR 0019 降级路径；不抢焦点由 `always_on_top` + 不 `set_focus` 近似）。
#[cfg(not(target_os = "macos"))]
mod fallback_panel {
    use tauri::{Manager, Runtime, WebviewUrl, WebviewWindowBuilder};

    fn spec() -> crate::windows::WindowSpec {
        crate::windows::WindowKind::Panel.spec()
    }

    pub fn show<R: Runtime>(app: &tauri::AppHandle<R>) -> tauri::Result<()> {
        let spec = spec();
        if let Some(w) = app.get_webview_window(spec.label) {
            w.show()?;
            return Ok(());
        }
        WebviewWindowBuilder::new(app, spec.label, WebviewUrl::App(spec.url.into()))
            .title(spec.title)
            .inner_size(spec.size.0, spec.size.1)
            .resizable(false)
            .decorations(false)
            .transparent(spec.transparent)
            .always_on_top(true)
            .focused(false)
            .build()?;
        Ok(())
    }

    pub fn hide<R: Runtime>(app: &tauri::AppHandle<R>) {
        if let Some(w) = app.get_webview_window(spec().label) {
            let _ = w.hide();
        }
    }

    pub fn visible<R: Runtime>(app: &tauri::AppHandle<R>) -> bool {
        app.get_webview_window(spec().label)
            .and_then(|w| w.is_visible().ok())
            .unwrap_or(false)
    }
}

/// 把运行事件翻译成“Dock/Finder 再次点击应用”（macOS `RunEvent::Reopen`）；返回是否有可见窗口。其它事件/平台返回 None。
pub fn reopen_event(event: &tauri::RunEvent) -> Option<bool> {
    #[cfg(target_os = "macos")]
    {
        if let tauri::RunEvent::Reopen {
            has_visible_windows,
            ..
        } = event
        {
            return Some(*has_visible_windows);
        }
        None
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = event;
        None
    }
}

/// 注册单实例与开机自启插件（T-0026）。**单实例必须第一个注册**（插件按注册顺序运行，二次启动须在其余初始化前被拦下）。
/// 二次启动时回调在首个实例里执行（`on_second_instance`），第二个进程交出参数后立即退出，到不了 `run`。
/// autostart 默认不启用，只给登录项附加 [`crate::integration::LOGIN_LAUNCH_ARG`]；是否注册系统登录项由用户在设置里决定
/// （`integration::set_autostart`）。不支持的平台原样返回。
pub fn install_instance_and_autostart<R: tauri::Runtime>(
    builder: tauri::Builder<R>,
    on_second_instance: impl Fn(&tauri::AppHandle<R>) + Send + Sync + 'static,
) -> tauri::Builder<R> {
    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
    {
        builder
            .plugin(tauri_plugin_single_instance::init(
                move |app, _args, _cwd| on_second_instance(app),
            ))
            .plugin(
                tauri_plugin_autostart::Builder::new()
                    .arg(crate::integration::LOGIN_LAUNCH_ARG)
                    .build(),
            )
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        let _ = on_second_instance;
        builder
    }
}

/// `AutostartService` 的 autostart 插件实现（插件已由 [`install_instance_and_autostart`] 注册并管理状态）。
pub struct TauriAutostart<R: tauri::Runtime>(pub tauri::AppHandle<R>);

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
impl<R: tauri::Runtime> crate::integration::AutostartService for TauriAutostart<R> {
    fn is_enabled(&self) -> Result<bool, crate::integration::IntegrationError> {
        use tauri_plugin_autostart::ManagerExt;
        self.0
            .autolaunch()
            .is_enabled()
            .map_err(|e| crate::integration::IntegrationError::Autostart(e.to_string()))
    }
    fn enable(&self) -> Result<(), crate::integration::IntegrationError> {
        use tauri_plugin_autostart::ManagerExt;
        self.0
            .autolaunch()
            .enable()
            .map_err(|e| crate::integration::IntegrationError::Autostart(e.to_string()))
    }
    fn disable(&self) -> Result<(), crate::integration::IntegrationError> {
        use tauri_plugin_autostart::ManagerExt;
        self.0
            .autolaunch()
            .disable()
            .map_err(|e| crate::integration::IntegrationError::Autostart(e.to_string()))
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
impl<R: tauri::Runtime> crate::integration::AutostartService for TauriAutostart<R> {
    fn is_enabled(&self) -> Result<bool, crate::integration::IntegrationError> {
        Ok(false)
    }
    fn enable(&self) -> Result<(), crate::integration::IntegrationError> {
        Err(crate::integration::IntegrationError::Autostart(
            "unsupported platform".into(),
        ))
    }
    fn disable(&self) -> Result<(), crate::integration::IntegrationError> {
        Ok(())
    }
}

/// macOS 宿主权限探测：直接调用 tauri-plugin-macos-permissions 的检测/请求函数。
/// 不注册该插件（不向前端暴露其命令，因此无需在 capabilities 授权）；只覆盖麦克风/输入监控/辅助功能，
/// **不含系统音频录制**（走 `SystemAudioPermProbe`）。这些函数是不 await 的 async fn，用 `block_on` 在同步线程调用；
/// 不要在 tokio 运行时线程里直接调用（会嵌套 block_on），需要时放 `spawn_blocking`。
#[cfg(target_os = "macos")]
#[derive(Debug, Default)]
pub struct MacHostPermProbe;

#[cfg(target_os = "macos")]
impl crate::integration::HostPermProbe for MacHostPermProbe {
    fn is_granted(&self, perm: crate::integration::HostPerm) -> Option<bool> {
        use crate::integration::HostPerm::{Accessibility, InputMonitoring, Microphone};
        use tauri_plugin_macos_permissions as p;
        Some(tauri::async_runtime::block_on(async {
            match perm {
                Microphone => p::check_microphone_permission().await,
                InputMonitoring => p::check_input_monitoring_permission().await,
                Accessibility => p::check_accessibility_permission().await,
            }
        }))
    }
    fn request(
        &self,
        perm: crate::integration::HostPerm,
    ) -> Result<(), crate::integration::IntegrationError> {
        use crate::integration::HostPerm::{Accessibility, InputMonitoring, Microphone};
        use tauri_plugin_macos_permissions as p;
        tauri::async_runtime::block_on(async {
            match perm {
                Microphone => p::request_microphone_permission().await,
                InputMonitoring => p::request_input_monitoring_permission().await,
                Accessibility => {
                    p::request_accessibility_permission().await;
                    Ok(())
                }
            }
        })
        .map_err(crate::integration::IntegrationError::HostPerm)
    }
}

/// 无此类权限概念的平台：一律 `None`/成功空操作。
#[derive(Debug, Default)]
pub struct NoHostPermProbe;

impl crate::integration::HostPermProbe for NoHostPermProbe {
    fn is_granted(&self, _perm: crate::integration::HostPerm) -> Option<bool> {
        None
    }
    fn request(
        &self,
        _perm: crate::integration::HostPerm,
    ) -> Result<(), crate::integration::IntegrationError> {
        Ok(())
    }
}

/// 会议检测探针（U8 15c）：macOS 用 `MacMeetingProbe`，其它平台读不到（恒 `None`）。
pub fn meeting_probe() -> std::sync::Arc<dyn ptt_platform::meeting::MeetingProbe> {
    #[cfg(target_os = "macos")]
    {
        std::sync::Arc::new(ptt_platform_macos::MacMeetingProbe)
    }
    #[cfg(not(target_os = "macos"))]
    {
        std::sync::Arc::new(ptt_platform::meeting::UnsupportedMeetingProbe)
    }
}

/// 当前平台的宿主权限探测实现。
pub fn host_perm_probe() -> Box<dyn crate::integration::HostPermProbe> {
    #[cfg(target_os = "macos")]
    {
        Box::new(MacHostPermProbe)
    }
    #[cfg(not(target_os = "macos"))]
    {
        Box::new(NoHostPermProbe)
    }
}

/// 字幕浮层面板抽象（T-0014）。macOS 由 tauri-nspanel 实现（非激活面板、盖全屏、setSharingType），
/// 其它平台/未启用依赖时用 `NoopOverlayPanel`。平台相关代码只放此模块或 crates/platform-macos。
pub trait OverlayPanel: Send + Sync {
    fn show(&self);
    fn hide(&self);
    fn set_level(&self, level: crate::overlay::OverlayLevel);
    fn restore_position(&self, pos: &crate::overlay::SavedPosition);
    /// 把窗口左上角移到全局逻辑坐标（T-0041：显示器回落/跟随屏幕）。
    fn move_to(&self, x: f64, y: f64);
    /// 设置全屏/Spaces/Stage Manager 相关的窗口集合行为（T-0041）。
    fn set_space_behavior(&self, behavior: &crate::overlay::SpaceBehavior);
    /// 共享屏幕/录屏时是否把本窗口排除在画面之外（尽力而为，对 ScreenCaptureKit/OBS 不保证，UI设计 §23.4）。
    fn set_hidden_from_capture(&self, _hidden: bool) {}
}

/// 空实现：什么都不做（nspanel 依赖未启用时的默认值）。
#[derive(Debug, Default)]
pub struct NoopOverlayPanel;

impl OverlayPanel for NoopOverlayPanel {
    fn show(&self) {}
    fn hide(&self) {}
    fn set_level(&self, _level: crate::overlay::OverlayLevel) {}
    fn restore_position(&self, _pos: &crate::overlay::SavedPosition) {}
    fn move_to(&self, _x: f64, _y: f64) {}
    fn set_space_behavior(&self, _behavior: &crate::overlay::SpaceBehavior) {}
}

/// 浮层/悬浮球的真实面板（U8 15a）：包一个 Tauri 窗口（按 label 取），原生样式经 `ptt_platform_macos::window`
/// 设置（层级/跨 Space/全屏可见/共享可见性），非 macOS 只做 Tauri 通用部分。
/// 路线说明：未引入 tauri-nspanel（无联网批准，N-100），非激活由窗口 `focusable(false)` 承担（悬浮球）。
pub struct TauriOverlayPanel {
    app: tauri::AppHandle,
    label: &'static str,
}

/// 创建指定窗口的面板。
pub fn overlay_panel(
    app: &tauri::AppHandle,
    label: &'static str,
) -> std::sync::Arc<dyn OverlayPanel> {
    std::sync::Arc::new(TauriOverlayPanel {
        app: app.clone(),
        label,
    })
}

/// 窗口键盘焦点的真实驱动（前端整体设计批 0，04 册 F2/F3）：取键 = 记录前台应用 → `set_focusable(true)` →
/// `set_focus`（tao 会激活 Accessory 应用并 makeKeyAndOrderFront）；还键 = 前台仍是本应用时把键盘还给取键前的应用。
/// 路线说明：不引入 tauri-nspanel（N-100 待裁定），用 Tauri 公开 API + 已登记的 objc2-app-kit（`ptt_platform_macos::window`）。
pub struct TauriKeyDriver {
    pub app: tauri::AppHandle,
}

impl crate::window_key::KeyDriver for TauriKeyDriver {
    fn grab(&self, label: &str) -> Result<crate::window_key::PrevApp, crate::window_key::KeyFail> {
        use crate::window_key::KeyFail;
        let w =
            tauri::Manager::get_webview_window(&self.app, label).ok_or(KeyFail::WindowMissing)?;
        #[cfg(target_os = "macos")]
        let prev = ptt_platform_macos::window::frontmost_other_than_self();
        #[cfg(not(target_os = "macos"))]
        let prev = None;
        // 取键前先让窗口“可成为 key”（悬浮窗/确认窗默认不可聚焦的情形）；失败不致命，set_focus 才是判据。
        let _ = w.set_focusable(true);
        w.show().map_err(|_| KeyFail::WindowMissing)?;
        w.set_focus().map_err(|_| KeyFail::Timeout)?;
        Ok(prev)
    }

    fn give_back(&self, label: &str, prev: crate::window_key::PrevApp) {
        // F4：不可聚焦的窗口（字幕窗/悬浮球/确认窗）取过键后复位为不可聚焦，免得之后点它就激活本应用、抢走会议软件前台。
        if let Some(w) = tauri::Manager::get_webview_window(&self.app, label) {
            let restore = crate::windows::WindowKind::ALL
                .into_iter()
                .find(|k| k.spec().label == label)
                .is_some_and(|k| !k.focusable());
            if restore {
                let _ = w.set_focusable(false);
            }
        }
        #[cfg(target_os = "macos")]
        if let Some(pid) = prev {
            let app = self.app.clone();
            // AppKit 激活放主线程；是否真还由 `restore_frontmost` 判断（前台已是别的应用则不动）。
            let _ = app.run_on_main_thread(move || {
                let _ = ptt_platform_macos::window::restore_frontmost(pid);
            });
        }
        #[cfg(not(target_os = "macos"))]
        let _ = prev;
    }
}

/// 当前显示器清单（逻辑像素、全局坐标、左上原点）。实现与泛型版 `windows::monitors_of` 共用。
pub fn app_monitors(app: &tauri::AppHandle) -> Vec<crate::overlay::Monitor> {
    crate::windows::monitors_of(app)
}

impl TauriOverlayPanel {
    fn window(&self) -> Option<tauri::WebviewWindow> {
        tauri::Manager::get_webview_window(&self.app, self.label)
    }

    /// 在主线程对窗口的原生句柄执行 `f`（AppKit 只能在主线程调用）。
    #[cfg(target_os = "macos")]
    fn with_ns(&self, f: impl FnOnce(*mut std::ffi::c_void) + Send + 'static) {
        let (app, label) = (self.app.clone(), self.label);
        let r = self.app.run_on_main_thread(move || {
            if let Some(w) = tauri::Manager::get_webview_window(&app, label) {
                if let Ok(p) = w.ns_window() {
                    f(p);
                }
            }
        });
        if let Err(e) = r {
            tracing::warn!(target: "ptt::app", err = %e, "overlay native style dispatch failed");
        }
    }
}

impl OverlayPanel for TauriOverlayPanel {
    fn show(&self) {
        if let Some(w) = self.window() {
            let _ = w.show();
        }
    }
    fn hide(&self) {
        if let Some(w) = self.window() {
            let _ = w.hide();
        }
    }
    fn set_level(&self, level: crate::overlay::OverlayLevel) {
        #[cfg(target_os = "macos")]
        {
            let raw = level.raw_level();
            self.with_ns(move |p| ptt_platform_macos::window::set_level(p, raw));
        }
        #[cfg(not(target_os = "macos"))]
        let _ = level;
    }
    fn restore_position(&self, pos: &crate::overlay::SavedPosition) {
        let Some(w) = self.window() else { return };
        let sf = w.scale_factor().unwrap_or(1.0).max(0.1);
        let size = w
            .outer_size()
            .map(|s| (f64::from(s.width) / sf, f64::from(s.height) / sf))
            .unwrap_or((0.0, 0.0));
        if let Some((x, y)) = crate::overlay::restore_position(pos, size, &app_monitors(&self.app))
        {
            self.move_to(x, y);
        }
    }
    fn move_to(&self, x: f64, y: f64) {
        if let Some(w) = self.window() {
            let _ = w.set_position(tauri::LogicalPosition::new(x, y));
        }
    }
    fn set_space_behavior(&self, behavior: &crate::overlay::SpaceBehavior) {
        #[cfg(target_os = "macos")]
        {
            let f = ptt_platform_macos::window::WindowFlags {
                join_all_spaces: behavior.join_all_spaces,
                full_screen_auxiliary: behavior.full_screen_auxiliary,
                stationary: behavior.stationary,
                ignores_cycle: behavior.ignores_cycle,
            };
            let keep = !behavior.hides_on_deactivate;
            self.with_ns(move |p| {
                ptt_platform_macos::window::set_collection(p, f);
                if keep {
                    ptt_platform_macos::window::set_no_hide_on_deactivate(p);
                }
            });
        }
        #[cfg(not(target_os = "macos"))]
        let _ = behavior;
    }
    fn set_hidden_from_capture(&self, hidden: bool) {
        #[cfg(target_os = "macos")]
        self.with_ns(move |p| ptt_platform_macos::window::set_hidden_from_capture(p, hidden));
        #[cfg(not(target_os = "macos"))]
        let _ = hidden;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #169 MPP-4：落点纯几何按「图标矩形 + 该屏可用区」算，跨屏坐标（含负数原点）不被拉回主屏。
    #[cfg(target_os = "macos")]
    #[test]
    fn panel_position_stays_on_the_screen_its_icon_is_on() {
        let size = (360.0, 640.0);
        // 主屏（1920×1080，菜单栏占 25）：图标在右上角 → 水平居中于图标、离菜单栏 6px。
        let primary = WorkArea {
            x: 0.0,
            y: 25.0,
            w: 1920.0,
            h: 1055.0,
        };
        let p = panel_position_on(Some((1600.0, 0.0, 24.0, 24.0)), primary, size);
        assert_eq!(p, (1432.0, 30.0));
        // 贴右边缘夹进本屏。
        let p = panel_position_on(Some((1900.0, 0.0, 24.0, 24.0)), primary, size);
        assert_eq!(p, (1560.0, 30.0), "右边缘不能出屏");
        // 右侧外接屏（2×，逻辑可用区 x=960 起）：夹取用这块屏的原点与宽度，不回主屏。
        let right = WorkArea {
            x: 960.0,
            y: 0.0,
            w: 1280.0,
            h: 700.0,
        };
        let short = panel_size_on(size, right.h);
        assert!(
            (short.1 - 640.0).abs() < 1e-6,
            "700 − 48 = 652 高于默认 640，默认高不被夹：{short:?}"
        );
        let p = panel_position_on(Some((1955.0, 0.0, 24.0, 24.0)), right, short);
        assert!(
            (p.0 - 1787.0).abs() < 1e-6 && (p.1 - 30.0).abs() < 1e-6,
            "{p:?}"
        );
        assert!(
            p.0 >= right.x && p.0 + short.0 <= right.x + right.w,
            "不跨屏"
        );
        // 贴这块屏的右边缘：夹到本屏右边界（960+1280-360），不是主屏的 1920-360。
        let p = panel_position_on(Some((2210.0, 0.0, 24.0, 24.0)), right, short);
        assert_eq!(p.0, 1880.0);
        // 主屏左侧的外接屏（负坐标原点）：x 可以为负，不能被夹到 0。
        let left = WorkArea {
            x: -1920.0,
            y: 25.0,
            w: 1920.0,
            h: 1055.0,
        };
        let p = panel_position_on(Some((-1900.0, 0.0, 24.0, 24.0)), left, size);
        assert_eq!(p, (-1920.0, 30.0));
        assert!(p.0 < 0.0, "左侧屏的落点是负坐标");
        // MPP-5：取不到图标矩形 → 该屏可用区顶部居中。
        let p = panel_position_on(None, primary, size);
        assert_eq!(p, (780.0, 33.0));
    }

    /// #169 MPP-4：限高只看所在屏的可用高，且不短于内容所需之外（默认 640 是上限）。
    #[cfg(target_os = "macos")]
    #[test]
    fn panel_height_uses_the_target_screen() {
        assert_eq!(panel_size_on((360.0, 640.0), 1080.0), (360.0, 640.0));
        // 一块屏都拿不到：按规格原样返回，不拿规格高当屏高算限高（否则会缩成 448）。
        assert_eq!(panel_size_for(None), (360.0, 640.0));
        // 800 − 48 = 752 > 默认 640：默认高不被夹。
        assert_eq!(panel_size_on((360.0, 640.0), 800.0), (360.0, 640.0));
        // 极矮屏：高度夹到可用高 − 48，落点也不会把面板顶出屏幕底。
        let tiny = WorkArea {
            x: 0.0,
            y: 25.0,
            w: 1920.0,
            h: 300.0,
        };
        let size = panel_size_on((360.0, 640.0), tiny.h);
        assert!((size.1 - 252.0).abs() < 1e-6, "{size:?}");
        // 图标在很高处：落点被夹到可用区底部（25+300-252），不会把面板顶出屏幕。
        let p = panel_position_on(Some((1600.0, 200.0, 24.0, 24.0)), tiny, size);
        assert!((p.1 - 73.0).abs() < 1e-6, "{p:?}");
        // 沿用前端高度时不越过这块屏的上限：600 高的面板换到可用高 400 的屏，要夹到 400。
        assert_eq!(panel_height_on(Some(600.0), 640.0, 400.0), 400.0);
        assert_eq!(panel_height_on(Some(300.0), 640.0, 400.0), 300.0);
        assert_eq!(panel_height_on(None, 448.0, 448.0), 448.0);
        // 内容高过默认 640 时不能被默认值压回：上限只由这块屏的可用高决定（PWC-4）。
        assert_eq!(panel_height_on(Some(700.0), 640.0, 756.0), 700.0);
        // 物理高度按**窗口所在屏**的比例还原：2× 屏上 1400 物理 = 700 逻辑，1× 换算会翻倍。
        assert_eq!(current_height_logical(1400.0, 2.0), Some(700.0));
        assert_eq!(current_height_logical(700.0, 1.0), Some(700.0));
        assert_eq!(current_height_logical(0.0, 2.0), None);
        assert_eq!(current_height_logical(1.0, 1.0), None);
    }

    /// #169 MPP-4：选屏在混合 DPI 下也要选对。本机实测布局验真实坐标下的选屏（它只抓「永远返回第一块
    /// 屏」：两块屏逻辑矩形不相交，没有混合 DPI 的歧义）；混合 DPI 的重叠与 tie-break 用两块合成布局验。
    ///
    /// 实测：2× 内置屏（1800×1169 点 = 3600×2338 物理，全局点原点 y=1440；`frame` 高 1169 减
    /// `visibleFrame` 高 1130 → 菜单栏 39；状态项窗口 39 点 = 78 物理）与 1× 外接屏 Q27V3
    /// （2560×1440 点，CG 原点 x=-503；它不当前活动时 `visibleFrame == frame`，按代码算菜单栏 0，
    /// 状态项窗口 30 点 = 30 物理）。
    ///
    /// 注意：这套真实布局里两块屏的逻辑矩形（0,1440,1800,1169 与 -503,0,2560,1440）互不相交，任何图标中心
    /// 都只有一个候选，所以 tie-break 在本机上不可达；它的两条断言在下面 `same_bar` 合成布局里验。
    #[cfg(target_os = "macos")]
    #[test]
    fn panel_goes_to_the_screen_under_the_icon() {
        let screens = [
            ScreenProbe {
                bounds: (0.0, 2880.0, 3600.0, 2338.0),
                scale: 2.0,
                menu_bar: 39.0,
            },
            ScreenProbe {
                bounds: (-503.0, 0.0, 2560.0, 1440.0),
                scale: 1.0,
                menu_bar: 0.0,
            },
        ];
        // 外接屏上的图标：逻辑点 (1000, 12)，1× 缩放后物理也是 (1000, 12)。本机两块屏的逻辑矩形不相交，
        // 唯一候选就是外接屏——这条抓的是「永远返回第一块屏」，不是混合 DPI 误判（那由下面 `mixed` 验）。
        assert_eq!(
            pick_monitor_index(&screens, (1000.0, 12.0, 30.0, 30.0)),
            Some(1),
            "外接屏上的图标不能回主屏"
        );
        // 内置屏上的图标：全局逻辑点 (1700, 1459)，2× → 物理 (3400, 2918)；图标高 78 = 状态项窗口 39 点 × 2。
        assert_eq!(
            pick_monitor_index(&screens, (3400.0, 2918.0, 78.0, 78.0)),
            Some(0)
        );
        // 合成布局（不是本机布局）：2× 内置屏 3024×1964 物理 = 1512×982 点，右边接 1× 屏（全局点 x=1512 起）。
        // 两块屏的物理范围在 1512..3024 重叠，外接屏图标 (2000, 12) 的物理坐标落进两边；按各自 scale 还原
        // 逻辑点后两边仍都命中，靠「图标高 / 菜单栏高」= 24/25 ≈ 1 选出 1× 那块，不靠遍历顺序。
        let mixed = [
            ScreenProbe {
                bounds: (0.0, 0.0, 3024.0, 1964.0),
                scale: 2.0,
                menu_bar: 25.0,
            },
            ScreenProbe {
                bounds: (1512.0, 0.0, 1920.0, 1080.0),
                scale: 1.0,
                menu_bar: 25.0,
            },
        ];
        assert_eq!(
            pick_monitor_index(&mixed, (2000.0, 12.0, 24.0, 24.0)),
            Some(1),
            "1× 外接屏上的图标不能判回 2× 内置屏"
        );
        // 2× 屏上的图标：物理 (2800, 25) 逻辑还原成 (1400, 12.5)，落回内置屏；两块屏都命中时，
        // 图标高 50 / 菜单栏 25 = 2 对上 2× 那块。
        assert_eq!(
            pick_monitor_index(&mixed, (2800.0, 25.0, 50.0, 50.0)),
            Some(0),
            "2× 内置屏上的图标"
        );
        // 下面是合成布局（不是本机布局），只为覆盖 tie-break：两块屏菜单栏一样高（都是 25）时，
        // 图标高 / 菜单栏高 应等于该屏 scale，两个方向都要分得开。
        let same_bar = [
            ScreenProbe {
                bounds: (0.0, 0.0, 3600.0, 2338.0),
                scale: 2.0,
                menu_bar: 25.0,
            },
            ScreenProbe {
                bounds: (1800.0, 0.0, 2560.0, 1440.0),
                scale: 1.0,
                menu_bar: 25.0,
            },
        ];
        assert_eq!(
            pick_monitor_index(&same_bar, (2000.0, 12.0, 25.0, 25.0)),
            Some(1),
            "1× 屏上的图标"
        );
        assert_eq!(
            pick_monitor_index(&same_bar, (1000.0, 25.0, 50.0, 50.0)),
            Some(0),
            "2× 屏上的图标"
        );
        // 图标中心不在任何屏内 → None（回退主屏）。
        assert_eq!(
            pick_monitor_index(&screens, (9000.0, 9000.0, 24.0, 24.0)),
            None
        );
    }

    #[cfg(all(target_os = "macos", feature = "e2e-hooks"))]
    #[test]
    fn e2e_denied_override_blocks_real_capture_start_before_device_open() {
        use ptt_platform::{MicOpts, PermKind, PermState, PlatformError};
        // 「开始旁听/开始看对方」直接 `MicCapture::start`；采集器内部按构造时捕获的权限闭包判
        // 「Denied 不开设备」。这里断言覆盖层进到了那条真实路径（不是只改 perms_check/授权请求），
        // 且判定发生在打开设备之前（不会真的占用麦克风）。
        // 覆盖值走注入参数，不改进程环境：同进程 `cargo test` 下不会与其它读环境的用例互相干扰。
        let s = rebuild_mics_with(
            crate::e2e_hooks::wrap_perms_with(
                ptt_platform_macos::services(),
                Some(PermState::Denied),
            ),
            Some(PermState::Denied),
        );
        let err = s
            .mic
            .start(MicOpts::default())
            .expect_err("denied 时发言麦不得开设备");
        assert!(
            matches!(err, PlatformError::PermissionDenied(PermKind::Microphone)),
            "{err:?}"
        );
        let err = s
            .room_mic
            .start(MicOpts::default())
            .expect_err("denied 时房间麦同样不得开设备");
        assert!(
            matches!(err, PlatformError::PermissionDenied(PermKind::Microphone)),
            "{err:?}"
        );
    }

    #[test]
    fn local_llm_install_paths_cover_system_and_user_locations() {
        use ptt_translate::local::LocalKind;
        let home = std::path::Path::new("/Users/someone");
        let o = local_llm_install_paths(LocalKind::Ollama, Some(home));
        assert!(o.contains(&std::path::PathBuf::from("/Applications/Ollama.app")));
        assert!(o.contains(&home.join(".ollama")));
        let l = local_llm_install_paths(LocalKind::LmStudio, None);
        assert_eq!(
            l,
            vec![std::path::PathBuf::from("/Applications/LM Studio.app")]
        );
        // 不存在的路径 → 未安装（不 panic）
        // 允许丢弃：测试装配返回值不参与断言
        let _ = local_llm_installed(LocalKind::LmStudio);
    }

    #[test]
    fn noop_panel_is_callable() {
        let p = NoopOverlayPanel;
        p.show();
        p.hide();
        p.set_level(crate::overlay::OverlayLevel::Status);
        p.restore_position(&crate::overlay::SavedPosition {
            monitor_id: "A".into(),
            rel_x: 0.0,
            rel_y: 0.0,
        });
        p.move_to(1.0, 2.0);
        p.set_space_behavior(&crate::overlay::SpaceBehavior::OVERLAY);
    }
}
