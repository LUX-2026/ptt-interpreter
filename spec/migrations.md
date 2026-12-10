# 配置 / 数据库 / 状态文件迁移规则 v1

## 1. 三类持久化文件
| 文件 | 位置（`AppDirs.data_dir()`） | 版本字段 | 内容 |
|---|---|---|---|
| `config.json` | 数据目录根 | `schema_version`（整数，当前 6） | 用户设置（唯一真源 config.schema.json）；**不含运行期测得数据** |
| `state.json` | 数据目录根 | `state_version`（当前 1） | 本机测得与运行记录：`benchmark`（首启/重测结果；含 `asr_rtf`、`embed_rtf`、`cpu_peak`、`kokoro_s`、`headroom_gb` 等；未测/NaN/Inf/负数按未测最差值）、`tier`（当前档位）、`first_run_done`、`last_migrated_from`、`reminders_dismissed`、`quick_mru`（快捷操作最近使用：最近场景/常用语排序，≤30 条 `{id,last_used_ms,count}`，防抖写入；不进 config、不进导出；新增可选键不升 `state_version`）；可随时删除，删除后重新自检 |
| `session.db` | 数据目录根 | `PRAGMA user_version`（当前 14） | 会话历史（db.sql） |

`device.benchmark`、`device.tier` 已从 config 移出，原因：它们是机器实测结果，不应随用户配置备份/迁移到别的机器，也避免频繁写 config。

例外（新增键、不升 `schema_version`）：`device.detected_tier`（`auto`|`A`|`B`|`C`，默认 `auto`）是**启动探测的展示值**，不是实测基准——每次启动按芯片架构 + 物理内存重算并覆盖写入，仅用于状态/诊断展示（设置页「高级·这台 Mac 的能力」只读展示，与手动覆盖并列）；用户手动档位仍是 `perf.tier_override`，优先级更高（TTS 为内置 Kokoro，无独立进程）。旧版本不认该键会原样保留，旧 config 也可直接用（缺键 = `auto`）。

### 1a. `state.json.benchmark` / `tier` 的写入时机
- **只有一处会写**：`bench_run`（向导/设置·高级/自测"本机速度"手动重测）跑完且**至少一项实测成功**时写；自动触发路径、`capability_report`、启动流程都**不写、不触发**。被取消（`cancelled`）、系统不支持、一项都没测到（模型未装）→ 不写，不覆盖已有结果。
- 形状（均为可选键，缺项 = 未测，不升 `state_version`）：`benchmark:{measured_at_ms?, hw:{chip:"apple_silicon"|"intel", mem_gb:int, cores:int}, asr_rtf?, embed_rtf?, cpu_peak?, kokoro_s?, headroom_gb?, incomplete:bool}`（`incomplete` 由数据推导：识别/嵌入/合成/压力任一项缺）；`tier:"A"|"B"|"C"` = 同次 `classify` 的结果（不含手动覆盖，覆盖在 `perf.tier_override`）。`measured_at_ms` 只由 `full` 刷新。
- **读取与失效**：读时先校验——`hw` 与当前机器不一致（芯片/内存 GB/物理核数）→ 视为无效（`rerun_reason=hardware_changed`）；`measured_at_ms` 缺失或距今 >30 天（或在未来 >1 天，时钟异常）→ 过期（`expired`）；`incomplete=true` → 仍可用但提示重跑（`incomplete`）。文件缺失/损坏/类型不对 = 没记录（`never`），不报错。NaN/Inf/负数按未测（同 `classify` 的 `sanitized`）。
- 写入走 `STATE_FILE_LOCK` 下的读-改-写（与 `quick_mru`/`ui` 同锁），只动 `benchmark` 与 `tier` 两个键，其余原样保留；原子写 0600。数据迁移/降级：旧版本不认这些键但会原样保留（只读未知键）。


### 1b. 历史占用空间的口径
- **统计对象**（数据目录根，仅文字类数据）：`session.db`、`session.db-wal`、`session.db-shm`、`session.db-journal`、迁移备份 `session.db.bak.<旧版本>`、被隔离的损坏库 `session.db.corrupt.<毫秒>`（含其 `-wal` / `-shm`）。即会话库家族的全部实际文件。
- **不统计**：`audio/` 音频缓存、用户导出文件（保存位置由用户选，产品不管）、模型、诊断包、日志、`config.json` / `state.json`。
- **算法**：按每个文件的真实大小（字节）求和，不压缩估算、不四舍五入到 KB/MB 量级；目录不存在或没有任何匹配文件时为 `0`。
- **实现**：`ptt_store::storage::history_disk_bytes`（纯文件系统、无平台 API）；IPC `history_disk_usage` 只返回字节总数，不返回路径。

