# IPC 契约·通用规则、命令表、事件表、核心类型·事件与核心类型

> 主题：事件与核心类型｜条数：2｜最后整理：2026-11-28

## 事件
| type | data | 说明 |
|---|---|---|
| state | {chain:"listen"/"speak", state, detail?} | 状态机变化，枚举见 state-machine.md |
| subtitle_draft | {utt_id,chain,speaker,speaker_uncertain,raw?,translated?,stage,append} | 识别中/翻译中占位（字段与语义以「旁听字幕事件」一节为准） |
| subtitle_final | {utt_id,chain,speaker,speaker_uncertain,raw,translated?,ts,ended_ago_ms} | 定稿；`translated=null` = 译文待补（字段以「旁听字幕事件」一节为准） |
| confirm_backtranslation | {utt_id,text:string 或 null} | `chain:"speak"`；`confirm_backtranslate` 的结果。`text=null` = 失败/超时/翻译未配置/被新的请求顶替——**静默回退为无回译**（前端不弹错、不显示回译行）；同一 `utt_id` 的新请求会作废在途旧请求（只发最新一次的结果）。只在用户显式打开开关时才会有请求，不自动外发。**票 17 起确认窗已退役，暂无前端监听**（见 `scripts/contract-exemptions.txt`） |
| confirm_request | {utt_id,raw,translated,dir,forced?:"number"/"length_ratio"/"low_confidence"/"cross_talk"/"lang_mismatch",highlights?:[string],est_seconds?:number,voice?:string,rate?:number} | 打开确认面板；**票 11 起没有 `timeout_s`、没有倒计时**——句子保留到用户发送/放弃或说下一句（新句顶替发 `DiscardedForRerecord`）。`forced` 存在=强制确认，面板标出原因；`highlights`=数字校验差异值（原文有译文无 / 译文有原文无），面板高亮（T-0032）；`forced:"lang_mismatch"`（N-200）=模式 A / 键入发言里这句按文字系判定为“对方语言”（`classify_sentence`=`Target`，`lang.mine` 多半设反了），面板顶部显示醒目提示 + [互换我的/对方语言] [仍按当前设置翻译]（互换走通用 `set_config{lang:{mine,peer}}` 一次合并补丁，随后面板调 `retranslate` 按新方向重译；**无新增命令**）；面板另在前端侧发现“译文与原文去空白后相同”时给非强制警示条（同入口，不阻止发送）；确认期间临时键 ⌃⌥Y/N/R |
| speak_off_prompt | {show:bool} | 票 11：关闭态按发言键后的一次性三选一面板；`show=true` 打开（字幕窗固定区），用户选择走 `speak_off_choice`，`show=false` 收起 |
| level | {src:"sys"/"mic"/"out",rms_db,peak_db} | 电平，20Hz |
| stage_timing | {utt_id,asr_ms?,translate_ms?,llm_first_token_ms?,tts_first_ms?,total_ms?} | 各阶段耗时（`llm_first_token_ms` 口径见 02 增补） |
| sys_stats | {cpu_pct:number,mem_mb:number} | `chain:"global"`（gen 恒 0）；1Hz。**仅在 e2e 钩子开启（`PTT_E2E=1`，spec/ipc/18）时采集并发送**，普通运行不发（不为常驻指标付 CPU）。`cpu_pct`=本进程 CPU 占用百分比（采样间隔内 CPU 时间/墙钟，多核可 >100，与 `tests/e2e/ptt_e2e/perf.py` 的 `ps` 退化路径同口径）；`mem_mb`=本进程 RSS |
| perm_changed | {kind:"microphone"/"system_audio"/"input_monitoring"/"accessibility",state:"granted"/"denied"/"unknown"/"silent"} | 权限变更，silent=已授权但无数据 |
| device_changed | {added[],removed[],default_in,default_out} | 热插拔 |
| driver_state | {state:"absent"/"installing"/"installed_unloaded"/"ready"/"failed",detail?} | BlackHole |
| download_progress | {model,file,done_bytes,total_bytes,mirror,state:"queued"/"copying"/"running"/"verifying"/"done"/"failed"/"cancelled"} | global（gen 恒 0）；`model`=清单 id，`file`=落盘文件/目录名，`mirror`=当前镜像白话名（复制/未开始为空串）；同一模型最多每 200ms 一条，状态变化必发；失败原因不在事件里，取 `models_status` 的 `job.failure` |
| translate_error | {utt_id?,kind:"timeout"/"auth"/"rate_limit"/"server"/"network"/"bad_response",retry:int,will_retry:bool} | 翻译错误分类 |
| backfill_receipt | {op:"rename"/"merge"/"split"/"recluster",op_id,updated_count,session_id} | 说话人回填回执；UI 显示"已回填 N 条 [撤销]"（命令 backfill_undo{op_id}），对应 07 旧称 speaker.relabeled |
| bench_step | {step:"asr"/"embed"/"tts"/"cpu",index:u32,total:u32}（V2-8b：一步开始发一次，≤2Hz，不含数值/内容；`chain=global`） | 向导末步/设置·高级重测的进度（读者 V2-11/V2-10b） |
| capability_changed | CapabilityReport | 档位或功能状态变化 |
| perf_warning | {kind:"latency"/"cpu"/"mem"/"llm_slow"/"synth_slow"/"diar_degraded"/"self_exclude_unavailable",feature?,avg3?,threshold?,value,hint} | 卡顿只提示，不改用户设置；synth_slow=合成连续 3 次偏慢；llm_slow=LLM 首 token>800ms |
| playback | {state:"start"/"end"/"stopped",utt_id} | ON AIR 指示；`speak_preview`/`tts_replay`/正常朗读共用 |
| speak_failed | {utt_id, code, retryable:bool, stage:"translate"/"synth"/"write"} | **S4 新增**：发言进入 `failed` 相位（常驻、不丢稿）：`code` 取 errors.md 的既有码（如 `E_TR_TIMEOUT`/`E_TTS_FAIL`/`E_DRIVER_NOT_LOADED`），`stage` 标明断在哪一步（三值：翻译/合成/写入虚拟麦）；界面据此显示红色感叹号与“整句重发”（调 `speak_retry{utt_id,src,dst}`）。`retryable=false` 时界面**只留放弃、不出重发入口**；`retryable=true` 表示后端已保留该句重发上下文。`chain:"speak"` |
| tts_paused | {paused:bool} | **F-P1-02 新增**：朗读闸状态变化（`tts_pause`/`tts_resume`/`panic_stop`/会话结束）；`chain:"global"`、gen=0。与 `tray_state.tts_paused` 同源 |
| — | — | 2026-11-11 用户裁定不做，已移除（原条目见 git 历史）。 |
| overlay_mode | {mode:"overlay"/"bar",reason?} | 全屏降级 |
| error | AppError | 通用错误 |
| pipeline_stage | {chain,utt_id,stage:"record"/"asr"/"translate"/"confirm"/"tts"/"play",t_start,t_end?,outcome?:"cancelled"/"undone"（G19，见 15）} | 进度条、最近一句耗时条、取消按钮显隐 |
| hotkey_busy | {reason:"processing"/"await_confirm"/"muted"/"cancelled"/"room_mic"/"room_mic_unset"/"cloud_consent"/"cloud_degraded"} | 发言键在忽略状态下被按下，界面轻提示（state-machine speak 表）；`cancelled`=录音/锁定录音被取消（取消键 `hotkeys.cancel`/面板取消，T-0051），提示“已取消本次录音”，不是“键被忽略”；`room_mic`=听源为房间麦克风/两者且已选设备、发言请求被同室收音互斥拒绝（ADR-0023）；`room_mic_unset`=听源为房间麦克风/两者但 `link.listen.room_mic` 未选；`cloud_consent`=已选云端发言但首次告知未同意导致采音挂起；`cloud_degraded`=云端发言降级且 `fallback_local=false` 导致采音挂起（不自动回本地） |
| hotkey_test_result | {key,received:bool} | 快捷键 [测试]（命令 hotkey_test 触发） |
| onboarding_progress | {step:1..6,done:bool} | 菜单栏"完成设置"黄点 |

## 核心类型（简）
- `AppError{code,user_message,action?:{label,cmd},retryable,detail?}`
- `CapabilityReport{tier:"A"/"B"/"C",chip,ram_gb,os,features:[{id,status:"on"/"downgraded"/"not_recommended"/"forced",reason,measured?}]}`
- `BenchReport{outcome,tier?,os_version?,measured,clone?:{rtf,first_s,ok}}`（V2-8b 起；早期设计的 `steps[]` 已由 `bench_step` 事件取代）

