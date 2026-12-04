-- session.db  契约 v14（SQLite，WAL）。迁移用 PRAGMA user_version。
PRAGMA journal_mode=WAL;
-- 持久化口径（crates/store `SqliteStore::apply_pragmas` 对文件库逐连接设置，测试 `pragmas_wal_normal_secure_delete` 钉住）：
--   journal_mode=WAL + synchronous=NORMAL：每句写入提交后，应用崩溃/被杀**不丢**（数据已在 WAL 文件里）；
--   仅“整机掉电/内核崩溃”时可能丢最近一两次提交（WAL 尾部尚未 fsync），库本身不会损坏。会话有心跳与恢复（T-0037），可接受。
--   synchronous=FULL 每次提交多一次 fsync（APFS 上估 2–15ms/句），换来掉电不丢，对会议字幕不值，故不用。
--   隐私口径不变：secure_delete=ON（删除即覆写）+ 清除后 `wal_checkpoint(TRUNCATE)`，WAL 里不残留已删内容。
PRAGMA foreign_keys=ON;

CREATE TABLE sessions (
  id          INTEGER PRIMARY KEY,
  started_at  INTEGER NOT NULL,          -- unix ms
  ended_at    INTEGER,
  preset      TEXT NOT NULL,             -- subtitle_only|listen_voice|careful|fast|custom
  tier        TEXT NOT NULL CHECK (tier IN ('A','B','C')),
  peer_lang   TEXT NOT NULL,
  my_lang     TEXT NOT NULL,
  title       TEXT,
  heartbeat_at INTEGER,                  -- 运行中每 10s 更新（每句定稿写库时也顺带更新）；超 60s 未更新判为中断；启动时已持 single-instance 锁则任何 running 会话立即判中断（T-0037，ptt-core::session::recovery）
  status      TEXT NOT NULL DEFAULT 'running' CHECK (status IN ('running','ended','interrupted')),
  no_save     INTEGER NOT NULL DEFAULT 0, -- 本场不保存：结束时清除正文；崩溃遗留的 no_save 会话启动恢复时直接清正文与音频，不弹恢复卡片（interrupted 会话经用户选择“保留为历史”后置 ended，ended_at=最后心跳，不再重复提示）
  source      TEXT NOT NULL DEFAULT 'record' CHECK (source IN ('record','summary')), -- v6（WB-2）：记录来源。record=用户显式开始记录；summary=只为保存及时总结条目而自动建的「总结」记录（记录开关关着）
  end_reason  TEXT CHECK (end_reason IN ('sleep')), -- v11（票 72）：非用户主动的结束原因。sleep=电脑休眠时自动停记录；NULL=用户停止 / 其它未知。只记事实，不推断
  abnormal_from INTEGER,                 -- v13（N-701）：异常中断区间起点 = 最后心跳（缺则 started_at）；仅在 status='interrupted' 时有值
  abnormal_to   INTEGER                  -- v13（N-701）：判定中断的当下；旧库升级来的中断会话没有恢复时刻，留 NULL，不编造
);

CREATE TABLE speakers (
  id           INTEGER PRIMARY KEY,
  session_id   INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  label        TEXT NOT NULL,            -- spk0/spk1/me/unknown
  display_name TEXT,
  -- v12（票 26）：显示名的来源。user=用户改名；profile=声纹匹配；NULL=本场自动称呼（未命名）。
  name_source  TEXT CHECK (name_source IN ('user','profile')),
  merged_into  INTEGER REFERENCES speakers(id),
  UNIQUE(session_id,label)
);

