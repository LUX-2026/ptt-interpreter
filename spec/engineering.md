# 工程化规范

本文只保留可机械验证或可直接判定的硬约定：目录与依赖方向、命名、测试放置、CI job 划分等。流程、命令与本地操作见 [CONTRIBUTING.md](../CONTRIBUTING.md)；行为契约以 `spec/` 其他文件为准，架构与 crate 地图见 [docs/architecture.md](../docs/architecture.md)。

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

实现顺序、契约文件清单与提交要求见 [CONTRIBUTING.md](../CONTRIBUTING.md)「契约先行」；本文只约束结果，不重复流程。

## 6. 版本与依赖锁定

- 版本用 SemVer，唯一来源是 `[workspace.package].version`；用户可见变化记入 `CHANGELOG.md`。
- 不升级锁定依赖（Tauri、Svelte、sherpa-onnx、rtrb、tauri-nspanel 等）；升级需单独变更并跑完整检查。
- 分支、提交信息与 PR 流程见 [CONTRIBUTING.md](../CONTRIBUTING.md)「提交与 PR」。

## 7. 测试放置

| 层 | 位置 | 工具与要求 |
|---|---|---|
| 单元 | 与代码同文件 `#[cfg(test)] mod tests`；前端 `*.test.ts` 与源文件同目录 | `cargo nextest`、Vitest；状态机、配置迁移、prompt 组装、热词校正必须有。 |
| 契约 | `scripts/check-contracts.sh`、`scripts/check-contract-drift.sh`、`scripts/check-rejected-codes.py` | schema、IPC、错误码、状态机与代码一致；`bindings.ts` 无漂移；spec/ipc 里登记的 `rejected:<id>` 在代码中有同名字面量。 |
| 集成 | `apps/desktop/src-tauri/tests/` | 用平台 mock 驱动完整链路，不依赖真实声卡与权限；装配断言走真实 `compose`/`platform::services()`，同时断言输入（真实来源的值到达请求）与输出（结果到达用户可见处），不得用 mock 能力或手传布尔冒充接线。 |
| 音频黄金集 | `tests/audio-golden/` | 中/英/噪声/重叠/长静音；断言 CER/WER 不劣于基线；基线变更须在提交说明写原因。 |
| 前端冒烟 | `apps/desktop/e2e/` | Playwright（`@playwright/test`）对 vite dev server 跑 `@smoke`，Tauri IPC 在页面内 mock；CI `ui-smoke` 作业运行。只证明界面能渲染与 mock 的 IPC 边界，不是 e2e 证据。 |
| e2e | `tests/e2e/` | Python 度量库 + Rust 装配 + 真实设备（L1/L2/L3），本地手动运行，CI 不跑。 |
| 真机 | 发布前人工清单 | 先分诊：A 类（系统或三方行为，查文档、上游 issue 能答）不占真机；B 类（真实声卡、权限、Intel、BlackHole、装配后的行为与延迟、签名）必须真机，结果记「已验证」或「未验证」。 |

`scripts/check-platform-isolation.sh` 检查平台隔离与依赖方向，已并入 `scripts/check.sh` 的静态组。选组规则唯一来源是 `.github/ci-paths.yml`（本地 `scripts/check.sh` 与 CI 共用；读不到就全跑）；本地完整门禁是 `bash scripts/check.sh --full`，命令与 `--all`/`--full` 的用法见 [CONTRIBUTING.md](../CONTRIBUTING.md)「测试与检查」。

## 8. 文档、许可与隐私

- 根文档与公开文档清单以 `docs/manifest.json` 的 `policy.allowed_root_files` 与 `documents` 为准；文档准入、预算（`policy`）、文档内相对链接与图片目标是否存在、过程产物禁令由 `scripts/check-docs-manifest.py` 校验（行内代码与围栏代码块里的示例链接不计），流程见 [CONTRIBUTING.md](../CONTRIBUTING.md)「文档准入与预算」。
- 契约：`spec/`，改契约先改 spec。
- 许可：PolyForm Noncommercial 1.0.0（源码公开，仅限非商业使用）；第三方组件、模型、音频与工具登记在 `THIRD_PARTY_LICENSES.md`，许可正文在 `assets/licenses/`。
- 隐私：音频边界以 [docs/constraints.md](../docs/constraints.md) C2、C3 为准；密钥只存本地 `0600` 配置文件。

