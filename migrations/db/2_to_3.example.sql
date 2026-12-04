-- 示例（不加载；实现见 crates/store/src/migrations.rs 的 STEP_2_TO_3）：v2→v3。
-- 纪要条目加用户标记；历史全文检索用 FTS5 trigram 外部内容表，触发器随 utterances 同步，并把既有句子回填进索引。
BEGIN;
ALTER TABLE minutes_items ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0;
ALTER TABLE minutes_items ADD COLUMN user_edited INTEGER NOT NULL DEFAULT 0;
CREATE VIRTUAL TABLE utt_fts USING fts5(raw, translated, content='utterances', content_rowid='id', tokenize='trigram');
INSERT INTO utt_fts(rowid,raw,translated) SELECT id,raw,translated FROM utterances;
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
PRAGMA user_version=3;
COMMIT;