## 2. 迁移流程（启动时，在任何窗口显示前）
1. 读版本号；等于当前 → 跳过；**高于**当前（用户装了旧版）→ 只读模式（不写盘）并提示"数据来自更新版本，请升级"；低于当前 → 迁移。
   - **降级承诺边界**：旧版本对新版本写出的数据只保证**可读不可写、不破坏**；要恢复可写必须恢复迁移前的备份（本版不做向下兼容迁移）。config 备份为 `config.json.bak.<旧版本>`、db 备份为 `session.db.bak.<旧版本>`。
2. 备份：复制为 `<file>.bak.<旧版本>`（config/db 各自；**config 保留最近 3 份**，超出按修改时间删最旧；会话库按 TTL 保留，见下）。备份失败（磁盘满）→ 不迁移、不覆盖原文件，报 `E_DISK_FULL`（配置与会话库行为一致：打开失败即止，均不迁移）。
   - **配置备份按份数、会话库按时间**：`config.json.bak.<n>` 每份都含 API Key，副本越少越好，故只留最近 **3** 份（`ptt_store::config_io::CONFIG_BACKUPS_KEEP`）；`session.db.bak.<旧版本>` 含全量历史，按修改时间 TTL 清理，不按份数。
   - **`state.json` 当前不备份**：`state_version` 恒为 1、没有迁移步骤，读取时也不做高版本门禁。**未来若升 `state_version`，必须同时补**（与 config/db 同型）：①迁移前备份 `state.json.bak.<旧版本>`；②高版本（`state_version` 高于当前）只读门禁。届时在本节与 §3 版本记录同时登记。
   - **会话库备份的保留期（隐私）**：`session.db.bak.<旧版本>` 含迁移前的**全量历史**，所以不无限期保留——迁移成功并稳定运行 `BACKUP_TTL_DAYS`（**7** 天，`ptt_store::migrations::BACKUP_TTL_DAYS`，可改常量）后，由**启动流程**按文件修改时间删除；用户在“隐私与数据”里清除“历史与纪要”时一并删除所有 `session.db.bak.*`。备份文件权限同库（0600）。config 备份含 API Key，权限同样收紧为 0600（含升级前遗留的 0644 `config.json`，加载时收紧；已存在的 0644 备份——`config.json.bak` / `config.json.bak.<n>`——在下一次保存时一并收紧，平时不改其内容）。
3. 按序执行 `N → N+1` 每一步（config/state：纯函数 `fn migrate_vN_to_vN1(Value) -> Value`；db：SQL 内嵌在 `crates/store/src/migrations.rs` 的 `STEP_N_TO_N+1_BODY` 常量，`migrations/db/N_to_N+1.example.sql` 是参考副本、不被加载）。db 由 `rusqlite_migration`（2.7.0，`crates/store/Cargo.toml`）的 `Migrations::to_latest` 执行：**全部待执行步骤在同一个事务里**，全部步骤成功后、提交前写入 `PRAGMA user_version=<最终版本>`，任一步失败则整批回滚、版本号不变；`STEP_N_TO_N+1`（带 `BEGIN`/`COMMIT` 与版本戳）只用于契约与测试，不参与运行时执行。
4. **迁移失败**（版本低于当前、但迁移步骤报错）→ **不落盘、保留原文件、只读运行、不删除任何文件**：
   - config：不写默认配置、不覆盖原文件（原文件字节不变）；内存里尽量用原值构造只读视图（旧配置仍能被当前 schema 接受时即用户实际设置，否则回落推荐配置）。保存动作被拒。
   - db：整批迁移在同一事务中回滚（不止失败的那一步），`user_version` 停在迁移前的版本（不会跳到未完成的步骤）；丢弃写连接后以 **SQLite 只读标志**重开原库，既有历史可读、写入被拒；**不回落内存库**。迁移前的 `session.db.bak.<旧版本>` 与损坏隔离文件都保留。
   - **只读状态可被上层读到**（03 据此做启动提示，本步不做 UI）：`ptt_store::ReadOnlyReason::{NewerVersion{found}, MigrationFailed{found}}`；config 侧 `ConfigHandle.read_only_reason` / `ConfigService::notes().read_only`，db 侧 `SqliteStore::read_only_reason()` / `composition::session_db::OpenedSessionStore.read_only`。写入被拒的错误可区分：config 保存返回 `PermissionDenied`（服务层 detail `config_read_only`），db 写返回 `StoreError::ReadOnly`。
   - **只读放行 onboarding 判定**：`ConfigService::onboarding_done()` 在只读（`notes().read_only.is_some()`）时恒为 `true`——只读视图里的 `onboarding.done` 不可信（更新版本文件不按当前 schema 解释、迁移失败回落推荐配置），按 `false` 继续弹首启向导会陷入「向导完成 → 保存被拒 → 每次启动复发」的死循环，也会让 F5 门槛停掉旁听常开。效果：不弹向导、`listen_boot` 与引导期采集闸（直通、字幕自动显示/一次性提示）放行；只读原因由主窗顶部横幅解释。
