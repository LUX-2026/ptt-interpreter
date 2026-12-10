# 错误码表 v1

所有错误统一 `AppError{code,user_message,action?,retryable}`。前端只显示 `user_message` 与按钮，不显示技术细节（detail 仅写入诊断包）。

文案中的 `{X}`/`{原因}` 为占位符，由调用方按场景填充（`ErrorCode::message_with`）：E_TR_TIMEOUT 的 `{X}` 填当前 `llm.tasks.translate.timeout_s`（秒，默认 8；不得写死）；E_DISK_FULL 的 `{X}` 填 GB。UI 文档 §14 示例里的“8 秒”为默认值示例。

| code | 触发 | user_message | 按钮 | 自动重试 |
|---|---|---|---|---|
| E_OS_TOO_OLD | macOS < 15.0（**不是运行时门禁**） | —（不弹、不阻断） | — | 否 |
| E_PERM_MIC | 麦克风被拒 | 没有麦克风权限，无法录你的声音 | 打开系统设置 | 否 |
| E_PERM_SYSAUDIO | 系统音频未授权/静音 5s | 听不到会议声音，可能未授权系统音频录制 | 打开系统设置 / 重新检测 | 否 |
| E_PERM_REVOKED | 运行中权限被撤销 | 权限已被关闭，旁听已暂停 | 打开系统设置 | 否 |
| E_DRIVER_ABSENT | 未装 BlackHole | 虚拟声卡未安装，对方听不到你的译音 | 安装 | 否 |
| E_DRIVER_NOT_LOADED | 驱动已在盘上但系统未枚举到（已安装未加载；装完设备不出现） | 虚拟声卡已安装但未生效 | 一键修复 / 重启电脑 | 否 |
| E_DRIVER_INSTALL | 一键安装/修复驱动失败（下载失败、长度或 sha256 不符、安装器失败、提权失败；用户取消密码框不算）。安装/修复命令按环节给四种 `user_message`（`detail` 同步区分，见 `ipc/05-wizard-auto.md` `driver_install`）：下载失败，请检查网络后重试。／安装包校验未通过，已中止安装（长度或 sha256 不符）／没有安装成功，请重试。（安装器失败）／这台电脑暂时无法一键安装驱动，请按引导手动安装。（不支持） | 驱动安装没有成功，请重试 | 重试 | 是 |
| E_DEVICE_LOST | 耳机/麦克风拔出 | 音频设备已断开，**未自动切换设备** | 重新检测 / 重新选择 | 否 |
| E_DEVICE_SAME | 朗读/自听输出到非耳机设备（或与系统默认输出相同）且无法保证排除自身声音 | 朗读与自听需要戴耳机，否则会被旁听重新听到 | 换成耳机 / 我已戴耳机 / 开启冷却 | 否 |
| E_SELF_EXCLUDE_UNAVAILABLE | 采集 tap 无法排除本进程音频（`PlatformCaps.can_exclude_self_audio=false` 或开播后自检探测到自播声音进入采集） | 本机无法排除自己播放的声音，已改为耳机模式 | 我已戴耳机 / 关闭朗读与自听 | 否 |
| E_ASR_EMPTY | 识别为空 | 没听清，请再说一遍 | 重录 | 否 |
| E_ASR_FAIL | 识别引擎异常 | 语音识别出错 | 重试 | 是 1 次 |
| E_REC_TOO_LONG | （已废止） | 录音不再因时长自动结束；保留码位做兼容，不再产生 | — | 否 |
| E_TR_TIMEOUT | 翻译超时（`translate.timeout_s`，默认 8s） | 翻译接口 {X} 秒没有响应 | 重试 / 换备用 | 是 2 次 |
| E_TR_AUTH | 401/403 | 翻译接口密钥无效 | 去设置 | 否 |
| E_TR_RATE | 429 | 翻译接口请求过多，稍后自动重试 | — | 是(退避) |
| E_TR_SERVER | 5xx | 翻译接口出错 | 重试 / 换备用 | 是 2 次 |
| E_TR_NET | 网络不通（detail.reason: offline / dns / tls / proxy；流中断为 reset；格式 `reason=<值>`，由 `translate::resilience` 生成） | 无法连接翻译接口，请检查网络 | 重试 | 是 |
| E_TR_QUOTA | 云端额度/余额不足(402/429 quota) 或达到 llm.budget 上限且 on_cap≠continue（detail.reason: payment_required=402 / quota_exceeded=429+额度体 / budget_cap=预算上限） | 翻译额度用完了，请充值或切换到本地模型 | 去设置 | 否 |
| E_TR_LOCAL_DOWN | 本地后端(Ollama/LM Studio)连不上或模型未加载（detail.reason: not_installed / not_running / no_model / loading，对应五态检测；本地后端加载期 503 记 loading） | 本地翻译模型没有运行，请先打开它 | 检测本地模型 | 是 |
| E_DEVICE_DEGRADED | 设备降质（蓝牙 HFP 降采样、发热降频、设备被独占） | 音频设备状态变差，已自动降级以保持流畅 | 查看详情 | 否 |
| E_DEVICE_FORMAT_UNSUPPORTED | 系统声音的采样率无法处理（旁听重采样器创建失败：采样率为 0 或超出支持范围；detail 记 `sr=<采样率>`） | 这台设备的输入格式暂不支持 | 重新检测 / 重新选择 | 否 |
| E_TR_BAD | 响应无法解析 | 翻译返回内容异常 | 重试 | 是 1 次 |
| E_TR_BREAKER | 熔断 | 翻译接口连续失败，已暂停，原文已保留 | 重试 | 否 |
| E_TTS_FAIL | 合成失败 | 合成语音失败，已改用系统声音 | 重试 | 是→降级 |
| E_MODEL_MISSING | 模型缺失 | 语音模型不完整 | 修复 | 否 |
| E_MODEL_HASH | 校验失败 | 模型文件损坏 | 修复 | 否 |
| E_DL_FAIL | 下载失败(全部镜像) | 下载失败 | 重试 / 换镜像 | 是 |
| E_HOTKEY_CONFLICT | 系统保留键/应用内重复（场景热键的规格非法也用此码；仅 Option/Option+Shift 的组合 macOS 15 起无法注册，同样用此码。命令路径 `set_config`/`scene_update` 的 `detail=hotkey:<键名或 scene_<id>>:<原因>`，原因标签见 ipc.md `set_config`；异步事件路径 `detail=hotkey:<键名>`） | 该快捷键已被占用 | 换一个 | 否 |
| E_HOTKEY_LOST | 松开事件丢失 | 已自动结束录音 | — | 否 |
| E_OVERLAY_FS | 全屏自检失败 | 全屏下无法显示悬浮字幕，已改为顶部字幕条 | — | 否 |
| E_DB | 数据库错误 | 历史保存失败 | 重试 | 是 |
| E_DISK_FULL | 写入/下载时磁盘空间不足 | 磁盘空间不够，还差约 {X} GB | 重试 / 打开存储设置 | 否 |
| E_CONFIG_CORRUPT | config.json 解析或校验失败 | 设置文件读不出来，已恢复为推荐设置，原文件已备份 | 查看备份 | 否 |
| E_NO_INPUT_DEVICE | 无可用麦克风 | 找不到可用的麦克风 | 选择设备 | 否 |
| E_AUTO_DEFAULT_RESTORE | 启动恢复还原失败：原来那支麦克风不在了（UID/名称都找不到）或写回失败（`devices.auto_default_input`；detail.reason: gone / set_failed；运行期退出不报，只保留记录） | 原来的麦克风不在了，系统默认输入还指向同传箱麦克风 | 重新选择 | 否 |
| E_LISTEN_ROOM_UNSET | 听源为 room/both 但 `link.listen.room_mic` 为空 | 还没选房间麦克风，同室收音没法开始 | 去设备状态 | 否 |
| E_LISTEN_ROOM_LOST | 房间麦克风 UID 失效 / 设备拔出 / 打开失败（听源 room/both；detail.reason: room / both） | 房间麦克风不在了，同室收音已停（没有自动换设备） | 重新检测 / 重新选择 | 否 |
| E_LISTEN_ROOM_PERM | 房间麦克风的麦克风权限被拒或运行中被撤销（听源 room/both） | 没有麦克风权限，听不到房间里的声音 | 打开系统设置 | 否 |
| E_TR_UNCONFIGURED | llm.tasks.translate 所选后端的 base_url/model/key 缺失（detail.reason 可为 key_missing / secret_unreadable=本地密钥文件读不出来） | 翻译接口未设置，目前只显示原文 | 去设置 | 否 |
| E_TR_SYSMT_PACK | 系统翻译兜底/直选时语言包未安装（`system_mt_status.state=supported`；detail 记 `pair=<src>>dst`） | 系统翻译的语言包还没下载，字幕先显示原文 | 下载语言包 / 去设置 | 否 |
| E_TR_SYSMT_UNSUPPORTED | 系统翻译不支持该语言对或系统版本不足（`state=unsupported`；detail.reason: pair_unsupported / os_too_old，detail 记 `pair=<src>>dst`） | 这台电脑不支持系统翻译 | 换翻译方式 | 否 |
| E_TR_SYSMT_UNAVAILABLE | 系统翻译 helper 不可用（detail.reason: helper_missing / helper_crashed / timeout） | 系统翻译没能启动，字幕先显示原文 | 重试 / 换翻译方式 | 是 1 次 |
| E_LINK_AUTH | 云端同传凭据被拒（401 / 升级被拒 / ADC 或 API Key 无效；detail 只放供应商与阶段代号，不含 Key/token；设置 · 云端服务） | 云端同传的密钥无效，已停在句边界 | 去设置 / 回本地 | 否 |
| E_LINK_UNCONFIGURED | 云端同传凭据**从未填写**（豆包 API Key 与 App Key + Access Key 都没填；建连前即判定，**不联网、不重试**；detail 只放供应商代号；设置 · 云端服务）。与 `E_LINK_AUTH`（服务端拒绝已提交的凭据）严格区分 | 云端同传还没填写 Key，暂未开始 | 去设置 / 回本地 | 否 |
| E_LINK_OFFLINE | 云端同传建连失败：离线 / DNS / TLS / 代理 / 超时（detail.reason: offline / dns / tls / proxy / timeout）；回本地由 `link.cloud.fallback_local` 决定 | 连不上云端同传服务，请检查网络 | 重试 / 回本地 | 否 |
| E_LINK_RATE | 云端同传 429 限流（detail.attempt 记本场第几次；本场继续，超 3 次回本地——第 4 次 429 即降级） | 云端同传请求过多，正在稍后重试 | 回本地 | 是(退避) |
| E_LINK_DROP | 云端同传连接被服务端断开 / 心跳超时，重连阶梯耗尽（detail.reason: closed / timeout / exhausted；阶梯为固定常量，**不开放配置**：单轮预算 30 秒、每分钟最多 10 次、本场最多 100 次；心跳周期取 `link.cloud.keepalive_ms`（缺省 15 秒），连续 2 个周期无入站判死） | 云端同传连接断了 | 回本地 / 重试 | 是(3) |
| E_LINK_AUDIO | 云端译音写入播放设备 / 虚拟麦克风失败（detail.reason: device / vmic；不换源，云腿保持 `live`、字幕照常；出口=设备状态页） | 云端译音送不到设备，字幕还在 | 检查设备 | 否 |
| E_LAN_CAPTIONS_FAIL | 局域网字幕页（同网络看字幕）本地服务起不来：端口被占用 / 找不到局域网地址 / 绑定被拒 / 其它绑定失败 / 访问令牌生成失败；`detail.reason` 取 `port_in_use` / `no_lan_address` / `bind_denied` / `bind_failed` / `token_failed` | 同网络看字幕没能打开 | 重试 | 否 |
| E_INTERNAL | 其它 | 出了点问题 | 导出诊断 | 否 |

