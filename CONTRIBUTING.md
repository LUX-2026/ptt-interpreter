# 贡献指南

本文覆盖开发环境、命令、契约规则、提交与 PR 流程，以及从源码构建、测试、打包与签名的完整路径。第一次接触项目，按顺序读完即可开工。

## 快速索引

| 我要… | 命令 / 文档 |
|---|---|
| 初始化开发环境 | `bash scripts/bootstrap.sh` |
| 开发运行 | `pnpm -C apps/desktop tauri dev` |
| 跑 Rust 测试 | `cargo nextest run`（没有 nextest 时用 `cargo test`；全量需先准备模型与 `scripts/gen-fixtures.sh`，CI 会跳过依赖本机环境的用例） |
| 跑前端测试 / 冒烟 | `pnpm -C apps/desktop test`；冒烟先 `pnpm -C apps/desktop exec playwright install chromium`，再 `pnpm -C apps/desktop exec playwright test --grep @smoke` |
| 提交前检查 | `bash scripts/check.sh --full` |
| 少跑一组 CI（mac / 前端 / E2E） | PR 上贴 `SKIP_CI_MAC_TEST` / `SKIP_CI_FRONTEND_TEST` / `SKIP_CI_E2E_TEST`；见下文「CI 开关」 |
| 本地自查 PR 正文 / 截图 / 门禁放宽 | `python3 scripts/pr-body-check.py --body-file <正文文件> --base origin/main --head HEAD` |
| 检查契约 / 平台隔离 / 配置真值 | `bash scripts/check-contracts.sh`、`bash scripts/check-platform-isolation.sh`、`bash scripts/check-config-truth.sh` |
| 拉取 / 校验模型 | `bash scripts/fetch-models.sh`、`bash scripts/verify-models.sh` |
| 打包 DMG | `bash scripts/build-dmg.sh --pack minimal\|recommended`（默认两包） |
| 创建本地签名证书 | `bash scripts/make-signing-cert.sh`（先预览，再 `--apply`） |
| 本机环境自检 | `bash scripts/doctor.sh` |
| 跑端到端测试（可选） | `bash scripts/e2e-setup.sh` → `e2e-doctor.sh` → `e2e.sh` |
| 新 worktree 准备 | `bash scripts/setup-worktree.sh` |
| 在指定目录跑长命令（限时 / 落日志） | `bash scripts/wt-run.sh --timeout 280 --log /tmp/x.log <绝对目录> <命令>` |
| 压缩 cargo 输出 | `cargo nextest run 2>&1 \| bash scripts/filter-cargo-output.sh` |

## 报告问题与功能建议

- **Bug**：使用仓库的 Bug 报告模板。提交前先搜索已有 Issue；附应用版本、macOS 版本、芯片、安装方式（DMG / 源码）、涉及的音频链路（旁听 / 发言）、复现步骤、预期与实际结果。日志与诊断包请先脱敏，不要包含 API Key、识别/翻译原文、会议内容或个人信息。
- **功能建议**：使用功能建议模板，说明要解决的问题、期望方案、考虑过的替代方案，以及是否愿意提交 PR。
- **安全漏洞**：不要开公开 Issue，按 [SECURITY.md](SECURITY.md) 私密报告。

## 环境要求

