# 架构

同传箱是 macOS 菜单栏常驻工具：Rust 负责音频、模型、状态与平台能力，Svelte 负责界面，两者只通过类型化 IPC 交互。

## 总览

```text
┌──────────────────────────── 前端（Svelte 5 + TypeScript） ────────────────────────────┐
│  主窗口 / 字幕窗 / 快捷面板 / 首启引导 / 局域网字幕页      只读状态、发命令、渲染事件   │
└───────────────────────────────────┬──────────────────────────────────────────────────┘
                                    │ tauri-specta 生成的 bindings.ts（不手改）
┌───────────────────────────────────▼──────────────────────────────────────────────────┐
│ app（apps/desktop/src-tauri）   Tauri 生命周期、命令/事件、窗口、托盘、组合根            │
│   composition/ 负责装配：配置、会话库、状态机、各链路句柄、启动顺序                      │
└──────┬──────────────┬──────────────┬──────────────┬──────────────┬────────────────────┘
       │              │              │              │              │
   ptt-core       ptt-platform-*   ptt-audio      ptt-asr/tts     ptt-translate / link
   状态机与编排    平台实现         纯音频算法      本地语音        文本翻译 / 云端同传
       │              │              │              │              │
   ptt-store       ptt-platform     ptt-diar       ptt-langid     ptt-minutes / models
   会话库与配置      trait 抽象      说话人聚类      逐句语种        纪要 / 模型下载校验
```

## 目录

| 路径 | 内容 |
|---|---|
| `crates/` | Rust 业务与平台 crate（见下表） |
| `apps/desktop/src-tauri/` | Tauri 应用、组合根、IPC、窗口与平台装配 |
| `apps/desktop/src/` | Svelte 5 前端：`windows/` 各窗口入口、`lib/` 状态与组件、`styles/` 设计令牌 |
| `spec/` | 契约：IPC、配置 schema、错误码、状态机、音频管线、平台抽象、打包、测试 |
| `docs/` | 约束、架构、坑清单与设计真值 |
| `scripts/` | 构建、测试、契约检查、模型与打包脚本 |
| `tests/` | 跨 crate 测试与 `tests/e2e/` 本地端到端测试（可选） |
| `assets/` | 品牌图标、随包第三方许可文本、允许入 git 的小体积测试音频 |

前端目录划分与窗口入口约定见 [前端目录说明](../apps/desktop/src/README.md)。

## Crate 地图

| crate | 职责 | 不负责 |
|---|---|---|
| `ptt-core` | 状态机、会话编排、上下文、热词、配置模型、事件总线；只依赖 trait 与共享类型 | 具体平台 API、模型推理、数据库 |
| `ptt-platform` | 平台 trait、错误类型、`PlatformCaps`；`feature = "mock"` 提供内存实现 | 任何系统 API |
| `ptt-platform-macos` | v1 平台实现：CoreAudio process tap、麦克风、虚拟麦写入、热键、权限、NSPanel、托盘、系统朗读、系统翻译 helper | 业务规则 |
| `ptt-platform-windows` | 占位实现：能力返回 `Unsupported`，为未来平台保留位置 | — |
| `ptt-audio` | 重采样、环形缓冲、抖动缓冲、降噪、冷却防回灌、分段与 VAD 前后处理（纯算法） | 设备 IO |
| `ptt-asr` | `AsrProvider` 与 sherpa-onnx 实现：VAD、流式草稿、定稿、标点 | 翻译与界面 |
| `ptt-tts` | `TtsProvider`：MeloTTS / VITS-VCTK / Kokoro / 系统 TTS 适配与变速不变调 | 播放设备 |
| `ptt-diar` | 说话人嵌入与增量聚类、离线回填 | 音频采集 |
| `ptt-langid` | 逐句语种判定（限定 zh/en） | 翻译方向决策 |
| `ptt-translate` | LLM 客户端、多服务商适配、重试与熔断、提示词组装 | 云端实时会话 |
| `ptt-link` | 云端实时同传客户端（Gemini Live 双模式；豆包 AST 契约预留）、认证、转写装配、重连与限流 | 平台 API |
| `ptt-store` | 会话库（SQLite / rusqlite）、配置读写与迁移 | 业务状态机 |
| `ptt-models` | 模型清单、sha256 校验、镜像下载与修复 | 模型推理 |
| `ptt-capability` | 硬件检测、首启自测、档位决策、设备能力报告数据 | 界面渲染 |
| `ptt-minutes` | 增量纪要（diff-ops）、会议背景、去重与 token 上限、Markdown 导出 | 翻译主链路 |
| `app`（`src-tauri`） | Tauri 入口、命令与事件、窗口管理、组合根装配 | 业务规则与算法 |

