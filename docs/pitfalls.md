# 已知坑清单

每条包含症状、原因、正确做法与对应的自动检查。新坑请补到这里；没有自动检查的条目必须在评审或真机验收时人工确认。

## 1. macOS 授权（TCC）随签名变化

- **症状**：重编译后麦克风或系统音频录制突然无数据，系统设置里授权仍是开的。
- **原因**：TCC 授权按应用身份（bundle id + 签名）记录；ad-hoc 签名每次重编译身份都会变。
- **正确做法**：开发与打包使用固定自签证书（`scripts/make-signing-cert.sh`）；不要改 bundle id。授权后无声先查权限，不要先改代码。
- **自动检查**：`scripts/doctor.sh` 检查证书与签名状态；真机授权需人工确认。

## 2. 系统音频静音不等于没有声音

- **症状**：采集正常但连续静音，界面像卡住。
- **原因**：可能是未授予「屏幕与系统音频录制」权限，也可能只是会议无人说话。
- **正确做法**：连续约 5 秒完全静音判为「可能未授权」并提示，不报错、不重启采集。
- **自动检查**：靠真机验收；诊断页显示权限状态。

## 3. 采集到自己的译音（自环）

- **症状**：朗读或译音被系统音频捕获，形成回环或重复识别。
- **原因**：系统音频 tap 默认包含本进程输出。
- **正确做法**：tap 排除本进程；兜底用耳机、冷却窗口与相似度判断，不要盲目静音。
- **自动检查**：CoreAudio 探针示例（`cargo run -p ptt-platform-macos --example system_capture_probe`）与真机验收。

## 4. BlackHole 安装后设备不出现

- **症状**：向导装完驱动，设备列表仍没有「BlackHole 2ch」。
- **原因**：CoreAudio 守护进程未重新加载驱动。
- **正确做法**：向导的「修复」经 `osascript … with administrator privileges` 重启系统音频服务（`killall coreaudiod`），提示语先说明声音会中断 1-2 秒；失败再建议重启 Mac。设备名统一为「BlackHole 2ch」。
- **自动检查**：`vmic_logic` 的四态文案测试（只有 `driver_on_disk_not_visible` 出现「修复」）+ 流程测试（修复成功 → `ready`，取消不变，失败 → `reboot_required`）；真机安装需人工确认。

## 5. 热键松开事件丢失

- **症状**：按住说话松手后仍在录音。
- **原因**：全局热键的 Released 事件可能丢失。
- **正确做法**：必须有最长按住超时兜底（`PttTracker::max_hold_ms`），超时按松开处理。
- **自动检查**：`ptt-core` 单元测试；真机热键验收。

## 6. 事件乱序与过期代际

- **症状**：字幕或状态被旧事件覆盖，出现回跳。
- **原因**：两条链路各自独立计数，异步任务可能晚到。
- **正确做法**：每条链路带 `seq` 与 `gen`；收到 `gen` 小于当前值的事件一律丢弃，不做「尽量合并」。迟到结果在 actor 与状态机两层都要拦。
- **自动检查**：`cargo test` 中的事件顺序与代际测试。

## 7. 积压时只允许丢朗读

- **症状**：会议内容缺句，字幕与历史对不上。
- **原因**：队列满时丢弃识别段或翻译句。
- **正确做法**：识别、翻译、字幕不丢；积压时按阶梯降级，只跳朗读并保留「未朗读 / 可补读」入口；识别队列满先落盘再补识别。
- **自动检查**：`ptt-core` 积压状态机测试与 e2e 回放。

## 8. Intel Mac 未实机验证

- **症状**：Intel 机器上性能或某些能力与 Apple 芯片不同。
- **原因**：开发机为 Apple 芯片，Intel 仅保证可构建。
- **正确做法**：能力判档以首启实测为准，不按机型硬编码；Intel 允许降级并在能力报告里如实说明。
- **自动检查**：能力分档单元测试；Intel 真机项靠人工验收。

## 9. universal 构建需要两份原生库

