# 音频管线与背压规则 v1 · 可替换 TTS 合成输出、按语言分槽、降级链、语速、重采样·出声来源、分槽与降级链

> 主题：出声来源、分槽与降级链｜条数：1｜最后整理：2026-11-28

### 7.8 出声来源、按语言分槽与降级链

**四个来源（`TtsProvider` 实现，全部进程内 `sherpa-onnx OfflineTts`，系统声除外）**：

| 来源 | 模型条目（`spec/models-manifest.json`） | 语言 | 声音 | 原生采样率 | 速度（M4 Pro/8 线程实测） | 交付 |
|---|---|---|---|---|---|---|
| `melo` | `tts_melo`（`vits-melo-tts-zh_en`，VITS fp32，MIT） | zh、en（中英混读） | 单女声 | 44.1 kHz | 短句 0.20–0.31s，RTF 0.11–0.16 | 必需，随包/首启备齐 |
| `vctk` | `tts_vctk`（`vits-vctk`，VITS fp32，Apache-2.0 + VCTK CC BY 4.0） | **仅 en** | 109 说话人（13 男）；默认 p259 男声 | **22.05 kHz**（归档 `vits-vctk.tar.bz2` 实测，2026-11-20 N-1154） | p259 短句 0.13–0.17s，RTF 0.086–0.097，CER 0.019 | 必需，随包/首启备齐 |
| `kokoro` | `tts_fixed`（`kokoro-int8-multi-lang-v1_1`，Apache-2.0） | zh、en | 103 音色（中文男声 45 个） | 24 kHz | 短句 1.5–1.8s（zh）/1.0–1.2s（en），RTF 0.59–0.73 | **可选下载**（设置页就地下载） |
| `system` | 无 | 按 macOS 已装语音 | 系统声音 | 各语音不同（22.05k 等） | 由系统 | 平台能力 `ptt_platform::SystemSpeech` |

**实现目录**：`ptt_tts::engine::{melo,vctk,kokoro,system}` 各一个 provider，`engine::hub` 负责按槽解析、实例缓存、失败计数与 60s 探测；`engine::voices` 只保留 Kokoro 的音色目录与解析，`engine::chunk` 与 `engine::silence` 与来源无关。模型加载路径统一从 `ptt_models` 的安装目录按模型条目 `name` 解析；不新增独立进程、回环 HTTP 或参考音导入路径。

**按语言分槽（配置权威见 `spec/config.schema.json` 的 `voice.*`）**：

1. 目标语言指该次合成句子的译文语言：说链路取 `lang.peer`，旁听朗读取 `lang.mine`，`speak_preview` 与其所属链路一致。**字幕行内「▶ 听」（`subtitle_listen{chain}`，2026-11-22）取该句译文语言**：listen 句 → `lang.mine`，speak 句 → `lang.peer`；走试听（preview）出口，只播到本机耳机、绝不写虚拟麦。
2. 槽来源解析：`voice.zh_engine` / `voice.en_engine`（非 `auto` 时）→ `voice.engine`（非 `auto` 时）→ `auto` 默认（zh→`melo`、en→`vctk`）。
3. 来源不支持该语种时退回 `system`：`vctk` 不读中文；`melo`/`kokoro` 读中英；`ja`/`ko`/`yue` 没有本地槽，恒走 `system`（优先系统对应语言语音，未装则系统中文声，仍不静音）。
4. 音色参数：`melo` 无选择；`vctk` 用 `voice.vctk_sid`（默认 259 = p259，内部映射 sherpa speaker id 32）；`kokoro` 用 `voice.zh_kokoro_voice` / `voice.en_kokoro_voice`（`default`/非法值先回落 `voice.fixed_voice`，再回落 zh→82、en→0）。`voice.fixed_voice` 只在 kokoro 槽生效。
5. 用户切来源/音色只影响下一句（U-03）；正在合成/播放的句子按原来源完成。

**默认值（新产品裁定，2026-11-20）**：`voice.engine="auto"` → 中文 `melo` 女声、英文 `vctk` p259 男声；其它语种 `system`。Kokoro 的中文默认音色暂定 **82「沉稳男声」**（待真机复听后可改，候选 101/62/82），英文默认 0「英文女声」。

