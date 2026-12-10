# 测试策略与量化验收 v1

## 原则
AI 无法"听"，因此所有验收尽量自动判定：音频文件回放 + mock 服务 + 度量脚本；必须人耳的项（音色相似度、听感）单列"人工验收"。

## 回放语料（tests/fixtures/）
- `listen/`：英文会议单人、双人、三人各 3–5 分钟（公开许可音频或自录），配 `*.expected.json`（参考文本与说话人切换点）。
- `speak/`：中文短句 20 条（15–30 字）及参考文本。
- `noise/`：键盘、空调、外放回声样本。
- **fixtures 规范**：每个样本目录含 `README.md`（来源 URL/自录说明、许可证，仅限许可允许再分发的公开音频或本机 TTS 合成，不含真实客户信息）；`*.expected.json` schema=`{"audio":"x.wav","lang":"en","segments":[{"start_s":0.0,"end_s":3.2,"speaker":"S1","text":"…"}]}`；音频体积大者不入 git，由 `scripts/gen-fixtures.sh` 用 Kokoro 合成并校验 sha256，生成物落 `tests/fixtures/synthetic/`（已忽略）。
- 回放方式：测试模式用文件替代 SystemAudioCapture/麦克风实现（trait 注入）。

## 替身
- mock 翻译服务（本地 HTTP，OpenAI 兼容 + SSE）：可配置延迟、429、5xx、乱码、断流，用于重试/熔断/取消测试。
- mock 虚拟麦：写入 wav 文件；断言长度、采样率、无静音截断。
- mock 权限/设备事件：驱动 state-machine 全转移表（每行至少一条用例）。

## 度量方法
- 延迟：`pipeline_stage` 的 `t_start`/`t_end`；定义"松手→首音"= speak_release 到 playback.start；"对方说完→字幕"= VAD 句尾到 subtitle_final。每场景 ≥30 句，取 P50/P95。
- CPU/内存：sys_stats 采样 1Hz，跑 10 分钟，取均值与峰值。
- 漏句率：回放语料已知句数 vs subtitle_final 数；WER/CER 用 expected 文本（仅作回归基线，不设绝对门槛）。

## 三方方案评测与实时延迟指标

「谁更准、谁更快」只能由同一批固定音频跑出的数据回答；报告是后续质量票的验收依据，**没有数据不得宣称更好**。脚本 `scripts/py/eval_three_way.py` 产出表格（在 `scripts/eval-env.sh` 准备的 Python 环境中运行），诊断页显示本场实时值。

### 语料

- 位置：`tests/audio-golden/eval/`；`manifest.json` 内每段含 `file`、`lang`（`zh` / `en` / `mixed`）、`ref`（人工参考转写）、`ref_translation`（人工参考译文）、`glossary`（`[源词, 目标词]`）、`numbers`（应保留的数字）。
- 至少 3 段：中→英、英→中、中英混说；**只用合成或已授权样本，不用真实会议录音**。
- 语料与 `manifest.json` 入 git；生成脚本 `scripts/gen-eval-corpus.sh`（Kokoro，来源/许可写在 `tests/audio-golden/README.md`）。

### 文本指标

- **WER（英文）**：把参考转写与识别结果都按空白切词、统一小写、去掉标点后做词级编辑距离（替换/删除/插入各计 1），`WER = 编辑距离 / 参考词数`。
- **CER（中文/混说）**：按 Unicode 字符切分（去空白、标点保留为删除成本的一部分），`CER = 字符编辑距离 / 参考字符数`。
- **术语命中率**：对 `glossary` 每条目标词，在译文中做不区分大小写匹配（英文按词边界，中文按子串）；`命中率 = 命中条数 / 词表条数`。同一句多处出现只算一次。
- **数字保留率**：按 `manifest.json` 的 `numbers`（录制前从参考转写人工抽取）逐个数判定：把译文里的阿拉伯数字、英文数词（ten/twelve/two…）、中文数词（十/十二/两/三…）都归一成阿拉伯数字后按**数值**比对；`保留率 = 命中个数 / numbers 个数`。无数字的句子记 `n/a`，不计入分母，**不得记作 100%**。
- 三段音频各算一次，方案行取三段汇总（术语/数字按条数加权），不四舍五入成整数掩盖差异：比例保留 3 位小数。

### 三个延迟点（全库唯一口径）