5. **文件损坏 ≠ 迁移失败**（保持既有处置）：`config.json` 解析/校验失败 → `E_CONFIG_CORRUPT` 流程（备份原文件，写推荐配置）；`session.db` 打不开/不是 SQLite 库/页损坏 → 隔离为 `session.db.corrupt.<毫秒>`、本次回落内存库（“本次不保存历史”横幅）。损坏时不强制只读原文件——否则用户无从修复；只有第 4 条的“迁移失败”走只读路径。
6. 迁移后用 config.schema.json 校验；仍不合法 → 按第 5 条的损坏流程（备份原文件，写推荐配置）。
7. 记录 `state.json.last_migrated_from`。

## 3. 开发规则
- 新增迁移步骤必须同时：①在 `migrations/` 增样例（输入旧版本、期望输出）；②在 `tests/fixtures/migrations/vN/` 增旧版 fixture；③`schema_version`/`user_version` +1；④本文"版本记录"加一行。
- **默认值登记（不升版本）**：新增 `subtitle.enabled`、`ui.subtitle_hint_shown`（默认 false）。**`subtitle.enabled` 默认 `true`（字幕窗默认显示），缺键按 true 补齐，不写迁移；老用户显式 `false` 保留。** `Config::load_str` 与设置导入 `config_io` 均无此迁移。测试：`overlay_auto::tests::default_install_shows_subtitles`、`enabled_patch` 相关单测。
- **无迁移、不升版本**：“字幕默认关”的一次性提示只认 config 键 `ui.subtitle_hint_shown`（本条上方登记，默认 false，老用户保持原值）；`ui_state` 不新增 `subtitle_notice_shown`（见 `spec/ipc/15-v2-record-selftest-tray.md`），避免两处真值。首页“开会前最后一步”落点卡沿用既有 `state.json.ui.mic_hint_collapsed`，也不新增 `landing_card_seen`。因此无新增/改名/删除的配置键与 ui_state 键，旧 state.json/config.json 直接可用。
- **默认值登记（不升版本、不加迁移）**：新增 `speak.incremental_asr`（enum auto/on/off，默认 `auto`：A/B 档开、C 档关；缺键读 auto）。`lang.per_sentence` 默认仍 `false`（行为已落地但改默认需用户确认）。
- **读时映射（不升版本，无迁移步骤）**：`subtitle.click_through`（off / statusbar_only / full）随「字幕窗彻底移除点击穿透」整体删除。`Config::load_str`、`Config::from_value*`、设置导入都调用 `migrate::apply_click_through_removal`：读到该键即删除，运行期恒按「整窗可点（Off）」处理；老配置里无论存的是什么档位，升级后都不再穿透，也不需要用户手动改。v1→v2 迁移里旧布尔档位也直接丢弃（不再转换成 enum），迁移后的文件不含该键。测试：`overlay_rt::tests::click_through_key_is_gone_from_schema_and_legacy_value_is_dropped`、`migrate::tests::click_through_removal_is_idempotent`、`migrate::tests::v1_to_v2_basic`。
- **读时映射（不升 `schema_version`）**：删除 `listen.output` 三态（`subtitle` / `both` / `voice`），改为 `listen.voice`（听译文，bool）＋既有 `listen.enabled`（翻译字幕手动意愿）。`Config::load_str` 与校验入口 `Config::from_value` 都调用 `migrate::apply_listen_consumer_migration`（与 `strip_legacy_key_refs` 同型、对任意版本幂等；不升版本，避免级联改 fixture）：
  - `listen.enabled=false`（旧默认）→ 两关：旧三态从未生效，不凭空打开消费者；
  - `enabled=true` + `subtitle` → 翻译字幕开、听译文关；
  - `enabled=true` + `both` → 两开；
  - `enabled=true` + `voice`（**仅朗读，已废止**）→ **两开并在此留痕**：新规格不允许「只念不看」，升级后至少保持「能听」；若配置里已有 `listen.voice` 则以它为准。
  - 同批把 `subtitle.enabled` 的 schema 默认改为 `true`（字幕窗默认显示，窗口可见性不再参与采集判定）；缺键按 true 补齐，**不写迁移**（新增默认值按 §3 只靠 schema default）。
  - 测试：`migrate::tests::listen_output_migrates_to_voice_boolean_and_is_idempotent`、`listen_output_migration_keeps_existing_voice_and_loads_clean`。
