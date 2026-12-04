# IPC 契约·历史详情/检索/纪要（T-0058）、旁听字幕事件与 UiEvent 映射（W2）·历史详情（续，表头见 08）

> 主题：历史详情（续，表头见 08）｜条数：0｜最后整理：2026-11-28

| `utt_store_id` | `{utt_id:u64}` | `i64\|null` | **V2-3**：字幕行的句 id → 库内句 id（说话人弹层“这句不是 TA 说的”要给 `speakers_reassign` 库内 id）。没入库（没开记录/暂停保存期间）或已淘汰 → `null`（前端给“没有保存到历史，不能更正”）。只读，无副作用 |
| `utt_edit_translation` | `{utt_id:u64, text}` | `()` | **X-13**：字幕行内编辑译文。`utt_id` 是字幕句 id（与 `subtitle_final.utt_id` 同一个，非库内 id）；写历史（`edits` 留旧值、该句置 `edited`），并让翻译上下文与补读缓存改用新译文。只改旁听（`ChainKind::Listen`）的句子，且只能改最近 200 句里仍在内存映射中的句子；无库行且当前无会话（未开记录）时只改内存（补读缓存 + 翻译上下文），不动历史。空白 → `rejected:empty_text`，>2000 字 → `rejected:too_long`，句子已淘汰/已取消/暂停保存期间未入库 → `rejected:utt_gone`，非旁听句 → `invalid:not_listen`，字幕链路未启动 → `rejected:not_ready`；库故障 → `E_DB`。译文与现值相同则不入库（幂等）。**不发事件**：前端按输入直接替换该行 |
| `speakers_reassign` | `{utt_ids[], to, scope:"one"\|"all_same"}` | `BackfillReceipt` | `all_same` 另把同会话里“与第一句当前同一人（沿合并链）”的句子一并改；目标不可为 `unknown`/已被合并者；**进行中的会话拒绝**（`rejected:running`，与改名/合并/拆分同一口径） |
| `backfill_undo` | `{op_id}` | `()` | **`op_id` 是回执里的后端操作号**，不是前端撤销栈的本地序号；前端须在每次操作成功后保存“本地 opId → 回执 op_id”的映射（`lib/speakers/ops.ts`）；撤销/恢复多步时，撤销用映射，恢复=重新发同一命令（得到新的回执与新映射）。同一 op 不能撤销两次（`not_found:backfill_op`）。**bl-09（2026-11-30）起日志落库（`backfill_ops`），跨重启保留**：只要前端还持有该 `op_id`，重启后仍可撤销（最多 100 条，超出按写入顺序淘汰最旧；会话删除/清除时其日志一并清掉）。反操作无法解析（旧格式坏数据）按 `not_found:backfill_op` 处理 |
| `backfill_recent` | `{session_id?: i64, limit?: u32}` | `BackfillRecentOp[]` | **N-1335（2026-11-30）：跨重启重建前端撤销栈**。按 `op_id` 倒序返回最近的回填操作（`session_id` 缺省 = 全部会话；`limit` 缺省 20、夹到 1..=100）。每项形如 `{kind:"rename",op_id,session_id,speaker_id,prev}` / `{kind:"merge",op_id,session_id,from}` / `{kind:"reassign",op_id,session_id,moved:[{utt_id,prev}]}` / `{kind:"split",op_id,session_id,new_speaker_id,new_label,moved}`——反操作与库内 `payload` 同源；`split.new_label` 是拆分新建说话人的标签（查不到该行时 `null`），供句子已被改走、空行不在 `speakers_view` 时仍能重建这条撤销项。**只读**：不删除、不消耗日志，撤销仍走 `backfill_undo{op_id}`。坏数据（旧格式无法解析）按该项不存在跳过。前端在打开说话人管理/进入会话详情时拉取，重建「操作记录」栈；后端返回 `not_found:backfill_op`（撤销时）即该 `op_id` 已被裁剪或会话已删，界面说「这次改动已经没法撤销了」，不当错误弹窗 |

> 2026-11-11 用户裁定不做，已移除（原条目见 git 历史）。

**`list_sessions` 的记录来源（票 28 / WB-2 扩展，2026-11-15）**：返回项在既有 `{id,started_at,ended_at?,title?,utt_count}` 之外补 `source:"record"|"summary"` 与 `has_summary:bool`（票 54：该场是否已有会后总结，列表标「已总结/未总结」）。**票 17 起再补 `local_count`/`cloud_count`（u32，缺省 0）**：按句统计本地方案与云端方案的句数，供列表短标「本 / 云 / 本+云」；混源不是取众数，两个计数各自如实。旧数据缺该字段时前端按全本地解释。`record`=用户显式开始记录；`summary`=记录开关关着、及时总结开着时，为保存及时总结条目自动建的「总结」记录。自动记录在**产生第一条内容（`utt_count=0` 之前）不返回**，有内容后与显式记录同源返回，界面按普通场次呈现并标「总结」。记录开关（`record_changed.on` / `record_state_get.on`）不因自动记录变 true；历史删除/导出/检索对两种来源一致。
**票 72 起再补中断事实**：`status:"running"|"ended"|"interrupted"`（库内原值）、`ended_reason:"sleep"|null`（`sleep` = 电脑休眠时自动停记录；`null` = 用户停止或未知）、`last_alive_at:i64|null`（最后一次心跳；`interrupted` 场次据此说明“最后记录 HH:MM”，**恢复时刻没有落库，不推断**）。`get_session.session` 是同一个 `SessionSummary`，字段一致。三条都是事实字段，界面不得从 `ended_at==null` 反推原因。

`BackfillReceipt{op:"rename"|"merge"|"reassign"|"split", op_id, updated_count, session_id, new_speaker_id?, new_label?}`（后两项只有 `split` 有）。10 秒撤销提示由前端按回执计时，后端不限时。
`TranslationEditReceipt{op_id, utterance_id, translated, original_translated?, edited_at?}`（票 11 编辑回执；`op_id` 票 12 起为撤销号，同值幂等为 `0`；`original_translated`/`edited_at` 口径同 `get_session` 行）与 `ReplaceReceipt{op_id, hits, session_id}`（票 11 契约先行）见上表。

**历史导出（前端纯函数，票 17 增 JSON）**：Markdown/TXT/SRT/当天全部之外，「更多」里加「这场 · JSON」。JSON 每句显式写 `scheme`（`local`/`cloud`）、`provider`、`mode`（本地为 `null`），**不依赖「缺省=本地」的隐式约定**；旧记录没有这些字段时照常导出并补 `scheme:"local"`、`provider/mode:null`，不报错。逐句按句写，不按会话合并。

**纪要的生成（FT-14 的触发规则落地）**：`MinutesHub`（`PipelineHandle`）在会议开始时为该场起一条后台线程，每 10 秒评估一次；是否真跑一轮由 `ptt_minutes::MinutesEngine` 的触发策略决定（`llm.tasks.minutes.interval_min` 周期、`minutes.min_new_chars`、静音提前触发、退避、会话 token 上限降频）；总开关 `llm.tasks.minutes.enabled`（默认关）可在会中热切。一轮成功后条目**同步**进库（`minutes`/`minutes_items`，用户改过/删除/置顶的条目不被覆盖），会议结束时把剩余转写再跑一轮。**不保存的场次（`no_save`）不生成纪要**。纪要请求走与翻译同一个路由器（C2/C3 的唯一外联）。**未做：`minutes_updated` 事件**——界面在纪要页打开时每 5 秒调 `minutes_get` 轮询（`round` 去重）。