| 点 | 定义 | 起点 | 终点 | 发言（本地，已接线） | 旁听（本地，已接线） |
|---|---|---|---|---|---|
| 首字 | 第一段**原文**上屏 | 说完（发言=松键；旁听=该句 VAD 句尾） | 第一段原文出现在屏幕 | `latency_speak_src_shown` | `latency_draft_shown` |
| 首译 | 第一段**译文草稿**上屏 | 同上 | 第一段译文出现在屏幕 | `latency_speak_translated_draft_first` | `latency_translated_draft_first` |
| 出声 | 第一个**译音帧**写出 | 同上 | 第一帧 PCM 写入出口 | `latency_speak_vmic_first_write`（虚拟麦） | 等 04b 统一 `voice_frame` 端口后接入 |

- **首译必须是「草稿上屏」，不是「定稿到达」**，也不是「翻译请求发起」。旁听/发言的定稿日志（`latency_speak_translated`、`latency_final_shown`）**不得**用于本指标。
- 延迟值由真实链路内的单调时钟（`Instant`）在埋点处算好写入日志的 `ms` 字段；评测脚本只做汇聚，**不得用时间戳相减另算一套**，也不得用 mock 时钟伪造时长。
- 汇聚口径：取日志中最后一次 `app started` 之后的样本；每点至少 3 个样本才出数，`P50`/`P95` 用最近秩（nearest-rank，升序第 `ceil(p·n)` 个）；显示 `n`。**样本不足时显示「—」与「再跑几句」，不得补 0 或借用历史会话**。
- 重连/降级计数：日志中 `stage` 为 `link_reconnect` 的行数 = 重连；`stage` 为 `degraded` 或 `event=degraded` 的行数 = 降级。本地腿恒为 0；云端腿 04b 接入后才有非零值。

### 破坏性自检

口径不允许被悄悄放宽：把「首译」埋点从草稿改成定稿（`latency_speak_translated_draft_first` → `latency_speak_translated`），延迟断言必须变红。由 `scripts/check-diag-metrics.sh` 临时替换常量、跑定向测试、还原文件实现；同时保留一条不依赖替换的回归用例（定稿样本越过预算阈值即失败）。

### 方案范围（当前可测性）

| 方案 | 状态 |
|---|---|
| 本地腿 | 质量 + 延迟均可测（本票） |
| Gemini · translate / live | 质量脚本已预留 `gemini-translate` / `gemini-live`；装配属 04b，**本票不产结论** |
| 豆包 | 「待 Key」：脚本保留 `doubao-s2s` / `doubao-s2t` 参数，不产结论，不阻塞 |

计费口径不同（时长 vs token），报告中分开列，不合并成「成本」。

## 量化验收表（延迟指标见文末"延迟预算与验收"——全库唯一口径，此处不重复）
| 指标 | 门槛 |
|---|---|
| 旁听稳态 CPU(均值) | ≤35%。**分母 = 整机逻辑 CPU 核数**（`sys_stats.cpu_pct` 为单核口径、多核可 >100，整机占用 = `cpu_pct / logical_cpu_count`）；**场景 = 仅旁听**（字幕+朗读开、无发言），预热后 10 分钟回放，不含模型加载 |
| 稳态内存 | ≤2.5GB（TTS 进程内推理）。**2.4–3.0GB 仅为观测区间，不作判据** |
| 漏句率 | ≤3% |
| 自环误触发(耳机) | 0（10 分钟 BlackHole 回环） |
| 翻译质量 | LLM-as-judge 均分 ≥4.0（见下） |
数值为初值，未实测。

**持续卡顿阈值**：初值 = 连续 3 个 10 秒窗口内 `pipeline_stage` 单句总耗时（`t_end-t_start`）的 P95 超过本机档位预算的 1.5 倍，判定为「持续卡顿」并出提示。该阈值由首播延迟实测回填；未回填则该项验收**标红**，不得标「待定」（不允许静默待定）。

## 翻译质量评测方法
- 语料：50 句中英会议口语（合成，不含真实客户信息），另备 30 句含 ASR 错误的样本。
- 评分：LLM-as-judge，1–5 分，维度=准确/自然/术语，均分门槛 ≥4.0；COMET/XCOMET 仅作可选对照，不强制。
- 对照实验：①prompt 有/无"ASR 错误容忍"句；②句末触发 vs wait-k 式稳定前缀触发；③有/无标点与大小写还原。
- 评审模型用与翻译不同的模型，评分 prompt 与语料放在 tests/fixtures/quality/（首次建立评测集时创建），回归时对比均分不得下降 >0.2。

