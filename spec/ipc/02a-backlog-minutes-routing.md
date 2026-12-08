# IPC 契约·增补事件、旧事件名对应、产品复审增补、平台能力、积压/纪要/路由增补·增补（积压、纪要、路由与小功能）

> 主题：增补（积压、纪要、路由与小功能）｜条数：1

## 增补（积压/纪要/路由/小功能）
**命令**
- `tts_replay{utt_id, chain}`：补读/重播某句译音（L2 灰色“未朗读 ▶”与“已发送”行 ▶ 均用它）。**必须带 `chain:"speak"|"listen"`**，直达对应缓存：speak → 发言缓存并走虚拟麦重发；listen → 旁听补读缓存并只读到自己耳机。前端合并/缓存 key 一律用 `(chain, utt_id)`，不同 chain 的同号 `utt_id` 不得互相覆盖。`chain` 缺省为兼容旧前端可省略，但**省略时后端仍按缓存归属判定**，前端新代码必须显式传。**注意**：字幕行内「▶ 听」不走本命令——它用 `subtitle_listen{utt_id, chain, text}`，只自听、绝不写虚拟麦；本命令的 speak 分支仍是「重新往会议说一遍」。
- `subtitle_listen{utt_id, chain:"speak"|"listen", text}`：字幕行内「▶ 听」——把**该句完整译文**（`text`，前端取自该行译文）按 `chain` 决定的语言（listen→`lang.mine`，speak→`lang.peer`）本地合成，**只播到本机耳机/系统输出**：不重发、不写虚拟麦、不发往会议、不产生新字幕、不落盘（走与 `speak_preview` 同一条 `Input::Preview` 路径与回声门控）。异步，起播/结束走既有 `playback{state:"start"|"end",utt_id}`；起播成功会清该句的「未念」标记（`subtitle_unread.spoken_utt_id`）。合成失败发 `tts_listen_failed{utt_id}`，字幕窗就地一句白话，**不弹全局 Banner、不清标记**。非法 `chain`/空文本 → `rejected:subtitle_listen_invalid`；发言运行时未装配 → `unavailable:speak`。
- `replay_last()`：重发我说的上一句译音（热键 `hotkeys.replay`，用最近 `audio.replay_cache_n` 句 PCM 缓存）。
- `panic_stop()`：一键全停（热键 `hotkeys.panic`）：停朗读、清 TTS 队列、关输出闸门、取消在途合成；旁听同时停采集与识别（在途句不再出字幕，字幕窗保持打开）；**同时暂停原声直通并释放麦克风**（`passthrough_state{paused,panic}`）。热键 `hotkeys.panic` 在已全停时再按 = 恢复（等价 `cmd.output.unlock`）。
- `speak_phrase{id}`：发送快捷短语（热键 ⌃⌥1…⌃⌥6 为前 6 条）：命中预翻译缓存即直发（`Event::QuickPhraseSend`，跳过翻译与确认），否则走现翻（`Event::PhraseLive`，按配置确认）。未知 id → 白话提示、不带错误码；speak 链路非 Idle 时不受理并发 `hotkey_busy`。`speak_undo()`：撤回窗口内撤回。快捷短语增删改经通用 `set_config speak.phrases`，无专用命令；`replay_last()` 无可重播内容时静默忽略。
- 事件 `phrase_cache` `{id, state:"missing"|"pending"|"ready"|"failed"}`：快捷短语预翻译缓存状态变化（配置/语言/模型/PROMPT_VERSION 变化使缓存清空时对每条发 `missing`；供快捷短语面板角标）。载荷不含文本。
- `minutes_get{session_id}` / `minutes_refresh()` / `minutes_export{format:"md"|"txt"}`；纪要开关走 `set_config llm.tasks.minutes.enabled`。
- **纪要话题（SPEC-MT-01，P0a）**：`minutes_get.topics[]` 带出会中当前话题 `MinuteTopicDto{id, title, status, summary, item_ids, started_at, user_edited}`。模型每轮可在输出里给一个 `topic` 标题（≤14 **字素**，组合 emoji 算 1 个）；代码取第一条合法标题建当前话题（`id=1`、`status:"current"`、`started_at`=首次出现的时刻），之后合法标题就地更新同一条的标题，**不重复建**；重启后驱动把库里已有话题装回引擎，下一轮只改标题、`started_at` 保持首次出现的时刻。缺省/非字符串/空串/去空白后为空/超 14 字素一律视为本轮没给话题：保留上一轮标题，不截断、不报错、不加 `fail_streak`。P0a 不挂条目（`item_ids=[]`）、不生成摘要（`summary=""`）、不改名（`user_edited=false`）、`status` 恒为 `current`（已结束话题由 P0b 引入）、不改导出；话题写入既有 `minutes.topics`（无表结构变更），关闭纪要时不写、打开后从下一轮开始。字幕窗总结带顶行显示「当前话题 · {title}」（状态点 + 单行省略号标题，完整标题进可访问名；标题出现前显示「正在整理话题…」）。
- `usage_get{range:"session"|"day"|"month"}` → `[{task, backend, in_tokens, out_tokens, cost_est}]`。
- `cloud_usage_get{range:"session"|"day"|"month"}` → `[{provider, mode?, calls, audio_ms, in_tokens, out_tokens}]`：云端方案用量的**真实计数**，按供应商+模式精确求和（豆包=音频时长、Gemini=token），**只显示不拦截**（不参与预算判定/不设上限）；无会话时 `range=session` 返回空数组。`clear_usage` 同时清云端用量行。`calls` 仍是真实建连次数（建连时建行）；`audio_ms` 是本行对应连接段真正送出的上行音频时长，`in_tokens`/`out_tokens` 是供应商回报的累计值（未回报记 0，不估算）；句末与断连各刷一次**同一行**，不新增行。
- `cloud_status()` → `{gemini:{available,reason?}, doubao:{available,reason?}}`：云端实时方案的可用性，供首页 / 面板选择处灰显与原因说明。**只读配置与 ADC 文件是否存在，不联网、不读凭据内容**。`reason` 取值与指向：
  - Gemini：`adc_missing`（未登录 ADC）/ `api_key_missing`（auth=api_key 但 Key 空）/ `project_missing`（项目为空；两种 auth 都要求）/ `location_unsupported`（区域不是 `global`，设置页单选项可一键改回）/ `model_missing`（mode=live 且模型为空）。检查顺序：凭据 → 项目 → 区域 → 模型。
  - 豆包：`key_missing`（三种凭据全空）/ `credential_incomplete`（App Key 与 Access Key 只填了一个，且无 API Key）/ `lang_invalid`（语言代码不合法；**修在「语言与翻译」组，选择处不给「去配置」**）/ `s2s_needs_chinese`（译音要求中文在任一侧）/ `voice_unsupported`（固定音色不适用于该目标语言）/ `voice_unknown`（音色 id 不在两个公版音色里）/ `config_invalid`（凭据已齐但校验失败且归不入上述具体原因；**不得回退成 `key_missing`**，提示检查云端配置）。判定按「旁听 → 发言」顺序取第一个失败原因；凭据齐且配置能通过校验即可选，不再恒报 `not_wired`（`not_wired` 仅保留给未来尚未接线的供应商）。
  - 豆包发言与旁听方向均已接通；以上原因只描述「为什么不开始」，不代表可以绕过首次告知。
