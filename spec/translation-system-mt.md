# 系统翻译兜底（Apple Translation）契约 v1

> 2026-11-22 定案，可行性结论已并入本文。
> 本文管「有没有、什么时候用、失败怎么表现」；界面结构与文案见 `docs/design/DESIGN.md`。
> 唯一真源：配置键见 `spec/config.schema.json`，命令见 `spec/ipc/01-rules-commands-events.md`，错误码见 `spec/errors.md`。

## 1. 定位

系统翻译是**传统机器翻译兜底**，不是大模型：

- 后端种类：`llm.backends.<名>.kind = "system_mt"`，界面显示名 **「系统翻译」**。
- 无 Key、无网络、无模型下载；只使用 macOS 自带的语言包。
- 质量定位「会议 gist 级」，弱于 LLM；**任何发生系统翻译的句子都必须在字幕上标明「系统翻译」**，不得伪装成大模型。
- 最低系统：macOS 15.0（C4）。

## 2. 选择层级

翻译方式与「云端」「本地」并列，是三选一之外的**第三个可选项**（不是高级开关）：

1. 设置 ·「翻译与语言」的翻译方式选项。
2. 首次引导第 3 步的服务商选项。

选中「系统翻译」时，`llm.tasks.translate.primary` 指向一个 `kind=system_mt` 的后端条目；不写 `api_key`、不写 `base_url`、不写 `model`（写了也忽略）。界面不显示 Key 与测试连接。

## 3. 语言对与三态

系统框架使用语言码 `zh-Hans` / `en`；由 `lang.mine` → `lang.peer` 解析得出（同语言对按「不翻译、只上原文」处理，不调系统翻译）。语言对状态三态：

| state | 含义 | 可用性 |
|---|---|---|
| `installed` | 语言包已装好 | 可直接翻译 |
| `supported` | 框架支持该语言对，但语言包未下载（约 1.2 GB） | 需 `system_mt_prepare` 触发系统下载确认后才能用 |
| `unsupported` | 本机系统版本不足，或框架不支持该语言对 | 不可用 |

- 下载确认**必须由用户点一次系统窗口**；程序不得代点、不得静默下载。
- 语言对改变（对调 / 改「我说」「对方说」）后，状态按新语言对重新取。
- **按方向判定（2026-11-25）**：语言包可能只装好一个方向。`system_mt_status` 同时查发言方向（`mine → peer`）与旁听方向（`peer → mine`），返回两向独立状态与一个合并态：两个方向都 `installed` 才是 `installed`；任一方向 `unsupported` 则整体 `unsupported`；其余为 `supported`。界面在两向状态不同时分别写「发言方向 / 旁听方向」。
- **双向准备**：`system_mt_prepare` 对缺失的方向依次触发系统确认；先查后装，若一次系统下载已把两个方向都装好，不再弹第二次。只装发言方向会让旁听逐句报 `E_TR_SYSMT_PACK`，因此不得只准备一个方向。

## 4. 路由优先级

单句翻译的路由顺序（自上而下，命中即停）：

1. **用户显式选中系统翻译**（`primary.kind=system_mt`）：直接走系统翻译；不可用按第 6 节报错，不自动回落到 LLM。
2. **用户选中的 LLM 后端可用**：走该后端（含既有 `mode`/`primary`/`fallback` 任务级路由，语义不变）。
3. **自动兜底**（默认开）：所选 LLM 后端不可用，且系统翻译 `state=installed`，且该句语言对受支持 → 改走系统翻译，并按第 5 节标注。不可用的三类原因**各自独立、互不替代**：
   - **主后端未配置** / **连续失败**达到既有熔断阈值（`E_TR_BREAKER` 口径）：受 `llm.fallback.system_mt` 开关控制；
   - **预算上限**：翻译任务被 `llm.budget` 到上限拦截（该任务被 `blocks`）且同任务链路无本地后端时，若同任务链路里有 `system_mt` 后端则回落到系统翻译；链路里没有 `system_mt` 时仍报 `E_TR_BUDGET`。此情形只看同任务链路里是否配置了 `system_mt` 后端。
4. **否则**：按既有行为保留原文、发对应错误（`E_TR_UNCONFIGURED` / `E_TR_TIMEOUT` 等），不静默。

`llm.fallback.system_mt=false` 时跳过第 3 步，其余不变。`llm.never_cloud_fallback`（本地→云）与本项（任意后端→系统翻译）互不替代，各自独立生效。

## 5. 兜底触发条件与标注

触发「自动兜底」需同时满足：

- 所选 LLM 后端**不可用**，且属于下列互相独立的情形之一：
  - 主后端**未配置**（缺 base_url/model/key，或后端条目不存在），或**连续失败**达到既有熔断阈值（`E_TR_BREAKER` 口径）；
  - 翻译任务被**预算上限**拦截（`llm.budget` 到上限且该任务被 `blocks`）且**同任务链路无本地后端**；此时仅当同任务链路里有 `system_mt` 后端才回落到系统翻译，链路里没有时仍报 `E_TR_BUDGET`；
