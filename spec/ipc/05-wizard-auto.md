# IPC 契约·向导增强命令、自动选择与覆盖命令

> 主题：向导增强命令、自动选择与覆盖命令｜条数：1｜最后整理：2026-10-30

## 向导增强命令（已接 `translate_test`/`bench_run`/`driver_*`/`models_disk_check`，实现在 `ipc_wizard.rs`；模型下载见「设置子页·模型」）

**实现契约**（以此为准，下文条目为设计原文）：
- `translate_test{text?: string, gen?: u32} -> {ok, ms, sample?, error?: AppErrorDto, gen:u32}`：经 **`link.listen.scheme` 对应的直连分支**（评审 P2-10：按方向 scheme 探测，不经过系统翻译自动兜底）真翻 en→zh；`text` 省略/空 = 固定样例句，>400 字符返回 `rejected:sample_too_long`；超时取 `llm.tasks.translate.timeout_s`；失败不是命令级错误（`ok=false` + 标准白话错误）。错误码随所选方式：云端文字分支未配置 = `E_TR_UNCONFIGURED`；纯本地分支（`link.listen.scheme=local`，`llm.local.primary` 空 = 系统翻译）按系统翻译实际映射 = `E_TR_SYSMT_UNSUPPORTED`（语言对不支持/系统版本不足）、`E_TR_SYSMT_PACK`（语言包未装）、`E_TR_SYSMT_UNAVAILABLE`（helper 不可用），以 `crates/core/src/error.rs` 与 `crates/translate/src/system_mt.rs` 为准（见 `spec/translation-system-mt.md` §6）。日志只写 ok/耗时/错误码。设置页“测试连接”仍用 `llm_test`（指定后端）。
  - **代际 `gen`**：向导翻译测试引入 `gen` 代际号（从 1 起，进程内单调）。**改 Key、换服务商、点重试都使 `gen +1`**；命令返回带 `gen`（若实现改为事件/回调形式，事件也必须带同一 `gen`），前端**只收当前 gen** 的结果，过期结果丢弃（防止旧 Key 的慢响应把新 Key 判成通过/失败）。命令可不传 `gen`（自动取当前+1），但前端必须按返回的 `gen` 对账。
  - **通过态持久化**：向导“测试通过”按 **`{provider, key_fingerprint}`** 持久化（`key_fingerprint` = 对 Key 做不可逆哈希/截断指纹，**不存明文、不进日志**）；同一服务商+同一 Key 再次进入向导直接显示已通过、不重复烧额度；改服务商或改 Key 指纹变化即失效并自动重测（设计验收 13）。存储位置由前端/设置层决定，不新增配置键、不进导出。
  - **首 token 实测**：每次真翻都用流式首增量打点记 `translate_first_token_ms`（口径见 [02-addenda-platform.md](02-addenda-platform.md)）；成功即写入能力报告数据（本进程最近一次成功测试），失败/超时清空。`llm_test` 仅在测试的是当前默认翻译后端（`llm.tasks.translate.primary`）时更新；向导 `translate_test` 总是默认后端。**配置变更清空**：影响翻译接口身份的键——`llm.tasks.translate.primary`/`fallback`/`mode`，或任一 `llm.backends.<后端>` 的 `kind`/`base_url`/`model`/`api_key`——在配置写入成功后清空旧实测（本进程内，不新增 IPC/事件），报告随即省略 `translate_response`/`translate_first_token_ms`（前端显示「还没测过」），需重测；无关配置变更不清空。