- `local_llm_probe{kind:"ollama"|"lmstudio", base_url?}` → `{reachable, models:[{name,size_b?}], hint}`：只检测与引导，**不下载**；本程序不代用户拉取模型。
- `llm_list_models{backend}` → `{state, models:[{id, load?}], hint}`：给设置页「选择模型」用的只读模型列表。`backend` 是 `llm.backends` 的键名。**只读已保存配置**（该后端的 kind / base_url / api_key），**不接受前端传入的地址或 Key**——避免把已保存的 Key 发往任意 URL。语义：
  - 本机后端（`ollama` / `lmstudio`）：复用 `local_llm_probe` 的探测（仍只允许回环地址）；`models[].load` = `loaded | loading | unloaded`；`state` 取 `ok | empty | unreachable`。
  - OpenAI 兼容后端（`openai_compat` / `deepseek` / `bigmodel` / `aliyun`）：`GET {base_url}models`（OpenAI 列表协议），带 `Authorization: Bearer <已保存 Key>`；**没有已保存 Key 时不发请求**，直接 `state=no_key`。8 秒超时、单次、不重试、**不跟随重定向**（防止把 Authorization 带到别的 host）；HTTP 代理沿用全局设置。`state`：`ok` / `empty`（2xx 但无模型）/ `unauthorized`（401/403）/ `unreachable`（连不上/超时）/ `http_error`（其它非 2xx）/ `bad_response`（2xx 但解析不了）。
  - 其它 kind（`anthropic` / `gemini` / `cohere` / `system_mt` 等）：`state=unsupported`，不发请求。
  - `models` 只含模型名 `id`（可选 `load`），去空、去重、上限 300、按名称排序；**不返回 URL、Key、响应体**；日志只记 backend / state / 数量，不记 Key、URL 与响应体。`hint` 是后端给的一句白话兜底，界面已知状态用 `docs/design/DESIGN.md` 的逐字文案。
- `llm_test{backend}` → `{ok, ms, error?: AppError}`：用该后端（`llm.backends` 的键名，不必是当前路由的后端）真翻一句**固定样例句**（不含用户内容），“AI 服务”设置页的 [测试连接] 用它。语义：单次请求、不重试、不走熔断/预算闸/主备状态（测试失败不会把会议路由推向备用）；超时取 `llm.tasks.translate.timeout_s`；调用前先把路由器同步到最新配置（刚保存的 Key 立即可测）：指纹有变则同步重建；若同指纹的后台重建仍在途，必须先等它构建完成再探测（不得打到旧路由器）；**成功才写 usage**（任务=translate）。失败走现有错误码（`E_TR_AUTH` / `E_TR_UNCONFIGURED` / `E_TR_TIMEOUT` / `E_TR_QUOTA` / `E_TR_NET` / `E_TR_BAD` / `E_TR_SERVER` / `E_TR_RATE` / `E_TR_LOCAL_DOWN`），`error.detail` 恒为空，不含 URL、响应体与 Key；后端不存在或路由器未就绪 = `ok=false` + `E_TR_UNCONFIGURED`（不是命令级错误）。离线时云后端不发请求（`E_TR_NET`）。日志只记 ok/耗时/错误码。
- `config_export()` / `config_import{path}`：不含密钥；导入前走 schema 校验与迁移（签名与结果以文末「配置导入导出与预设」为准）。
