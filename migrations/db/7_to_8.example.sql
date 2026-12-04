-- 示例（不加载）：v7→v8 新增术语表多表实体。真实迁移见 crates/store/src/migrations.rs 的 STEP_7_TO_8。
BEGIN;
CREATE TABLE glossary_tables (
  id         TEXT PRIMARY KEY,
  name       TEXT NOT NULL UNIQUE,
  direction  TEXT NOT NULL CHECK (direction IN ('peer','mine','both')),
  enabled    INTEGER NOT NULL DEFAULT 1,
  created_at INTEGER NOT NULL
);
CREATE TABLE glossary_words (
  table_id TEXT NOT NULL REFERENCES glossary_tables(id) ON DELETE CASCADE,
  word     TEXT NOT NULL,
  PRIMARY KEY (table_id, word)
);
PRAGMA user_version=8;
COMMIT;
