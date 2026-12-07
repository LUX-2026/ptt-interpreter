# tests/e2e — 同传箱端到端测试（5 分钟上手）

用真实签名的测试 app + 真实 CoreAudio，验证“输入什么、输出什么”：wav 当“我的麦克风”说一句中文 → 确认窗 → 发送 → 译音经 BlackHole 2ch 录回 → 本地转写与断续度量比对。**已覆盖**：M1-a/M1-b（零配置旁听：系统声音→VAD→识别→翻译→字幕；夹带我的语言时不翻译）、M2-a/M2-b（旁听+朗读：译文经 BlackHole 2ch 录回、快速连说不堆积）、M3-a（按键翻译发言）、R2（合成声不断续）、M3-b（模式 A 不按键说英文，原声直通）、M5-a/M5-b（不翻译/直通、off 模式忽略发言键）、M4-a/M4-b（模式 B 全自动：中文逐句自动出译音、英文不翻译直接合成）、S1（手动自测五阶段 + 自测后发言链路）、M3-mic（真实 CoreAudio 麦克风 + BlackHole 16ch 数字回环，不装 H3）；M3-pin 已随确认窗退役（2026-11-15 `d4a07dc7`），用例已删；每条用例都带性能快照（CPU/内存/流水线延迟，`ptt_e2e/perf.py`）。架构、钩子与门禁见本文件与 `spec/ipc/18-e2e-hooks.md`。

**e2e L4（真实外联层，默认关闭）**：C1 纯云端旁听（Gemini 云端，translate 模式）、C2 纯云端发言（Gemini 云端，live 模式，BlackHole 2ch 录回）、C3 本地 ASR + 真实文本 LLM（本机 magpie）。只在显式 `PTT_E2E_CLOUD=1` 且用户授权时手动跑；不进 `--level all`、不进 24h 门禁；**agent 不执行**。详见文末「e2e L4」，L4 目录的边界、入口与报告隔离约定见 [L4 真实外联层说明](l4/README.md)。

## 前置条件

macOS ≥ 15.0（Apple 芯片）、已装 `uv`/`cargo`/`pnpm`、本地签名身份 `TongChuanXiang Local Sign`（`bash scripts/make-signing-cert.sh --apply`，一次性）、BlackHole 2ch 驱动、`bash scripts/fetch-models.sh` 拉过模型（转写与基线合成用）。**模型按 `spec/models-manifest.json` 的 `profiles` 分最小包与推荐包**（计划分类只读 `profiles`）：`minimal` 计划成员（vad/asr/punct/speaker）缺失是 L3 硬阻塞；推荐包独有成员（`asr_stream`、`tts_melo`、`tts_vctk`）与不在计划内的按需候选（Kokoro/`tts_fixed`）缺失时，依赖它的用例会 **SKIP 并写明缺哪项**，不影响其余用例跑（最小包也能跑旁听 L3）。两种包形态下每个槽都按清单 `artifact.name`（回退 `name`）定位模型。

## 三步跑起来

```bash
bash scripts/e2e-setup.sh     # 建 .cache/e2e-venv、装锁定依赖、构建并签名测试 app（首次 10–20 分钟；之后源码没变就跳过）
bash scripts/e2e-doctor.sh    # 只读预检：缺什么、你只需要点哪几项
bash scripts/e2e.sh           # L1 + L2 + L3；报告在 .cache/e2e/<时间戳>/report.md
```

没授权/没设备时：L1 + L2 照常通过；L3 用例 **SKIP（= 未验证，不算通过）** 并在报告里列缺项。`scripts/e2e.sh` 的退出码 0 只代表没有失败（全 SKIP 也是 0），不代表通过；发布门禁看 `--check-gate` 与报告，不看退出码。

## 一次性授权清单（脚本只检测与提示，绝不自行改系统设置）

