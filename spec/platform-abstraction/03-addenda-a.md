# 平台抽象层规范（跨平台接口，v1 仅实现 macOS）·权限探测、新增平台能力与扩展规则

> 主题：权限探测、新增平台能力与扩展规则｜条数：4｜最后整理：2026-10-30

## 6. 与现有文档的对应
- 08 §3 crate 表中的 `platform` 即本文 trait；`app` 负责工厂与会话侧装配。
- 08 §7.2 的两处修订已吸收：`PermState::NotApplicable`；`CaptureHandle.effective_exclude_self`。
- IPC 新增命令 `get_platform_caps() -> PlatformCaps`（见 ipc.md 末尾），前端据此决定：是否显示"虚拟声卡"步骤、授权步骤的内容、修饰键显示、托盘/菜单栏用词、是否可穿透等。
- 前端词表通过 `modifier_labels`、`secret_store_name`、`tray_kind` 取词（07 §19）。


## 附：系统音频权限探测（T-0013）
- trait `SystemAudioPermProbe { preflight() -> TccPreflight{Granted,Denied,NotDetermined,Unavailable}; try_create_tap() -> Result<TapProbe{Verified,Unverified}> }`，与 `PermissionManager` 并列，定义在 `ptt-platform::perm_probe`，mock 为 `MockPermProbe`。
- `probe_system_audio(probe, mode)`：先用私有 `TCCAccessPreflight("kTCCServiceAudioCapture")`（0 授予/1 拒绝/2 未决定/-1 失败→`Unavailable`）；结论明确直接返回；`Unavailable` 时：`ProbeMode::Passive` 返回 `NotDetermined`（不触发弹窗），`ProbeMode::Active` 回退为尝试创建 tap（`Verified`→Granted，`Unverified`→NotDetermined，PermissionDenied→Denied，其他错误→NotDetermined；可能触发系统授权弹窗，仅在用户主动点“检测/授权”时使用）。
- **局限（必须真机核实）**：无“系统音频录制”权限时 tap 可能仍创建成功、只是数据全零，所以“创建成功”不能断言 Granted。platform-macos 的 `try_create_tap` 不拉流验证数据，成功恒返回 `Unverified`（→NotDetermined）；仅当 tap 创建报错被拒才得 Denied。只有短时拉流并确认非全零的实现才可返回 `Verified`。真机核实“tap 在权限被拒时的返回（报错还是全零）”为必过项（真机验收 T-0013），结论回写本节后再决定是否实现拉流验证。
- macOS 的 preflight 已改为真实 dlsym 调用私有 `TCCAccessPreflight`（W4；`MacSystemAudioPermProbe::native`），符号/框架缺失时返回 `Unavailable` 回退；符号在 15.x 上是否可用待真机验证（T-0013 与「W4 平台服务」待真机验收）。

## 附：新增平台能力（ux-reliability / ux-meeting，ADR-0008）
- **设备标识**：`AudioDevice` 增 `uid: String`（稳定标识，优先于名称）与 `transport: Transport{BuiltIn,Usb,Bluetooth,Virtual,Aggregate,Other}`；`devices.*_uid` 配置按 uid 匹配，`devices.mic_prefer_builtin` 在蓝牙输出时强制内置麦。
- **电源/睡眠事件**：`PowerEvents` 流：`Sleep` / `Wake` → 核心事件 `SystemSleep/SystemWake`；休眠并入设备中断族用于 GE-2；`PowerAssertion`（RAII）：会议进行中持有以防空闲睡眠（`power.prevent_idle_sleep`）。
- **人不在场事实来源（GE-2，2026-11-11 必须修）**：平台层提供两组**系统事实**，不做业务判断：①`UserIdleMonitor`：`idle_seconds() -> u64`（`CGEventSourceSecondsSinceLastEventType(kCGEventSourceStateHIDSystemState, kCGAnyInputEventType)`；按**墙钟**返回，睡眠期间照常累计）；②`ScreenLockState`：`locked() -> bool`（`CGSessionCopyCurrentDictionary` 的 `CGSSessionScreenIsLocked`）。两组事实都由 app 层心跳轮询（约 500ms，不另开平台事件流），锁屏与休眠共用同一处理；app 层据此判定「人不在场」并停记录、给回执；平台层不自行停记录、不删内容。macOS 实现放 `platform-macos`，Windows 预留 `Unsupported`。
- **热状态**：`thermal_state() -> Nominal|Fair|Serious|Critical`，变化推送 `ThermalChanged`。
- **网络路径**：`network_path() -> {online, kind: Wifi|Ethernet|Cellular|Other}` 与变化流 → `NetworkPath`。
- **`virtual_mic_in_use() -> Result<bool>`**：虚拟麦当前是否被其他进程打开作输入（未验证，M1 实测；`PlatformCaps.virtual_mic_in_use` 标记可用性）。语义边界（T-0032 ⑧）：macOS 实现为 `kAudioDevicePropertyDeviceIsRunningSomewhere`，**只说明设备上有 IO 在运行**，无法区分进程（含本进程自己的输出流），因此上层只能说“在被读”，不得断言“会议软件已选择”；app 层 `meeting_ux::probe_vmic` 把 `Ok(true/false)`/`Unsupported`/其它错误映射为 core 的 `VmicProbe`，由 `ptt_core::ptt_ux::vmic_watch::VmicWatcher` 判定提示（本进程输出流打开时不下结论）。
- **确认期临时键与热键校验**（T-0032，`hotkey_logic` + app `meeting_ux`；2026-12-03 票 01 修订）：确认态才经 `TempKeyScope::register` 逐个注册 `hotkeys.confirm_send/confirm_discard/confirm_retranslate`（Drop 即注销）。**某个键注册失败只影响该键**（其余键照常可用），失败按真实配置键名上报 `hotkey_failed`，同一个坏键位不重复上报；失败时面板按钮仍可用。配置热更新时确认键同步重新注册（失败回滚该键旧键位）；`meeting_ux::check_hotkey_config` 对 11 个全局键（不含面板内的 `send/discard`）做合法性 + 应用内重复 + 保留键冲突检测，供设置页录入与 [测试] 使用；`hotkeys.panic`（⌃⌥X）要求 `PanicStop` 同时投递给 speak 与 listen 两条链路。
- 以上在 Windows 预留为 `Unsupported`；前端读 `platform_caps`，不做平台判断。

## 附：新增平台的扩展规则与补全清单（ADR-0010）
- 新增平台 = 新增 `crates/platform-<os>` + 工厂一个 cfg 分支 + `PlatformId` 枚举值；业务 crate 与前端零改动。
- 各平台逐 trait 的补全清单、标准步骤与验收随新平台开工单登记；未核实项开工前先 spike。
- `scripts/check-platform-isolation.sh` 自动发现 `crates/*`：非 `platform`、`platform-*` 的均视为业务 crate，强制无 `cfg(target_os)`、无平台依赖、只依赖 `ptt-core`/`ptt-platform`，实现 crate 之间不得互相依赖；前端不得出现 `navigator.platform/userAgent`。
- 能力降级而非分支：不支持的能力返回 `Unsupported` 并在 `PlatformCaps` 置 false（例：`overlay_hidden_from_capture`、`virtual_mic_in_use`、`system_audio_perm_precheck`），上层按状态机降级链处理。

