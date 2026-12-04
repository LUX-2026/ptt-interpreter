# migrations/
- `db/N_to_N+1.sql`：SQLite 迁移，每步一个事务，末尾设置 `PRAGMA user_version`。
- `config/N_to_N+1.example.json`：config 迁移的输入/输出样例（真实迁移实现为 Rust 纯函数，样例用于生成测试 fixture）。
规则见 `spec/migrations.md`。v1 为初版，尚无真实迁移；以下为格式示例（文件名带 example，不会被加载）。