- `bench_run() -> BenchReport`（**真实基准**，取代上面的"基础版"）。
  - `BenchReport{outcome:"passed"|"os_unsupported"|"cancelled"|"failed", tier?:"A"|"B"|"C", os_version?, measured:bool}`。`outcome` 是**枚举**（前端旧向导 `runCheck` 对未知值已按 `failed` 处理）。
  - 全量（约 15 秒，软件自动、无人参与、**不出声**）：识别 RTF（SenseVoice，合成短音频 2 遍取后者）→ 说话人嵌入 → 固定音色/系统朗读首句延迟 → 并发压力（识别与嵌入同时跑 ≈3 秒，取全机 CPU 占用峰值）。结果经 `classify` 判档，写 `state.json` 的 `benchmark`+`tier`（见 `spec/migrations.md`）。
  - **未测项按最差值**：某项不可测（模型未装/引擎没就绪）记为未测，判档按 ∞ 计（同 `classify`）；**Intel 永不判 A**（`classify` 的 `ChipNotArm64` 且命令层再夹一次）。**一项都没测到**（例如向导第一步模型还没下载）= 不是基准失败：回 `outcome:"passed"`、`measured:false`、`tier` 为硬件预计档位（旧基础版行为），**不写 state.json**，等模型备齐后再跑。
  - `os_unsupported`：系统 <15.0，不跑任何探测。`cancelled`：`bench_cancel` 被调用（或应用退出）——返回**保守值**（`tier:"C"`、`measured:false`）、**不写**缓存、不覆盖已有有效结果。`failed`：硬件读取失败。同一时刻只允许一个基准；重入返回 `rejected:bench_busy`。
  - **重跑条件**（调用方判断，自动触发路径**绝不**调 `bench_run`；`capability_report.rerun_reason` 给出原因）：从未测过 / 结果超过 30 天 / 硬件变了（芯片、内存 GB、物理核数）/ 用户手动 [重新检测]。`bench_run` 本身总是真跑（=手动重跑）。
  - **`bench_step` 进度事件**：`{seq,chain:"global",gen:0,ts,type:"bench_step",data:{step:"asr"|"embed"|"tts"|"cpu", index, total}}`。**一步开始时发一次**（`index` 从 1 起，`index-1` 步已结束；`total` = 本次计划步数，通常为 4）；**≤2Hz**（相邻两条至少隔 500ms，过快的步骤合并，故序号可能跳号）；不含任何内容与数值。事件只用来画进度，结局以 `bench_run` 返回为准。读者 = 向导末步/设置·高级重新检测。
  - **合成项未测不拖累草稿字幕**：`perf_defaults.draft_asr` 只看识别相关项，见 `capability_report.perf_defaults.draft_asr`。
- `bench_cancel() -> {}`：置取消标志，运行中的基准在下一个探测点（≤1 秒）收尾；没在跑 = 空操作。
- `driver_status{fresh?: bool} -> DriverStatus{phase, steps[], needs_admin, display_name}`：`phase` 与前端 `VmicPhase` 一致；`fresh=true`（进入本步）重新探测并重置流程，否则按真实流逝时间轮询（`VmicFlow::tick`）。`steps` 取平台 `VirtualMicProvider::install_guide()`（已就绪时为空）。
- `driver_install() -> DriverStatus`：**不做真安装**（macOS 平台层 `install` 恒 Unsupported，v1 不静默装需管理员的驱动）：平台有引导步骤 → 进入 `waiting_device`（手动安装、最长等 5 分钟，`VmicFlow::with_wait_limit`）；平台无引导 → `install_failed`。
- `driver_repair() -> DriverStatus`：**v1 不重启 coreaudiod**（需管理员权限，未实现）：`restart_audio_service` 恒失败，流程直接进 `reboot_required`（“重启电脑后继续”）。
- `driver_loopback_test() -> {result:"level"|"silent"|"no_device"|"skipped", peak_dbfs?, phase}`：设备在才测——经 `VirtualMicOpener` 写 0.6 秒 440Hz 测试音，同时从该虚拟设备的**输入端**经 `MicCapture` 收 1.4 秒，峰值 ≥ -50 dBFS 才算通过（`phase=ready`）；流程不在可测阶段（`ready_to_test`/`loopback_failed` 以外）时返回 `skipped`（未执行，`phase` 保持当前阶段）。`device_missing`/`reboot_required` 阶段界面提供 [重新检测]＝`driver_status{fresh:true}`。**真机未验证**（需 BlackHole 实机；麦克风首次使用会触发系统授权）。
- `pack_status{ } -> {pack:"recommended"|"minimal"|"broken", plan:"recommended"|"minimal"|"custom", core_ready:bool, disk_free_bytes:number|null}`：只读。包型取组合根探测的 `ModelRoots.pack`，`plan` 取当前落盘的有效组合，`core_ready` 取计划里 vad/asr 两个核心槽是否都可运行且就绪。`disk_free_bytes` 是模型目录所在卷的剩余字节（`SysDiskProbe`，与 `models_disk_check` 同源），读不到为 `null`；模型页状态行直接展示，不另发命令。向导据此分流（推荐包不出现组合选择/下载入口；最小包未就绪才出现模型块），前端不猜包型。**本次启动**的一次性包型变化（比较启动时 `ui.pack_notice` 旧值与探测包型；`recommended→minimal` = 降级，`minimal→recommended` = 升级；同包型/新装/损坏包为无）只由入口判定消费（`Services::pack_change` → `entry_state` → C4 横幅），不在本命令返回，也不落新键。`Blocked` 本身仍由 `core_ready=false` 表达；`ui.pack_notice` 在该次启动由 `refresh_entry` 写为当前包型，但 `guided=false`（未走完引导）时不推进、保留旧值，等引导完成能展示 C4 后再写；C4 卡本次启动只展示一次，展示后不再重复。
- `models_disk_check{ids[]} -> {verdict:"nothing"|"ok"|"insufficient"|"unknown", need_bytes?, free_bytes?, short_by?}`：清单取编译期内嵌的 `spec/models-manifest.json`；已安装（按实际文件判断，同 `models_status`）不计；需要 = 下载量 ×1.2 + 1GiB（`plan_download`）；字节数为 JSON number。未知 id → `rejected:unknown_model`。`models_download` 开始前内部复用同一套检查（不够 → `rejected:disk_insufficient`）。