- macOS ≥ 15.0（Apple 芯片或 Intel）。
- Xcode 命令行工具：`xcode-select --install`。
- Rust：版本由 `rust-toolchain.toml` 固定（当前 1.99.1），通过 [rustup](https://rustup.rs) 安装。
- Node.js 24 与 pnpm：仓库提供 `.nvmrc`，`packageManager` 固定 pnpm 版本；推荐 `corepack enable`。
- 基础工具：`jq`（契约检查）、`sqlite3`（macOS 自带）；一键安装 `brew install jq node pnpm uv`。
- 可选：`cargo-nextest`（更快的测试）、`cargo-deny`（许可检查）、`cargo-about`（生成随包 `third-party-notices.html`）、`uv`（e2e Python 环境）、BlackHole 2ch（发言写入会议）。
- 可选：Playwright 浏览器（前端冒烟）。`@playwright/test` 已作为 devDependency 固定在 `apps/desktop/package.json`，`pnpm install` 会装包但不会装浏览器；首次运行前执行 `pnpm -C apps/desktop exec playwright install chromium`。冒烟用例的组织与运行方式见 [前端 Playwright 冒烟测试](apps/desktop/e2e/README.md)，CI 的 `ui-smoke` 作业会在前端路径变化时运行同一套用例。

## 初始化

```bash
bash scripts/bootstrap.sh
```

它会依次检查工具链、安装前端依赖、下载并校验本地模型、拉取 sherpa-onnx 静态库，最后跑一遍基础检查。可重复运行，已就绪的步骤会跳过。

构建与开发所需的联网依赖已默认启用（sherpa-onnx、genai、tauri-nspanel、rusqlite、rubato/rtrb 等），跑完 `bootstrap.sh` 即可直接开发/构建；`enable-online-deps.sh` 只用于可选安装 Playwright 冒烟依赖等单项操作。

常用参数：

- `--skip-models`：先不下载模型（只开发界面时可用）。
- `--skip-frontend`：不安装前端依赖。
- `--with-dev-tools`：安装 nextest / cargo-deny / cargo-about / typos 等辅助工具。

模型也可以之后单独拉取，命令见 [docs/build-and-package.md](docs/build-and-package.md)「1. 准备模型」；模型写入 `.cache/`（已被 git 忽略），不会进入仓库。

## 开发运行

```bash
pnpm -C apps/desktop tauri dev
```

首次运行需要授予：

- 「麦克风」：发言与 e2e 录音。
- 「屏幕与系统音频录制」：旁听系统声音。

若要在会议软件里接收译音，请安装 BlackHole 2ch，并把会议软件的麦克风输入选为「BlackHole 2ch」。不安装也能旁听与使用原声直通。

系统翻译 helper（`system-mt-helper`）不用手动构建：首次构建时 `apps/desktop/src-tauri/build.rs` 用 `swiftc` 自动编到 `src-tauri/binaries/`，Tauri 再复制到可执行文件旁；`scripts/build-system-mt-helper.sh` 只用于打包（`build-dmg.sh` 调用）或补开发副本。helper 运行期缺失或崩溃只让系统翻译降级为 `E_TR_SYSMT_UNAVAILABLE`（字幕保留原文），不影响启动与其他翻译方式。

## 测试与检查

```bash
# Rust 全量测试（需先准备模型与 tests/fixtures 合成音频）
cargo nextest run
# 与 CI 相同的选组（过滤、重试、并行度都在 .config/nextest.toml 的 profile 里；模型与夹具见 [docs/build-and-package.md](docs/build-and-package.md)）：
# ci 跑并行全量，realtime 单线程带重试地跑时序/速率敏感的用例；两个 profile 合起来就是全量。
cargo nextest run --workspace --profile ci
cargo nextest run -p ptt-app -p ptt-platform-macos --profile realtime
# 或
cargo test

# 单个 crate（更快）
cargo nextest run -p ptt-core

# 前端
cd apps/desktop && node_modules/.bin/vitest run
# 类型检查与 lint
pnpm -C apps/desktop check
```
同一工作区不要同时跑两个 `cargo nextest` / `cargo test`：后启动的 cargo 会重建测试二进制，正在执行的进程再 spawn 时失败，报 `double-spawn ... No such file or directory`，看起来像某条用例失败。串行跑，或给第二个进程单独的 `CARGO_TARGET_DIR`。

全量本地测试的前置与 CI 相同，只是 CI 在 runner 上做：先 `bash scripts/fetch-models.sh` 拉必需模型，再 `bash scripts/fetch-models.sh --only tts_fixed` 拉 Kokoro，然后 `bash scripts/gen-fixtures.sh` 用 Kokoro 生成 `tests/fixtures/synthetic/`（需要 `uv`）。`tests/audio-golden/` 与 `tests/fixtures/` 的用途与来源见 [测试音频说明](tests/audio-golden/README.md)、[测试夹具说明](tests/fixtures/README.md)。

缺前置不是统一 SKIP：`e2e_replay_*` 直接失败并提示先生成 fixtures；自测装配用例缺必需模型判 `models_broken`；标 `#[ignore]` 的模型集成测试默认不跑，`--ignored` 时缺模型打印 SKIP 后返回。

CI 的 `rust` 作业由 `.github/actions/speech-assets` 拉模型：必需模型每次拉并校验 sha256；`tests/fixtures/synthetic/` 与模型目录按 `spec/models-manifest.json`、`scripts/py/gen_fixtures.py` 的哈希缓存，未命中现场生成（PR 只恢复不保存）。默认测试不依赖 Apple Translation helper（用例注入假 shell helper），helper 缺失只影响运行期降级（`E_TR_SYSMT_UNAVAILABLE`）。

提交前跑一键门禁：

```bash
bash scripts/check.sh --full
```

`scripts/check.sh` 并行执行 Rust 组（fmt、clippy、IPC 绑定漂移、许可）、静态组（平台隔离、配置真值、模型计划、拒绝码、命令覆盖、界面文案、脚本套件、丢弃结果、shell 变量编码、设计令牌、文档清单）与前端组（check/test/build）。默认按改动路径选组，规则与 PR 跳过条件见 `spec/engineering.md` §7、§9。`--all` 强制三组全跑；`--full` 在 `--all` 上追加契约检查并要求前端依赖存在，前端依赖缺失直接失败（只想让缺失失败时加 `--require-frontend`）。单项检查仍可单独跑 `bash scripts/check-contracts.sh`、`bash scripts/check-platform-isolation.sh`、`bash scripts/check-config-truth.sh`、`bash scripts/check-contract-drift.sh`。

### 多 worktree（并行开发）

每个 worktree 都是干净检出，`.cache`、`apps/desktop/node_modules` 与合成音频不在其中；新 worktree 建好后先跑 `bash scripts/setup-worktree.sh`。准备、删 worktree 后的死链重链、清磁盘与本机环境见 [docs/worktrees.md](docs/worktrees.md)。

- 软链是本地资源，收尾用 `--unlink` 清掉，不要提交。
- 只按路径 `git add <文件>`；共享 worktree 内不要 `git stash`、`reset`、`checkout --`、`clean`，会混掉并行改动。
- 不要在 worktree 里重跑 `pnpm install`；每个 worktree 用自己的 `target/`，共享编译缓存用 sccache，不要共享 `CARGO_TARGET_DIR`，会等锁。
- 删 worktree 后要在主检出查共享 node_modules 的死链并重链，否则 lint 起不来；命令见 docs/worktrees.md。

## 契约先行

`spec/` 是行为的唯一真值。以下改动必须先改 `spec/`，再改代码，并在同一个 PR 中提交：

- 配置键、默认值、范围：`spec/config.schema.json`。
- IPC 命令、事件、错误码：`spec/ipc.md` 与 `spec/ipc/*.md`、`spec/errors.md`。
- 状态机：`spec/state-machine.md` 与分册。
- 数据库结构或迁移：`spec/db.sql`、`spec/migrations.md`。
- 音频管线：`spec/audio-pipeline.md` 与分册。
- 打包与模型交付：`spec/packaging.md`、`spec/models-manifest.json`。

实现顺序：契约 → trait 与类型（先写 mock 与单元测试）→ 实现 → `app` 命令/事件薄层 → 重新生成 `bindings.ts` → 前端（文案进 `zh-CN.json`）→ 测试 → 同一次提交更新受影响的 spec 与文档。

改完后运行 `scripts/check-contracts.sh` 与 `scripts/check-contract-drift.sh`。前端 IPC 类型由 tauri-specta 生成，**不要手改** `apps/desktop/src/lib/bindings.ts`；契约变化后运行 `scripts/gen-bindings.sh`。

「先行」在哪一层是机械的：命令、事件、错误码、配置键由 `check-contract-drift.sh` 在同一个 PR 的树上双向对照，代码或 spec 缺任一侧都红；状态机、行为语义与动态拼接的配置键没有符号级对照，靠评审和 PR 正文的「契约变更」小节，写「不涉及」前先核对本节的改动清单。

## 平台隔离红线

规则与依赖方向见 [spec/engineering.md](spec/engineering.md) §1 与 [docs/architecture.md](docs/architecture.md)；违反即 bug。`scripts/check-platform-isolation.sh` 自动检查（已并入 `scripts/check.sh` 静态组），新增 crate 无需修改脚本。

## 其他硬规则

不可违反的产品约束见 [docs/constraints.md](docs/constraints.md)；工程化规则见 [spec/engineering.md](spec/engineering.md)（§10 是规则与检查的对照表），隐私、日志与密钥边界见其 §8、§13。根 [AGENTS.md](AGENTS.md) 是给 AI 代理的入口摘要。发现缺陷时先补能拦住它的检查层（单测、门禁脚本或自检），补不了再写进 [docs/pitfalls.md](docs/pitfalls.md)；没有落点视为未修完。可机械检查的部分由 `bash scripts/check.sh --full` 兜底。

## 代码风格

Rust 与前端规则（命名、模块、错误处理、日志、令牌、`bindings.ts`、`platform_caps`、界面审查方向）见 [spec/engineering.md](spec/engineering.md) §2、§3、§10 与 [AGENTS.md](AGENTS.md)「硬规则」。常用命令：

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
pnpm -C apps/desktop check
pnpm -C apps/desktop test
```

## 构建与打包

步骤、演练与排障（模型、DMG、签名、release、本地 e2e）见 [docs/build-and-package.md](docs/build-and-package.md)。硬规则：

- 发布（`scripts/release.sh`、tag 推送）必须有同提交 e2e 证据，缺失直接失败；只做本地安装包用 `build-dmg.sh`。
- 签名默认固定证书；`--adhoc` 只用于临时验证，每次重编译后麦克风与系统音频授权都会失效。

## 提交与 PR

1. Fork 仓库，从 `main` 拉出主题分支。
2. 一个 PR 只做一件事，合并前保持 `main` 可构建；提交信息用 Conventional Commits（例如 `feat(asr): 增加流式草稿`），破坏契约写 `BREAKING CHANGE:`。
3. 改契约的 PR 必须同时包含 `spec/` 与代码，并在描述里写明契约变更。
4. 提交前跑完「测试与检查」一节的命令，并在 PR 中附上证据（命令与结果摘要）。
5. PR 与 `main` 有冲突时，`pull_request` 触发的检查不会启动（没有可用的合并提交），看起来像 CI 没反应；先解决冲突或更新分支再推送，然后等检查。
6. 按 PR 模板填写正文；`PR self-check` 机械校验小节、Issue、截图与门禁放宽，常见错误见下表。
7. 如使用 AI 工具辅助，请在 PR 描述中声明所用工具、AI 参与的部分以及你如何验证结果。
8. 维护者可能会 squash 合并；合并后删除主题分支。
9. `.github/CODEOWNERS` 声明维护者归属：外部 PR 会自动请求维护者评审；它不改变合并条件，必需检查仍由规则集决定。

### PR、Issue 与提交信息的语言

PR 与 Issue 的标题、正文，以及提交信息（`git commit` 与 squash 后的 main 提交）一律用**英文**，不要中英混写；PR 模板与 Issue 模板同为英文。squash 合并时提交信息取自 PR 标题与正文，所以正文里贴的命令输出、表格与 `Test changes:` 说明也算在内——不要为了贴原文而把中文带进来，改写或节选成英文。代码、命令、标识符、报错与界面文案可按原样引用。README、docs/、spec/ 的语言按各自约定（#73 暂缓）。

### PR 正文常见错误

| 错误 | 正确写法 |
|---|---|
| 小节只留模板提示 | 提示是 HTML 注释，不算内容；每节写实际内容 |
| 「无 Issue」不写理由 | `No issue: <reason>` |
| 截图用本机路径或外链 | 把图拖进 PR 后粘贴 `https://github.com/user-attachments/assets/…`，写成 `![页面名](…)`；没有浏览器会话时用 `gh release upload <tag> <图>`，粘贴本仓 `…/releases/download/<tag>/<image>` 同样有效（只认本仓、只认图片后缀）。用 release 附件时，PR 存续期间不得删除或覆盖该附件与 tag——删了证据就断链，检查脚本看不出来 |
| 改了 `apps/desktop/src` 下的 `.svelte` / `.css` 或 `apps/desktop/src/windows/*/index.html` 却没截图 | `## UI` 每页一张，标题写页面名 |
| 改了 `spec/` 但 `Contract Changes` 没点名 | 在 `Contract Changes` 列出受影响的 `spec/` 路径 |
| 改了文档（`spec/`、`docs/`、`README.md`、`CONTRIBUTING.md`）但 `Docs touched:` 没列全 | 补全清单；漏列按 merge-base 三点 diff 只警告、不阻塞 |
| 为过 CI 加 `#[allow(clippy::…)]`、裸 `#[ignore]`、`.only`、收窄选组或删测试 | 先补测试；确需放宽就写 `Test changes: <放开什么、为什么、哪条测试补上>` |

### 合并前会跑什么

必需检查由仓库规则集定义（不在 git 里），当前是这四条（从 `Rust` 作业合并那次起）；那条 `Rust real-time bounds, run alone (macOS)` 已随作业合并移除：旧必需检查在合并后的 CI 里不再产生，留着它所有 PR 都会永久停在 `Expected`；靠 skipped 过关也不行，skipped 不等于验过。

| 必需检查 | 拦什么 | 本地复现 |
|---|---|---|
| `CI OK` | `changes` / `static` / `contracts` / `frontend` / `ui-smoke` / `e2e-l1` / `rust` / `e2e-gate` 的汇总，只接受 success 或 skipped（分组见 [spec/engineering.md](spec/engineering.md) §9）。其中 `ui-smoke` 用 Playwright 跑 mock 了 Tauri IPC 的 `@smoke`，只证明界面渲染，不是 e2e 证据，也不满足发布门禁 | `bash scripts/check.sh --full` |
| `docs-manifest` | 新/移文档已登记，文档内相对链接与图片目标存在，预算与过程产物门禁 | `python3 scripts/check-docs-manifest.py`；改文档清单或门禁脚本的 PR 需 `docs-approved` |
| `PR self-check` | 正文必填小节、`Fixes #N` / `Refs #N` 或 `No issue: <reason>`、界面截图、spec 路径、门禁放宽是否已由 `Test changes:` 说明 | `gh pr view --json body --jq .body > /tmp/pr.md`，再 `python3 scripts/pr-body-check.py --body-file /tmp/pr.md --base origin/main --head HEAD` |
| `Conventional PR title` | 标题为 `type(scope?): 摘要`，类型表在 [`.github/workflows/pr-title.yml`](.github/workflows/pr-title.yml) | 按该 workflow 的 `types` 人工核对 |

### 合并

必需检查在 PR 上全绿后用 squash 合入（规则集只允许 squash）：没有合并队列，也不再重跑一次组提交，PR 自己那一轮就是唯一的门；分支不必手动更新到 main，规则集不要求分支最新。后合入的 PR 不会在先合入的提交上重跑，但合入后 `main` 的 push 跑全量（macOS Rust 作业与 E2E 证据门禁都在内），所以两个 PR 组合起来的 macOS 行为由后一次合入的 push 覆盖；`SKIP_*` 标签只缩小 PR 的运行，不会让合入后的那一轮变少。

`rust` 作业把 `ci` 与 `realtime` 顺序跑在同一个 runner 上，单个 PR 约 24 分钟。遇到容量取消（`runner_name` 为空、`cancelled`）可以重跑一次；同一根因连续两次红就停下，开 issue 写清现场，别反复重试。

还没开 PR 时，把打算写的正文存成文件，用同一命令自查。`PR self-check` 由 `pull_request` 触发，但从 **base 提交**取检查器，所以同一个 PR 里改检查逻辑不会改变它自己的判定；改 `pr-check.yml` 或 `pr-body-check.py` 需要维护者加 `docs-approved`。`bash scripts/check.sh --full` 不覆盖 PR 正文，正文、截图与门禁放宽只能靠上表自查。

只改 README、CONTRIBUTING 或说明性文档、且不动 `docs/manifest.json` 的 PR 不排独立评审：`docs-manifest`、`PR self-check`、CodeRabbit 全绿，再由一名非作者核对语义，即可由作者 squash 合并。核对人不能是作者，也不能与作者走同一条流水线（自己核对等于自查）；结论贴成 PR 评论，一句话写清语义有没有变，不写评审标签。作者在 PR 正文写一行 `Docs-only: 本段是否为门禁/清理执行写法 = 是/否`，写「是」即回到完整评审——判断落在正文上，不靠核对人的记忆。以下仍走完整评审：`spec/`、`docs/constraints.md`、`PRODUCT.md`、`SECURITY.md`、许可文本、新增或迁移文档，以及改动门禁口径（`GATE_PATTERNS`、CI 作业、合并规则）。分不清算不算说明性文档时按完整评审走。

### CI 开关

默认照常：mac、前端、E2E 跑什么由改动分类决定，与没有标签时完全一致；只有 PR 上贴了标签才跳过。

| 标签 | 效果 |
|---|---|
| `SKIP_CI_MAC_TEST` | 这张 PR 不跑 macOS 的 Rust 作业 |
| `SKIP_CI_FRONTEND_TEST` | 不跑前端与 UI 冒烟 |
| `SKIP_CI_E2E_TEST` | 不跑 E2E 层 |

三个标签已在仓库里建好，标签本身的描述就是上表的效果；贴或摘都会重跑本 PR。

贴或摘**任何**标签都会重跑整轮 CI（`pull_request` 带 `labeled` / `unlabeled`，PR run 是 cancel-in-progress），新的一轮会把在途那轮顶成 cancelled——所以 `docs-approved` 这类非 CI 标签等 CI 跑完再贴。

想在某轮省掉某一组，开 PR 时就贴上 `SKIP_CI_*`；事后贴同样要放弃在途再重跑。判定只有一处：`scripts/ci_policy.py`，`changes` 作业调它，其余作业只读它的输出。标签只作用于 pull request 事件：`main` 的 push 一律跑全量（那一轮是唯一见过 squash 提交的 CI），`merge_group` 事件也永远全量（规则集里已没有合并队列，这段判定留着，队列回来时仍然成立）。

标签只对允许名单内的人生效（`ALLOWED_ACTORS`，当前为维护者账号）；名单外的人贴的标签直接忽略并按默认跑——不可信的标签只能让 CI 更严。本仓 bot 与维护者同用一个账号，所以这层挡的是外部协作者，不是权限边界。每次运行实际生效的标签、贴标签的人、跳过了哪几组，都写在 `CI OK` 作业的 step summary 里。

自动评审：CodeRabbit 在 PR 打开时自动评审一次并留下代码级评论。它的意见不是必需检查，但未解决的 thread 会挡住合并（规则集要求解决所有 thread），所以阻塞级意见必须处理，非阻塞的由作者汇总回复后一次性 resolve。之后推送修复不会再自动评审，需要再看一轮时在 PR 里评论 `@coderabbitai review`。

提交即表示你同意按 [PolyForm Noncommercial 1.0.0](LICENSE) 分发你的贡献（inbound = outbound），并同意版权人可另行授予商业许可。参与本项目即表示同意遵守 [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md)。

新增依赖前请说明用途、许可与维护状态，并确认在 `deny.toml` 允许的许可范围内。

## 文档准入与预算

`docs/manifest.json` 是产品文档的唯一登记处；不在清单里的文档不能进仓库。

新增文档分两步：先在 PR 中把条目录入 `pending`，取得维护者 `docs-approved` 标签并合并；再提交文件、移入 `documents`。预算（文档/spec 份数与行数、单文档 `max_lines`）定义在 `docs/manifest.json` 的 `policy`，由 `python3 scripts/check-docs-manifest.py` 校验。

文档只保留最新态：禁止更新记录、修订历史、工作日志等流水账；任务卡、调研、临时设计、会议记录，以及 `docs/agents/`、`docs/product/`、`.personal/` 等过程目录不得入库。过时内容直接删除或并入现有文档，不追加历史章节。

文档要写得短，不是把知道的都写下来：

- 一句话能说完就不写两句；同一事实只在一处写，别处给链接。
- 先给命令、判据与例外，理由压到一句；删掉「需要注意的是」「简单来说」这类填充。
- 能用列表或表格就不用长段落；一段不超过 5 行、单行不超过约 300 字，超了就拆。
- 修剪只删字，不删事实、命令、例外与报错原文；不为变短改写示例。
- 预算逼近上限时先删重复内容，不申请加预算。

提交前运行 `python3 scripts/check-docs-manifest.py`；它同时校验文档里的相对链接与图片目标真实存在（行内代码与围栏代码块里的示例不算链接）。PR 改动文档清单、门禁脚本或 CI（含 `.github/workflows/release.yml`）时必须带 `docs-approved`；具体文件见 `SENSITIVE_PATHS`。维护者需在 GitHub 手工创建 `docs-approved` 标签并配置分支保护。

个人本机规则只能用仓根的 `AGENTS.local.md` 或 `CLAUDE.local.md` 定义（二选一或都用，已被 git 忽略、不入库），并由它们指向根目录 `.personal/`：个人规则、`.personal/scratch/`、`.personal/harness/` 本地安装件都放那里，整个目录同样被忽略、不入库。不要用其他本地规则文件；这些内容只在本机生效，需要团队照做的改正式文档。

## 文档

- 产品约束 [docs/constraints.md](docs/constraints.md)、架构 [docs/architecture.md](docs/architecture.md)、已知坑 [docs/pitfalls.md](docs/pitfalls.md)
- 视觉真值 [docs/design/DESIGN.md](docs/design/DESIGN.md) 与 [docs/design/令牌.md](docs/design/令牌.md)；契约 [spec/](spec/)

安全问题不要开公开 Issue，请按 [SECURITY.md](SECURITY.md) 私密报告。
