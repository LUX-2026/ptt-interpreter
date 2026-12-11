# 同传箱（PTT Interpreter）

macOS 上的双向会议翻译工具：旁听会议时显示双语字幕；按住快捷键说话，松手后用内置音色把译文送进会议。产品定位、目标用户与设计原则见 [产品说明](PRODUCT.md)。

会议音频默认不出本机：语音活动检测、识别、说话人区分与语音合成全部在本地运行。默认唯一的外联是你自己配置的翻译服务，且只发送**文字**；显式选择「云端实时同传」后，会议音频才会发给所选服务商。

## 功能

- **旁听字幕**：捕获系统声音，实时识别并翻译，悬浮显示双语字幕；支持全屏会议，不绑定任何会议软件。
- **按住说话 / 一直说**：麦克风识别、翻译、本地合成后写入虚拟麦克风；可选「确认后发送」。
- **说话人区分**：字幕与历史按说话人标注；按设备能力自动分档降级。
- **内置多音色合成**：默认中文 MeloTTS、英文 VITS-VCTK；Kokoro 多音色可选下载。
- **原声直通**：未发言且无译音时，麦克风原声可直接进入虚拟麦克风，可在会议软件里一直选同一个输入。
- **术语表与常用语**：统一译名、修正同音误识别，支持快捷短语。
- **历史与纪要**：逐句落库，可修正译文；纪要增量生成并导出。
- **同网络看字幕**：可选，仅在本机局域网内把文本推送给手机浏览器，默认关闭。
- **云端实时同传**：与本地链路并列的显式可选项，默认本地；选择后会议音频才发给所选服务商。
- **设备能力报告与一键体检**：首启实测本机能力，说明哪些功能已启用、降级或受限及原因。

## 工作原理

**旁听链路**：系统声音（CoreAudio tap，可按应用采集）→ VAD 断句 → 本地 sherpa-onnx 识别 → 逐句判语种与方向 → 翻译（本地或你配置的 LLM）→ 双语字幕；可选朗读、说话人区分与译文流式显示。

**发言链路**：麦克风（按住说话或连续模式）→ 本地识别 → 翻译 → 本地 TTS（MeloTTS / VITS-VCTK / 可选 Kokoro）→ BlackHole 2ch 虚拟麦克风。会议软件把麦克风输入选为「BlackHole 2ch」即可收到译音；未发言且无译音时可原声直通。

两条链路共用句级流水线、取消、背压与降级规则。crate 划分、数据流与平台抽象见 [docs/architecture.md](docs/architecture.md)。

## 技术栈

Rust 2021 + Tauri v2 + Svelte 5（TypeScript、Vite、Tailwind CSS v4）；本地语音基于 sherpa-onnx（识别/合成）、Silero VAD 与 rtrb 环形缓冲；IPC 类型由 tauri-specta 从 Rust 生成。

## 隐私承诺

- 默认方案下，会议音频、识别、说话人区分、语音合成全部在本机完成。
- 默认外联是发往**你自己配置**的翻译服务的文字请求。
- 只有显式选择「云端实时同传」时，会议音频才发送给所选服务商；首次选择会告知，界面常驻方案标识。
- 局域网字幕页只在本机局域网内传文本，默认关闭。
- 无遥测、无统计、无账号体系。
- API Key 只存本地配置文件（权限 `0600`），不进日志、诊断包或配置导出。

## 系统要求

- macOS ≥ 15.0。
- Apple 芯片与 Intel 均支持；Intel 版本可构建，但未做完整实机验证，部分能力会按实测降级。
- 从源码构建需要 Xcode 命令行工具、Rust（版本见 `rust-toolchain.toml`）、Node.js 24 与 pnpm。
- 发言写入会议需要 BlackHole 2ch 虚拟声卡（可选增强；不装也能旁听与原声直通）。

## 从源码构建与运行

```bash
git clone <仓库地址> ptt-interpreter-app
cd ptt-interpreter-app

# 工具链检查 → 前端依赖 → 本地模型 → 基础检查（可重复运行）
bash scripts/bootstrap.sh

# 开发运行
pnpm -C apps/desktop tauri dev
```