（下文为设计原文。）

纯逻辑在 `ptt_capability::wizard_steps`（步骤状态机、`VmicFlow`、`plan_download`、`Rehearsal`、`preset_feedback`）。

- `onboarding_set`（沿用上表）载荷扩为 `{step, done, guided?, pending?, ai_choice?, done_steps[], later_steps[]}`，对应 `wizard_steps::Persisted`；`onboarding_progress` 事件沿用。**合并写**：只写本次提交的键，省略 `guided`/`pending` 不得抹掉已存值；提交 `pending` 时后端按 `pending.is_empty()` 派生 `done`（前端不直接决定 `done`）。`guided` 是流程层（到达过完成页并选择出口），`done` 是地基层（四项地基全通），互不冒充。**只增不改**：配置层（`config.schema.json` 的 `onboarding.done_steps/later_steps`、`set_config`/`config_svc::set_onboarding`）枚举新增 `perms|ai|mode`，旧值 `models|vmic|voice|guide|rehearsal` 全部保留且仍有效；`selftest` 自 config v5 起已移除，只做旧输入容忍、不写入（见 `spec/migrations.md`）；`onboarding_set` 的 IPC 载荷枚举（`OptionalStep`）包含旧值与新值（`bindings.ts` 同步）；旧值→新值的读时映射与收敛见 `spec/migrations.md`。
- **四步骨架与四项地基完成判定**：引导 `onboarding.step` 统一为 **1 欢迎 / 2 权限 / 3 翻译服务 / 4 语言对**（完成页不占步骤编号）。步骤常量在 `ptt_capability::wizard_steps::{ONBOARDING_STEP_COUNT, OnboardingStep}`；非法值（缺失/非整数/<1/>4）一律回落 1（欢迎），`step` 越界按回落值写，不报命令级错误。`done_steps`/`later_steps` 旧枚举全部保留，未知字符串读时丢弃不报错。
- 所需权限按用法计：`required_perms(usage)` 中系统声音恒需；麦克风仅当**有效发言模式**为 `hold` 或 `auto` 时必需，`mode=off` 视为不含发言（不渲染麦克风行、不请求麦克风、不计入四项地基）。`speak.trigger` 的旧值按有效模式解释（`live` 视为 `auto`），判断只看有效模式，不看原始键值；有效模式读不到时按含发言处理（麦克风行照常渲染，不回落成只听）。
- **第 2 步「下一步」按所需权限逐项判**：任一必需权限缺失时按钮禁用、不可程序化前进；权限快照每项携带 `required`（源自 `required_perms`）与 `satisfied`（与 `perms_satisfied` 同口径），窗口只读 `required` / `satisfied` 渲染缺口行并门控「下一步」，不另算一套。缺口行就地显示「需处理」并给「去授权」，授权后 `perm_changed` 刷新即解除；系统声音刚授权未重启仍按重启提示处理。
- **`onboarding.done` 只看四项地基**：系统声音、麦克风、翻译服务、随包组件全通 → 进入完成页即写 `done=true`；**虚拟麦是否安装不参与判定**。至少一项未通 → `done-degraded`：走完本次流程但 **不写** `onboarding.done`，把 `step` 写成第一个缺口所在的步（权限 / 翻译服务），下次启动从那里续走。完成判定在 `ptt_capability::wizard_steps::{Foundations, onboarding_completion}`。**自动开向导只看 `onboarding.guided`**：到达完成页并选择出口（完成 / 稍后）时写 `guided=true`（无论四项是否全通），之后启动/`reopen` 不再自动开向导；只到达完成页未选出口时不写，重启后仍回到完成页。`done` 由同一份地基在启动、模型批次、权限/设备事件与下文列出的入口重算时机后写回。
- **`onboarding_set` 载荷新增 `flow_finished: bool`**：只表示「本次运行已走到完成页」（`done` 或 `done-degraded`），**不落盘、不进配置**；后端据此放行本次运行的采集闸与字幕自动出窗。`done=true` 的写入与否仍只由四项地基决定。
- **引导期采集闸**：启动时未完成不 `listen_boot`；`onboarding_set` 只在 `done` 或 `flow_finished` 时补起；`pass_wiring::gate_by_onboarding`（直通）与 `overlay_auto::should_auto_show/should_hint`（自动出字幕窗）读同一口径。第 2 步授权完成后不得立即采集、不得自动弹出字幕窗。
- **入口接线（`entry_state` 单一判定源）**：`lib::refresh_entry_core` 在启动、模型批次完成、权限/设备事件、向导完成（`guided` 由 false→true，开主窗口之前）、重看引导完成、配置导入/清除设置、`models_set_plan` 后按四项地基重算 `onboarding.pending` / `done`；换包方向在写 `ui.pack_notice` 之前由 `roots::pack_change` 捕获、只存内存（`Services::pack_change`），供本次启动的 C4 一次性说明。缺项横幅只由 `entry_state` 的 `card` 选文案与落点（`quick_banner::banner_for`），同屏最多一条：只读（不占该槽，主窗顶部另报）→ 权限（系统声音/麦克风）→ 包损坏 → 换包降级（C4）→ 模型未就绪 → 虚拟麦；主窗内容区顶部由 `BannerGuide` 渲染同一条（组件自读 `tray.banner`，可「稍后」收起，不再单独判定）；`guided=false` 时只保留包损坏（向导不空转），C4 期间不显示模型卡（C2a），C6 的一次性确认归 #21。启动与 `reopen` 开窗、`open_main` 只看 `guided`；`listen_boot`、采集闸与字幕自动出窗只看 `done || flow_finished`。托盘 `TrayState.onboarding.done` 按 `pending` 为空且持久 `done=true`（只读视为 true）派生，环境退化后变 false 并保留角标。

- 虚拟麦与磁盘检查的命令形状见上“实现契约”（`driver_repair` v1 不重启 coreaudiod；`models_disk_check` 的大小取清单 `size_bytes`，剩余磁盘由 `DiskProbe` 提供，对应 `plan_download`）。
- `rehearsal_set{active} -> ()`：进入/结束演练；进入后输出经 `Rehearsal::gate`（虚拟麦只驱动电平条、发往会议丢弃）；完成写 `ui.rehearsal_done`。
- **API Key 测试**沿用 `translate_test`（`ptt_translate::conn_test::connection_test` 真翻一句）；向导只认"阶段=真翻一句且译文非空"为通过。试听页 live 模式逐句翻译内置英文样例，复用 `translate_test`，可选载荷 `{text?}`（省略=固定测试句）并在 `sample` 返回译文。**录音预检**沿用 `voice_record_stop → VoiceCheckResult`，质量分由前端换算。
- 前端手写镜像类型：`apps/desktop/src/lib/wizard/types.ts`；生成 bindings 后改为引用（不手改 `bindings.ts`）。

