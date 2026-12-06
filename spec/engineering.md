# 工程化规范

本文是代码组织、命名、测试与协作的硬约定。行为契约以 `spec/` 其他文件为准，架构与 crate 地图见 [docs/architecture.md](../docs/architecture.md)。

## 1. 目录结构与依赖方向

```
repo/
├─ Cargo.toml                 workspace：members、版本、lints、workspace 依赖
├─ rust-toolchain.toml        固定 Rust 版本与 rustfmt/clippy 组件
├─ .cargo/config.toml         sherpa-onnx 静态库缓存目录（不写死第三方镜像）
├─ .npmrc                     npm 官方 registry 与 engine-strict
├─ crates/                    业务与平台 crate（见下）
├─ apps/desktop/
│  ├─ src-tauri/              Tauri app：命令/事件注册、窗口、平台工厂
│  └─ src/                    Svelte 5 前端
├─ spec/                      行为与数据契约（先改 spec，再改代码）
├─ docs/                      公开文档：约束、架构、坑、设计
├─ scripts/                   初始化、检查、模型、打包与 e2e 脚本
├─ tests/                     e2e、音频黄金集与测试夹具
└─ .github/                   CI 与 Issue/PR 模板
```

依赖方向单向，违反即 bug：

- `app → {core, platform-*, audio, asr, tts, diar, langid, translate, link, store, models, capability, minutes}`，由 `app` 工厂装配。
- 实现 crate 只依赖 `core`（使用 `core::ports` 的 trait 与公共类型）和 `platform`（平台 trait）。
- `core` 不得依赖任何实现 crate；实现 crate 之间不得互相依赖，需要协作时由 `core` 或 `app` 编排。
- `platform-*` 只依赖 `platform`，业务 crate 不得出现平台 API、平台依赖或 `cfg(target_os)`；平台条件编译只允许在 `apps/desktop/src-tauri/src/platform.rs` 工厂。
- 新增 crate 自动纳入 `scripts/check-platform-isolation.sh`，无需改脚本。

crate 职责见 [docs/architecture.md](../docs/architecture.md)。

## 2. 编码规范（Rust）

| 项 | 约定 |
|---|---|
| 格式与静态检查 | `rustfmt`（`max_width=100`）；`cargo clippy --workspace --all-targets -- -D warnings`；workspace lints 禁止 `unwrap`/`panic`/`dbg_macro`，测试模块可放宽。 |
| 命名 | 类型 UpperCamel；函数与变量 snake_case；常量 SCREAMING_SNAKE；trait 用能力名，实现名带平台或引擎前缀；错误枚举 `<Crate>Error`；事件结构 `<Name>Event`。 |
| 模块划分 | 每个 crate 有 `lib.rs`（公开 API 与文档）、`error.rs`、`types.rs` 与按功能拆分的子模块；公开面尽量小，默认 `pub(crate)`。 |
| 错误处理 | 库 crate 用 `thiserror` 枚举并映射 `spec/errors.md` 的稳定错误码；只有 `app` 与脚本用 `anyhow`；跨 IPC 统一 `AppError { code, message_key, retryable }`；不吞错，降级必须记 warn 并发事件。 |
| 异步与并发 | tokio；实时音频线程不得分配、加锁或阻塞，用 SPSC 环形缓冲交给 async 侧；后台任务可取消并带代际号。 |
| 日志 | `tracing`，`target="ptt::<crate>"`；禁止记录音频、识别原文、译文、热词、会议背景、纪要或密钥。 |
| 依赖治理 | `cargo-deny` 约束许可白名单；新增依赖须满足 C16（成熟、活跃、许可清晰），并同步 `THIRD_PARTY_LICENSES.md`。 |
| 测试代码 | 非测试代码不得 `unwrap`；测试可用 `expect` 并写清失败含义。 |

## 3. 编码规范（前端）