## 9. CI job 划分

- `static`（`ubuntu-latest`）：gitleaks 密钥扫描、设计令牌、命令覆盖（注册表 ↔ e2e 遍历表）、硬编码界面文案、脚本套件（语法 / 孤儿门禁 / 离线自检）、第三方许可清单与自检。
- `frontend`（`ubuntu-latest`）：`pnpm -C apps/desktop check/test/build`。
- `ui-smoke`（`ubuntu-latest`，仅前端路径变化时运行）：安装 Chromium 后用 Playwright 跑 `apps/desktop/e2e/smoke.spec.ts` 的 `@smoke` 用例，Tauri IPC 在页面内 mock，不依赖真实运行时；重试与 worker 有上限，失败时上传 HTML 报告与 trace。它只证明界面能渲染、IPC 边界按 mock 工作，**不是 e2e 证据，也不满足发布门禁**；真实 e2e 仍只在本地按 §7 运行。docs-only 与纯 Rust PR 不启动它。
- `e2e-l1`（`ubuntu-latest`）：纯 Python 度量库测试。
- `e2e-gate`（`ubuntu-latest`）：唯一消费证据的 job。下载 `e2e-l1` 的分层报告与 `rust` 作业 `ci` / `realtime` 两个 profile 的 junit，用本次提交的 sha 跑 `ptt_e2e.gate --ci` 重算判定；输入缺失、损坏、数量不足或出现 FAIL/ERROR 即失败。`main` push 同样运行：那一轮是唯一见过 squash 提交的 CI。
- `contracts`（`ubuntu-latest`，无条件运行）：`check-contracts.sh`（内含 `check-contract-drift.sh`）、`check-platform-isolation.sh`、`check-config-truth.sh`、`check-discarded-results.sh`、`check-shell-var-encoding.sh`。这些都是纯 python/bash，读 `spec/`、源码与文档，不需要工具链，所以放在 ubuntu 上：只改脚本、workflow、spec 或 docs 的 PR 约一分钟跑完，不必付 macOS 排队与装工具链的代价（实测这些检查本身约 35 秒，原先整个 Rust lint job 为 8 分 45 秒）。On push to `main`, `contracts` always runs; `rust` is skipped when `ci-paths` selects no compiled changes.
- `rust`（`macos-26`）：一个 job、两步测试。先跑便宜的静态检查——`cargo fmt`、`cargo deny check licenses`、IPC 绑定漂移、`clippy -D warnings`，再拉取语音资产，然后 `--profile ci` 并行跑全量减去时序/速率敏感用例，接着 `--profile realtime` 单线程带重试跑这些用例。用例选择、重试与并行度都在 `.config/nextest.toml`（两组过滤器互补：`ci` 的排除集与 `realtime` 的包含集逐条相同，`tests/e2e/l1/test_levels.py` 机械比对，任一侧漏改即失败；标点 worker 超时用例同样按调度噪声归入 `realtime`），workflow 只传 `--profile`。两步共用 runner、检出与 `target/`，第二步不重编译；一个 PR 因此只占**一个** macOS runner——账号 macOS 并发实测低至 2，排队超过约 15 分钟会被取消，占两个时第二个 PR 就排不上。On push to `main`, `SKIP_*` labels are ignored and `ci-paths` decides whether `rust` runs (docs-only merges skip it); each push gets its own per-commit concurrency group so consecutive merges do not cancel each other. Tag pushes (release `workflow_call`) and `workflow_dispatch` always run full. 本地 `scripts/e2e.sh` 的 L2 用 **default profile**（不过滤）跑 `ptt-app`，junit 由 `[profile.default.junit]` 输出：测试在哪里跑只有这一处定义，不再单独维护 `e2e` profile。
- `ci-ok`：汇总以上 job，只接受 `success` 或 `skipped`。失败时若某个 job 是「从未分配到 runner 就被取消」（排队超时），额外输出 `::error title=Runner capacity::` 与 job 名，说明这是容量问题、给出 `gh run rerun <id> --failed`；判定仍是失败——容量原因不放过未测代码，只让红叉可解释。
- 合并：main 规则集只允许 **squash** 直合，不开合并队列。PR 的必需检查全绿即可合入，不再重跑一次组提交，PR 自己那一轮就是唯一的门；`strict_required_status_checks_policy` 关闭，分支不必反复补 main。Any group skipped on a PR via `SKIP_*` labels is re-run on the post-merge `main` push when its paths match (labels apply to `pull_request` only); `merge_group` has been removed from `ci.yml` and `ci_policy.py`. 规则集、必需检查与旁路设置只在仓库设置里配置，不在 git 里。
- 另有三个独立 workflow，不属于 `ci-ok`：`Conventional PR title`（标题格式）、`docs-manifest`（文档登记与预算）与 `PR self-check`（`.github/workflows/pr-check.yml`）。`PR self-check` 由 `pull_request` 触发（本组织公开仓的 `pull_request_target` 一律 `startup_failure`，见 `docs/pitfalls.md` #29），从 **base 提交**运行 `scripts/pr-body-check.py`；head 只作为 diff 数据抓取，从不检出或执行。门禁自身靠两道机械约束：它是必需检查（检查不出现同样禁止合入），改 `pr-check.yml` 或 `pr-body-check.py` 需要 `docs-approved`（`check-docs-manifest.py` 的 `SENSITIVE_PATHS`，重命名也按原路径计）。剩下的信任边界是「维护者给门禁改动加 `docs-approved` 时会看 diff」：拦掉这道门本身的更强手段在本仓不可用——`pull_request_target` 在公开仓不派发（#29），规则集的 required workflows 被 API 拒绝。校验正文必填小节、Issue 关联、测试证据里有没有命令、前端截图，以及门禁放宽是否已由 `Test changes:` 说明；不设 workflow 级 `paths`、不做 job 级 `if`，fork 也可运行。哪些检查当前是必需检查以实现为准，清单见 [CONTRIBUTING.md](../CONTRIBUTING.md)「合并前会跑什么」。
- `.coderabbit.yaml` 是 advisory 代码评审，**永不设为必需检查**：它的 skipped 与 rate-limited 都算通过；它只在 PR 打开时自动评审一次（`auto_incremental_review: false`），之后再评审需在 PR 评论 `@coderabbitai review`；它不能加载 skill、看不到截图，自定义 pre-merge check 要 Team 档。所以仓库规则以 `path_instructions` 文本与 `PR self-check` 为准。但规则集开了 `required_review_thread_resolution`：它的意见不是必需检查，未解决的 thread 却会挡住合并，阻塞级意见必须处理。
- PR 的跳过规则唯一来源是 `.github/ci-paths.yml` 与 `scripts/ci-changed-groups.sh`（本地 `scripts/check.sh` 也读它；任何不确定都跑）。PR 事件下 `changes` job 从 **base 提交**读取这两个文件，写到 `RUNNER_TEMP` 下新建的临时目录后再执行（不落在 PR 检出里，PR 无法用符号链接改写写入目标；diff 仍按 merge-base 算）；选组输出缺 `rust`/`frontend` 任一键即按全跑处理。PR 不能用自己的副本把自己判成「无需测试」；规则改动从合入后的下一个 PR 起生效。`rust_tests_required` 是第二道防线：命中其中的路径强制跑 Rust 作业，该清单为空或缺失时按全跑处理。`ui-smoke` 与 `frontend` 共用 `frontend_paths`：只有命中该清单的 PR 才启动它，纯文档与纯 Rust 改动都不排队。纯文档、agent 规则（`.cursor/`）、纯前端配置，以及只改脚本、workflow 或 spec Markdown 的改动，都不编译任何东西：macOS Rust 作业全跳，`contracts` 照跑并覆盖这些路径。On push to `main`, `ci.yml` classifies `before..HEAD` using `.github/ci-paths.yml` and `scripts/ci-changed-groups.sh` from `before` (falling back to full if `before` is missing or all-zeros) and ignores `SKIP_*` labels, so docs-only merges skip `rust` and `frontend` while `static`, `contracts`, and `e2e-l1` still run; non-main pushes (such as release tag pushes) and `workflow_dispatch` always run full. `--selftest` 另外强制三条不变量：每个 pattern 至少命中一个已跟踪文件（抓死模式）、`no_rust` 不覆盖 `never_skip`/`rust_tests_required` 下的文件、每处 `include_str!` 的目标都在 `rust_tests_required` 里。
- CI 不跑需要真实音频设备或真实 Key 的 e2e；Rust 测试通过 `speech-assets` 缓存/拉取语音模型与合成夹具；发布包仍由本机脚本构建。
- 本地完整门禁是 `bash scripts/check.sh --full`；命令与发布流程见 [CONTRIBUTING.md](../CONTRIBUTING.md)。