`bootstrap.sh` 会下载语音模型到 `.cache/`（已校验则跳过）。只想先开发界面可加 `--skip-models`；模型也可以之后单独拉取：

```bash
bash scripts/fetch-models.sh
bash scripts/verify-models.sh
```

仓库已启用构建与开发所需的联网依赖（sherpa-onnx、genai、tauri-nspanel 等），跑完 `bootstrap.sh` 即可开发；`enable-online-deps.sh` 只用于可选安装 Playwright 冒烟依赖等单项操作。

首次开发运行需要在「系统设置 → 隐私与安全性」授予麦克风与「屏幕与系统音频录制」权限。若要在会议软件里接收译音，请安装 BlackHole 2ch，并把会议软件的麦克风输入选为「BlackHole 2ch」。

完整的开发、测试、打包与签名说明见 [CONTRIBUTING.md](CONTRIBUTING.md)。

## 测试

```bash
# Rust（推荐 nextest；没有则用 cargo test）
# 本地无模型时的推荐跑法：跳过依赖本机模型/合成夹具的用例和一条墙钟偶发用例
# （CI 会通过 speech-assets 拉取模型与夹具，排除项与这里不同）
cargo nextest run --workspace -E 'not (binary(e2e_replay) | test(/e2e_wiring_selftest_auto_pass/) | test(/e2e_wiring_selftest_fix_net_retry/) | test(/system_mt::tests::timeout_kills_and_restarts_helper/))'
# 跑全量前先准备模型与测试音频：bash scripts/fetch-models.sh && bash scripts/fetch-models.sh --only tts_fixed && bash scripts/gen-fixtures.sh
# 缺前置时 e2e_replay_* 会失败并提示先生成 fixtures（不会自动 SKIP）；细节见 CONTRIBUTING.md「测试与检查」

# 前端
pnpm -C apps/desktop test

# 提交前检查：格式、clippy、绑定漂移、平台隔离、配置真值、文档清单、前端 check/test/build（契约另跑下一行）
bash scripts/check.sh
bash scripts/check-contracts.sh
bash scripts/check-platform-isolation.sh
bash scripts/check-config-truth.sh
```

需要真实音频设备、固定签名证书或真实 Key 的 e2e（L2/L3）属本地可选，不在 CI 运行；纯 Python 的 L1 指标测试在 CI 运行。准备与运行方式见 [tests/e2e/README.md](tests/e2e/README.md)。

## 打包 DMG

```bash
# 最小包：不含模型，首启由应用下载
bash scripts/build-dmg.sh --pack minimal

# 推荐包：模型随包（先确保模型已拉取并通过校验）
bash scripts/build-dmg.sh --pack recommended

# 默认（不带 --pack）一次构建两个包
bash scripts/build-dmg.sh
```

两个包分别输出到 `dist/minimal/` 与 `dist/recommended/`，文件名为 `TongChuanXiang-<版本>-<包>-<架构>.dmg`。`--full` / `--lite` 仍可用，分别是 `--pack recommended` / `--pack minimal` 的兼容别名。默认使用本机固定的自签证书签名；没有证书时先创建：

```bash
bash scripts/make-signing-cert.sh        # 默认只预览
bash scripts/make-signing-cert.sh --apply  # 写入登录钥匙串（需你本人操作）
```