系统设置 › 隐私与安全性：
1. **麦克风** → 打开**运行测试的应用**（你执行 `scripts/e2e.sh` 的终端，或 Claude 桌面应用）——用来从 BlackHole 2ch 录回。
2. **麦克风** → 打开 **同传箱E2E**（首次启动系统弹窗时点“允许”即可）——被测 app 的发言预检会查麦克风授权；M3-mic（真实 CoreAudio 采集）必须有，未授权时该用例 `skip` 为人工项。
3. **屏幕与系统音频录制** → **同传箱E2E**（M1/M2 必需：旁听靠系统声音 tap；未授权时 tap 不来帧，M1/M2 会以“没收到字幕，最常见原因是没有该授权”失败，而不会假通过）。
4. 仅 P2 起（`--real-input`）：**辅助功能** → 运行测试的应用。
装驱动（BlackHole 16ch 等）需要管理员密码，由你本人输入。授权给的是 e2e 构建（独立 bundle id `com.local.tongchuanxiang.e2e`），与已装的“同传箱”互不影响；重编译后授权不失效（固定证书签名）。

## 常用命令

| 目的 | 命令 |
|---|---|
| 看有哪些场景 | `bash scripts/e2e.sh --list`（层级列是机器 id，层名列是可读名称） |
| 只看某几层的场景（不执行） | `bash scripts/e2e.sh --list --level l1,l2`；只看 L4 用 `--list --level l4` |
| 只跑 L1（纯 Python，随时可跑） | `bash scripts/e2e.sh --level l1` |
| 只跑 L2（Rust 装配，无设备） | `bash scripts/e2e.sh --level l2` |
| 两个计算层一起跑，写出 gate 消费的同一份报告 | `bash scripts/e2e.sh --level l1,l2`（`ptt_e2e.gate --l12-only` 认这份报告） |
| 跑 L4（真实外联，默认关闭；agent 不执行） | `PTT_E2E_CLOUD=1 bash scripts/e2e.sh --level l4` |
| 只跑某个场景 | `bash scripts/e2e.sh --scenario R2`（也可用卡号族：`--scenario M1` = M1-a + M1-b、`--scenario M2` = M2-a + M2-b、`--scenario M5` = M5-a + M5-b、`--scenario M4` = M4-a + M4-b） |
| 强制重建测试 app | `bash scripts/e2e-setup.sh --rebuild` |
| 只装 Python 依赖 | `bash scripts/e2e-setup.sh --deps-only` |
| 检查发布门禁 | `bash scripts/e2e.sh --check-gate` |
| 直接用 pytest 调试一个 L1 用例 | `PYTHONPATH=tests/e2e .cache/e2e-venv/bin/python -m pytest tests/e2e/l1 -k metrics -q` |

**机械证据门禁**：`python3 -m ptt_e2e.gate --ci` 不扫描目录、不回退旧报告，只接受显式输入（`--sha`、`--l1-report`、按组给出的 `--junit ci=…` / `--junit realtime=…`、`--manifest`）。PASS 数下限与必须出现的用例写在 `tests/e2e/ci-expectations.toml`；任一输入缺失或损坏、层内出现 FAIL/ERROR、或低于清单下限都判失败。规则见 `spec/packaging.md`「发布编排」。

## e2e L4（真实外联层，默认关闭）

L4 验证「真实云端腿」：C1 纯云端旁听（Gemini 云端 translate 模式，夹具音频→字幕）、C2 纯云端发言（Gemini 云端 live 模式，H3 wav→云→译音经 BlackHole 2ch 录回）、C3 本地 ASR + 真实文本 LLM（本机 magpie，OpenAI 兼容）。它与 L1/L2/L3 分开：

- **默认不跑**：`--level all` 只跑 l1→l2→l3；`--level l4` 必须同时设置 `PTT_E2E_CLOUD=1`，否则入口直接拒绝。
- **只能单独跑**：含 L4 的组合（如 `--level l1,l4`）会被直接拒绝——它联网、可能计费/出声，不允许混在一次批量运行里。
- **不进发布门禁**：`ptt_e2e.gate` 只认 l1/l2/l3；L4 失败/缺失不影响打 DMG。
- **只用夹具**：`tests/audio-golden/` 的音频与固定样例句；**禁止真实会议音频、用户文本、真实 Key**。
- **可能计费/出声**：C1/C2 走 Gemini ADC；C3 走 magpie 的 OpenCode Go 额度。跑之前确认你知情；C1/C2 可能被听到，agent 不得执行。
- **凭据**：C1/C2 读本机 ADC；C3 用本机 magpie（默认 `http://127.0.0.1:3425/v1/`），应用侧用固定占位 Key（不是凭据）。2026-12-01 用户决定不恢复 DeepSeek Key。
- **缺项**：ADC/magpie/设备/授权缺失 → 对应用例 SKIP 并写缺项，不判 ERROR；外部 429/5xx 与断言失败分开记。
- **预检**：`bash scripts/e2e-doctor.sh` 单列 L4 项——ADC 文件、Gemini 项目/区域、magpie 回环 `GET /v1/models`（2 秒超时）、BlackHole 2ch、输出设备；缺项只 SKIP，不改变 doctor 退出码。
- **当前内容**：`tests/e2e/l4/` 有骨架 `L4-skeleton`（只断言报告层级与预检接线，不联网、不出声）；C1 由票 02 加入（`test_c1_cloud_listen.py`，已实现、真跑待用户授权），C2 由票 03 加入（`test_c2_cloud_speak.py`，已实现、真跑待用户授权），C3 由票 04 加入（`test_c3_local_llm_magpie.py`，已实现、真跑待用户授权）；均复用 L3 的 AppDriver/Recorder/度量。