- **症状**：universal 构建成功但某一架构运行失败，或缺静态库。
- **原因**：sherpa-onnx 与系统翻译 helper 都需要 arm64 与 x86_64 两份产物。
- **正确做法**：先运行 `scripts/fetch-sherpa-libs.sh` 取得两份静态库；`scripts/build-system-mt-helper.sh universal-apple-darwin` 分别编译后用 `lipo` 合并；打包脚本用 `lipo -archs` 断言。
- **自动检查**：`scripts/build-dmg.sh` 的架构断言。

## 10. 未签名 / 未公证应用首次打开被拦截

- **症状**：双击应用提示「无法打开」或「已损坏」。
- **原因**：应用为 ad-hoc 或自签证书签名、未做 Apple 公证，从网络下载的 DMG 带隔离属性。
- **正确做法**：三步放行：1. 打开 DMG，把「同传箱」拖进「应用程序」；2. 从「应用程序」打开，被拦时去系统设置 → 隐私与安全性 → 「仍要打开」；3. 授予麦克风与「屏幕与系统音频录制」。升级：退出 → 用新 DMG 替换 → 再走第 2 步。「仍要打开」只在尝试打开后短时间内出现（见 README「首次启动（Gatekeeper）」）。始终没有按钮或提示「已损坏」时，确认安装包来自官方 Releases，再在终端执行 `xattr -dr com.apple.quarantine "/Applications/同传箱.app"`。换机器、换证书或升级后需重新授权麦克风与系统音频。
- **自动检查**：`scripts/check-docs-manifest.py` 校验发布说明里的 DMG 名；`scripts/verify-dmg.sh` 校验 DMG 内《首次打开.txt》非空且与 `assets/首次打开.txt` 逐字一致；放行流程靠真机安装验收。

## 11. 日志与诊断包泄露用户内容

- **症状**：日志或诊断包中出现识别原文、译文、热词、会议背景或 API Key。
- **原因**：日志字段白名单与脱敏规则被绕过。
- **正确做法**：日志只写白名单字段；新增字段先判断是否会装用户文本或密钥；诊断包按白名单导出；密钥只存本地配置文件（0600），永不进日志、诊断包或配置导出。
- **自动检查**：`apps/desktop/src-tauri/src/logging.rs` 的白名单扫描测试与 `ptt-core` 脱敏测试；CI secret scan。

## 12. 手改生成的 `bindings.ts`

- **症状**：前端类型与后端 IPC 不一致，运行时字段缺失。
- **原因**：`bindings.ts` 由 tauri-specta 生成，被手工修改。
- **正确做法**：改 IPC 后运行 `scripts/gen-bindings.sh` 重新生成，不手改生成物。
- **自动检查**：`scripts/gen-bindings.sh --check`（已接入 `scripts/check.sh`）。

## 13. 配置键绕过 schema

- **症状**：设置页能写一个不存在的键，或同一键有多个写入实现。
- **原因**：先改代码后改契约，或前端自造键名。
- **正确做法**：新增或修改配置键先改 `spec/config.schema.json`，再改消费代码与界面；同一个键只允许一个权威写入实现。
- **自动检查**：`scripts/check-config-truth.sh`、`scripts/check-contracts.sh`。

## 14. 业务 crate 混入平台 API

- **症状**：业务 crate 出现 `cfg(target_os)`、CoreAudio/objc2/windows 依赖，或前端判断平台。
- **原因**：为了省事在业务层直接调用系统能力。
- **正确做法**：平台能力只经 `ptt-platform` trait；条件编译只允许出现在 `src-tauri/src/platform.rs` 工厂；前端只读 `platform_caps`。
- **自动检查**：`scripts/check-platform-isolation.sh`（已接入 `scripts/check.sh`）。

## 15. 非测试代码使用 `unwrap`

- **症状**：边界输入或环境异常时进程 panic。
- **原因**：库代码或命令处理里直接 `unwrap` / `expect`。
- **正确做法**：库 crate 用 `thiserror` 返回错误，`app` 层用 `anyhow` 加上下文；测试里允许 `unwrap`（`clippy.toml` 已放宽测试）。
- **自动检查**：`cargo clippy -- -D warnings`。

## 16. 随意升级锁定依赖