应用为本地签名、未做 Apple 公证，首次打开需要手动放行，详见下文[「首次启动（Gatekeeper）」](#首次启动gatekeeper)。换机器或换证书后，麦克风与系统音频授权需要重新授予。

需要一条命令完成「门禁 → 构建 → 产物校验 → 发布清单/SBOM」时使用 `bash scripts/release.sh`；推荐包要求同提交的 e2e 证据（本机报告或同一提交的 CI 产物 `--e2e-ci-evidence <dir>`），真机层需人工验证，完整发布流程见 CONTRIBUTING。

## 校验下载

从 Releases 下载 DMG 后，在同一目录用同名 `.sha256` 校验：

```bash
shasum -a 256 -c TongChuanXiang-<version>-recommended-universal.dmg.sha256
shasum -a 256 -c TongChuanXiang-<version>-minimal-universal.dmg.sha256
```

## 首次启动（Gatekeeper）

应用是本地签名（ad-hoc 或自签证书）、未做 Apple 公证：没有 Apple Developer ID，不购买开发者证书，也不上架分发，原因见 [docs/constraints.md](docs/constraints.md) 的 C7 与 [docs/pitfalls.md](docs/pitfalls.md) 第 10 条。因此从 DMG 安装后第一次打开会被 Gatekeeper 拦下，提示应用「无法打开」或「已损坏」。按下面步骤放行，不需要终端：

1. 打开 DMG，把「同传箱」拖进「应用程序」。
2. 从「应用程序」打开；系统拦一次时，去 系统设置 → 隐私与安全性 → 「仍要打开」。
3. 授予麦克风与「屏幕与系统音频录制」。

第 2 步的「仍要打开」按钮只在尝试打开后的短时间内出现；没看到就回到第 2 步重新打开一次。每次重新下载 DMG 覆盖安装（升级）后，新包都会重新带上隔离属性，需要再做一次放行；系统不会沿用上一次的选择。升级：退出同传箱 → 打开新 DMG，把「同传箱」拖进「应用程序」替换旧版本 → 按首次打开的第 2 步再放行一次；设置与历史保留。新版签名身份会变，升级后如果麦克风或系统音频没有数据，到「系统设置 → 隐私与安全性」确认两项权限仍然开启，关掉再打开一次。

如果系统设置里始终不出现按钮，或直接提示「已损坏」，按 [docs/pitfalls.md](docs/pitfalls.md) 第 10 条处理，那里也记录了最后手段的终端命令。

可检查签名状态：

```bash
codesign -dv --verbose=4 "/Applications/同传箱.app"
```

输出里的 `Signature=adhoc`（或本机自签证书名）与 `TeamIdentifier=not set` 说明这是本地签名；`Identifier=com.local.tongchuanxiang` 应与应用一致。放行后仍需在「系统设置 → 隐私与安全性」授予麦克风与「屏幕与系统音频录制」权限，否则旁听与发言链路无法工作。

## 界面截图

![字幕窗运行中（演示数据）](docs/images/subtitles.png)

字幕窗在听链路运行时的样子：对方的话实时翻译成字幕，自己说的话翻译后发出。截图用合成演示数据渲染，不含真实会议内容。

## 排查问题

启动失败、没有声音、字幕为空、模型下载失败、签名或权限异常时，先查 [docs/pitfalls.md](docs/pitfalls.md)。本机环境自检：

```bash
bash scripts/doctor.sh
```

## 已知限制

- 自签名、未公证：首次打开需要手动放行。
- Intel Mac 未做完整实机验证；能力与性能以首启实测为准。
- v1 不做声音克隆，音色来自内置 TTS；云端实时同传为显式可选方案。
- 本地模型质量低于顶级云服务，定位为句级准同传。
- 会议软件兼容性主要在 Zoom 上验证；共享屏幕时字幕窗对他人是否可见未验证，建议共享单个窗口。
- 端到端测试依赖模型、签名证书与音频设备，普通单元测试不依赖这些。
- 模型权重与语料许可见 [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md)；部分模型仅限个人非商用场景，分发前请自行复核。

## 贡献

欢迎提交 Issue 与 Pull Request。开发环境、命令、契约先行规则与 PR 流程见 [CONTRIBUTING.md](CONTRIBUTING.md)；安全问题请按 [SECURITY.md](SECURITY.md) 私密报告。

## 许可证

[PolyForm Noncommercial 1.0.0](LICENSE)：源码公开，仅限非商业使用；商业使用需另行取得版权人许可。第三方组件、模型与音频的许可见 [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md) 与 [NOTICE](NOTICE)。