- **翻译回归集**：约 50 句，必含数字(≥10)、人名/公司名(≥10)、术语(≥10)、ASR 错误样本(≥10)，放入 `tests/fixtures/quality/`（首次建立评测集时创建）；术语命中率目标 ≥90%；术语表 token 上限见 prompts §2。
- **识别基线**：对 SenseVoice 与 x-asr 流式分别在中英测试集记录 WER/CER 基线，登记到 `tests/baselines/` 下的 ASR 基线文件（首次基线测试时创建）作为回归线（劣化 >10% 相对值报警）；草稿→定稿改写率目标 <15%（见量化表）。

## 内存预算（端到端叠加；A/B 档；**实测列=已测数据，其余为估算，M0 回填**）
| 组件 | A 档(arm64+Qwen3) | B 档 | 依据 |
|---|---|---|---|
| WebView×4 + Rust 主进程 | ~400MB | ~400MB | 估算 |
| SenseVoice int8 + Silero VAD | ~300MB | ~300MB | 估算（ASR spike 未记峰值） |
| x-asr 流式 zipformer | ~250MB | ~250MB | 估算 |
| CAM++ + 标点 | ~150MB | ~150MB | 估算 |
| Kokoro int8 | ~300MB | ~300MB | 估算 |
| 合计 | ~1.4–1.8GB | ~1.4–1.7GB | |
- 内存告警线：**不做**。音色克隆与 Qwen3-TTS sidecar 已取消，TTS 为进程内 sherpa-onnx 推理（Melo / VCTK / Kokoro）；24GB 本机联合压测树峰值 1093MB、`sys_stats` 峰值 1230MB，远低于原「主进程合计 >4GB 提示内存偏高」的触发线，该提示无实际触发面。

## D13–D32 与开工关系
D13–D32 是 **M1 之后的验收用例，不阻塞开工**；M0 只需完成 D1–D5。每个 Dxx 须绑定一个测试名（`dxx_<主题>`，如 `d25_clustering_der`），M1 起由对应任务实现测试。

## 待校准项登记
H-CAL-1 聚类阈值（prompts §4）；H-CAL-2 回声阈值 0.6/0.4 与漏判率（audio-pipeline §5）；H-CAL-3 固定来源与 Kokoro 12 精选音色标定（R7 取消克隆，原克隆参考音频阈值与相似度下限废止）；H-CAL-4 context_turns；H-CAL-5 §量化表中各"初值未实测"项。

## 层次
单元(Rust cargo test：状态机、聚类、翻译重试、热词) / 集成(回放+mock) / UI(Vitest + Playwright 冒烟，对着事件流 mock) / 真机清单（按 Dxx 用例）/ 人工验收（音色相似度、全屏字幕、会议软件实测）。

## 附：延迟预算与验收（**全库唯一延迟口径**，其他文档只引用此表）
| 链路 | 阶段预算 | 验收 |
|---|---|---|
| 听（字幕） | 句尾静音 0.4 + 整句识别 ≈0.5 + LLM 首字 ≤0.8 + 渲染 ≈0.4 ≈ 2.1s | 句尾→定稿译文首字 P50 ≤2.5s；有草稿通道时"首字上屏延迟"（语音开始→草稿首字）P50 ≤1.2s |
| 说（本地固定来源） | 松手→识别→LLM→TTS 首块→开播 ≈1.95s | 松手→对方听到首音 P50 ≤3s，P95 ≤5s |
新增指标：首字上屏延迟（`first_paint`）、草稿→定稿改写率（定稿首句与草稿原文前缀不一致的比例，目标 <15%）、朗读堆积触发率、LLM 首 token P50/P95。
新增用例：D31 长会话 1 小时压测（RSS/CPU/温度，空闲卸载生效）；D13 流式识别 CPU/内存与双语准确率；D14 VAD 参数扫描（误切/漏切）；D15 稳定前缀回改率（应为 0，仅定稿替换）；D16 LLM 首 token 延迟（候选接口）；D17 TTS 分块无空洞；D18 朗读堆积追赶（连续 10 句语速 160 字/分）。