- **症状**：升级后编译失败、行为变化或 native 库不兼容。
- **原因**：Tauri、Svelte、sherpa-onnx、rtrb、tauri-nspanel 等版本互相锁定。
- **正确做法**：不顺手升级；升级走单独变更，一次一个，读变更日志，跑完整检查与相关真机项。
- **自动检查**：`Cargo.lock` / `pnpm-lock.yaml` 代码评审；`scripts/check.sh` 与测试。

## 17. 模型或音频进入 git

- **症状**：仓库体积暴涨，clone 变慢。
- **原因**：把模型权重、合成音频、安装包提交进仓库。
- **正确做法**：模型由 `scripts/fetch-models.sh` 下载并按清单校验；音频只允许 `tests/audio-golden/` 等小样本；安装包与 `.cache/` 不入库。
- **自动检查**：`.gitignore` 与评审；`scripts/verify-models.sh` 校验模型。

## 18. shell 的隐式边界：多字节、环境变量与 SIGPIPE

- **症状**：脚本报 `unbound variable`（尤其是 `$NAME，`、`$ID）` 这类写法）；或同一个自检本机通过、CI 输出为空且退出 1，被调用的脚本根本没运行；或选组判定成「不涉及 Rust」、Rust 作业整组被跳过，日志里先出现 `grep: write error: Broken pipe`。
- **原因**：macOS 自带 bash 3.2 把多字节字符的首字节并入变量名；Linux 单个环境变量上限 128 KiB（macOS 高得多），超限时整个 exec 失败；`set -o pipefail` 下 `产生方 | grep -q 模式`，`grep -q` 命中一行就退出，写端收到 SIGPIPE（退出码 141），整条管道被判失败——是否触发取决于时序，小输入侥幸通过、真实 PR 才暴露。
- **正确做法**：变量后接中文或全角标点时一律写 `${NAME}`；大输入走临时文件或 stdin，必须用变量时把总量压到 100 KiB 以内；不要用管道给 `grep -q` 收尾——有现成列表时用 here-string `grep -q 模式 <<< "$list"`，必须用管道时先存进变量（`x="$(... || true)"`）再判空。判定「某组是否被跳过」的脚本要带一个撑满管道缓冲的回归用例。
- **自动检查**：`scripts/check-shell-var-encoding.sh`（已接入 `scripts/check.sh`）；`scripts/ci-changed-groups.sh --selftest` 的管道用例同时卡住 64 KiB 管道缓冲、环境变量上限与 SIGPIPE 时序。

## 19. 命令与测试挂死

- **症状**：CI 或本地测试长时间无输出，最终超时。
- **原因**：等待 `recv`、子进程或网络没有超时。
- **正确做法**：异步等待包 `tokio::time::timeout`；脚本用 `scripts/lib/common.sh` 的 `with_timeout`；单 crate 测试与检查脚本设置合理上限。
- **自动检查**：CI 超时与 `scripts/check.sh`。

## 20. 测试「变绿」但没测到东西

- **症状**：注释掉被测代码或把断言改反，测试仍然通过。
- **原因**：测试只跑通路径、没有有效断言，或错误被吞掉。
- **正确做法**：改动核心逻辑时做变异自检（注释被测代码或反转断言，测试必须变红）；错误分支必须有断言。
- **自动检查**：`scripts/mutation-check.sh`（本地可选）；代码评审。

## 21. e2e 依赖模型、签名与音频设备

- **症状**：新机器上 e2e 直接失败或大量 SKIP。
- **原因**：e2e 需要模型、固定签名证书、BlackHole 与真实音频设备。
- **正确做法**：e2e 属本地可选；先跑 `scripts/e2e-setup.sh`、`scripts/e2e-doctor.sh`；缺模型或设备时用例应 SKIP 并写明缺项，不得伪装通过。
- **自动检查**：`scripts/e2e-doctor.sh`；CI 不跑 e2e。

## 22. 全屏会议上的浮层

