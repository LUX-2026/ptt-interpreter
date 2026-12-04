# 第三方许可与署名

本项目以 PolyForm Noncommercial 1.0.0 发布（见 [LICENSE](LICENSE)）；下列第三方组件各自保持其原许可。本文登记随仓库或随安装包分发的第三方组件、模型、音频与工具，以及它们的许可与署名要求。许可以各上游实际文本为准；本文不是法律意见。随安装包分发的许可正文与署名见 [随包许可正文说明](assets/licenses/README.md)。

## 1. Rust 与前端依赖

- Rust 依赖的完整传递清单由 `Cargo.lock` 固定；许可白名单由 `deny.toml` 约束，`cargo deny check licenses` 是机器门禁。
- 前端依赖见 `apps/desktop/package.json` 与 `pnpm-lock.yaml`；可用 `pnpm -C apps/desktop licenses list` 生成清单。
- 如本机安装了 `cargo-about`，可运行 `bash scripts/gen-licenses.sh --write` 生成完整的 Rust 许可清单；该命令只读锁文件，不升级依赖。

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

## 2. 随包语音模型

`spec/models-manifest.json` 是模型、大小、sha256 与下载源的唯一清单。当前随包或按需下载的模型：

| 模型 / 组件 | 许可 | 用途与说明 |
|---|---|---|
| Silero VAD | MIT | 语音活动检测；保留版权声明。 |
| SenseVoice-Small（int8） | 代码 MIT；权重 FunASR Model License v1.1 | 多语种识别；须署名来源 FunASR / Alibaba Group，协议仅要求保留署名，无「非商用」条款。 |
| x-asr 480ms 流式 zipformer | Apache-2.0 | 可选流式草稿识别。 |
| ct-transformer 标点 | Apache-2.0 | 标点恢复。 |
| CAM++ / 3D-Speaker | Apache-2.0 | 说话人嵌入。 |
| MeloTTS（vits-melo-tts-zh_en） | MIT | 默认中文 TTS；许可正文随包见 `assets/licenses/MeloTTS-MIT.txt`。 |
| VITS-VCTK（vits-vctk） | Apache-2.0（转换仓库）；VCTK Corpus CC BY 4.0 | 默认英文 TTS；须署名 CSTR, University of Edinburgh 与转换者 csukuangfj。许可正文随包见 `assets/licenses/Apache-2.0.txt`、`assets/licenses/VCTK-CC-BY-4.0.txt`。 |
| Kokoro-82M（int8） | Apache-2.0 | 可选多音色 TTS；默认不随轻量包，按需下载。 |
| BlackHole 2ch 0.7.1 | GPL-3.0 | 可选虚拟声卡，作为独立安装包分发/引导安装，不链接进本应用；源码与许可见上游仓库。 |

评测语料（AliMeeting、AISHELL-4 等，CC BY-SA 4.0）仅用于本地评测，**不随仓库或安装包分发**；如发布其衍生成果，须按 CC BY-SA 4.0 署名并以相同协议共享。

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