- 技术栈：Svelte 5 + TypeScript + Vite + Tailwind CSS v4 + shadcn-svelte。
- 目录：`windows/<窗口>/` 为各入口与根组件，窗口间不互相 import；`lib/components/` 放跨窗口业务组件；`lib/settings/`、`lib/history/` 等按功能分目录；`lib/stores/` 放全局 store；`lib/i18n/` 放 `t()` 与 `zh-CN.json`。
- `apps/desktop/src/lib/bindings.ts` 由 tauri-specta 生成，禁止手改；契约变化后运行 `scripts/gen-bindings.sh`。
- 前端不做平台判断，只读后端 `platform_caps`。
- 行为、结构、元素、顺序、文案以 `docs/design/DESIGN.md`、`docs/design/令牌.md` 与 `spec/` 为准；组件里不写裸色值。
- 工具：`pnpm -C apps/desktop check`（svelte-check + ESLint）、`pnpm -C apps/desktop test`（Vitest）、`pnpm -C apps/desktop build`。

## 4. IPC / 配置键 / 事件命名

- 命令：`动词_对象`，snake_case；以 `spec/ipc.md` 为唯一真源。查询用 `get_`/`list_`，改变状态用动词；返回 `Result<T, AppError>`。
- 事件：以 `spec/ipc.md` 为唯一真源（下划线命名）。新增事件必须先在 spec 写清载荷、触发时机与是否带代际号，再实现。
- 配置键：`spec/config.schema.json` 为唯一真源；键 snake_case，布尔用肯定语义，枚举值 snake_case；新增键必须同时给默认值、档位默认值与迁移处理。
- 错误码：`spec/errors.md` 稳定、只增不改；格式 `<DOMAIN>_<REASON>`。

## 5. 新增功能流程

契约 → trait 与类型 → 实现 → app 命令/事件薄层 → 前端功能目录 → 测试 → 文档，缺一不可：

1. 改 `spec/`：配置键、IPC、错误码、状态机（如涉及）。
2. 在对应 crate 定义 trait 与类型，先写 mock 与单元测试。
3. 实现；业务 crate 内不得出现平台 API。
4. `app` 层只注册命令/事件并转发，不含业务逻辑。
5. 重新生成 `bindings.ts`。
6. 前端实现，文案进 `zh-CN.json`。
7. 补测试并跑 `bash scripts/check.sh`。
8. 同一次提交更新受影响的 spec 与文档。

## 6. 分支与提交

- 仓库采用主题分支 + PR；PR 只做一件事，合并前保持 `main` 可构建。
- 提交信息用 Conventional Commits（如 `feat(asr): 增加流式草稿`）；破坏契约写 `BREAKING CHANGE:` 并同步 spec。
- 版本用 SemVer，唯一来源是 `[workspace.package].version`；用户可见变化记入 `CHANGELOG.md`。
- 不升级锁定依赖（Tauri、Svelte、sherpa-onnx、rtrb、tauri-nspanel 等）；升级需单独变更并跑完整检查。

## 7. 测试放置

| 层 | 位置 | 工具与要求 |
|---|---|---|
| 单元 | 与代码同文件 `#[cfg(test)] mod tests`；前端 `*.test.ts` 与源文件同目录 | `cargo nextest`、Vitest；状态机、配置迁移、prompt 组装、热词校正必须有。 |
| 契约 | `scripts/check-contracts.sh`、`scripts/check-contract-drift.sh`、`scripts/check-rejected-codes.sh` | schema、IPC、错误码、状态机与代码一致；`bindings.ts` 无漂移；spec/ipc 里登记的 `rejected:<id>` 在代码中有同名字面量。 |
| 集成 | `apps/desktop/src-tauri/tests/` | 用平台 mock 驱动完整链路，不依赖真实声卡与权限。 |
| 音频黄金集 | `tests/audio-golden/` | 中/英/噪声/重叠/长静音；断言 CER/WER 不劣于基线；基线变更须在提交说明写原因。 |
| e2e | `tests/e2e/` | Python 度量库 + Rust 装配 + 真实设备（L1/L2/L3），本地手动运行，CI 不跑。 |
| 真机 | 发布前人工清单 | 真实声卡、权限、Intel、BlackHole 等无法自动化的项。 |

`scripts/check-platform-isolation.sh` 检查平台隔离与依赖方向，已并入 `scripts/check.sh`。`scripts/check.sh` 默认按本次改动涉及的路径选组：纯文档改动不跑 Rust 与前端，纯前端改动不跑 Rust；`--all` 强制全跑。选组规则只有一份，即 `.github/ci-paths.yml`（本地与 CI 共用；读不到就全跑）。

## 8. 文档与许可