- 系统翻译语言包 `state=installed`；
- 当前句语言对受系统翻译支持；
- `llm.fallback.system_mt=true`（**预算上限情形除外**：该情形由同任务链路里是否配置了 `system_mt` 后端决定）。

三类触发原因各自独立、互不替代；系统翻译自身不可用（语言包未装 / 语言对不支持 / helper 不可用）时按第 6 节报它自己的错误码，不得吞掉后改报 `E_TR_BUDGET`。

一旦本场发生兜底：

- 该句字幕上标 **「系统翻译」**（逐字见文案表）；已标出的句子不因后端恢复而改写标记。
- 事件层在句子事实里带 `engine:"system_mt"`（取值与 `llm.backends.*.kind` 一致；LLM 句子不新增字段）；前端据此显示标记，不自行推断。
- 后端恢复后，**下一句**回到主后端；不做整场回补（历史句保留原译文与标记）。

## 6. 失败语义

| 情形 | 错误码 | 行为 |
|---|---|---|
| 语言包未装（`supported`） | `E_TR_SYSMT_PACK` | 原文保留；给「下载语言包」（`system_mt_prepare`）/「去设置」 |
| 语言对不支持 / 系统版本不足（`unsupported`） | `E_TR_SYSMT_UNSUPPORTED` | 原文保留；给「换翻译方式」；不得反复重试 |
| helper 不可用（缺失 / 崩溃 / 超时） | `E_TR_SYSMT_UNAVAILABLE` | 原文保留；自动重试 1 次后提示；给「重试」「换翻译方式」 |
| 系统返回无法解析 | 复用 `E_TR_BAD` | 原文保留；重试 1 次 |

- 显式选中系统翻译但 `unsupported` 时，视为配置无效：界面「当前翻译」仍如实写「系统翻译」，并给「换翻译方式」出口。
- 自动兜底路径上出现上述错误时，**不追加新错误弹层**：该句按普通翻译失败处理（原文保留、既有错误事件），不把兜底失败升级为全局故障。

## 7. 并发与批量

- 实测单 session 串行约 11 句/秒；短句 60–160 ms。
- 一句话一次调用；同一批到达的多句优先用框架批量接口 `translations(from:)`，一批 4 句内（实测 4 句 280 ms），不得为凑批阻塞超过现有翻译队列的调度上限。
- 同一时刻只允许一个 `system_mt_prepare`；重入返回 `rejected:system_mt_busy`。
- 翻译调用不得串行阻塞字幕管道以外的阶段；排队、超时与取消按既有 `pipeline.translate_queue_max` 与翻译超时口径。

### 7.1 超时与重试

- **平台 helper 往返**：`status` / `translate` 每请求 12 s；`prepare` 含用户点系统确认与下载，最长 15 min（不能用 12 s 掐断下载）。
- **helper 侧**：等隐藏宿主 session 10 s；`prepare` 的 `prepareTranslation()` 10 min。超时按 `unavailable` 返回。
- **业务层**：系统翻译单次调用（status/translate）另有 15 s 上限，作为 helper 卡死时的第二道保险。
- 任一超时都映射 `E_TR_SYSMT_UNAVAILABLE`（`detail.reason=timeout`），并按第 6 节自动重试 1 次；平台在超时时杀掉 helper，重试的那次会重启新进程。
- 只有「helper 不可用」与「系统返回无法解析」重试 1 次；语言包未装 / 语言对不支持不重试（第 6 节）。
- **重试归属**：整链的这 1 次重试由上层链路统一负责（监听实时按 `kind_retry_cap`；发言由 `translate_speak` 的流式→非流式一次），`SystemMtRoute` 兜底本身不再自行重试——否则会与上层叠加成 3–6 次 helper 调用（评审 P2-7）。

## 8. 隐私与数据

- **不联网**：装好语言包后完全离线；系统翻译请求不出本机。
- **不落盘**：不写翻译缓存、不写独立日志；只在既有会话库按普通译文保存（与 LLM 译文同等待遇），不保存音频。
- 日志只记错误分类与语言对，不记识别/翻译文本；helper 崩溃日志同样脱敏。

## 9. IPC 与配置摘要

- 命令：`system_mt_status()`、`system_mt_prepare()`（签名与语义见 `spec/ipc/01-rules-commands-events.md`）。
- 配置：`llm.backends.*.kind` 增加 `system_mt`；`llm.fallback.system_mt`（布尔，默认 true）。
- 错误码：`E_TR_SYSMT_PACK`、`E_TR_SYSMT_UNSUPPORTED`、`E_TR_SYSMT_UNAVAILABLE`（见 `spec/errors.md`）。

## 10. 非目标（本契约不承诺）

- 不做系统翻译为主路径的自动首选；不改 LLM 任务级 `mode`/`primary`/`fallback` 语义。
- 不做下载进度自绘、不做代用户点系统确认、不做非中英语言对。
- 不新增独立事件；句子标注复用既有字幕事实字段 `engine`。
