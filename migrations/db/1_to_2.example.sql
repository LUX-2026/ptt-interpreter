-- 示例（不加载；实现见 crates/store/src/migrations.rs 的 STEP_1_TO_2）：v1→v2。
-- 任务级 LLM 路由：sessions 加 heartbeat_at/status/no_save（旧行 status 置 'ended'）；
-- utterances 加 seq/backend/model/asr_status/tr_status/tts_status/audio_path（seq 按 id 回填）；
-- 新增 usage、minutes、minutes_items、minutes_draft、background_versions 及其索引。
BEGIN;
ALTER TABLE sessions ADD COLUMN heartbeat_at INTEGER;
ALTER TABLE sessions ADD COLUMN status TEXT NOT NULL DEFAULT 'running' CHECK (status IN ('running','ended','interrupted'));
ALTER TABLE sessions ADD COLUMN no_save INTEGER NOT NULL DEFAULT 0;
UPDATE sessions SET status='ended';
ALTER TABLE utterances ADD COLUMN seq INTEGER;
ALTER TABLE utterances ADD COLUMN backend TEXT;
ALTER TABLE utterances ADD COLUMN model TEXT;
ALTER TABLE utterances ADD COLUMN asr_status TEXT NOT NULL DEFAULT 'done' CHECK (asr_status IN ('done','pending','failed'));
ALTER TABLE utterances ADD COLUMN tr_status TEXT NOT NULL DEFAULT 'done' CHECK (tr_status IN ('done','pending','failed'));
ALTER TABLE utterances ADD COLUMN tts_status TEXT NOT NULL DEFAULT 'none' CHECK (tts_status IN ('none','played','skipped','expired','replayed'));
ALTER TABLE utterances ADD COLUMN audio_path TEXT;
UPDATE utterances SET seq=id;
CREATE TABLE usage (
  id INTEGER PRIMARY KEY,
  session_id INTEGER REFERENCES sessions(id) ON DELETE CASCADE,
  ts INTEGER NOT NULL,
  task TEXT NOT NULL CHECK (task IN ('translate','minutes','background','backtranslate')),
  backend TEXT NOT NULL,
  in_tokens INTEGER NOT NULL DEFAULT 0,
  out_tokens INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX idx_usage_ts ON usage(ts);
CREATE TABLE minutes (
  id INTEGER PRIMARY KEY,
  session_id INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  cursor_utt_id INTEGER NOT NULL DEFAULT 0,
  topics TEXT NOT NULL DEFAULT '[]',
  updated_at INTEGER NOT NULL
);
CREATE TABLE minutes_items (
  id INTEGER PRIMARY KEY,
  minutes_id INTEGER NOT NULL REFERENCES minutes(id) ON DELETE CASCADE,
  kind TEXT NOT NULL CHECK (kind IN ('decision','todo','point','question')),
  text TEXT NOT NULL,
  state TEXT NOT NULL DEFAULT 'open' CHECK (state IN ('open','closed','frozen')),
  last_ref_round INTEGER NOT NULL DEFAULT 0,
  src_utt_ids TEXT NOT NULL DEFAULT '[]'
);
CREATE INDEX idx_min_items ON minutes_items(minutes_id,state);
CREATE TABLE minutes_draft (
  session_id INTEGER PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
  payload TEXT NOT NULL, ts INTEGER NOT NULL
);
CREATE TABLE background_versions (
  id INTEGER PRIMARY KEY,
  session_id INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  fixed_text TEXT NOT NULL DEFAULT '',
  auto_text TEXT NOT NULL DEFAULT '',
  source TEXT NOT NULL CHECK (source IN ('user','minutes','reset')),
  ts INTEGER NOT NULL
);
PRAGMA user_version=2;
COMMIT;