- 根文档：`README.md`、`CONTRIBUTING.md`、`SECURITY.md`、`CODE_OF_CONDUCT.md`、`CHANGELOG.md`、`NOTICE`、`PRODUCT.md`。
- 公开文档：`docs/constraints.md`（约束）、`docs/architecture.md`（架构）、`docs/pitfalls.md`（已知坑）、`docs/design/`（视觉真值）。
- 契约：`spec/`，改契约先改 spec。
- 许可：PolyForm Noncommercial 1.0.0（源码公开，仅限非商业使用）；第三方组件、模型、音频与工具登记在 `THIRD_PARTY_LICENSES.md`，许可正文在 `assets/licenses/`。
- 隐私：会议音频默认不出本机；只有翻译与云端实时同传的文本/音频按用户显式选择外发；密钥只存本地 `0600` 配置文件。

## 9. CI/CD

- GitHub Actions 在 `ubuntu-latest` 与 `macos-26` 上运行：Rust 格式、clippy、Rust 测试（跳过依赖本机模型、合成音频或系统翻译 helper 的用例）、前端 check/test/build、契约检查、平台隔离、配置真值、许可与密钥扫描。PR 上 Rust、Rust 测试与前端 job 按改动路径跳过（规则只有一份 `.github/ci-paths.yml`，本地 `scripts/check.sh` 也读它；任何不确定都跑）：纯文档、agent 规则（`.claude/`、`.cursor/`）与纯前端配置（`.npmrc`、`.nvmrc`、`pnpm-workspace.yaml`）跳过整个 Rust 组；只改脚本、workflow 或 spec Markdown 时保留 Rust lint（它会执行这些脚本、读这些 Markdown），跳过 Rust 测试与实时界测试；push、手动触发与发布流程始终全跑。
- CI 不跑需要真实音频设备或真实 Key 的 e2e；Rust 测试会通过 `speech-assets` 缓存/拉取语音模型与合成夹具；发布包仍由本机脚本构建。
- 发布流程见 `spec/packaging.md` 与 `CONTRIBUTING.md`；`scripts/release.sh` 需要同提交的 e2e L1/L2 报告。

## 10. AI 协作约定

- 仓库根 `AGENTS.md` 是工具中立入口；`CLAUDE.md` 仅引用它。
- 权威顺序：`docs/constraints.md` > `spec/` > `docs/architecture.md` 与 `docs/design/`。
- 改行为先读 spec；改契约先改 spec 再改代码，并在同一次提交跑契约检查。
- 不确定的契约问题先停下询问，不自行猜。

## 11. 仓库根目录

根目录保持“可开源仓库”的最小集合：`Cargo.toml`、`Cargo.lock`、`rust-toolchain.toml`、`clippy.toml`、`rustfmt.toml`、`README.md`、`CONTRIBUTING.md`、`SECURITY.md`、`CODE_OF_CONDUCT.md`、`CHANGELOG.md`、`LICENSE`、`NOTICE`、`THIRD_PARTY_LICENSES.md`、`THIRD_PARTY_LICENSES.generated.json`（`gen-licenses.sh --write` 生成，勿手改）、`PRODUCT.md`、`AGENTS.md`、`CLAUDE.md`、`deny.toml`、`about.toml`、`typos.toml`、`.editorconfig`、`.gitignore`、`.gitattributes`、`.nvmrc`、`.gitleaks.toml`、`.cargo/`、`.github/`；前端清单在 `apps/desktop/package.json`。

模型、测试音频、安装包、日志与密钥不入 git；例外见 `.gitignore` 与 `THIRD_PARTY_LICENSES.md`。

## 12. 可观测性与崩溃恢复

- 日志：`~/Library/Logs/<bundle id>/app.log`，JSON 行，`0600`，按大小滚动；字段白名单与出口脱敏，日志永不写用户内容与密钥。
- 诊断包：脱敏日志、能力报告、配置（密钥替换为 `***`）、版本清单、近期管线耗时、模型校验结果；不含音频与文本；导出前预览清单。
- 崩溃：写崩溃日志，下次启动提示导出诊断包；不上传任何内容。
- 配置与数据库迁移：先备份再顺序迁移，失败回滚并提示；不支持降级，遇到更高版本只读并提示。

## 13. 扩展

新增平台实现放在 `crates/platform-<os>`，通过 `platform` trait 接入；新增业务能力先定义 `core::ports` trait，再在独立实现 crate 落地。不要绕过 `core` 让实现 crate 互相依赖。
