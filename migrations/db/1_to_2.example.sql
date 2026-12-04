-- 示例（不加载）：v1→v2 加一列。真实迁移去掉 example 后缀并实现。
BEGIN;
ALTER TABLE utterances ADD COLUMN lang_detected TEXT;
PRAGMA user_version=2;
COMMIT;
