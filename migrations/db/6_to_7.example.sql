-- 示例（不加载）：v6→v7 给会后总结加段落出处列。真实迁移见 crates/store/src/migrations.rs 的 STEP_6_TO_7。
BEGIN;
ALTER TABLE session_summaries ADD COLUMN entries TEXT NOT NULL DEFAULT '[]';
PRAGMA user_version=7;
COMMIT;