注（「系统太旧」定一处）：系统版本门禁**只靠 `Info.plist` 的 `LSMinimumSystemVersion=15.0`**，低于该版本的 Finder 直接拒绝启动。运行时不弹任何“系统太旧”对话框、不阻断（应用本来起不来）；运行时读到低于 15.0 时**只写一条 `tracing::warn` 日志**（含实际版本号，供诊断），`E_OS_TOO_OLD` 仅保留为诊断包里的日志码/枚举值，`user_message` 与按钮恒空。打包侧同口径见 `spec/packaging.md`。`errors.md` 是这条口径的唯一出处，packaging 只引用不另立规则。

注（错误归因）：`E_DRIVER_ABSENT` 只用于“驱动不在盘上/未安装”；驱动已在但系统未枚举到（已安装未加载）一律 `E_DRIVER_NOT_LOADED`，文案与出口不得写“去安装”。朗读输出打不开 / 设备中途断开一律 `E_DEVICE_LOST`，不得报 `E_TTS_FAIL`；`E_TTS_FAIL` 只用于合成本身失败，且不得声称“已改用系统声音”（除非确实切换了）。

注（同网络看字幕的页面拒绝）：页面侧**不产生错误码、不显示任何拒绝原因**。缺令牌 / 错令牌 / 服务已关一律返回与未知路径完全同形的 `404`（正文 `not found`），不出现「令牌 / unauthorized / forbidden」等可枚举字眼；单次连接超过并发上限只回固定的 `503 busy`。这些都只落在页面侧，不进 `lan_captions_state`、不进错误横幅、不进日志。