## 10. 规则 → 检查对照表

AGENTS.md「硬规则」的机械兜底如下；没有自动检查的条目写「靠评审」。

| 硬规则 | 机械兜底 |
|---|---|
| 会议音频默认不出本机；仅显式选择「云端实时同传」并完成首次告知后才外发音频 | 靠评审（`docs/constraints.md` C2/C3） |
| 日志不写识别/翻译文本与密钥；密钥只存本地 0600 配置 | gitleaks 密钥扫描（CI `static`）；日志内容靠评审 |
| 业务 crate 不出现平台 API 或 `cfg(target_os)`；平台代码只在 `platform-*` 与 `app` 工厂 | `scripts/check-platform-isolation.sh`（`check.sh` 静态组、CI `contracts`） |
| 非测试代码不 `unwrap`；库 crate 用 `thiserror`，`app` 用 `anyhow` | `cargo clippy --workspace --all-targets -- -D warnings`（workspace lints 拒绝 `unwrap`/`panic`）；错误库分工靠评审 |
| 不升级锁定依赖；新增依赖需说明用途、许可与维护状态 | `cargo deny check licenses`、`scripts/gen-licenses.sh --check-docs`（`check.sh`、CI `rust`/`static`）；升级理由与维护状态靠评审 |
| 前端不手改 `bindings.ts`；不写裸色值；视觉按 DESIGN/令牌；改界面按 §10 的审查方向逐页留证据 | `scripts/gen-bindings.sh --check`、`python3 scripts/check-tokens.py`（`check.sh`、CI）；审查证据靠评审 |
| 改 IPC/config/错误码/状态机：先改 spec，再改代码，同一次提交跑契约检查 | `scripts/check-contracts.sh`、`scripts/check-contract-drift.sh`、`scripts/check-config-truth.sh`（CI `contracts`）；`scripts/check-rejected-codes.py`（`check.sh` 静态组） |
| 新增或移动产品文档先改 `docs/manifest.json`；PR 需 `docs-approved` | `python3 scripts/check-docs-manifest.py --base ... --labels ...`（CI `docs-manifest`） |
| 改 CI 选组、CI workflow 或门禁脚本需维护者审批 | `scripts/check-docs-manifest.py` 的 `SENSITIVE_PATHS`（CI `docs-manifest`：改这些文件缺 `docs-approved` 即失败） |
| 仓库只保存已实现且当前有效的状态；过程产物不得入库 | `scripts/check-docs-manifest.py` 的过程路径/文件名与禁止标题门禁 |
| 改代码影响 `spec/` 或设计文档须同一 PR 同步 | `scripts/check-contract-drift.sh`（契约侧）；设计文档同步靠评审 |
| 提交前跑完整检查 | `bash scripts/check.sh --full`（Rust + 静态 + 前端 + 契约检查）；CI 全量 job |
| 提交只按路径 `git add <文件>`；共享 worktree 内不用 `git stash`、`reset`、`checkout --`、`clean` | 靠评审 |
| 版本、API、许可与性能数字给出来源；未验证标「未验证」 | 许可清单由 `scripts/gen-licenses.sh --check` 校对；其余靠评审 |
| 修缺陷先补能拦住它的层：机械检查或 `docs/pitfalls.md` | 靠评审（补进的检查自动进入 `check.sh` 与 CI） |

