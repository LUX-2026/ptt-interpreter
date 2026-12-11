# IPC 契约·通用规则、命令表、事件表、核心类型·命令（续，表头见 01）

> 主题：命令（续，表头见 01）｜条数：0｜最后整理：2026-11-28

| retranslate | {utt_id,raw} | () | 结果走 translate_done 事件 |
| stop_playback | — | () | |
| list_sessions / get_session / delete_session | 过滤/ID | … | 会话列表、单场详情与删除 |
| speakers_rename / speakers_merge / speakers_split | … | BackfillReceipt | 触发回填；`speakers_split`见 `08-history-listen-events.md` |
| hotwords_set | {chain,list} | () | |
| translate_test | {text?} | {ok,ms,sample?,error?} | 见「向导增强命令」 |
| perms_check / perms_open_settings | PermKind | `{kind,state,required,satisfied}` / () | 系统音频权限用"静音检测"判定。快照每项自带 `required`（`required_perms(usage)`，按有效发言模式）与 `satisfied`（与 `perms_satisfied` 同一条判定）；窗口只读这两项，不再自算权限清单 |
| perms_request | PermKind | PermState | 「去授权」：未决时**触发一次**系统授权请求（麦克风授权框 / 输入监控 `IOHIDRequestAccess` / 系统音频建一次 tap）；已授/已拒/需去设置直接返回当前状态，不再弹；**不自绘授权窗**。被拒后由界面退化为 `perms_open_settings`。输入监控的未授权一律是 `not_determined`（macOS 无法区分“关掉/从未询问”）：`IOHIDRequestAccess` 只把 app 注册进列表、不授权，返回仍是 `not_determined`。**向导与设备状态页不再展示/检查输入监控**（热键走 Carbon，不需要该权限）；该命令的 InputMonitoring 分支仅为应急流程保留——若重新给出修复动作，必须先 `perms_request` 再 `perms_open_settings` |
| perms_open_settings 的 `kind=sound_output` | `"sound_output"` | () | 自测 `out_is_bh` 的出路 `open_settings:sound_output`：打开系统设置“声音 → 输出”页（经平台层 `PermissionManager::open_sound_output_settings`，不是权限种类；未装配 → `not_ready:perms_open_settings`） |
| perms_open_settings 的 `kind=sound_input` | `"sound_input"` | () | 系统默认输入被设成虚拟设备的出路 `open_settings:sound_input`：打开系统设置“声音 → 输入”页（经平台层 `PermissionManager::open_sound_input_settings`，不是权限种类；未装配 → `not_ready:perms_open_settings`） |
| perms_open_settings 的 `kind=notification` | `"notification"` | () | 系统通知被拒后的出路：打开系统设置“通知”面板（经平台层 `PermissionManager::open_notification_settings`，不是权限种类；未装配 → `not_ready:perms_open_settings`） |
| notify_permission_denied | — | bool | 系统通知权限是否被真实拒过（只在一次真实发送发现未授权后为真）。设备状态页据此显示一次「通知没开 · 去系统设置打开」；未被拒过恒 false |
| mic_routing_facts | — | `{readable:bool, apps:[{name,state:"virtual"\|"other"\|"idle"\|"unknown",device?:string}]}` | 只读：应用此刻打开的输入设备（CoreAudio 进程对象，helper 归并宿主应用）。`virtual`=打开了同传箱麦克风、`other`=其它输入设备（`device` 为显示名）、`idle`=已知会议软件在运行但没在用麦、`unknown`=在用的设备名读不到。`readable=false` = 系统级读不到（整块降级文案），**不是**「没有应用」；`readable=true, apps=[]` 才是没有应用在用。不读会议软件设置、不表示对方听得见、不显示「已接通」。刷新：打开设备页 / `device_changed`，**不轮询**；无新事件 |
| system_audio_apps | — | `{readable:bool, apps:[{name,bundle_id}]}` | 只读：**此刻正在出声**的应用（CoreAudio 进程对象 `IsRunningOutput`，helper 归并宿主应用，本应用自身排除；名称取运行应用名，读不到用 bundle id）。`readable=false` = 系统级读不到，**不是**「没有应用」；`readable=true, apps=[]` 才是没有应用在出声。设置页「只翻译这些应用」打开选择时读一次、点「刷新」再读；**不轮询**。已保存但当前不在列表里的选择由前端按 bundle id 合并显示为「现在没在出声」，后端不改配置 |
| get_tap_caps | — | `{state:"unprobed"}` / `{state:"probe_failed"}` / `{state:"probed",tap_channels:u16,mic_channels:u16}` | 只读：系统声音 tap 的声道探测（AC-01）。三态：`unprobed`=还没探测（冷启动，或设备变更后旧结论作废）、`probe_failed`=探测过但读不到 C 或 N、`probed`=两项都读到（`tap_channels`=tap 自报的 `mChannelsPerFrame`（C），`mic_channels`=默认输出设备输入域声道数（N））。启动与 `device_changed` 时各读一次；采集未打开时停在 `unprobed`。每次打开 tap 后另发 `tap_caps` 事件（成功与失败都发），设置页以该事件为重建后的最终结果 |
| probe_tap_caps | — | 同 `get_tap_caps` 三态 | **设置页打开时的一次轻量探测**：建临时 tap 读 C、读默认输出设备输入域 N 后立即销毁，不启动采集、不建聚合设备、不写配置；`unprobed` 才触发，其余状态直接返回当前结果。设置页据此把「正在检测…」落成开关（`probed`）或「当前设备不支持检测」（`probe_failed`）。捕获正在运行时探测不抢占后端，返回当前状态（最终结果以随后 `tap_caps` 事件为准） |
| driver_status / driver_install / driver_repair | {fresh?} / — / — | DriverStatus | 一键安装/修复：`driver_install` 从清单官方直链下载并校验 pkg 后经管理员安装（已就绪不重复下载，取消不算失败）；`driver_repair` 只在驱动在盘但未枚举时重启系统音频服务（见「向导增强命令」） |
| bench_run / bench_cancel | — / — | BenchReport | **V2-8b真实基准**：`bench_run` 真跑识别/合成/说话人/并发压力（约 15 秒），写 `state.json benchmark`；`bench_cancel` 置取消标志；`outcome` ∈ `passed`/`os_unsupported`/`cancelled`/`failed`；逐步进度走 `bench_step` 事件（见下事件表）；详见「向导增强命令」 |
| capability_report / audio_devices_list / translate_route_status / translate_route_reset | — | 见「自动选择与覆盖命令」 | 自动选择与覆盖页的档位与原因 / 旁听输出设备与被拒原因 / 翻译实际路由 / 切回主后端 |
| models_status / models_verify{model?} / models_repair{model} | — | ModelRowDto[]（见「设置子页·模型」；缺失/损坏的 repair 会重新备齐） | 进度走 `download_progress` |
| models_download{ids[], switch_mirror?} / models_cancel / models_delete{model} | — | ModelRowDto[] / () / ModelRowDto[] | 备齐计划内模型（`ids` 空 = 持久化有效计划）与可选模型按需下载；删除守卫见「设置子页·模型」 |
| models_set_plan{plan, slots?:PlanSlotDto[]} | — | PlanDto（`{plan, slots:[{slot,model}]}`） | 持久化组合；随包推荐档 → `rejected:plan_not_applicable`，无效 → `rejected:plan_invalid`，只读 → `detail=config_read_only` |
| models_leftovers / models_delete_leftover{model} | — / — | LeftoversDto / LeftoverDeleteDto | 推荐包里随包成员的用户旧副本：列出总占用/逐条字节；删除只落用户根、不改计划。见「设置子页·模型」 |
| retry_system_mt | {direction:"listen"/"speak", utt_id?} | () | **系统翻译错误横幅「重试」**：`direction=listen` 把失败句重新放进补译队列并立即补译（`utt_id` 省略 = 队列里所有失败句）；幂等（已在队列/正在补译也成功）。不在记录会话 → `rejected:not_in_session`；没有该失败句/队列为空 → `rejected:no_failed_sentence`；方向非法 → `rejected:direction_invalid`。`direction=speak` 复用 `speak_retry` 的失败句上下文（必须给 `utt_id`），非当前失败句 → `rejected:no_failed_sentence`，未装配 → `unavailable:speak` |
| hotkey_test | {key} | () | 结果走 hotkey_test_result 事件。`key` = 配置键名（`hold`/`toggle`/`panic`/`replay`/`cancel`/`scene_next`/`toggle_overlay`/`unlock_overlay`/`pause_listen`/`read_latest`）或 `scene_<场景 id>`；取已保存的规格。立即返回；后端暂停应用自己的全局键，临时注册该组合监听 5 秒（按到 true，超时或组合被占用 false），结束即注销并恢复。未知键/非法规格返回错误（不猜）。错误码：未知键 `E_INTERNAL` detail=`hotkey_key_unknown`；规格非法 `E_INTERNAL` detail=`hotkey_spec_invalid`；暂停门未装配 `not_ready:hotkey_test` |
| hotkeys_suspend | {suspended:bool} | () | 运行态（不改配置）：录入热键时 true 暂停全局热键派发（应用键从系统注销，结束后重注册），false 恢复。后端 60 秒看门狗兜底（界面未发 false 也会自动恢复）。ShortcutRecorder 录入开始发 true；结束/失焦/销毁/30 秒无按键发 false。暂停门未装配 `not_ready:hotkeys_suspend`。暂停时若有按住中的应用键，后端补发一次松开（`Released`，ts=0）。暂停期间注册只做试注册（如实回报冲突），恢复时才真注册 |
| backfill_undo | {op_id} | () | 撤销一次说话人回填 |
| backfill_recent | {session_id?,limit?} | BackfillRecentOp[] | 最近的回填操作（按 op_id 倒序，默认 20、上限 100）；跨重启重建撤销栈，只读不消耗日志 |
| onboarding_set | {step,done} | () | 向导进度持久化到 config.onboarding |
| system_mt_status | — | SystemMtStatus{state:"installed"/"supported"/"unsupported", pair:{src,dst}, forward_state, reverse_state, reverse_pair:{src,dst}} | **系统翻译兜底，双向**：同时读发言方向（`lang.mine`→`lang.peer`）与旁听方向（`lang.peer`→`lang.mine`）的三态（语言码 `zh-Hans`/`en`），`state` 为合并态（两向都 installed 才是 installed；任一 unsupported 即 unsupported；其余 supported），`pair`/`forward_state` 是发言方向，`reverse_state`/`reverse_pair` 是旁听方向。只读、不弹窗、不联网；规则见 `spec/translation-system-mt.md`。未装配 → `not_ready:system_mt_status` |
| system_mt_prepare | — | {outcome:"installed"/"cancelled"/"unsupported"/"failed", state:SystemMtStatus} | **系统翻译兜底，双向**：对缺失语言包的方向依次触发系统下载确认（先查后装；一次下载已装好两向则不重复弹窗）。**可能弹出 macOS 系统窗口**（`NSRemoteView`，程序点不到，只能等用户操作）；用户取消 → `cancelled`，两向都装好 → `installed`，系统/语言对不支持 → `unsupported`，系统流程失败 → `failed`。调用期间前端显示「等待系统确认」，不得重复调用（重入返回 `rejected:system_mt_busy`）。状态以返回的 `state` 为准，不另发事件。未装配 → `not_ready:system_mt_prepare` |