- **删除键登记（不升版本、不加迁步骤）**：`translate.auto_terms`（死控件清理）、`voice.listen_speed` 与 `perf.asr_tier`（设置页死控件清理；`tier_defaults.A|B|C.asr_tier` 一并删除）从 schema 移除。已落盘的旧 config 仍带这些键时**读取不报错**：加载入口 `strip_legacy_key_refs` 先剔除（对任意版本幂等），随后按 schema 校验；旧值直接丢弃（`listen_speed` 从未生效、`asr_tier` 无运行时档位）。测试：`migrate::tests::strip_legacy_key_refs_cleans_removed_dead_controls`、`strip_legacy_key_refs_cleans_current_version_removed_auto_terms`。
- **删除键登记（不升版本、不加迁移步骤；票 v2-dual-fix/05）**：`link.cloud.idle_ms` 与 `link.cloud.max_reconnects` 从 schema 移除——逐键裁决后确认二者没有可兑现的语义（`idle_ms` 无对应空闲机制；`max_reconnects` 与 `Reconnector` 按上游逐值复刻的预算/上限语义不同，接上会变成另一套行为），继续显示就是假生效，故撤回控件与键。旧 config 仍带这两个键时读取不报错：加载入口 `strip_legacy_key_refs` 先剔除（对任意版本幂等），随后按 schema 校验；旧值直接丢弃。`link.cloud.keepalive_ms` 保留并接上心跳周期（见 `spec/config.schema.json`）。测试：`migrate::tests::strip_legacy_key_refs_cleans_removed_cloud_tuning_keys`。
- 只增不改：已发布的迁移步骤不得修改。新增 config 键靠 schema `default` 补齐，不需要迁移；**删除/改名/改语义**才需要迁移。
- 迁移必须幂等：同一输入重复执行结果相同。

### 3a. 引导步骤迁移（设计口径「只有 5 步」）

> **与旧版记录的冲突**：config v4 记录的是 4 步、另一旧版记为 3 步，现统一为 5 步。本表是**读时映射**，不单独新增落盘迁移步骤；`config.schema.json` 的 `onboarding.step` 范围若仍是 1..6，属于车道 1 的 schema 收口（本表只定映射语义）。

新 5 步顺序：**1 欢迎 / 2 权限 / 3 翻译服务 / 4 语言对 / 5 试一句**。完成页不是第 6 步。

| 持久化的旧 `onboarding.step` | 新 step | 说明 |
|---|---|---|
| config v4 的 1（欢迎） | 1 | |
| config v4 的 2（翻译） | 3 | |
| config v4 的 3（发言） | 5 | 试一句承载“发言链路验证” |
| config v4 的 4（自测） | 5 | 并入试一句，不单独成步 |
| config v3 及更早的原值 | 先按既有 `map_legacy_onboarding_step`（旧1→4、旧2→1、旧3→2、旧4→3）落到 v4，再按上表映射；合成结果：旧1→5、旧2→1、旧3→3、旧4→5 | 两层映射，顺序不可颠倒 |
| 缺失 / `null` / 非整数 / `<1` / `>5` | 1（欢迎） | **非法值一律回落，不报错、不阻断启动** |