注（同室收音）：三个 `E_LISTEN_ROOM_*` 的出口均落在主窗口设备状态页的听源 / 房间麦克风行（出包前必须已接线，见 `apps/desktop/src-tauri/tests/` 的接线测试）。`both` 下房间腿失效时系统声音腿继续，错误只报一次，听源状态另写「只听电脑声音」，不得把文案写成整条旁听停止。`both` 下房间腿的持续运行事实写入 `tray_state.room_leg`（`active` / `failed` + `reason`：`unset` / `perm` / `lost` / `model`），听源行据此写「只听电脑声音」，不按一次性横幅猜状态；采集停止或听源切走时字段清空。设备在、权限已授但采集恒零 → 不是错误码，按 audio-pipeline §1c「没有声音进来」处理；麦克风被其他进程占用不单立错误码。

注（自动还原默认输入失败出口）：`E_AUTO_DEFAULT_RESTORE` 的「重新选择」落点是设备状态页设备组的**输入设备行**（`home?focus=input_device`，与 `listen_source` 同一 focus 机制；滚到该行、聚焦输入设备下拉并短暂高亮），**不打开引导向导**；用户在那一行重新选输入设备即完成自救。其余设备 / 权限类错误仍按上条「去检查设备」走向导。

注（房间麦错误映射）：平台错误由旁听 actor 映射——`PermissionDenied(Microphone)` → `E_LISTEN_ROOM_PERM`；`DeviceNotFound` / `DeviceLost` / 打开失败（含 `Os`、`DeviceNotReady`；被其他进程占用也落这里，不单立错误码）→ `E_LISTEN_ROOM_LOST`，`AppError.detail` 写 `room` / `both` 标明是哪条腿（现有横幅只按 `code` 渲染）；未选 UID（`link.listen.room_mic` 为空）在打开设备前直接 `E_LISTEN_ROOM_UNSET`，从不以 `None`（系统默认输入）打开。运行中 `CaptureEvent::PermissionLost` 只是疑似：回读 `PermissionManager::state(Microphone)` 确认被拒后才报 `E_LISTEN_ROOM_PERM`，同一次撤销只报一次。