CREATE TABLE utterances (
  id          INTEGER PRIMARY KEY,
  session_id  INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  chain       TEXT NOT NULL CHECK (chain IN ('listen','speak')),
  speaker_id  INTEGER REFERENCES speakers(id),
  raw         TEXT NOT NULL,
  translated  TEXT,
  edited      INTEGER NOT NULL DEFAULT 0,
  in_context  INTEGER NOT NULL DEFAULT 1,  -- 清空上下文只置 0，字幕历史保留
  sent        INTEGER NOT NULL DEFAULT 0,  -- speak 链路：是否已发声
  cancelled   INTEGER NOT NULL DEFAULT 0,  -- speak 链路：用户在录音/识别/翻译/确认/合成阶段取消或丢弃（历史标"已取消"，不入上下文）
  ts          INTEGER NOT NULL,
  asr_ms      INTEGER, translate_ms INTEGER, tts_ms INTEGER,
  seq         INTEGER,                   -- 会话内序号（单调，补识别/补译按它回填原位）
  backend     TEXT, model TEXT,          -- 实际翻译后端名与模型（可能因降级与配置不同）
  asr_status  TEXT NOT NULL DEFAULT 'done' CHECK (asr_status IN ('done','pending','failed')),  -- pending=积压补识别中（ADR-0008）
  tr_status   TEXT NOT NULL DEFAULT 'done' CHECK (tr_status IN ('done','pending','failed')),   -- pending=译文待补
  tts_status  TEXT NOT NULL DEFAULT 'none' CHECK (tts_status IN ('none','played','skipped','expired','replayed')),
  audio_path  TEXT,                      -- 落盘音频，按 privacy.audio_retention_hours 清理
  undone      INTEGER NOT NULL DEFAULT 0, -- v4（G19）：1=撤回窗口内撤回（同时 cancelled=1）；cancelled=1 且 undone=0 = 取消/丢弃。历史页「已撤回/已取消」靠它区分
  scheme      TEXT NOT NULL DEFAULT 'local' CHECK (scheme IN ('local','cloud')), -- v9（票 17）：这一句由哪条腿产出。旧数据缺省=本地（不迁移内容，只按缺省解释）
  provider    TEXT,                      -- v9：scheme=cloud 时的供应商（gemini/doubao）；本地为 NULL。只记事实，不记评价
  mode        TEXT,                      -- v9：供应商内模式（translate/live/s2s/s2t）；本地为 NULL
  send_failed INTEGER NOT NULL DEFAULT 0 -- v13（N-701）：speak 链路写入虚拟麦克风失败；历史页据此标「发送失败」，旧行默认 0
);
CREATE INDEX idx_utt_ctx ON utterances(session_id,chain,in_context,ts);
CREATE INDEX idx_utt_spk ON utterances(session_id,speaker_id);

-- 编辑留痕（ADR-0021，票 11）：只改译文（历史/字幕入口写 field='translated'；raw 行是既有能力，历史入口不写）。
--   original 原译文 = 该句第一条译文编辑的 old_value（多次编辑不变）；编辑时间 = 最后一条 ts。
--   搜索别名：检索对每个词同时查 utt_fts（当前 raw/translated）与本表 field='translated' 的 old_value，
--   旧词仍可命中，返回句仍是当前值（不是幽灵命中）。edits 只存用户编辑行，量小，无独立索引。
--   不改原文、不改说话人、不碰音频；复用既有表，不升库版本（见 migrations.md §3c）。
CREATE TABLE edits (
  id           INTEGER PRIMARY KEY,
  utterance_id INTEGER NOT NULL REFERENCES utterances(id) ON DELETE CASCADE,
  field        TEXT NOT NULL CHECK (field IN ('raw','translated')),
  old_value    TEXT NOT NULL,
  new_value    TEXT NOT NULL,
  ts           INTEGER NOT NULL
);
CREATE INDEX idx_edits_utt ON edits(utterance_id);

CREATE TABLE usage (
  id          INTEGER PRIMARY KEY,
  session_id  INTEGER REFERENCES sessions(id) ON DELETE CASCADE,
  ts          INTEGER NOT NULL,
  task        TEXT NOT NULL CHECK (task IN ('translate','minutes','background','backtranslate')),
  backend     TEXT NOT NULL,
  in_tokens   INTEGER NOT NULL DEFAULT 0,
  out_tokens  INTEGER NOT NULL DEFAULT 0   -- 不含任何文本
);
CREATE INDEX idx_usage_ts ON usage(ts);

-- v9（票 17）：云端方案用量。与 `usage`（翻译任务的 token 记账）分开：云端按供应商口径计数——
--   Gemini 记 token（in/out），豆包记音频时长（audio_ms）；两者不合并成“成本”，只显示不拦截（用户裁定 N-1237）。
--   写入方 = 云端腿装配：建连成功先建行（calls=真实建连次数=行数），句末/断连把**同一行**的累计值刷成
--   真实计数（audio_ms=本段真正送出的上行音频时长，由本地采样按 16k 换算；in/out_tokens=供应商回报值，
--   未回报记 0，不估算）。不新增行、不按句累加。本表不做估算；无 cloud 会话时为空。
--   数值列均非负（后端校验）；session_id 可空（未在记录时的云端用量只按日/月汇总）。
CREATE TABLE cloud_usage (
  id          INTEGER PRIMARY KEY,
  session_id  INTEGER REFERENCES sessions(id) ON DELETE CASCADE,
  ts          INTEGER NOT NULL,           -- unix ms
  provider    TEXT NOT NULL,              -- gemini|doubao
  mode        TEXT,                       -- translate|live|s2s|s2t（供应商内模式；未来新增模式可为 NULL）
  audio_ms    INTEGER NOT NULL DEFAULT 0, -- 计费音频时长（豆包口径；Gemini 可为 0）
  in_tokens   INTEGER NOT NULL DEFAULT 0, -- 输入 token（Gemini 口径；豆包为 0）
  out_tokens  INTEGER NOT NULL DEFAULT 0  -- 输出 token（Gemini 口径；豆包为 0）
);
CREATE INDEX idx_cloud_usage_ts ON cloud_usage(ts);
CREATE INDEX idx_cloud_usage_session ON cloud_usage(session_id);