## 如何读报告

`.cache/e2e/<时间戳>/report.md`：每个场景一节——状态（通过/失败/只记录/跳过）、每个指标的 实测值 / 要求 / 判定、缺项、留证路径；`report.json` 给机器读。报告标题与 `--list` 的层名列用可读层名（L1 度量与基础设施单测、L2 Rust 装配测试、L3 真实设备端到端、L4 真实外联层），机器 id（`l1`–`l4`）不变。**RECORDED** = 该项不判定（`thresholds.toml` 里标 `pending` 的待查项，或性能等只记录项）——不代表通过；`pending` 必须同时带 `expires = "YYYY-MM-DD"` 与 `tracking = "N-xxxx"`（缺任一加载就报错），过期即判 FAIL，且 pending 项占比超过 `policy.pending_max_ratio` 时汇总直接失败（E-07）。**SKIP** = 缺条件，未验证。阈值已过标定期、按 `value` 强制判定（流程与实测见本文件与 `tests/e2e/thresholds.toml`）。失败自动留证在同目录子目录：`recorded.wav`（录回）、`baseline.wav`（差分基线）、`events.ndjson`（app 事件，含识别/翻译文本，仅本地）、`app.stdout.txt`。

报告末尾的**性能**一节是每条 L3 用例的快照：CPU/内存、`tts_underrun`、事件流流水线延迟（动作 ack → 事件）与 app.log 的 `latency_*` 打点。优先读产品的 `sys_stats`（1Hz，`PTT_E2E=1` 时发送、H1 落盘）；本轮收不到时报告会标 `source=ps`（退回 `ps` 采样被测进程）并写明原因——两种来源不可直接比较，`perf.*` 阈值只记录不判定。

## 如何加一个新场景

1. **L3 用例**：在 `tests/e2e/l3/test_<名>.py` 写函数，打标记并写 docstring 第一行（`--list` 自动收录）：
   ```python
   @pytest.mark.l3
   @pytest.mark.scenario("M3-b")
   def test_m3b_direct_english_passthrough(case, thresholds, l3_env, run_dir):
       """M3-b 直说英文且未按键：虚拟麦出原声直通"""
       drv = AppDriver(run_dir / "m3b", config=..., mic_wav="silence")   # 配置种子见 app_driver.M3A_CONFIG
       with drv, Recorder(find_device("BlackHole 2ch", kind="input")) as rec:
           drv.action("mic_feed", path=str(wav)); ...
       case.add(thresholds.judge("m3b.correlation", value))              # 先在 thresholds.toml 加条目（含 basis）
   ```
   `l3_env` 负责缺条件时 SKIP；`case` 记录判定/数值/留证；动作与事件契约见 `spec/ipc/18-e2e-hooks.md`。
2. **新阈值**写进 `thresholds.toml`（`value`/`op`/`basis` 必填，测试强制）。
3. **新度量**放 `ptt_e2e/metrics.py` 并在 `l1/test_metrics.py` 加单测；若与 Rust `loopback_analysis.rs` 同口径，加进 `fixtures/parity.json` 对拍。
4. **L2 对应用例**（无设备版本）放 `apps/desktop/src-tauri/tests/e2e_wiring_*.rs`，并在 `ptt_e2e/catalog.py` 的 `L2` 表登记。
5. 需要新钩子/动作：先改 `spec/ipc/18-e2e-hooks.md`，再改 `e2e_hooks/`（见 `spec/ipc/18-e2e-hooks.md` 与 `e2e_hooks/` 源码）。
6. 新测试音频放 `tests/audio-golden/`（小体积，配 `.json` 写来源与许可，见该目录 README）。
7. 跑 `bash scripts/e2e.sh --level l1`；脚本静态检查见 `bash scripts/check.sh`。