注（无窗口反馈，spec/ipc/17）：`E_TR_UNCONFIGURED` 与 `E_TR_TIMEOUT/AUTH/NET/QUOTA/BREAKER/LOCAL_DOWN/SERVER`、`E_DEVICE_LOST`、`E_DRIVER_NOT_LOADED`、`E_TTS_FAIL` 在会议中且没有应用内窗口可见时，另走球注意点 + 系统通知（同类 45 秒去重）；`E_TR_UNCONFIGURED` 的通知正文指向「设置 → 翻译与语言」。

注：历史/纪要/说话人命令（`ipc_history.rs`）的参数不合法或目标不存在时返回 `E_INTERNAL`，原因放在 `detail`：`invalid:<原因代号>`（如 `invalid:disabled`、`invalid:merged`、`invalid:too_long`）或 `not_found:<对象>`（如 `not_found:session`、`not_found:backfill_op`）；前端按 detail 前缀给白话，不展示代号；数据库故障才用 `E_DB`。detail 只含原因代号，不含任何识别/翻译文本。

注（纪要多格式复制）：`minutes_copy` 空纪要返回 `E_INTERNAL` + `detail=invalid:no_minutes`（不碰剪贴板）；HTML / RTFD / 纯文本三个表示一个都没写进去返回 `E_INTERNAL` + `detail=copy_failed`。RTFD 转换失败但 HTML/纯文本写入成功**不算失败**，回执按位如实报告（`rtfd=false`）。detail 只含原因代号。

