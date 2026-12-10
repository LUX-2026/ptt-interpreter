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

模型也可以之后单独拉取，命令见下文「1. 准备模型」；模型写入 `.cache/`（已被 git 忽略），不会进入仓库。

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
# 与 CI 相同的选组（过滤、重试、并行度都在 .config/nextest.toml 的 profile 里，需先按下文准备模型与夹具）：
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

每个 worktree 都是干净检出，`.cache`、`apps/desktop/node_modules` 与合成音频不在其中。新 worktree 建好后先跑：

```bash
bash scripts/setup-worktree.sh          # 从主检出软链上述资源；--dry-run 预览，--unlink 解链
```

- 软链是本地资源，收尾用 `--unlink` 清掉，不要提交。
- 只按路径 `git add <文件>`；共享 worktree 内不要 `git stash`、`reset`、`checkout --`、`clean`，会混掉并行改动。
- 不要在 worktree 里重跑 `pnpm install`（会替换 node_modules 软链）；直接用其中的工具。删掉 worktree 后要在主检出查共享 node_modules 有没有死链（`find apps/desktop/node_modules -maxdepth 1 -type l ! -exec test -e {} \; -print` 列出指向已删目录的项；worktree 里 node_modules 是软链，find 不下降，查了也是空的），有就在主检出 `cd apps/desktop && CI=true pnpm install --frozen-lockfile` 重链，否则 lint 起不来；`--frozen-lockfile` 不改 lockfile 与源码。
- 长命令用 `scripts/wt-run.sh` 限时并落日志；输出太大时接 `scripts/filter-cargo-output.sh`。
- 每个 worktree 用自己的 `target/`（共享编译缓存用 sccache，不要共享 `CARGO_TARGET_DIR`，会等锁）；磁盘紧张时先 `bash scripts/clean-build.sh --worktrees --dry-run` 看清单，确认后去掉 `--dry-run`：清本仓库其他 git worktree 的整个 `target/`（含 release，不含当前检出），不碰 `.secrets/` 与源码；有 cargo 在跑时拒绝执行。大块缓存另用 `--caches`：清 `.cache` 下的编译缓存，保留 sherpa 预编译库、模型与其它目录，删哪些以 `bash scripts/clean-build.sh --help` 为准；下次构建重编。

可选安装 git 钩子（只警告，不拦提交）：

```bash
bash scripts/install-hooks.sh
```

本机环境出问题时先跑：

```bash
bash scripts/doctor.sh
```

它会检查工具链、locale、签名证书、打包资源、钩子与工作区状态，并给出下一步命令。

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

## Build & Package

以下命令都是仓库内真实存在的脚本；建议先跑一次 `bash scripts/doctor.sh` 确认本机状态。

### 1. 准备模型

```bash
bash scripts/fetch-models.sh          # 计划成员（最小包首启也会走同一套下载逻辑）
bash scripts/fetch-models.sh --group all
bash scripts/verify-models.sh         # 逐个复算 size / sha256
```

模型清单是 `spec/models-manifest.json`。`profiles.recommended` 的成员缺失会阻塞推荐包；不在推荐计划内的组合外模型缺失不会阻塞打包，应用会在需要时按需下载。

### 2. 构建应用（不打 DMG）

```bash
pnpm -C apps/desktop tauri build
```

构建需要 sherpa-onnx 静态库；`bootstrap.sh` 或 `scripts/fetch-sherpa-libs.sh` 会准备 `.cache/sherpa-libs`。没有该缓存时 `cargo` 会尝试联网下载。

### 3. 打包 DMG

```bash
# 最小包：不含模型，首启由应用下载
bash scripts/build-dmg.sh --pack minimal

# 推荐包：计划成员随包
bash scripts/build-dmg.sh --pack recommended

# 不带 --pack：一次构建两个包
bash scripts/build-dmg.sh

# 只预览将执行的步骤，不构建、不签名、不写 dist/
bash scripts/build-dmg.sh --dry-run

# 构建后覆盖安装到 /Applications（一次只能装一个包）
bash scripts/build-dmg.sh --pack recommended --install
```

`--full` / `--lite` 是兼容别名，分别等于 `--pack recommended` / `--pack minimal`。

产物（每包一个 DMG）：

- `dist/minimal/TongChuanXiang-<版本>-minimal-<架构>.dmg` 与同名 `.sha256`
- `dist/recommended/TongChuanXiang-<版本>-recommended-<架构>.dmg` 与同名 `.sha256`

打包前可先跑统一就绪检查：

```bash
bash scripts/packaging-readiness.sh --no-fix
```

它逐项检查模型、静态库、签名证书与随包许可文本，给出绿/黄/红；红项会阻塞推荐包。

### 4. 签名（打包默认需要固定证书）

应用使用本地自签证书签名，未做 Apple 公证。开发运行不要求签名，但 `build-dmg.sh` 默认必须用固定证书签名；没有固定证书会直接失败，只有显式加 `--adhoc` 才回落临时 ad-hoc 签名。固定证书可以让重编译后的 TCC 授权不失效。

```bash
# 只预览，不改钥匙串
bash scripts/make-signing-cert.sh

# 真正创建证书（需要你本人输入钥匙串口令）
bash scripts/make-signing-cert.sh --apply

# 若系统反复询问 codesign 访问钥匙串，可按脚本提示放行
bash scripts/allow-codesign.sh
```

没有证书时：