`done_steps`/`later_steps`：**在 v4 及以前**，旧枚举值 `models|vmic|voice|guide|rehearsal` 与 V2 新增 `perms|ai|mode|selftest` 全部保留（只增不改），未知字符串读时丢弃、不报错；**config v5 起 `selftest` 移除、读时丢弃**（以 §4 config v5 行为准）。5 步 UI 的跳过标记映射：`perms`→第 2 步、`ai`→第 3 步、`mode|selftest`→第 5 步（`selftest` 仅 v4 及以前）；第 4 步（语言对）无旧跳过标记，按当前语言对是否已选判定。`onboarding.done` 不因本映射被改写（`done-degraded` 不写 `onboarding.done`，见 ipc/17）。

### 3c. 历史译文编辑不升库版本

- 复用既有 `edits`、`utterances.edited` 与 `utt_fts` 触发器：**无新表、新列、新索引**，`PRAGMA user_version` 保持 12，不需要迁移步骤与 fixture。
- 旧译文可搜不靠额外索引列：搜索时对每个检索词并查 `edits` 中 `field='translated'` 的 `old_value`（字面子串；≥3 字与 1–2 字同口径）。`edits` 只存用户编辑行，量级远小于句子表，无需回填。
- 编辑后 `utt_fts` 由既有触发器 + 重建保证只含当前文本；旧词命中属**别名**（返回当前译文），不是幽灵命中。

### 3d. 会中话题写进既有 `minutes.topics`（不升库版本）

- SPEC-MT-01/MT-02 复用 `minutes.topics TEXT NOT NULL DEFAULT '[]'`：**无新表、新列、新索引**，`PRAGMA user_version` 保持 12，不需要迁移步骤与 fixture。
- 值是该场话题的 JSON 数组（`[{id,title,status,summary,item_ids,started_at,user_edited}]`）。P0b 起可有多个话题：`status` 为 `"current"` 或 `"closed"`，当前话题恒在 `topics[0]`，其余按最近关闭在前排列；`item_ids` 指向 `minutes_items.id`，`id` 由代码分配且稳定（重载后从已有 `max(id)+1` 继续）。旧行 `[]`、P0a 只有一条 `current` 的数据、解析失败都按现有内容读，不报错、不回填、不迁移。
- 会议标题复用既有 `sessions.title`，不改表；话题上限 12 由引擎执行，超出时合并最早两个（复用较旧的 `id`、并集 `item_ids`、标题取「前面的话题」）。
- 提交与游标同一原子操作：`MinutesCommit.topics` 为 `None` 时保留库内旧值（引擎还没有话题时不把已有话题清掉）。

## 4. 版本记录