- **症状**：字幕窗在其他应用全屏时不可见，或点击会抢走会议焦点。
- **原因**：普通窗口无法覆盖其他应用的全屏 Space，激活会抢焦点。
- **正确做法**：使用非激活 `NSPanel`（`tauri-nspanel`）+ Accessory 激活策略；创建失败时降级为顶部字幕条或普通置顶窗口。
- **自动检查**：真机全屏验收；`scripts/check-platform-isolation.sh` 保证平台代码位置正确。

## 23. 蓝牙耳机采样率漂移

- **症状**：戴蓝牙耳机开麦后，字幕一直等不到识别结果，或译音速度不对。
- **原因**：耳机从 A2DP 切到 HFP 会改变采样率；系统音频 tap 的声明格式与实际时钟可能不一致。
- **正确做法**：采样率取聚合设备的 `NominalSampleRate`，并在格式变化时重建；不要把蓝牙耳机麦克风当作时钟设备。
- **自动检查**：CoreAudio 探针与真机验收。

## 24. 界面审查只过视觉，不过 spec 与副作用

- **症状**：引导第 2 步出现了只该在「首次发言或进入设置」时出现的一次性确认卡；截图走查看不出问题，合并后才发现它提前写死了 `devices.virtual_mic_ack`，到会时该出现的提醒永久消失。
- **原因**：审查只对令牌、对齐与「能不能过」，把 `spec/` 当背景，没有逐条核对「这页允许出现哪些卡片、按钮」；按钮写入哪个状态、何时写，也没列出来；审查不可复现，也没有证据要求。
- **正确做法**：改界面按 `spec/engineering.md` §10 逐页过，每个方向留 spec 行号与截图或测试证据，缺证据视为未审；每个按钮写清它写入的配置键/一次性标记与调用链。
- **自动检查**：组件测试覆盖「不该出现的页面不出现」与副作用断言；`PR self-check` 校验 `## UI` 里的 GitHub 截图与页面标题，语义与视觉质量靠评审；没有证据的 UI 改动不得合入。

## 25. 新增写入点，漏掉读取方

- **症状**：给持久化状态加了新写入点（导入配置、清除设置、切换计划等），界面与运行期仍显示旧值，直到下一次无关事件才恢复；或偏好回落后运行期引擎仍指向旧模型。
- **原因**：同一状态有两份真值（落盘与内存），写入点只改了自己知道的那份；审查按模块读代码，没按「一次写入 → 所有读者」核对。
- **正确做法**：每个写入点先列出读取方（入口判定、托盘/横幅、运行期引擎、其它窗口），写明各自刷新时机，并同批写入派生键（如偏好与 `voice.*_engine`）；契约文档把触发时机写成清单，代码按清单接线。
- **自动检查**：每个触发点一条回归测试（写入后读取方立即得到新值）；派生键一致性由 `check-contracts.sh` / `check-config-truth.sh` 对账。

## 26. 用放宽门禁换绿

- **症状**：CI 红了，PR 里多出一行 `#[allow(clippy::unwrap_used)]`、一个裸 `#[ignore]`、一个调窄的选组规则，或一个改松的阈值；测试「通过」了，但没有新行为被验证。
- **原因**：把红灯当噪声而不是信号；审查只看结果，不看测试改了什么。
- **正确做法**：放宽必须有说明：正文写 `Test changes: <放开什么、为什么、哪条测试补上>`；能补测试先补；阈值只因口径变化而改，并给前后数据。
- **自动检查**：`PR self-check` 对新增 `#[allow]`（含 `#![allow]`、多 lint 与 `all`/`warnings`）、`[workspace.lints]`、`clippy.toml`、CI 选组文件、裸 `#[ignore]`、`#[cfg_attr(…, ignore)]`、`.only`/`.skip`/`.todo` 与删测试判红，并要求足够具体的 `Test changes:` 行。

## 27. 生成物依赖本机 locale

