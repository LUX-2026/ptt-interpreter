# 第三方许可与署名

本项目以 PolyForm Noncommercial 1.0.0 发布（见 [LICENSE](LICENSE)）；下列第三方组件各自保持其原许可。本文登记随仓库或随安装包分发的第三方组件、模型、音频与工具，以及它们的许可与署名要求。许可以各上游实际文本为准；本文不是法律意见。随安装包分发的许可正文与署名见 [随包许可正文说明](assets/licenses/README.md)。

## 1. Rust 与前端依赖

- Rust 依赖的完整传递清单由 `Cargo.lock` 固定；许可白名单由 `deny.toml` 约束，`cargo deny check licenses` 是机器门禁。
- 前端依赖见 `apps/desktop/package.json` 与 `pnpm-lock.yaml`；可用 `pnpm -C apps/desktop licenses list` 生成清单。
- 如本机安装了 `cargo-about`，可运行 `bash scripts/gen-licenses.sh --write` 生成机器可读的完整清单 [THIRD_PARTY_LICENSES.generated.json](THIRD_PARTY_LICENSES.generated.json)（包数 + 每包的 name / version / SPDX）；`bash scripts/gen-licenses.sh --notices` 生成随包 `third-party-notices.html`（模型署名 + 许可正文 + Rust 依赖正文），两包都带。

<!-- GEN-LICENSES:COUNT -->Rust 第三方包数量：506（生产依赖 normal+build；与 `cargo tree` 同目标的 union 一致）<!-- /GEN-LICENSES:COUNT -->

主要直接依赖（均为宽松许可）：

| 组件 | 许可 | 用途 |
|---|---|---|
| Tauri 2 / tauri-specta / tauri 插件 | Apache-2.0 OR MIT | 桌面壳、IPC 类型生成、单实例、自启、macOS 权限 |
| tauri-nspanel | MIT | 非激活菜单栏弹层与全屏浮层（git 依赖，按锁文件版本） |
| Svelte 5 / Vite / Tailwind CSS / shadcn-svelte（bits-ui） | MIT | 前端框架、构建与组件 |
| tokio / serde / tracing / reqwest | MIT OR Apache-2.0 | 异步运行时、序列化、日志、HTTP |
| genai | MIT OR Apache-2.0 | 多服务商 LLM 协议适配 |
| sherpa-onnx（Rust 绑定与运行时） | Apache-2.0 | 本地语音推理 |
| rusqlite | MIT | 会话库 |
| jiff | MIT OR Unlicense | Local timezone offset and build timestamp (replaces chrono, see RUSTSEC-2026-0543) |
| rubato / rtrb / signalsmith-stretch | MIT OR Apache-2.0 / MIT | 重采样、实时环形缓冲、变速不变调 |
| objc2 / objc2-core-audio / objc2-foundation | MIT / Apache-2.0 / Zlib | macOS 平台实现 |
| global-hotkey / cpal（按锁文件版本） | MIT OR Apache-2.0 | 全局热键、音频设备 |

## 2. 语音模型与虚拟驱动

`spec/models-manifest.json` 是模型、大小、sha256 与下载源的唯一清单；本节必须与清单每个模型的 `license.id` / `license.notice` 逐字一致（`scripts/gen-licenses.sh --check-docs` 在 CI 校验）。随包许可正文与生成的 `third-party-notices.html` 见 [随包许可正文说明](assets/licenses/README.md)。