**迁移（老配置）**：配置里没有 `voice.engine` 键时，若 `speak.voice=="fixed"`，视为老用户显式选过 Kokoro：加载时写入 `voice.engine="kokoro"`，并把当时解析出的音色固化到 `voice.zh_kokoro_voice` / `voice.en_kokoro_voice`（zh 默认 25、en 默认 0；显式数字保持不变），行为与升级前一致；其余老配置写入 `voice.engine="auto"`。新装默认 auto。

**模型缺失与下载**：

| 情况 | 行为 |
|---|---|
| 必需模型（melo/vctk）缺失/损坏 | 该句立即降级 `system`；发 `E_MODEL_MISSING`，界面「模型」行按五态给「下载/重试/换镜像/重新下载」；不阻塞字幕与翻译 |
| 可选 Kokoro 未下载 | 解析到 kokoro 的槽直接改用 `system`；中文声音列表的 Kokoro 行显示 `去下载`，就地下载（进度/取消/失败重试/校验），完成后不弹浮层，行尾 `新声音已就绪`（U-24）；下载期间不阻塞首用（U-08） |
| 下载失败/无网 | 行尾逐字 `下载失败 · 重试`；保持 `system` 兜底，不变更用户已选来源 |
| 校验失败 | `E_MODEL_HASH`；删除坏文件后允许「重新下载」 |
| 下载完成（可选 Kokoro / 必需模型补齐） | 装配重扫模型目录，把 `UnavailableEngine` 占位替换为真实引擎并重建降级链，**无需重启应用**；随后试听与正式合成都走新引擎。Kokoro 行尾显示 `新声音已就绪`（U-24） |

**降级链（每句独立，顺序固定不可配置）**：**当前槽来源 → 系统声音（按目标语言）→ 仅字幕**。

| 触发条件 | 行为 |
|---|---|
| 模型缺失 / 加载失败 / 该来源不支持该语言 | 立即降到下一环，不重试当前环 |
| 单句合成超时或其它失败 | 同一次调用内换下一环；同一槽连续失败 **2 句**后本会话保持降级 |
| 降级后探测 | 60s 后探测一次原来源；成功则恢复，失败继续降级 |
| 全部环失败 | 仅字幕；发 `E_TTS_FAIL` / `E_MODEL_MISSING`，不弹窗、不打断发送 |

**线程与重采样**：本地引擎线程数沿用 `clamp(物理核, 2, 8)`（Kokoro 实测 8 最优；melo/vctk 同一 clamp）。原生输出（melo 44.1k、kokoro 24k、vctk 以元数据为准、system 各语音不同）统一经 rubato 重采样到 `audio.out_sample_rate`；写 BlackHole 时以设备当前标称采样率为准（读取设备属性，覆盖配置值）。句级流水线的同一句共用一个重采样器（§7.9①）。

**接口契约**：`TtsProvider` 保留 `id() / sample_rate() / synth_stream()`（`spec/core-api.md` §3）；四个来源均按此注册。系统 TTS 仍是平台能力 `ptt_platform::SystemSpeech`（见 `spec/platform-abstraction.md` §5），既是可选来源也是兜底；不新增第二个平台抽象。

**音色（Kokoro）**：`tts_fixed` 内置 **103 个音色**，id 0–102：`0–2` 英文女声、`3–57` 中文女声、`58–102` 中文男声。12 个精选的唯一真源仍是 `spec/audio-pipeline/kokoro-voices.json`（Rust `engine::voices` 编译期内嵌，前端 `lib/panel/voice-slots.ts` 直接导入）；但界面不再把 Kokoro 当作唯一来源，而是把精选按语言槽并入「中文声音 / 英文声音」列表（见 `docs/design/DESIGN.md`）。Kokoro 音色解析顺序：槽键（`zh_kokoro_voice`/`en_kokoro_voice`）有效 → `voice.fixed_voice` 有效 → 两者均无效时把选择交给 Kokoro 引擎按**文本语言**决定。两条默认同源（`kokoro-voices.json` 的 `defaults`）：**槽位默认 zh 82「沉稳男声」、en 0「英文女声」**；**文本语言兜底只在 Kokoro 内部决定 zh/en 音色时生效**——目标语言为 zh/en 且待合成文本主体是拉丁字母（ASCII 字母数多于 CJK）→ 英文默认 0，否则按目标语言默认（N-1136）；显式数字音色始终优先。旧配置迁移会把当时解析出的音色固化进槽键（zh 25、en 0），老用户升级前后听感不变。`ja`/`ko`/`yue` 不进入 Kokoro 槽。