## 依赖方向

```text
app → { core, platform, platform-*, audio, asr, tts, diar, langid, translate, link, store, models, capability, minutes }
实现 crate 按需依赖 core（共享类型/常量）与 platform（trait）；audio、asr、diar、langid、models、minutes 不依赖二者
platform-* → platform（只依赖 trait）
core → platform（只用 trait 与 PlatformServices）
```

规则：

- `core` 不得依赖任何实现 crate；实现 crate 之间不得互相依赖，需要协作时由 `core` 或 `app` 编排。
- 业务 crate 不得出现平台 API 或 `cfg(target_os)`；平台条件编译只允许出现在 `src-tauri/src/platform.rs` 工厂。
- 前端不做平台判断，只读后端提供的 `platform_caps`。
- 以上规则由 `scripts/check-platform-isolation.sh` 自动检查。

## 数据流

### 旁听（系统声音 → 字幕）

```text
系统音频 → CoreAudio process tap（排除本进程）
        → 重采样/抖动缓冲 → VAD 分段
        → 流式草稿 ASR → 定稿 ASR → 标点
        → 逐句语种判定 → 翻译（本地/云端文本 LLM）
        → 字幕事件（原文/译文/说话人/状态）
        → 可选 TTS 朗读 / 历史入库 / 纪要
```

- 采集可来自系统声音、房间麦克风或两者合流（`listen.source = system | room | both`）。
- 识别、翻译、字幕不丢；积压时只允许丢朗读，并提供补读入口。
- 说话人区分按设备档位降级；不可用时回落为「我/对方」。

### 发言（麦克风 → 虚拟麦克风）

```text
麦克风 → 重采样 → VAD → ASR → 语种/方向判断 → 翻译
      → TTS 合成 → 重采样到设备采样率 → 虚拟麦克风写入
```

- 发言方式：按住说话、一直说、点击开始/结束；可选「确认后发送」。
- 未发言且无译音时，原声可直通虚拟麦（`speak.passthrough = auto | on | off`），由唯一写入者 `VmicWriter` 保证不叠加。
- BlackHole 2ch 是可选增强；未安装时给出安装引导，不静默失败。

### 云端实时同传（显式可选）

- 与本地链路并列，按方向分别选择；默认本地。
- 云端失败默认回本地并明确提示，不静默换源。
- 统一事件模型（原文/译文 partial/final、译音帧、生命周期、降级）让界面不感知方案。

### 其他链路

- 局域网字幕页：同一字幕事件流的第二个渲染端，只走本机局域网、只传文本、默认关闭。
- 纪要：消费定稿字幕，增量 diff-ops 更新，不重写整篇。
- 历史：逐句定稿即写库；支持译文修正与同场替换，纪要/导出与历史同源。

### 模型根与组合接线

模型根只由组合根构造一次，所有解析路径读同一份 `ModelRoots`（`ptt-models::roots`）；组合（`models.plan/slots/preferences`）只由 `composition/plan_svc.rs` 解释成有效计划，页面、向导、自检与下载守卫都读这份计划。