### 界面审查方向

改界面时逐页过下表，每个方向写结论与证据（spec 行号、测试名、截图）；给不出证据的页面算未审，不算通过。证据表放在 PR 描述里。

| 方向 | 判据 |
|---|---|
| 归属 | 页面上每张卡、每个按钮都能在 `spec/` 找到允许它出现的场景；指不到 spec 即缺陷。 |
| 去重 | 同一事实全应用只有一处实现；同一场景内只展示一次、只给一处控制；场景契约要求多处入口时按契约各留一处，但不得同屏重复；派生值不得各算各的。 |
| 文案 | 按钮、标题、错误、空态各只说一件事；错误要给下一步，不给错误码；同一动作全应用同一措辞；无内部术语与未翻译残留；字符串进 `zh-CN.json`，不写在组件里。 |
| 副作用时机 | 逐个按钮写清写入的配置键/一次性标记与写入阶段；用户还不能行动时不得写死「已告知/已完成」，否则该出现的提醒永不出现。 |
| 状态一致 | 页面说「正常/可用」时不得仍要求用户操作；说「需要授权」时状态必须是未授权。 |
| 空态降级 | 单设备、读不到状态、安装后未加载、只读配置、清单损坏都有就地说明与下一步；不得把「读不到」写成「没装」。 |
| 状态穷举 | 每个新界面列全空、加载、错误、部分失败、只读、离线六种状态，每种都有出口；缺一种即未审完。 |
| 键盘朗读 | 焦点进入/返回、Tab 顺序、Esc、`aria-expanded`/`aria-valuetext`、状态播报不逐字刷屏、24×24 目标、相邻目标间距 ≥8px。 |
| 流程完整性 | 新增窗口、步骤或入口时，走一遍进入 → 操作 → 成功 → 返回/失败的整条路径，每步都有下一步、没有死路；跨窗口的状态变化要重算入口。 |
| 视觉令牌 | 颜色/间距/字号走令牌，无裸值，对比度过阈值。 |