CREATE TABLE minutes (
  id          INTEGER PRIMARY KEY,
  session_id  INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  cursor_utt_id INTEGER NOT NULL DEFAULT 0,  -- 已处理到的 utterance（游标，失败不前进）
  topics      TEXT NOT NULL DEFAULT '[]',    -- JSON
  updated_at  INTEGER NOT NULL
);
CREATE TABLE minutes_items (
  id          INTEGER PRIMARY KEY,           -- 由代码分配，模型只引用
  minutes_id  INTEGER NOT NULL REFERENCES minutes(id) ON DELETE CASCADE,
  kind        TEXT NOT NULL CHECK (kind IN ('decision','todo','point','question')),
  text        TEXT NOT NULL,
  state       TEXT NOT NULL DEFAULT 'open' CHECK (state IN ('open','closed','frozen')),
  last_ref_round INTEGER NOT NULL DEFAULT 0,
  src_utt_ids TEXT NOT NULL DEFAULT '[]',
  pinned      INTEGER NOT NULL DEFAULT 0,    -- v3：用户置顶
  user_edited INTEGER NOT NULL DEFAULT 0     -- v3：用户改过文本，模型后续轮次不再覆盖
);
CREATE INDEX idx_min_items ON minutes_items(minutes_id,state);
CREATE TABLE minutes_draft (                 -- 崩溃恢复：未定稿的纪要增量
  session_id  INTEGER PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
  payload     TEXT NOT NULL, ts INTEGER NOT NULL
);
CREATE TABLE background_versions (
  id          INTEGER PRIMARY KEY,
  session_id  INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  fixed_text  TEXT NOT NULL DEFAULT '',
  auto_text   TEXT NOT NULL DEFAULT '',
  source      TEXT NOT NULL CHECK (source IN ('user','minutes','reset')),
  ts          INTEGER NOT NULL               -- 每会话仅保留最近 3 版
);

-- v5（D1）：会话总结。与「及时总结」（minutes/minutes_items，会中每轮增量）**并存**，互不覆盖：
--   minutes = 会中滚动生成的条目化纪要；session_summaries = 会话结束后（或用户点「生成总结」时）对整场转写做的一次性总结。
--   主窗口历史页的「总结」卡片、导出「含总结」都取本表；及时总结的条目仍取 minutes_items。
--   text 是整段总结正文；provider/prompt 记录生成时的后端名与提示词版本，便于复现与失效（PROMPT_VERSION 变化不自动重写历史总结）。
CREATE TABLE session_summaries (
  session_id  INTEGER PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
  text        TEXT NOT NULL DEFAULT '',      -- 整篇正文（段落以空行分隔）；搜索与导出取它
  provider    TEXT NOT NULL DEFAULT '',      -- 生成用后端名（不含 Key/URL）
  prompt      TEXT NOT NULL DEFAULT '',      -- 提示词版本标识（PROMPT_VERSION）
  updated_at  INTEGER NOT NULL,              -- unix ms；重新生成时覆盖本行
  entries     TEXT NOT NULL DEFAULT '[]'     -- v7：段落与出处 JSON `[{text,src_utt_ids}]`；旧行空数组，界面按整篇正文降级
);

-- 查询侧（票 14 / C4）：search_utterances / search_summaries 在查询时读当前启用术语表
--   （glossary_tables.enabled=1 且 glossary_words.enabled=1），把查询词与 word / misheard 做
--   大小写不敏感的**完全相等**扩展（组内 OR、组间 AND，方向不筛选）；每个形式仍走下面的
--   FTS（≥3 字）/ LIKE（1–2 字）/ 旧译文别名。只扩查询：不改表结构、不新增索引或触发器。
-- v3：历史全文检索（FTS5 trigram，外部内容表；触发器随 utterances 增删改同步，级联删除也会触发）。
-- trigram 要求查询词 ≥3 个字符；更短的词由后端回退为 LIKE。
CREATE VIRTUAL TABLE utt_fts USING fts5(raw, translated, content='utterances', content_rowid='id', tokenize='trigram');
CREATE TRIGGER utt_fts_ai AFTER INSERT ON utterances BEGIN
  INSERT INTO utt_fts(rowid,raw,translated) VALUES (new.id,new.raw,new.translated);