| 环 | 位置 |
|---|---|
| 入口 | `build_services`（生产，先读 `app.path().resource_dir()`；装配后调用 `plan_svc::repair_and_persist` 修复悬空槽/偏好，只读配置不写）、集成测试夹具 |
| 装配点 | `composition::model_roots::for_app` → `Services::model_roots`（`detect_pack` 读 `model-pack.json`，`resolve_member` 按成员取根）；`plan_svc::effective`/`set_plan`/`prepare_delete`，配置存取经 `ConfigService` |
| 真实实现 | 推荐包 `profiles.recommended` 全部成员（vad/asr/asr_stream/punct/spk_embed/tts_melo/tts_vctk）就地读 `<Resources>/models`：每个成员经 `resolve_member` + 清单 `artifact.name` 取精确路径（`sherpa_paths`、TTS `from_dir`、speaker 提取器同源，不扫目录）；最小包/开发覆盖读用户根。`ipc_models`（status/download/delete/set_plan）、`ipc_settings` 自检、`ipc_preflight`、`selftest::real_env`、设置页模型页/向导/音色槽都读注入的根与有效计划；写入/删除只落用户根 |
| 断言 | `roots.rs`（包标记、成员解析、冷启动）、`plan_svc` 单测、`composition/model_roots.rs`、`models_svc.rs`（就地读/重装失败/诱饵）、`asr/tests/exact_member_resolution.rs`、`ipc_models` 删除/暂停行、`e2e_model_roots.rs`、`e2e_wiring_models.rs`、前端模型页测试 |

`dev_override`（`PTT_MODELS_DIR` / `.cache/models`）置位时只读该目录，不回退 `user_root` / `bundled_root`；包探测照常但不产生 bundled 来源。删除计划内非核心成员时先写新 `custom` 计划再删文件；删除失败把旧计划写回（显式补偿，不跨存储做事务）。随包有副本的用户副本、或计划外追加模型，删除不影响计划。

### 第三方许可接线

| 环 | 位置 |
|---|---|
| 入口 | 设置二级页「关于」的「第三方许可」按钮（`AboutPage.svelte` → `SubpageServices.openLicenses`） |
| 装配点 | `ipc_settings::licenses_open`（`collect_commands!` 注册）；资源目录 `licenses/third-party-notices.html` |
| 真实实现 | `find_licenses_notices` 定位文件，`platform::open_path` 交系统默认应用打开；缺失返回 `rejected:licenses_missing`；notices 由 `scripts/gen-licenses.sh` 读清单、`Cargo.lock`、生产依赖 LICENSE 文件、前端依赖与 `assets/licenses/` 生成 |
| 断言 | `ipc_settings` 单测 `licenses_notices_is_found_in_resources_licenses_only`；`subpages.test.ts` 关于页入口；`scripts/gen-licenses.sh --check-docs`；`scripts/build-dmg.sh` 产物校验 |

`third-party-notices.html` 只在打包时由 `scripts/gen-licenses.sh --notices` 生成，源码树不含该文件。

### 诊断报告：安装包与模型来源（验收 41）
| 环 | 位置 |
|---|---|
| 入口 / 装配 / 实现 / 断言 | 关于页 `pack_plan_get`（`AboutPage.svelte` → `SubpageServices.packPlan`）、`export_diagnostics` 的 `pack_plan` 与摘要「安装包与模型计划」一节（`DiagExportBox.svelte`）、`health_check` 的 `pack_plan`；`ipc_diag::collect_blocking` 从 `Services.model_roots` + 内嵌清单构造，`collect_commands!` 注册 `pack_plan_get`；`pack_plan_facts` 按 `plan_svc::effective(models.plan/models.slots)` 的选择调 `ptt_models::plan::build_plan`，来源取 `ModelRoots::sealed_member`，就绪按成员各自的根探测，只输出包型、清单 id、来源与状态固定枚举，不含路径、识别/翻译文本或密钥；`ipc_diag::tests::pack_plan_*`、`tests/e2e_wiring_diag.rs`、`PackPlanFacts` 与关于页组件测试 |

## 契约与真值

