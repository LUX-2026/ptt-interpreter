# IPC 契约·增补事件、旧事件名对应、产品复审增补、平台能力、积压/纪要/路由增补

> 主题：增补事件、旧事件名对应、产品复审增补、平台能力、积压/纪要/路由增补｜条数：4｜最后整理：2026-10-30

## 附：准同传增补事件
- `subtitle_draft` 的 `stage` 取值扩为 `draft | stable`：draft=流式原文草稿；stable=稳定前缀已翻译的追加块（`translated` 只含新增部分，`append:true`）。同一 `utt_id` 的 `subtitle_final` 到达后，前端必须整句替换草稿/追加块。
- `first_paint` `{utt_id, chain, ms, kind: "draft"|"final"}`：首字上屏延迟（从语音开始/句尾到屏幕出现首字），供诊断页与 testing 指标。
- `stage_timing` 扩字段：`draft_first_ms`、`llm_first_token_ms`、`tts_first_audio_ms`；LLM 首 token 超 800ms 记 `perf_warning{kind:"llm_slow"}`。
  - `llm_first_token_ms` 产生口径（N-1119）：从**翻译请求发出**到**首段译文增量回调**（`StreamSink::delta` 首次触发）的毫秒数；单次实测值，不做统计/平滑/缓存。不支持流式的后端（整句一次回调）＝整句返回时刻。测不出（超时/失败/无增量）不产出该字段，**不得填 0 或估算值**。测试连接/向导自检复用同一打点（`ptt_translate::conn_test`）。
- `playback_backlog` `{depth, rate, skipped_utt_ids[]}`：朗读堆积/加速/跳句时发出，前端显示"朗读已加速/已跳到最新"。
- 命令：`set_config` 覆盖 `listen.draft_asr`、`listen.stable_prefix`、`listen.vad`、`voice.catchup`。

## 与 07 §17 旧事件名的对应（07 §17 已改为引用本文）
`audio.level`→`level`；`pipeline.stage`→`pipeline_stage`；`subtitle.draft/final`→`subtitle_draft/subtitle_final`；`perf.sample`→`sys_stats`+`stage_timing`；`perf.slow`→`perf_warning`；`permission.changed`→`perm_changed`；`device.changed`→`device_changed`；`driver.status`→`driver_state`；`download.progress`→`download_progress`；`translate.error`→`translate_error`；`speaker.relabeled`→`backfill_receipt`；`benchmark.step`→`bench_step`；`overlay.visibility`→`overlay_mode`（结果）/命令 `overlay_probe`（触发）；`hotkey.test`→`hotkey_test_result`；`onboarding.progress`→`onboarding_progress`；`speed_catchup`→`playback_backlog`。事件名一律下划线。

## 增补（产品复审）
- 命令 `get_outbound_log() -> [{ts, dir:"peer_to_me"|"me_to_peer", text}]`（最近 50 条，内存环形缓冲，`privacy.log_outbound=false` 时返回空；`ts` 为毫秒时间戳；`text` 为发往翻译接口的**原文**，只在本进程内存里，按字符截断到 120 字，不落盘、不进日志/诊断包/导出；`dir` 由链路决定：旁听=`peer_to_me`、发言=`me_to_peer`；纪要/背景的原始补全请求不计入）；`clear_outbound_log()`（清空缓冲，返回 `()`；清空后不会自行复活）；`get_network_peers() -> [{host, purpose:"translate"|"mirror_download"}]`（本进程**最近 120 秒**确有翻译请求外发时，返回 `get_data_flow().cloud_hosts` 中的云主机，`purpose` 恒为 `translate`；实时同传云腿在 `run.enabled=true` 且该方向 `active=true` 时同样计入；没有近期外发/激活的云腿时返回空数组，界面写「现在没有联网」；该命令只读配置与内存活动标记，不枚举系统套接字、不联网）。
- 命令 `uninstall_plan() -> [{item, path, size, default_checked}]` 与 `uninstall_run(items[])`（调用随包 uninstall 逻辑，BlackHole 驱动需管理员密码）。
- 命令 `play_test_tone()`：由**独立子进程**（`afplay`）播放 1 秒测试音，供向导第 4 步授权检测（本进程播放会被 D2 的排除逻辑滤掉，不能用于检测）。
- 配置 `speak.self_monitor`、`speak.live_auto_ack`、`privacy.log_outbound` 经通用配置读写命令修改，无专用命令。

## 平台能力（跨平台预留）
- 命令 `get_platform_caps() -> PlatformCaps`（字段见 spec/platform-abstraction.md §4）：前端启动时调用一次，据此决定向导步骤（是否需要虚拟声卡/授权）、修饰键显示、托盘/菜单栏用词、是否提供鼠标穿透等；前端不做平台判断。另含一个**仅 e2e 构建**可能为真的字段 `e2e_no_selftest`（= `PTT_E2E_NO_SELFTEST=1`，见 spec/ipc/18-e2e-hooks.md H6）：为真时前端跳过页面进入的 `if_stale` 自动自测；发布构建恒为 `false`。`hotkey_rules` 下发保留键、修饰键显示/朗读名、主键标签与“仅 Option 是否拒绝”，是前端热键展示与实时校验的唯一平台规则来源（bl-13）。