## 平台隔离检查
检查命令与范围唯一定义在 `spec/engineering.md` 的"平台隔离检查"（`scripts/check-platform-isolation.sh`，并入 `scripts/check.sh`，提交前本地必跑；CI 也会运行）。命中即失败。所有业务 crate 的单测使用 `platform::mock::services()`。

## 状态机事件×状态用例（与 state-machine.md「事件×状态矩阵」「speak 表」逐行对应；测试名 `sm_<id>`）
每条用例用 mock 平台服务 + mock 翻译/ASR/TTS，驱动 `core::step()`，断言（下一状态 / 关键 Action / 发出事件）。

| id | 前置状态 | 注入事件 | 期望状态 | 期望动作/事件 |
|---|---|---|---|---|
| sm_01 | speak Outputting | PressStart | Capturing | StopPlayback；utterance 记 sent=1(partial)；BumpGen(Speak) 不增 |
| sm_02 | speak Recognizing | PressStart | Recognizing（不变） | Emit(hotkey_busy{processing})；无新录音 |
| sm_03 | speak Translating | PressStart | Translating（不变） | hotkey_busy{processing} |
| sm_04 | speak Synthesizing | PressStart | Synthesizing（不变） | hotkey_busy{processing} |
| sm_05 | speak AwaitConfirm | PressStart | AwaitConfirm（不变） | hotkey_busy{await_confirm}；面板保留 |
| sm_06 | speak Capturing(hold) | PressStart(重复) | Capturing | 无动作 |
| sm_07 | speak Capturing(toggle) | Toggle | Recognizing | StopCapture，StartAsr |
| sm_08 | speak Translating | TrErr 重试耗尽 | Error→Idle | 保留原文；ShowBanner(E_TR_*)；Emit(error) |
| sm_09 | listen Translating | TrErr 重试耗尽 | Idle(该句) | 字幕仅原文，标"译文待补"；采集不中断；后台补译≤3 次 |
| sm_10 | 任意 | 连续 5 次最终失败 | — | BreakerChanged{open:true}；下一句直接 E_TR_BREAKER 且不发请求 |
| sm_11 | 熔断 Open | 30s 后首个请求 | Half-Open | 仅放行 1 个探测；成功→Closed 并清零；失败→Open 再 30s |
| sm_12 | 熔断 Open | translate_test 成功 / 配置变更 | Closed | reset_breaker |
| sm_16 | listen Capturing | PermChanged{system_audio,granted:false} | Error→Idle | StopCapture（听源 `system`/`room`）；ShowBanner(E_PERM_REVOKED)；speak 不受影响 |
| sm_16b | listen Capturing（`both`） | PermChanged{system_audio,granted:false} | — | 不停采集、不进 Error→Idle：房间麦克风腿继续；缺失权限由 `tray_state.permission.system_audio` 与「只收麦克风」受限行表达；恢复授权后不做重建（采集腿自 `PermChanged{system_audio,granted:false}` 起从未中断）；授权前建立的 tap 在授权后能否自愈尚未真机验证（见跟票） |
| sm_16c | listen Capturing（`both`，系统音频被拒、房间腿在收） | PermChanged{system_audio,granted:true} | — | 后台重读权限证据后 `tray_state.permission.system_audio` = granted、`source` = system_audio；不重建 tap、不停房间腿（与 sm_16b 的撤销方向对称） |
| sm_17 | speak Capturing | PermChanged{microphone,false} | Error→Idle | 丢弃本句；E_PERM_REVOKED |
| sm_18 | listen 任意 | speak PressStart | listen 不变 | 暂停朗读（队列保留），字幕继续；speak 结束后恢复 |
| sm_19 | speak Capturing | listen 收到对方语音 | 双方各自状态 | listen 采集/字幕继续，对方内容不丢 |
| sm_20 | 任意 | ConfigChanged{devices.*} | 同 | 设备重建 ≤1s；本句不受影响 |
| sm_21 | 任意 | PresetChanged(output→subtitle) | 同 | 当前播放播完；下一句不合成 |
| sm_22 | speak Capturing | DeviceChanged(当前输入被移除) | Idle | 停当前句并丢弃；**不静默切默认设备**；E_DEVICE_LOST 回执 |
| sm_23 | speak Outputting | DeviceChanged(虚拟麦被移除) | Error→Idle | E_DRIVER_ABSENT；后续转字幕-only |
| sm_24 | 任意 | ModelLoadFailed(asr) | Error→Idle | E_MODEL_MISSING；session_start 拒绝直至修复 |
| sm_25 | 任意 | ModelLoadFailed(asr_stream) | 同 | 关草稿通道；能力报告一行；无弹窗 |
| sm_26 | 任意 | 写库失败（磁盘满） | 同 | E_DISK_FULL 横幅；会话内容保留内存 |
| sm_27 | listen+speak 同时识别 | 两个 recognize 请求 | — | AsrScheduler 串行，speak 先；listen 推迟≤1 段 |
| sm_28 | 已有会话 | 再次 session_start | — | 返回 E_INTERNAL("session_already_active") |
| sm_29 | listen Idle | 无 | — | 事件信封 chain=listen 的 gen 与 speak 的 gen 互不影响（speak Cancel 后 listen 事件仍被前端接收） |
| sm_30 | listen Capturing（睡眠前 `both`/`room` 兜底腿在收） | SystemSleep → SystemWake | 同 | 睡眠停止采集；唤醒按听源恢复：`both`/`room` 不要求系统音频权限、照常收音，`system` 仍要求系统音频权限（缺失→受限态，不自动改道）；用户显式暂停的不被拉起 |