- `build-dmg.sh` 会明确报错并提示先创建证书，不会悄悄用 ad-hoc 签名。
- 确实不需要稳定授权时，可显式使用 `bash scripts/build-dmg.sh --adhoc`；每次重编译后麦克风与系统音频授权都会失效，仅用于临时验证。
- 也可以用环境变量 `PTT_SIGN_SHA1=<证书 SHA-1>` 指定签名身份。

### 5. 完整发布流程（可选）

```bash
bash scripts/release.sh --pack both       # 或 --pack minimal / recommended / --arch aarch64 / --arch x86_64
```

`release.sh --pack both` 先跑打包就绪检查与同提交 e2e 门禁，再串行构建两包，对每个 DMG 跑 `scripts/verify-dmg.sh` 挂载探针，最后生成 `dist/release-manifest.json`（`model_packs[]` 记录 pack/文件名/字节/sha256）与 SBOM。

e2e 证据：L1/L2 读本机 `.cache/e2e/` 的同提交报告，或用 `--e2e-ci-evidence <dir>` 读同一提交的 CI 产物并机械重算；L3 只在推荐包（`recommended`/`both`）的 `build-dmg.sh` 预检中检查，缺失默认失败，`--allow-real-device-missing` 才放行并警告；确需跳过计算证据只能用具名的 `--allow-e2e-unverified`。没有 e2e 证据发布直接失败，只做本地安装包请用 `build-dmg.sh`；`--dry-run` 预览门禁与构建计划。

### 6. 发布流程演练（dry run）

GitHub Actions 的发布工作流 `.github/workflows/release.yml` 除了 tag 推送，还支持手动与每周定时演练；两者都只构建、不发布。也可以直接在 Actions 页面选 `release` 点 `Run workflow`。

```bash
# 指定版本，只构建最小包
gh workflow run release.yml -f version=1.0.0

# 指定版本，同时构建最小包与推荐包
gh workflow run release.yml -f version=1.0.0 -f full=true

# 不填版本：沿用 apps/desktop/src-tauri/tauri.conf.json 的版本，并同时构建最小包与推荐包
gh workflow run release.yml
```

每周一 02:23（北京时间，UTC 周日 18:23）会自动跑一次定时演练（`schedule`），与不填版本的手动演练一样构建最小包与推荐包，且从不发布；演练把两个 DMG 构建与两次探针串行执行，避免和仍在飞的 PR 抢 macOS runner。`publish` 任务只在 tag 推送（`github.event_name == 'push'`）时执行，手动与定时运行的产物只作为本次 run 的 artifacts 保留，不会创建 release。

一次成功的演练必须：`verify`（完整 CI）通过，产出 `TongChuanXiang-<version>-minimal-universal.dmg` 与 `-recommended-universal.dmg` 两个 artifact，并由 `Attest release artifacts` 生成 `SHA256SUMS`、SBOM 与 provenance 证明，全部随 run 的 `release-artifacts` 保留。

演练与 tag 发布只差一步：`Draft GitHub release` 只在 tag 推送时执行。发布页标题 `同传箱 <tag>`，正文由 `.github/release-footer.md` 生成（首段、CHANGELOG 前 3 条、两个 DMG 的同名 `.sha256`、首次打开与升级步骤、已知限制），`.sha256` 与 DMG 一起上传。推荐包的 L1/L2 证据从本次 run 的 `e2e-l1-report`、`e2e-l2-ci-junit`、`e2e-l2-realtime-junit` 重算；L3 不在自动演练内，发布时缺失会被报告而不是静默放行。

预计耗时：`prepare` 约 1 分钟，`verify`（完整 CI）约 20–40 分钟；演练时两个 DMG 串行构建（tag 发布并行），单个 job timeout 180 分钟，通常 40–90 分钟，推荐包更久。在 Actions 的 `release` workflow run 页面查看日志与 artifacts；失败时按 job 名定位：`Resolve version and check notes`（版本一致性）、`Full CI on the release commit`（测试）、`Build <pack> DMG`（打包）。

### 7. 端到端测试（本地可选）

e2e 需要模型、固定签名证书、BlackHole 2ch 与真实音频设备，CI 不运行。完整说明见 [tests/e2e/README.md](tests/e2e/README.md)。

```bash
bash scripts/e2e-setup.sh      # 建 Python 环境、构建并签名测试 app
bash scripts/e2e-doctor.sh     # 只读预检：缺什么、需要你授权哪几项
bash scripts/e2e.sh --level l1 # 纯 Python 度量库测试
bash scripts/e2e.sh --level l2 # Rust 装配测试
bash scripts/e2e.sh            # L1 + L2 + L3
```


缺授权、缺设备或缺可选模型时，对应用例会 SKIP 并写明缺项；SKIP 表示未验证，不算通过。`scripts/e2e.sh` 的退出码 0 只代表没有失败（全 SKIP 也是 0），不代表通过；发布门禁看 `bash scripts/e2e.sh --check-gate` 与报告，不看退出码。层选择与 `--list` 是同一套：`l1`/`l2`/`l3` 可单跑或组合（`--level l1,l2` 一次写出 gate 消费的同一份报告），`all` = L1+L2+L3，`l4` 只能单独跑，含 L4 的组合直接拒绝。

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

### PR 与 Issue 的语言

PR 与 Issue 的标题、正文一律用**英文**，不要中英混写；PR 模板与 Issue 模板同为英文。代码、命令、标识符、报错与界面文案可按原样引用。这条只约束 PR 与 Issue，README、docs/、spec/ 的语言按各自约定（#73 暂缓）。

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