END;
CREATE TRIGGER utt_fts_ad AFTER DELETE ON utterances BEGIN
  INSERT INTO utt_fts(utt_fts,rowid,raw,translated) VALUES ('delete',old.id,old.raw,old.translated);
END;
CREATE TRIGGER utt_fts_au AFTER UPDATE OF raw, translated ON utterances BEGIN
  INSERT INTO utt_fts(utt_fts,rowid,raw,translated) VALUES ('delete',old.id,old.raw,old.translated);
  INSERT INTO utt_fts(rowid,raw,translated) VALUES (new.id,new.raw,new.translated);
END;

-- v5（D2，二选一裁定：为总结建 FTS）：总结全文检索。与 utt_fts 并列，搜索范围为「原文+译文（utt_fts）」∪「总结（summary_fts）」。
-- 外部内容表指向 session_summaries；UPDATE OF text 触发器保证重新生成总结后索引同步，级联删除触发 delete。
CREATE VIRTUAL TABLE summary_fts USING fts5(text, content='session_summaries', content_rowid='session_id', tokenize='trigram');
CREATE TRIGGER summary_fts_ai AFTER INSERT ON session_summaries BEGIN
  INSERT INTO summary_fts(rowid,text) VALUES (new.session_id,new.text);
END;
CREATE TRIGGER summary_fts_ad AFTER DELETE ON session_summaries BEGIN
  INSERT INTO summary_fts(summary_fts,rowid,text) VALUES ('delete',old.session_id,old.text);
END;
CREATE TRIGGER summary_fts_au AFTER UPDATE OF text ON session_summaries BEGIN
  INSERT INTO summary_fts(summary_fts,rowid,text) VALUES ('delete',old.session_id,old.text);
  INSERT INTO summary_fts(rowid,text) VALUES (new.session_id,new.text);
END;

CREATE TABLE glossary_tables (             -- v8（票 33）：术语表多表实体。与历史/音色完全独立
  id         TEXT PRIMARY KEY,
  name       TEXT NOT NULL UNIQUE,         -- 1–20 字、不重名（界面/后端校验）
  direction  TEXT NOT NULL CHECK (direction IN ('peer','mine','both')), -- 对方说 / 我说 / 两边
  enabled    INTEGER NOT NULL DEFAULT 1,   -- 整表开关；新建默认 1（可同时启用多张）
  created_at INTEGER NOT NULL              -- unix ms
);
CREATE TABLE glossary_words (              -- 词条；同表同词一条（幂等）
  table_id  TEXT NOT NULL REFERENCES glossary_tables(id) ON DELETE CASCADE,
  word      TEXT NOT NULL,                 -- 单条 ≤40 字（界面/后端校验）；每表 ≤200 条
  target    TEXT NOT NULL DEFAULT '',      -- v10（票 21）：目标译名；空串 = 缺译名，投递时判无效（该行不会发送）
  misheard  TEXT NOT NULL DEFAULT '[]',    -- v10：「常被听成」JSON 字符串数组（与 `topics`/`src_utt_ids` 同表做法一致）
  enabled   INTEGER NOT NULL DEFAULT 1,    -- v10：逐词开关；0 = 该词不投递（配置镜像里写 on=false）
  PRIMARY KEY (table_id, word)
);
-- 旧 `hotwords.peer/mine`（config）不是本表的迁移来源：首次 `glossary_list` 时若库内无表，
-- 由 app 层把旧配置各方向非空列表（连同 target/misheard/on）包成默认表，随后写回配置镜像。

-- v14（bl-09，2026-11-30）：说话人回填撤销日志。`payload` 由 app 层序列化（不透明，store 不解释内容），
--   一条 = 一次可撤销的改名/合并/改归属/拆分；`op_id` = 本表 id，随回执交给前端，撤销按它回退。
--   跨重启保留（重启后仍可撤销：id 只增不复用，AUTOINCREMENT 保证旧 op_id 不会误命中断言新行）。
--   条数上限 100（`BACKFILL_MAX_OPS`）：每次写入后按 id 从旧到新裁掉多余的，全局只留最新 100 条。
--   会话删除/清除/正文清理（no_save、崩溃恢复）时随 `session_id` 一并删除（外键级联 + 业务显式清理）。
CREATE TABLE backfill_ops (
  id         INTEGER PRIMARY KEY AUTOINCREMENT,
  session_id INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  payload    TEXT NOT NULL
);
CREATE INDEX idx_backfill_ops_session ON backfill_ops(session_id);

PRAGMA user_version=14;
-- 迁移规则：启动时读 user_version，按序执行 migrations/N_to_N+1.sql，每步一个事务；失败则回滚并保留备份 session.db.bak.<version>。
