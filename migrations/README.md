# migrations/
- `db/N_to_N+1.example.sql`：SQLite 迁移的参考副本，内容等于 `crates/store/src/migrations.rs` 的 `STEP_N_TO_N+1`（即 `STEP_N_TO_N+1_BODY` 外加 `BEGIN`/`COMMIT` 与版本戳）。运行时由 `rusqlite_migration` 的 `Migrations::to_latest` 执行 BODY：全部待执行步骤放在**一个事务**里，全部步骤成功后、提交前设置 `PRAGMA user_version=<最终版本>`；任一步失败则整批回滚，`user_version` 停在迁移前。带 example 的文件不会被加载。
- `config/N_to_N+1.example.json`：config 迁移的输入/输出样例，只作格式参考（实现见 `ptt_core::migrate` 的 Rust 纯函数，以代码为准；表驱动用例在 `tests/fixtures/migrations/vN/`）。
规则见 `spec/migrations.md`。带 example 后缀的文件不会被加载。
