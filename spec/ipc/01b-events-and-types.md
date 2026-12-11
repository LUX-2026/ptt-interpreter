# IPC 契约·通用规则、命令表、事件表、核心类型·事件与核心类型

> 主题：事件与核心类型｜条数：2

## 事件
| type | data | 说明 |
|---|---|---|
| state | {chain:"listen"/"speak", state, detail?} | 状态机变化，枚举见 state-machine.md |
| subtitle_draft | {utt_id,chain,speaker,speaker_uncertain,raw?,translated?,stage,append} | 识别中/翻译中占位（字段与语义以「旁听字幕事件」一节为准） |
| subtitle_final | {utt_id,chain,speaker,speaker_uncertain,raw,translated?,ts,ended_ago_ms,late?,translation_pending?} | 定稿；`translated=null` 且 `translation_pending=true` = 译文待补（1.5s 逃生口先定稿，等 `subtitle_patch` 补回），`translated=null` 不带该字段 = 明确失败（「这句没翻成」）；`late=true` = 落盘补识别后的回填（按 `utt_id` 原位插入、不参与严格递增；字段以「旁听字幕事件」一节为准） |
| subtitle_patch | {utt_id,field:"raw"/"translated"/"speaker",text,status:"done"/"failed",speaker_uncertain?} | 补译/说话人回填；`status="failed"` 只用于逃生口先行定稿的句子实时翻译终局失败（之后仍可能被后台补译补回，届时对同一 `utt_id` 再发 `status:"done"` 的 patch，界面切回正文）：`text` 为空、不写正文，界面把「翻译中」落成「这句没翻成」（非逃逸失败仍由 `subtitle_final{translated=null}` 承载）。`field="speaker"`（AC-03）只改称呼与不确定标记，空标签不发。字段细节以「旁听字幕事件」一节为准 |
| confirm_backtranslation | {utt_id,text:string 或 null} | `chain:"speak"`；`confirm_backtranslate` 的结果。`text=null` = 失败/超时/翻译未配置/被新的请求顶替——**静默回退为无回译**（前端不弹错、不显示回译行）；同一 `utt_id` 的新请求会作废在途旧请求（只发最新一次的结果）。只在用户显式打开开关时才会有请求，不自动外发。**确认窗已退役，暂无前端监听**（见 `scripts/contract-exemptions.txt`） |
| confirm_request | {utt_id,raw,translated,dir,forced?:"number"/"length_ratio"/"low_confidence"/"cross_talk"/"lang_mismatch",highlights?:[string],est_seconds?:number,voice?:string,rate?:number} | 打开确认面板；**没有 `timeout_s`、没有倒计时**——句子保留到用户发送/放弃或说下一句（新句顶替发 `DiscardedForRerecord`）。`forced` 存在=强制确认，面板标出原因；`highlights`=数字校验差异值（原文有译文无 / 译文有原文无），面板高亮；`forced:"lang_mismatch"`=模式 A / 键入发言里这句按文字系判定为“对方语言”（`classify_sentence`=`Target`，`lang.mine` 多半设反了），面板顶部显示醒目提示 + [互换我的/对方语言] [仍按当前设置翻译]（互换走通用 `set_config{lang:{mine,peer}}` 一次合并补丁，随后面板调 `retranslate` 按新方向重译；**无新增命令**）；面板另在前端侧发现“译文与原文去空白后相同”时给非强制警示条（同入口，不阻止发送）；确认期间临时键 ⌃⌥Y/N/R |
| speak_off_prompt | {show:bool} | 关闭态按发言键后的一次性三选一面板；`show=true` 打开（字幕窗固定区），用户选择走 `speak_off_choice`，`show=false` 收起 |
| sys_stats | {cpu_pct:number,mem_mb:number,asr_live_depth:number,asr_drop_total:number,draft_drop_total:number} | `chain:"global"`（gen 恒 0）；1Hz。**仅在 e2e 钩子开启（`PTT_E2E=1`，spec/ipc/18）时采集并发送**，普通运行不发（不为常驻指标付 CPU）；三个旁听计数同样是 **e2e 可断言项，不是线上指标**。`cpu_pct`=本进程 CPU 占用百分比（采样间隔内 CPU 时间/墙钟，多核可 >100，与 `tests/e2e/ptt_e2e/perf.py` 的 `ps` 退化路径同口径）；`mem_mb`=本进程 RSS；`asr_live_depth`=识别受理集合（`AsrSpill.live`）实时深度；`asr_drop_total`=识别丢句累计（当前实现队列满即落盘，**恒为 0**）；`draft_drop_total`=草稿帧因有界队列满被丢的累计。三者会话开始时清零 |
| perm_changed | {kind:"microphone"/"system_audio"/"input_monitoring"/"accessibility",state:"granted"/"denied"/"unknown"/"silent"} | 权限变更，silent=已授权但无数据 |
| device_changed | {added[],removed[],default_in,default_out} | 热插拔 |
| tap_caps | `{state:"unprobed"}` / `{state:"probe_failed"}` / `{state:"probed",tap_channels:u16,mic_channels:u16}` | AC-01：每次打开系统声音 tap 后发一次（探测成功与失败都发），载荷与 `get_tap_caps` 同形同源。`probe_failed`=探测过但读不到 C 或 N，设置页隐藏裁剪开关并写「当前设备不支持检测」；`unprobed`=还没探测。设备变更时先按 `device_changed` 读一次，重建完成以本事件为准（那次读取可能落在重建中途） |
| download_progress | {model,file,done_bytes,total_bytes,mirror,state:"queued"/"copying"/"running"/"verifying"/"done"/"failed"/"cancelled"} | global（gen 恒 0）；`model`=清单 id，`file`=落盘文件/目录名，`mirror`=当前镜像白话名（复制/未开始为空串）；同一模型最多每 200ms 一条，状态变化必发；失败原因不在事件里，取 `models_status` 的 `job.failure` |
| bench_step | {step:"asr"/"embed"/"tts"/"cpu",index:u32,total:u32}（一步开始发一次，≤2Hz，不含数值/内容；`chain=global`） | 向导末步/设置·高级重测的进度 |
| perf_warning | {kind:"latency"/"cpu"/"mem"/"llm_slow"/"synth_slow"/"diar_degraded"/"aec_degraded"/"asr_backlog"/"self_exclude_unavailable",feature?,avg3?,threshold?,value?,hint?} | 卡顿只提示，不改用户设置；synth_slow=合成连续 3 次偏慢；llm_slow=LLM 首 token>800ms；`diar_degraded` / `aec_degraded` 没有数值，`value` 省略或为 null，**NaN 绝不出现在 JSON 里**（AC-02）；`asr_backlog`=识别进入落盘补识别（`value`=当时识别队列深度，hint「识别积压，自动落盘补识别」；同一积压期只发一次，`live` 空且无待补后复位；本版无界面） |
| playback | {state:"start"/"end"/"stopped",utt_id} | ON AIR 指示；`speak_preview`/`tts_replay`/正常朗读共用 |
| speak_failed | {utt_id, code, retryable:bool, stage:"translate"/"synth"/"write"} | **S4 新增**：发言进入 `failed` 相位（常驻、不丢稿）：`code` 取 errors.md 的既有码（如 `E_TR_TIMEOUT`/`E_TTS_FAIL`/`E_DRIVER_NOT_LOADED`），`stage` 标明断在哪一步（三值：翻译/合成/写入虚拟麦）；界面据此显示红色感叹号与“整句重发”（调 `speak_retry{utt_id,src,dst}`）。`retryable=false` 时界面**只留放弃、不出重发入口**；`retryable=true` 表示后端已保留该句重发上下文。`chain:"speak"` |
| error | AppError | 通用错误 |
| pipeline_stage | {chain,utt_id,stage:"record"/"asr"/"translate"/"confirm"/"tts"/"play",t_start,t_end?,outcome?:"cancelled"/"undone"（G19，见 15）} | 进度条、最近一句耗时条、取消按钮显隐 |
| hotkey_busy | {reason:"processing"/"await_confirm"/"muted"/"cancelled"/"room_mic"/"room_mic_unset"/"cloud_consent"/"cloud_degraded"} | 发言键在忽略状态下被按下，界面轻提示（state-machine speak 表）；`cancelled`=录音/锁定录音被取消（取消键 `hotkeys.cancel`/面板取消），提示“已取消本次录音”，不是“键被忽略”；`room_mic`=听源为房间麦克风/两者且已选设备、发言请求被同室收音互斥拒绝；`room_mic_unset`=听源为房间麦克风/两者但 `link.listen.room_mic` 未选；`cloud_consent`=已选云端发言但首次告知未同意导致采音挂起；`cloud_degraded`=云端发言降级且 `fallback_local=false` 导致采音挂起（不自动回本地） |
| hotkey_test_result | {key,received:bool} | 快捷键 [测试]（命令 hotkey_test 触发） |

## 核心类型（简）
- `AppError{code,user_message,action?:{label,cmd},retryable,detail?}`
- `CapabilityReport{tier:"A"/"B"/"C",chip,ram_gb,os,features:[{id,status:"on"/"downgraded"/"not_recommended"/"forced",reason,measured?}]}`
- `BenchReport{outcome,tier?,os_version?,measured}`（逐项进度见 `bench_step` 事件）