- **症状**：`gen-licenses.sh --check` 在一台机器上绿，换台机器、`Cargo.lock` 没动就红；diff 里全是同名包换位置。
- **原因**：生成时 `sort` 没固定 locale。带 locale 的 collation 大小写不敏感，`Inflector` 排到小写包之后；C locale 按字节排，它在最前。清单写着「可逐字节复现」，实际只在生成机上成立。
- **正确做法**：要逐字节比较的生成物，脚本里固定 `LC_ALL=C` 并在同一提交重新生成；只变顺序的 diff 先按 `name@version@license` 排序确认集合没变，再提交。
- **自动检查**：本机 `check.sh --full` 在装有 cargo-about 时跑 `gen-licenses.sh --check` 与 `--selftest`；CI 静态作业只跑不依赖 cargo-about 的 `--check-docs`，这类漂移靠本机门禁兜底。

## 28. 排队超时被取消，不是测试失败

- **症状**：macOS job 在 PR 上红叉，点进去 `conclusion` 是 `cancelled`、`runner_name` 为空、日志 404；同一提交本地全绿，重跑就过。
- **原因与正确做法**：macOS runner 容量争用：账号可用并发下界实测为 4（4 条分支同时起跑都能拿到 runner；官方未写明上限），但仍会排队，排太久未分到 runner 就会被取消（实测 13m26s 与 15m02s 各一次，`runner_name` 为 `null`）。一个 Rust PR 占 1 个 macOS job（lint、`ci`、`realtime` 在同一步骤序列里顺序跑，`realtime` 不再有干净 VM：它开始偶发红时先怀疑上一步留下的后台进程或 `target/` 状态，别加 `retries` 盖过去），A push to `main` takes 1 macOS slot only when compiled or runtime-embedded paths changed (docs-only merges skip `rust` and `frontend`); each push has its own per-commit concurrency group so consecutive merges queue rather than cancelling each other—do not mistake two queued push builds for duplicate runs.演练的 DMG 构建与探针串行；仍可能与别的 run 叠加。要同时验证多个 PR 就并行开 PR：没有合并队列，各自必需检查跑完即可 squash 合入，没人要求补 main。别当测试失败改代码：`CI OK` 会输出 `::error title=Runner capacity::` 点名 job，按提示 `gh run rerun <id> --failed`。
- **自动检查**：`ci-ok` 的 capacity 分支（`runner_name` 为空且结论为 `cancelled`/`failure`/`abandoned`）。容量本身不可控，这条只保证红叉可解释、可恢复。

## 29. 公开仓里 `pull_request_target` 起不来

- **症状**：workflow 在 PR 上显示 `startup_failure`，零 job、无日志、`gh run rerun` 拒绝重跑；门禁从此静默失效，PR 照常合入。
- **原因与正确做法**：本组织的**公开仓**不启动 `pull_request_target`：同一批 workflow 在私有仓全绿，翻转可见性后 3 分钟内全红，最小裸 `on: pull_request_target` 也复现（2026-12-07 实测，两个一次性仓库；API 读不到组织策略）。别改 YAML。改用 `pull_request`，检查器仍从 **base 提交**取，再设为必需：检查不出现同样禁止合入，PR 删掉 workflow 也过不去；改 workflow 或检查器本身要 `docs-approved`。
- **自动检查**：`docs-manifest` 的 `SENSITIVE_PATHS`（含 `pr-check.yml` 与 `pr-body-check.py`）要求 `docs-approved`；检查缺失由必需检查拦住。

## 30. 同一次失败的两条事件不是同时可见

- **症状**：e2e 偶发红，断言「给出权限错误」失败；出错现场的状态事件（如 `passthrough_state off/no_mic`）已经在列表里，错误事件还不在。本机单跑必绿，只在 CI 并行（`ci` profile，`retries = 0`）时出现（run 48071190577）。
- **原因**：一次失败分两条事件上报：先同步发状态事件（`SpeakMicSink::failed` 里的 `set_mic_ok(false)`），再取配置/状态锁构造并发错误事件；这段间隔平时几十微秒，被调度放大到毫秒级时测试的 5ms 轮询正好落在中间。
- **正确做法**：错误事件一律用 `wait_until(…, || r.has_error(…))` 等，不紧跟另一个事件的等待立即断言；同一错误受 5s 同因限流，状态与错误本就不一一对应，别把两者的先后当契约。
- **自动检查**：无机械检查；评审新增 e2e 断言时按本条核对。