注（术语表写入拒绝）：`glossary_add_word` / `hotword_add` / `hotwords_set` 命中每表 200 条容量时返回 `E_INTERNAL` + `detail=rejected:glossary_full`（不部分写入）；其余写入拒绝同理为 `rejected:glossary_<原因>`（`glossary_word|glossary_name|glossary_tables_full|glossary_last_table|glossary_not_found|glossary_direction`）。前端按 detail 给白话，不展示 `E_INTERNAL` 默认句：设置页满额显示「已满 200 条，删一个词再加。」并给删除出口；字幕选词加入显示「这张表已满 200 条，去设置里的术语表删一个词再加。」。`hotwords.peer/mine` 是启用表镜像，**不设方向合计上限**（容量按每张表各自 200 计），schema 不再用 `maxItems` 限制它；旧兼容 `hotwords_set` 超过 200 条整体拒绝、保留原表。

注（语言注册表错误）：`LangError`（`crates/core/src/langs.rs`）经 `From<LangError> for AppError` 映射为 `E_INTERNAL`：`Unknown`/`Disabled`（调用方传了未知或未启用的语言）→ `detail=invalid:lang_unknown` / `invalid:lang_disabled`；`Parse`/`UnsupportedVersion`/`Invalid`（内置 `languages.json` 自身有问题，发布版不会出现）→ `detail=unavailable:lang_registry`。detail 只含原因代号。

注（离线回放）：`replay_*` 命令的拒绝一律 `E_INTERNAL`，原因放 `detail`：不可回放按探活原因 `invalid:missing|invalid:unsupported_format|invalid:transcript_missing`；已有回放在跑为 `invalid:replay_running`，只剩中断记录没结束为 `invalid:replay_unfinished`；运行中丢弃为 `invalid:replay_running`；续跑状态不对为 `invalid:replay_state`；续跑时对齐输入内容变了为 `invalid:source_changed`（运行转为 `failed`，`replay_status.failure=replay_source_changed`）；模式非法为 `invalid:replay_mode`；运行 id 不存在为 `not_found:replay_run`；回放服务未装配为 `unavailable:replay`。`user_message` 用白话写明原因（如“只支持 WAV”、缺转写），不展示代号；`detail` 不含任何识别/翻译文本与路径。

注（`unavailable:<标签>` 约定）：功能因**装配期失败**没能启动、用户在应用内无法恢复时，返回 `E_INTERNAL` + `detail=unavailable:<标签>`，按钮沿用 `E_INTERNAL` 的“导出诊断”，`user_message` 直接写白话原因与下一步（不带错误码）。前端不特殊识别：`isNotReady` 只认 `not_ready:` 前缀，`unavailable:` 直接显示 `user_message`。`not_ready:<命令>` 仅表示“功能尚未实现”。已登记标签：`data_dir`（声音导入/列表/删除，文案“数据目录读不到，请检查磁盘权限或重启应用”，`data_dir` 解析失败时）；`speak`（发言命令与快捷操作静音，文案“发言功能没能启动，多半是快捷键设置有误，请检查快捷键后重启应用”，发言运行时未装配时；快捷操作侧由 quick_run 映射为既有 toast 与设置按钮）。

注（“本次不保存历史”横幅，`BannerKind=storage`，经 `tray_state.banner` 展示，不弹 `error` 事件）：①启动时会话库打不开 = `E_DB`：回落内存库，本次不保存；仅“库损坏”类（`SQLITE_CORRUPT/NOTADB`）把 `session.db`（含 `-wal/-shm`）改名为 `session.db.corrupt.<毫秒时间戳>` 保留（权限不变；一键清除时一并删），权限/占用/磁盘满等不改名；②运行中写库失败 = `E_DISK_FULL`（该码的 `{X}` GB 在此场景**未知**，横幅用不带数字的专用白话 `quick.banner.storage_full`）：磁盘满一次、其他写库错误连续 3 次即“会话保存暂停”（内存保留、字幕翻译不受影响，暂停期间的句子 `store_id` 为空、之后的回填只更新字幕），暂停后每 10 秒放行一次探测写，成功即自动恢复并撤横幅，新会话重置；③横幅动作 = `cmd.window.data`（设置→历史）。优先级：权限 > 模型 > 本次不保存历史 > 虚拟麦。日志只写原因分类，不含路径内容与文本。