## 常见故障排查

| 现象 | 原因与处理 |
|---|---|
| L3 全 SKIP，缺项写“被测 app … 不存在” | 先 `bash scripts/e2e-setup.sh` |
| 缺项写“BlackHole 2ch … 驱动已装但设备不可见” | 刚装驱动需重启 Mac（或重启 coreaudiod）；装驱动需你输入管理员密码 |
| 录回全静音 | 宿主进程没有麦克风授权（见授权清单 1），或 BlackHole 被别的应用独占；`bash scripts/e2e-doctor.sh` 看 |
| `e2e_ready` 等待超时 | 测试 app 没启动：看 `<产物目录>/app.stdout.txt`；多半是单实例锁（先退出残留的“同传箱E2E”）或签名失效（`e2e-setup.sh --rebuild`） |
| `动作 xxx 被拒绝：speak runtime not ready` | 发言运行时未装配（热键配置非法或向导未标完成）；检查 `app_driver.M3A_CONFIG` 与 e2e 数据目录 `config.json` |
| 桩翻译“未命中” | 看 `events.ndjson` 里 `e2e_stub_translate`（matched=exact/fuzzy/default/miss）：先归一后**精确**匹配，再按 **CER ≤ 0.5** 模糊命中（N-1137；M2-a/M1-b 硬断言必须 exact/fuzzy，不能静默走 `default`）。`default` 只给无关环境声兜底 |
| `sherpa_onnx` 导入失败（libonnxruntime） | 需要 `sherpa-onnx-core`，重跑 `bash scripts/e2e-setup.sh --deps-only` |
| 磁盘不足 | release 构建约需 6–10 GB：`bash scripts/clean-build.sh`（不动 .cache），或 `E2E_TARGET_DIR=<大盘目录> bash scripts/e2e-setup.sh` |
| 想确认发布包没带钩子 | `bash scripts/check-e2e-hooks-absent.sh dist/…/同传箱.app`（`build-dmg.sh` 已自动做） |
| L3 用例约 180 s 后报“用例超时…环境/挂起”，或报“环境错误：音频设备集合在运行中变化” | L3 运行中插拔耳机/切换默认输出，或设备被其它应用占用——看门狗（默认 180s，`PTT_E2E_CASE_TIMEOUT_S` 可覆盖）与设备集合检查会判 ERROR。重新单独跑该场景；日常把 L1/L2 与 L3 分开跑，L3 期间不要动音频设备（详见本文件「常见故障排查」） |

## 目录

```
tests/e2e/
  pyproject.toml uv.lock      # 依赖与锁文件（入库）
  thresholds.toml             # 判定阈值（含依据；头两周只记录）
  conftest.py                 # 报告收集、L3 缺条件 SKIP、公共 fixture
  ptt_e2e/                    # metrics 度量 · audio_io 设备 IO · transcribe 转写 · baseline 基线合成
                              # models 模型计划分类（唯一真源 spec/models-manifest.json 的 profiles）
                              # app_driver 启停/动作/事件（含 M3A/M3B/M5/M4 配置种子） · perf 性能快照
                              # events · env_check 预检 · report/aggregate · gate 门禁 · catalog 场景目录
  l1/                         # 纯 Python 单测（含与 Rust 的对拍）
  l3/                         # 真实设备用例（test_m3a_speak_translate.py = M3-a + R2；test_speak_modes.py = M3-b/M5/M4；test_listen_subtitles.py = M1/M2；test_selftest.py = S1；test_real_mic.py = M3-mic；M3-pin 已随确认窗退役删除）
  l4/                         # 真实外联层（默认关闭；C1 translate / C2 live、C3 本机 magpie 文本 LLM；agent 不执行）
  fixtures/parity.json        # Python↔Rust 度量对拍配方与期望值
```