## 附：积压 / 纪要 / 路由验收（初值待 D18/D31 校准）
1. 积压：注入 q_t/q_s/lag 序列，断言 L0–L5 迁移与 2s/5s 防抖（`sm_backlog_*`）。
2. 完整性：压测 10 分钟高语速，**识别、翻译零丢句**；被跳朗读的句子 100% 保留字幕且可 `tts_replay`。
3. 补识别：ASR 队列溢出后，所有 `asr_status=pending` 在空闲后 60s 内回填，顺序按 seq 正确。
4. 合并翻译：L3 合并解析失败 100% 退回逐句，条数一致。
5. 字幕滞后：L4/L5 下 lag_sub 恢复 <4s 持续 10s 后自动回 L0–L2。
6. 朗读过期：排队>12s 的朗读不再播放，发 `tts_skipped{reason:"expired"}`。
7. 崩溃恢复：kill -9 后重启，已定稿句零丢失，session 标 interrupted 并可恢复。
8. 纪要：召回（人工标注决策/待办）≥90%；重复率（3-gram Jaccard≥0.6 的相邻条目）≤5%；closed 条目 3 周期后冻结；解析失败不推进游标；单场 token 不超 `minutes.session_token_cap`。
9. 路由：本地后端故障 + `never_cloud_fallback` 时无任何云请求（`get_network_peers` 断言）；预算 80% 预警、到上限按 `on_cap` 行为；纪要/背景故障不影响翻译延迟。
10. 诊断包：白名单字段，grep 不得出现任何识别/翻译文本与密钥。
11. 会中话题（SPEC-MT-01/02；P0a 用例 `e2e_wiring_minutes_topic`、P0b 用例 `e2e_wiring_minutes_topics`，均 L2、固定时钟注入、无真实等待）：
   - **MT-1** 合法 `open` 落库后 `minutes_get.topics[0].title` 非空且与模型输出逐字一致（含 14 字素/组合 emoji 不截断）；
   - **MT-2** 重启（重开库）后同场话题仍在、只有一个，`db` 与 `minutes_get` 同一份真值；重启后的下一轮 `update` 只改标题，`started_at` 保持首次出现的时刻；
   - **MT-3** 缺省/非数组/元素非对象/非法 `open` 标题（非字符串、空串、去空白后为空、超 14 字素）→ 保留上一轮标题，整轮仍 `Applied`、无错误事件、`fail_streak` 不变；
   - **MT-4** 纪要关闭时不调模型、不写话题；打开后从下一轮开始写；
   - **MT-5** 归属：本轮新建条目挂到当前话题（`item_ids` 含该条目）；无话题时导出仍走扁平分组，旧导出测试作回归护栏；
   - **MT-6** 真实装配：经配置打开纪要后由 `compose` 起会话，`minutes_get` 能读到 live 场次与话题，先 `open` 再 `update` 只改同一条话题的标题与 `id`；摘掉组合根里的 `MinutesLifecycle` 时本项必须变红（`e2e_wiring_minutes_topic` 的 `mt_p0a_compose_wires_topics_into_minutes_get`）；
   - **MT-7** 一场多话题：纪要页按话题分卡，条目落在所属话题下，未归属条目单独成组；
   - **MT-8** 用户改名：后续 3 轮模型不覆盖；重启后仍在；`user_edited=true`；`summary` 仍可更新；`update.target="recent_closed"` 能改到刚关闭的话题；
   - **MT-9** 删除话题：确认后条目变未归类、不丢条目；删除条目后所有话题的 `item_ids` 无悬空 id；
   - **MT-10** 会议标题：16 字符接受、17 字符被 UI 拒绝、空标题恢复默认；历史行与导出使用它；`rename_session` 100 字上限不变；
   - **MT-11** 导出 md/txt：Rust 与 TS 从共享 fixture `crates/minutes/tests/fixtures/minutes_export_topics.json` 输出逐字一致；未归属组排最后；L2 同时跑 Rust 用例与映射的 TS Vitest 规格（`catalog.py` 的 `L2_VITEST`），只跑一端不算验证；
   - **MT-12** 13 个话题：最旧两个已关闭话题合并，条目数不变；合并后的 id 不再被模型改动；
   - **MT-13** 只读/纪要关闭：纪要开着且非只读才出现改名/删除等维护动作；`enabled=false` 时旧条目与导出照常可看但动作隐藏；迟到的 `tray_state` 到达后已挂载的历史页也要立刻隐藏动作（不是只在首屏取一次快照）；`minutes_get.enabled=false` 且不写库；
   - **附加**：`mt_p0b_open_invalid_title_keeps_current`（非法 `open` 标题保留当前话题）；重启用例（current + ≥1 closed 全量一致，current 仍第一）；模型同时返回 `topic` 与 `topics` 的解析测试（`topics` 优先，`topic` 静默忽略）。