| 对象 | 真值文件 | 生成/检查 |
|---|---|---|
| IPC 命令、事件、错误码 | `spec/ipc.md` + `spec/ipc/*.md`、`spec/errors.md` | `scripts/check-contracts.sh`、`scripts/check-contract-drift.sh` |
| 配置键、默认值、范围 | `spec/config.schema.json` | `scripts/check-config-truth.sh`、设置页默认值生成检查 |
| 状态机 | `spec/state-machine.md` + 分册 | 代码与测试对照 |
| 音频管线 | `spec/audio-pipeline.md` + 分册 | 代码与测试对照 |
| 数据库 | `spec/db.sql`、`spec/migrations.md` | 迁移测试 |
| 模型清单 | `spec/models-manifest.json` | `scripts/fetch-models.sh`、`scripts/verify-models.sh` |
| 模型计划（recommended/minimal） | `spec/models-manifest.json` 的 `profiles` + `crates/models/src/plan.rs` | `plan.rs` 单测、`scripts/check-model-plan.sh`、`scripts/lib/model-plan.sh` |
| 模型许可与署名 | `spec/models-manifest.json` 的 `license` + `assets/licenses/` | `scripts/gen-licenses.sh --check`、`--check-docs` |
| 模型计划持久化（plan/slots/preferences） | `spec/config.schema.json` 的 `models` + `composition/plan_svc.rs` | `plan_svc` 单测、配置迁移用例、`spec/ipc/04-settings-subpages.md` |
| 前端 IPC 类型 | `apps/desktop/src/lib/bindings.ts`（生成物） | `scripts/gen-bindings.sh --check` |
| 视觉令牌 | `docs/design/令牌.md`、`docs/design/DESIGN.md` | `scripts/check-tokens.py` |

数据库与配置迁移文件的命名和格式约定见 [迁移目录说明](../migrations/README.md)。

改行为时先改 `spec/`，再改代码，同一次提交跑契约检查。前端不得手改 `bindings.ts`。

## 关键取舍

- **Tauri v2 而非 Electron**：包体小、内存低，Rust 可直接调用 CoreAudio 与 sherpa-onnx；代价是 macOS 私有 API 需通过 `tauri-nspanel` 等依赖实现。
- **默认语音全本地、文本才上云**：默认方案下音频不出本机，满足隐私与离线可用；云端实时同传是显式可选项，首次告知确认后才上行音频。代价是安装包大、本地模型质量低于顶级云服务。
- **平台抽象而非条件编译**：业务 crate 与前端不感知平台；新增平台只需实现 `platform-*` 与工厂。
- **契约先行**：IPC、配置、错误码、状态机以 `spec/` 为唯一真值，避免前后端与文档漂移。
- **可选能力必须可见、可覆盖、可恢复**：设备分档、原声直通、云端方案都显示当前选择与原因，允许手动覆盖并恢复自动。
- **模型交付分层**：推荐包成员随包就地读，最小包首启按计划下载，组合外模型按需下载；两包共用同一套计划与首启逻辑。
- **不升级锁定依赖**：Tauri、Svelte、sherpa-onnx、rtrb、tauri-nspanel 等按锁文件版本使用；升级走单独变更并跑完整检查。

## 前端窗口

| 窗口 | 用途 |
|---|---|
| `main` | 设置、历史、术语表、诊断、设备能力与状态 |
| `overlay` | 会中字幕窗（半透明、置顶、非激活） |
| `panel` | 菜单栏快捷面板：状态、发言方式、常用方案、出口 |
| `wizard` | 首启引导：权限、设备、虚拟麦克风、翻译服务 |
| `close-hint` | 首次关窗后的一次性轻提示（菜单栏图标下方，按需创建、关闭即销毁） |

局域网字幕页（`apps/desktop/src-tauri/assets/lan-captions/index.html`）是随包静态资源，由本地 HTTP 服务提供给手机浏览器，不是 Tauri 窗口。

视觉与组件规范见 [docs/design/DESIGN.md](design/DESIGN.md) 与 [docs/design/令牌.md](design/令牌.md)。