| 版本 | 变更 | 迁移 |
|---|---|---|
| db v14 | 说话人回填撤销日志落库。新增 `backfill_ops(id INTEGER PRIMARY KEY AUTOINCREMENT, session_id, payload)`：`payload` 由 app 层序列化反操作（不透明），`id` 即回执里的 `op_id`；`AUTOINCREMENT` 让 id 只增不复用（重启/清空后旧 op_id 不会误命中新行）。**上限 100 条**（`ptt_store::BACKFILL_MAX_OPS`，每次写入按 id 从旧到新裁掉多余）；会话删除/清除/正文清理（no_save、崩溃恢复）随 `session_id` 一并删除（外键级联 + 显式清理）。旧库无此表，**新表为空、无需回填**；不改任何已存数据 | db：`ptt_store::migrations::STEP_13_TO_14`（1 个 CREATE TABLE + 1 个索引；迁移前备份 `session.db.bak.13`） |
| db v13 | 历史缺字段。`utterances` 加 `send_failed INTEGER NOT NULL DEFAULT 0`（发言链路写入虚拟麦克风失败；旧行默认 0）；`sessions` 加 `abnormal_from INTEGER`、`abnormal_to INTEGER`（异常中断区间：起点 = 最后心跳，缺则 started_at；终点 = 判定中断的当下）。迁移把既有 `status='interrupted'` 会话的 `abnormal_from` 回填为 `COALESCE(heartbeat_at, started_at)`，`abnormal_to` 留 NULL——旧数据没有恢复时刻，不编造。**只加列、不改已存文本/时间** | db：`ptt_store::migrations::STEP_12_TO_13`（3 个 ALTER ADD COLUMN + 1 个 UPDATE 回填中断起点；迁移前备份 `session.db.bak.12`） |
| db v12 | 说话人显示名带来源。`speakers` 加 `name_source TEXT CHECK (name_source IN ('user','profile'))`：`user` = 用户改名，`profile` = 声纹匹配，NULL = 本场自动称呼（未命名）。迁移把既有非空 `display_name` 一律回填为 `user`（v12 前只有用户改名会写名）。**只加列、不改已存名字**；历史页/字幕/导出按此区分来源 | db：`ptt_store::migrations::STEP_11_TO_12`（1 个 ALTER ADD COLUMN + 1 个 UPDATE 回填；迁移前备份 `session.db.bak.11`） |
| db v11 | 记录结束原因。`sessions` 加 `end_reason TEXT CHECK (end_reason IN ('sleep'))`（NULL = 用户停止或未知；`sleep` = 电脑休眠时自动停记录）。旧行一律 NULL；**只加列、不改语义**，历史页按“没有原因”呈现。打断的场次仍用既有 `status='interrupted'` + `heartbeat_at`（最后存活时刻），不新增列。config/state 无变化 | db：`ptt_store::migrations::STEP_10_TO_11`（1 个 ALTER ADD COLUMN；迁移前备份 `session.db.bak.10`） |
| db v10 | 术语表词条可携带目标译名与误听。`glossary_words` 加 `target TEXT NOT NULL DEFAULT ''`（空 = 缺译名，投递时判无效）、`misheard TEXT NOT NULL DEFAULT '[]'`（JSON 字符串数组）、`enabled INTEGER NOT NULL DEFAULT 1`（逐词开关）。旧词一律 target 空、misheard 空数组、enabled=1；**只加列、不改语义**，旧词按「缺译名」呈现。config 无变化 | db：`ptt_store::migrations::STEP_9_TO_10`（3 个 ALTER ADD COLUMN；迁移前备份 `session.db.bak.9`） |
| db v9 | 记录方案标注与云端用量。`utterances` 加 `scheme TEXT NOT NULL DEFAULT 'local' CHECK (scheme IN ('local','cloud'))`、`provider TEXT`、`mode TEXT`——旧数据**不迁移内容**，缺省按本地解释（导出/展示同样补空为本地）。新增 `cloud_usage(id,session_id,ts,provider,mode,audio_ms,in_tokens,out_tokens)`：云端方案真实计数（豆包音频时长 / Gemini token），空表无需回填。config/state 无变化 | db：`ptt_store::migrations::STEP_8_TO_9`（3 个 ALTER ADD COLUMN + CREATE TABLE + 2 个索引；迁移前备份 `session.db.bak.8`） |
| config v1 / state v1 / db v1 | 初版 | 无 |
| （示例，未启用）config v1→v2 | 假设把 `listen.output` 的 `voice` 改名 | 见 `migrations/config/1_to_2.example.json` |
| config v2 / db v2 | 任务级 LLM 路由：`translate.provider/base_url/model/fallback`（旧 `api_key_ref` 钥匙串引用取消，读取时丢弃，Key 改由用户填 `llm.backends.<n>.api_key`） → `llm.backends.<name>` + `llm.tasks.translate.{primary,fallback}`；新增 minutes/background/cost/power/duplex/ui 键。db：sessions 加 heartbeat_at/status/no_save；utterances 加 seq/backend/model/asr_status/tr_status/tts_status/audio_path；新增 usage、minutes、minutes_items、minutes_draft、background_versions | config：纯函数 `migrate_v1_to_v2`（旧 translate 搬入 backends["default"]，fallback 非空则生成 backends["fallback"]；`subtitle.click_through` true→"full"、false→"statusbar_only"；`speak.max_record_s` 值>40 保留不改；`subtitle.max_lines` clamp 到 2–4）；db：`migrations/db/1_to_2.example.sql`（实现为 `ptt_store::migrations::STEP_1_TO_2`；ALTER TABLE ADD COLUMN + CREATE TABLE，旧行 status 置 'ended'、seq 按 id 回填） |
| db v3 | 纪要条目 `minutes_items.pinned/user_edited`（用户置顶/改文本）；历史全文检索 `utt_fts`（FTS5 trigram 外部内容表，触发器随 `utterances` 增删改同步，级联删除也触发）。config 无变化 | db：`migrations/db/2_to_3.example.sql`（实现为 `ptt_store::migrations::STEP_2_TO_3`；2 个 ALTER ADD COLUMN + CREATE VIRTUAL TABLE + 把既有句子回填进索引 + 3 个触发器；迁移前备份 `session.db.bak.2`） |
| db v4 | `utterances.undone INTEGER NOT NULL DEFAULT 0`（撤回窗口内撤回置 1，同时 `cancelled=1`；旧行恒 0）。config/state 无变化 | db：`ptt_store::migrations::STEP_3_TO_4`（1 个 ALTER ADD COLUMN；迁移前备份 `session.db.bak.3`） |
| config v3 | ①`speak.mode` 增 `off` 且 schema 默认改 `off`（全新安装不翻译，只直通）；③新增键 `hotkeys.mute`（默认空串）、`lang.per_sentence`（默认 false）、`lang.uncertain`、`lang.peer_common`、`downloads.custom_mirrors`、`ui.window_frame.settings`、`hotword.reading`；④`onboarding.done_steps/later_steps` 枚举只增不改（新增 `perms\|ai\|mode\|selftest`，旧值保留）。**加载期迁移钩子 `migrate_v2_to_v3`**（`config::load` 发现 `schema_version<3` 时执行一次，成功后落盘新版本号；迁移前备份 `config.json.bak.2`）：缺 `speak.mode` → 按旧 `speak.trigger` 写显式值（`live`→`auto`、`off`→`off`、其余→`hold`，**有效模式迁移前后不变**，不会把在用的人悄悄变成“不翻译”）；已有显式值一律不动；场景/预设里带 `speak.mode`/`speak.trigger` 的不改写；幂等（重复加载无变化）；版本号损坏→不迁移，走既有 `E_CONFIG_CORRUPT` 流程（备份原文件+告警+写推荐配置）；**不支持降级回旧版**（旧版不认 `off`，`schema_version=3` 对旧版即“更新版本→只读”）。state：增 `ui` 等可选键，不升 `state_version`。`onboarding.step` 的旧→新映射（旧1→4、旧2→1、旧3→2、旧4→3）**不在本次迁移**，随新向导启用时再迁 | 配置：`migrate_v2_to_v3`（`ptt_core::migrate`）；样例 `migrations/config/2_to_3.example.json`；fixture `tests/fixtures/migrations/v3/`（v2 旧文件 → 升到 v3 的期望，`crates/core/tests/` 表驱动读取） |
| db v5 | 新增 `session_summaries(session_id,text,provider,prompt,updated_at)`（会话总结，与及时总结 `minutes` 并存）；新增 `summary_fts`（FTS5 trigram，外部内容表指向 `session_summaries`，含 ai/ad/au 三个触发器）。config/state 无变化 | db：`ptt_store::migrations::STEP_4_TO_5`（`CREATE TABLE session_summaries` + `CREATE VIRTUAL TABLE summary_fts` + 触发器；新表为空，无需回填；迁移前备份 `session.db.bak.4`） |
| db v8 | 术语表多表实体。新增 `glossary_tables(id,name,direction,enabled,created_at)` 与 `glossary_words(table_id,word)`（同表同词主键去重，删表级联）。**不搬旧配置**：旧 `hotwords.peer/mine` 由 app 层在首次 `glossary_list` 时读成默认表（见 `spec/ipc/04-settings-subpages.md`）。config/state 无变化 | db：`ptt_store::migrations::STEP_7_TO_8`（2 个 CREATE TABLE；新表为空，无需回填；迁移前备份 `session.db.bak.7`） |
| db v7 | 会后总结加段落出处 `session_summaries.entries TEXT NOT NULL DEFAULT '[]'`（JSON `[{text,src_utt_ids}]`，供历史右列每段带「HH:MM · 我 / 发言人 N」并可跳原文）。旧行一律空数组，界面按整篇正文降级、不丢已生成的总结。config/state 无变化 | db：`ptt_store::migrations::STEP_6_TO_7`（1 个 ALTER ADD COLUMN，默认 `[]`；迁移前备份 `session.db.bak.6`） |
| db v6 | `sessions.source TEXT NOT NULL DEFAULT 'record' CHECK (source IN ('record','summary'))`——记录来源：`record`=用户显式开始记录；`summary`=只为保存及时总结条目而自动建的「总结」记录（记录开关关着）。旧行一律回填 `record`。config/state 无变化 | db：`ptt_store::migrations::STEP_5_TO_6`（1 个 ALTER ADD COLUMN，带 CHECK 与默认值 `record`；迁移前备份 `session.db.bak.5`） |
| config v4 | `onboarding.step` 改为新 4 步顺序（1 欢迎 / 2 翻译 / 3 发言 / 4 自测），旧 V1 值按表映射：旧1→4、旧2→1、旧3→2、旧4→3（`migrate::map_legacy_onboarding_step`）；`done_steps`/`later_steps` 旧值保留不动，新增值 `perms\|ai\|mode\|selftest` 已放行、IPC 枚举同步放宽。db 无变化。界面向导改为 3 步（1 翻译 / 2 授权 / 3 最后确认），`onboarding.step` 仅取 1..3，**不新增落盘迁移**——旧 4 步版本中途存下的 3/4 由前端 `clampStepNo` 收敛到 3；`mapLegacyOnboardingStep`/`map_legacy_onboarding_step` 的 V1→V2 表不变；schema 的 `step` 范围（1..6）与 `done_steps` 枚举不变，完成页不再写 `mode/selftest`。 | config：`migrate::migrate_v3_to_v4`；夹具 `tests/fixtures/migrations/v4/cases.json`（读取方 `crates/core/tests/migrations_v4.rs`） |
| config v5 | 取消音色克隆与独立 TTS 进程，删除克隆类配置键（具体键见 git 历史）：`speak.voice` 的 `clone` 取值改为 `fixed`；`onboarding.done_steps` / `later_steps` 移除 `selftest`。**加载期迁移钩子 `migrate_v4_to_v5`**（`config::load` 发现 `schema_version<5` 时执行一次，成功后落盘新版本号；迁移前备份 `config.json.bak.4`）：旧 config 中的克隆类键在读取时全部剔除；缺 `speak.voice` 或旧值为 `clone` → 写 `fixed`，其余显式值保留；`done_steps` / `later_steps` 中的 `selftest` 读时丢弃；幂等。**不剔除旧键会命中 `additionalProperties:false`，加载时报 `E_CONFIG_CORRUPT`**。不支持降级回旧版；db / state 无变化 | config：`migrate_v4_to_v5`（`ptt_core::migrate`）；样例与 fixture 按 §3 规则随迁移实现补 |
| config v6 | 组合与偏好持久化 + 首启两层状态：新增 `models.plan`（`recommended|minimal|custom`，默认 `recommended`）、`models.slots`（槽→id，默认 `{}`，仅 custom 写全量）、`models.preferences`（槽→id，默认 `{}`）；新增 `onboarding.guided`（默认 false）、`onboarding.pending`（默认 `[]`）、`devices.virtual_mic_ack`（默认 false）、`ui.pack_notice`（`recommended|minimal|null`，默认 null）。**加载期迁移钩子 `migrate_v5_to_v6`**：已有 `onboarding.done=true` → `guided=true`、缺 `pending` 写 `[]`；`onboarding` 整块缺失（早于引导的旧配置）→ `guided=true`，不补四步；`done=false` 保持 `guided=false`。已有 `models.*` 值与其它键一律不覆盖；幂等。只读配置不写这些键。db / state 无变化 | config：`migrate_v5_to_v6`（`ptt_core::migrate`）；夹具 `tests/fixtures/migrations/v6/cases.json`（读取方 `crates/core/tests/migrations_v6.rs`） |
| config v7 | 加宽翻译上下文：`llm.tasks.translate.ctx_turns` 默认 4→8（C 档目标 5），`ctx_max_chars` 默认 400→1200（自动预算 = 轮数×150，钳到 100–4000）；别名 `listen.context_turns` / `speak.context_turns` 的默认描述同步为 8（C 档 5）。**加载期迁移钩子 `migrate_v6_to_v7`**：只有存储值仍等于旧默认（轮数 4 / 字符 400）才改——轮数按 `device.detected_tier` 取档位默认（A/B 8、C 5；`auto`/缺省按 A），字符改成 `derive_context_chars(生效轮数)`；其它存储值一律是用户显式设置、不动。**迁移自己解析别名**：`apply_key_aliases` 在迁移之后才跑，别名-only 的旧配置按 `listen` → `speak` 取第一个值并写入权威键；权威键存在时优先。幂等。首次档位探测（`tier_probe`）在 `detected_tier` 变化的同一次写入里，把仍是 schema 默认（8/1200）的值改成该档位值（C→5/750），用户改过的不动；之后不再覆盖。不支持降级回旧版；db / state 无变化 | config：`migrate_v6_to_v7`（`ptt_core::migrate`）；夹具 `tests/fixtures/migrations/v7/cases.json`（读取方 `crates/core/tests/migrations_v7.rs`） |