## 红线验收承载（V-F，7 项；每项必须可判红绿）

以下 7 项是隐私/安全红线，各补一条可判红绿的验收；只写「应当验证」不算承载，必须能被自动断言判失败。

1. **默认不上云；云端实时按显式同意上行**：默认配置（`link.listen.scheme` 与 `link.speak.scheme` 均为 `local`）下，抓包/代理全程录制整场运行（旁听回放 + 发言 + 朗读）的所有出站连接。判据以 **host + path 白名单**判定：只允许翻译接口（白名单登记翻译 host 与 path）；**模型下载仅在首启阶段豁免**（首启完成后不再豁免）；其余出站连接一律红。请求体必须是 JSON 且字段属于**文本白名单**；任一请求体含音频字节、非文本内容或非白名单字段 → **红**。判绿条件必须包含「翻译文本请求存在且被识别为文本」，防止空跑恒绿。**云端实时分支**：任一方向 `scheme=cloud` 时，先断言对应供应商 `consent=true`，才允许向该供应商白名单 host 发送音频；`consent=false` 时按默认口径判红（音频不得出站）。
2. **日志/崩溃日志不含文本与 Key**：向识别/译文/热词/会议背景各注入唯一标记串，并写入一个假 Key，跑一轮旁听 + 发言 + 一次崩溃。grep `app.log`、滚动日志、`crash-*.log`，断言标记串与假 Key **0 命中**；任一命中 → **红**。
3. **Key 不进导出 / `config_export` / 配置备份**：配置中写入唯一假 Key，执行 `config_export` 与配置备份。对导出产物与备份文件全文搜索，断言假 Key **0 命中**；命中 → **红**。
4. **清理与保留期**：造「已过期」与「未过期」两组数据（落盘音频按 `privacy.audio_retention_hours`、日志按 `privacy.log_max_mb`/`log_keep_days`、`session.db.bak` 7 天、诊断回落目录保留 5 个），运行清理。断言过期项被删除、未过期项保留；任一侧不符 → **红**。
5. **config 导入导出失败原子性**：喂损坏文件、超 1 MiB、高 schema 版本三类坏输入。断言返回错误、当前配置未被修改、既有导出产物未被改坏且未产生半成品；配置或产物被改 → **红**。
6. **写盘失败类静默失败**：用只读目录/模拟满盘注入停止记录收尾、配置保存、诊断导出回落三条路径。断言界面出现错误出口且**不显示成功**；静默成功或只记日志不告知 → **红**。
7. **共享检测「检测不到不隐藏」负向分支**：注入「检测失败/检测不到」，断言字幕窗**不隐藏**；同时必须有正向对照（真实共享时隐藏）在同一测试里打底，否则判据恒绿不算通过。