注：【只读写入被拒】启动期只读（数据来自更新版本 / 迁移失败，见 `spec/migrations.md` §2-4）时，写入被拒仍走既有码，靠 `detail` 区分：config 保存 = `E_INTERNAL` + `detail=config_read_only`；会话库写入（改译文 / 说话人改名·合并等 history 命令）= `E_DB` + `detail=store_read_only`。前端按 `detail` 把这类失败就地解释为与主窗口顶部只读横幅**同一条原因文案**（`tray_state.read_only`，逐字见 `docs/design/DESIGN.md`），不静默、不另编「出错了」。`detail` 只含原因代号。

注：07 §14 的每一行文案都对应本表一个 code；`translate.timeout_s` 默认 8（schema 为准），改动只改 schema。

注（`E_TR_RATE` 终态按链路）：表内默认句只描述**退避重试窗口**（`translate.max_retries` 内），不得用作重试耗尽后的终态横幅。终态逐字：发言（重试预算耗尽、句子保留、唯一出口是失败句红点手动重发）`翻译接口请求过多，这句没翻成；点红点重试`；旁听（该句标「这句没翻成」、后台按 `bf_retry_at` 定时自动补译、成功后原位换译文）`翻译接口请求过多，稍后补齐译文`。两串由 `AppErrorDto::for_chain_code` 按链路给出；i18n 兜底键 `quick.err.tr_rate.speak` / `quick.err.tr_rate.listen`（后端文案不可用时前端按 `error` 事件的 `chain` 取）。

注（`E_LINK_*` 的界面去处）：五个码只在云端同传腿（`link.*.scheme=cloud`）产生，本地腿不得复用。显示位置统一为字幕窗底栏一行短提示（会议中不弹模态，见 `docs/design/DESIGN.md`）：
- `E_LINK_UNCONFIGURED` → 设置 · 云端服务：同一凭据项，字幕窗只给「去填写 Key」（不给重登 / 重试）；豆包 API Key 与 App Key + Access Key 都没填时建连前即判定（与 `E_LINK_AUTH` 区分）。
- `E_LINK_AUTH` → 设置 · 云端服务：凭据项（Gemini 的 `project` / `api_key`，豆包的凭据三选一）；
- `E_LINK_OFFLINE` / `E_LINK_DROP` → 同一提示行的 [重试] 或 [回本地]；`fallback_local=true` 时由链路在句边界自动回本地并提示，无独立设置页；
- `E_LINK_RATE` → 本场继续（提示为限流进度），超过 3 次回本地；无独立设置页；
- `E_LINK_AUDIO` → 设备状态页的设备组（主窗口默认落地的首页；字幕窗出口按钮「去设备状态」直接开主窗口）：耳机输出 / 虚拟麦克风两项之一。

注（ADC token 刷新与 5xx）：OAuth token 端点的 5xx（500/502/503 等）是**暂态**，按 `E_LINK_DROP`（`detail.reason=closed`）计入既有重连阶梯退避重试，**不得**归为 `E_LINK_AUTH` / `RefreshRejected` 让用户重登；只有 400/401/403（refresh_token 失效/被撤销）才是 `E_LINK_AUTH`，429 仍按 `E_LINK_RATE`。`E_LINK_DROP` 的文案与出口不变。

注（ADC 刷新与代理）：token 端点的网络层失败（离线 / DNS / TLS / 超时）与代理 407 归 `E_LINK_OFFLINE`（reason 按分类），走重连阶梯；建连阶段（本场从未 `live`）预算耗尽时报 `E_LINK_OFFLINE` 而非 `E_LINK_DROP.exhausted`（`spec/state-machine/05-link-phases.md`）。