| 模型 / 组件 | 清单 id | 许可 | 用途与署名（与清单 `license.notice` 一致） |
|---|---|---|---|
| Silero VAD | `vad` | MIT | Silero VAD © Silero Team（MIT） |
| SenseVoice-Small（int8） | `asr` | LicenseRef-FunASR-Model-License-1.1 | SenseVoice-Small © FunAudioLLM / FunASR（FunASR Model License 1.1；代码 MIT） |
| X-ASR 480ms 流式 zipformer | `asr_stream` | Apache-2.0 | X-ASR © Gilgamesh-J（Apache-2.0） |
| ct-transformer 标点 | `punct` | Apache-2.0 | ct-punc © FunASR（Apache-2.0） |
| CAM++ / 3D-Speaker | `spk_embed` | Apache-2.0 | 3D-Speaker CAM++ © Alibaba 3D-Speaker（Apache-2.0） |
| Kokoro-82M（int8） | `tts_fixed` | Apache-2.0 | Kokoro-82M © hexgrad（Apache-2.0）；训练音频含 Koniwa tnc（CC BY 3.0）与 SIWIS（CC BY 4.0） |
| MeloTTS（vits-melo-tts-zh_en） | `tts_melo` | MIT | MeloTTS © MyShell.ai（MIT） |
| VITS-VCTK（vits-vctk） | `tts_vctk` | Apache-2.0 | VITS-VCTK © csukuangfj（Apache-2.0）；VCTK Corpus © CSTR, University of Edinburgh（CC BY 4.0，已转换为 VITS） |
| BlackHole 2ch 0.7.1 | `driver` | LicenseRef-BlackHole-Official-Binary-All-Rights-Reserved | BlackHole 2ch 官方 pkg © Existential Audio Inc.（All rights reserved，不得再分发）；源码 GPL-3.0 |

说明：

- **SenseVoice 取严**：ModelScope 卡片标注 Apache-2.0，Hugging Face 权重卡标注 `other` 并指向 `MODEL_LICENSE`（FunASR Model License 1.1）；本文按更严格的 FunASR 协议处理，同时保留代码 MIT 署名。协议 2.2 要求注明出处、作者并保留模型名称，已完成。
- **ct-punc / CAM++**：模型卡为 Apache-2.0；同样满足 FunASR 的署名要求，随包正文为 `assets/licenses/Apache-2.0.txt`。
- **X-ASR**：Apache-2.0，无 NOTICE 文件，使用模型卡署名行；随包正文为 `assets/licenses/Apache-2.0.txt`。
- **Kokoro 训练语料**：Apache-2.0 权重之外，卡片说明 v1.0 训练音频含 Koniwa `tnc`（CC BY 3.0）与 SIWIS（CC BY 4.0），署名已进入清单 `license.copyright` 与 `license.notice`，并出现在 notices。
- **VCTK**：转换模型为 Apache-2.0，VCTK Corpus 0.92 为 CC BY 4.0；正文与 CSTR / University of Edinburgh 署名见 `assets/licenses/VCTK-CC-BY-4.0.txt`。
- **BlackHole**：只引导到官方下载页并提供 sha256 校验；**官方编译产物与安装包为 All rights reserved，不得再分发**，DMG 内不再附带 `BlackHole*.pkg`。`driver` 的 notices 条目只给归属行与“不在本安装包内分发”说明，不附官方 pkg 正文。
- 评测语料（AliMeeting、AISHELL-4 等，CC BY-SA 4.0）仅用于本地评测，**不随仓库或安装包分发**；如发布其衍生成果，须按 CC BY-SA 4.0 署名并以相同协议共享。

## 3. 音频

| 资产 | 许可 / 来源 | 说明 |
|---|---|---|
| `tests/audio-golden/*.wav`、`tests/audio-golden/eval/*.wav`、`tests/audio-golden/lid/*.wav` | 本项目使用 Kokoro-82M（Apache-2.0）合成 | 不是真人录音；用于单元测试与评测夹具。 |
| `tests/fixtures/synthetic/*.wav` | 本项目使用 Kokoro-82M 合成，生成后不入 git | 由 `scripts/gen-fixtures.sh` 生成；不随仓库分发。 |
| 默认音色参考音 | 不随公开仓库分发 | 公开树不包含用户提供的原声样本；如需使用，请自行准备并确认来源许可。 |

## 4. 字体

应用只使用系统字体栈（`-apple-system`、`PingFang SC`、`Helvetica Neue`、`SF Mono` 等），仓库不包含字体文件，也无需随包分发字体许可。

## 5. 内置工具

| 组件 | 许可 | 说明 |
|---|---|---|
| `.claude/skills/setup-harness/` | Apache-2.0 | 可选的协作规范生成 skill，作者自有，随本仓库以 Apache-2.0 发布；项目构建、测试与运行不依赖它。 |

## 6. 不随仓库分发的内容

- 模型权重、评测语料、安装包、用户音频与密钥。
- 仅用于本地评测的第三方语料。
- 个人配置、日志、诊断包与签名材料。

如新增随包组件、模型或音频，请在同一次变更中更新本文与 `assets/licenses/` 中的许可正文，并确认 `deny.toml` 与模型清单保持同步。