视觉令牌是最后一层：归属、去重、文案、时机、一致性过了才看颜色。信息架构不单列一步——归属与去重两行就是它的判据；流程完整性只在新增窗口或步骤时才需要走满。

前端视觉面（`apps/desktop/src/**/*.svelte`、`apps/desktop/src/**/*.css`、`apps/desktop/src/windows/*/index.html`）有改动时，PR 必须在 `## UI` 内附 GitHub 附件截图并写清页面；`PR self-check` 机械校验截图与标题，语义与视觉质量靠评审。截图只证明像素，不证明接线：改动还要在真实启动里走完入口 → 操作 → 结果 → 失败 → 退出，写进 PR 的 Evidence 小节。

## 11. AI 协作约定

- 仓库根 `AGENTS.md` 是工具中立入口；`CLAUDE.md` 仅引用它。
- 权威顺序：`docs/constraints.md` > `spec/` > `docs/architecture.md` 与 `docs/design/`。
- 改行为先读 spec；契约先行与 PR 中的 AI 声明流程见 [CONTRIBUTING.md](../CONTRIBUTING.md)「契约先行」「提交与 PR」。

## 12. 仓库根目录

根目录保持“可开源仓库”的最小集合：`Cargo.toml`、`Cargo.lock`、`rust-toolchain.toml`、`clippy.toml`、`rustfmt.toml`、`README.md`、`CONTRIBUTING.md`、`SECURITY.md`、`CODE_OF_CONDUCT.md`、`CHANGELOG.md`、`LICENSE`、`NOTICE`、`THIRD_PARTY_LICENSES.md`、`THIRD_PARTY_LICENSES.generated.json`（`gen-licenses.sh --write` 生成，勿手改）、`PRODUCT.md`、`AGENTS.md`、`CLAUDE.md`、`deny.toml`、`about.toml`、`typos.toml`、`.editorconfig`、`.gitignore`、`.gitattributes`、`.nvmrc`、`.gitleaks.toml`、`.coderabbit.yaml`、`.cargo/`、`.github/`；前端清单在 `apps/desktop/package.json`。

模型、测试音频、安装包、日志与密钥不入 git；例外见 `.gitignore` 与 `THIRD_PARTY_LICENSES.md`。

## 13. 可观测性与崩溃恢复

- 日志：`~/Library/Logs/<bundle id>/app.log`，JSON 行，`0600`，按大小滚动；字段白名单与出口脱敏，日志永不写用户内容与密钥。
- 诊断包：脱敏日志、能力报告、配置（密钥替换为 `***`）、版本清单、近期管线耗时、模型校验结果；不含音频与文本；导出前预览清单。
- 崩溃：写崩溃日志，下次启动提示导出诊断包；不上传任何内容。
- 配置与数据库迁移：先备份再顺序迁移，失败回滚并提示；不支持降级，遇到更高版本只读并提示。

## 14. 扩展

新增平台实现放在 `crates/platform-<os>`，通过 `platform` trait 接入；新增业务能力先定义 `core::ports` trait，再在独立实现 crate 落地。不要绕过 `core` 让实现 crate 互相依赖。
