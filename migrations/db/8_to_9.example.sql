-- 示例（不加载）：v8→v9 记录方案标注（utterances.scheme/provider/mode）与云端用量（cloud_usage）。
-- 真实迁移见 crates/store/src/migrations.rs 的 STEP_8_TO_9。旧数据只加列、不迁移内容；scheme 缺省=local。
BEGIN;
ALTER TABLE utterances ADD COLUMN scheme TEXT NOT NULL DEFAULT 'local' CHECK (scheme IN ('local','cloud'));
ALTER TABLE utterances ADD COLUMN provider TEXT;
ALTER TABLE utterances ADD COLUMN mode TEXT;
CREATE TABLE cloud_usage (
  id          INTEGER PRIMARY KEY,
  session_id  INTEGER REFERENCES sessions(id) ON DELETE CASCADE,
  ts          INTEGER NOT NULL,
  provider    TEXT NOT NULL,
  mode        TEXT,
  audio_ms    INTEGER NOT NULL DEFAULT 0,
  in_tokens   INTEGER NOT NULL DEFAULT 0,
  out_tokens  INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX idx_cloud_usage_ts ON cloud_usage(ts);
CREATE INDEX idx_cloud_usage_session ON cloud_usage(session_id);
PRAGMA user_version=9;
COMMIT;
