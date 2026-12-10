# 打包与分发流程 v1

## 构建
```
rustup target add x86_64-apple-darwin aarch64-apple-darwin
pnpm -C apps/desktop install --frozen-lockfile
SHERPA_ONNX_ARCHIVE_DIR=<离线缓存目录> pnpm -C apps/desktop tauri build --target universal-apple-darwin
```
sherpa-onnx 静态库需 x86_64 与 arm64 各一份，缺则分别 `cargo build --target` 后 `lipo -create`；仍不行则出两个 dmg。
系统翻译 helper（`binaries/system-mt-helper`）同理：`build-system-mt-helper.sh universal-apple-darwin` 必须分别用 `swiftc -target arm64-apple-macosx15.0` 与 `-target x86_64-apple-macosx15.0` 各编一份，再 `lipo -create`；`build-dmg.sh` 构建后用 `lipo -archs` 断言产物包含目标架构（universal 缺一即失败，不静默）。crates 源默认 crates.io；网络受限时可在本机 `~/.cargo/config.toml` 自行配置镜像，不写入仓库。

## Info.plist 与权限（开发直接照写）
落地方式：`apps/desktop/src-tauri/Info.plist`（plist 文件，Tauri 与默认 Info.plist 合并）由 `tauri.conf.json` 的 `bundle.macOS.infoPlist`（值是**文件路径**，不是内联键值）引用；`minimumSystemVersion=15.0` 生成 `LSMinimumSystemVersion`；`entitlements` 指向 `src-tauri/Entitlements.plist`，`hardenedRuntime:false`。`build-dmg.sh` 构建后用 `plutil` 复核 bundle id 与两条用途描述。当前 Info.plist 含：`NSMicrophoneUsageDescription`、`NSAudioCaptureUsageDescription`、`NSLocalNetworkUsageDescription`（同网络看字幕）、`LSUIElement`、`NSHighResolutionCapable`；`NSAppleEventsUsageDescription` 暂不加（见下表“可能多余”，实测需要再加）。
| 键 | 值（用户可见文案） | 用途 |
|---|---|---|
| `NSMicrophoneUsageDescription` | 用于录下你说的话并翻译（默认只在本机处理；启用云端实时同传时会上传音频） | 麦克风（说话链路） |
| `NSAudioCaptureUsageDescription` | 用于听取会议声音并生成字幕（默认只在本机处理；启用云端实时同传时会上传音频） | Core Audio tap 系统音频录制（v1 运行环境 macOS ≥15.0） |
| `NSLocalNetworkUsageDescription` | 用于让同一网络下的手机查看字幕（只传文字） | 同网络看字幕（局域网字幕页；默认关，仅本机局域网传文本） |
| `LSUIElement` | `true`（菜单栏常驻，无 Dock 图标；主窗口打开时临时切 Regular） | Accessory 策略 |
| `LSMinimumSystemVersion` | `15.0` | 低于此系统 Finder 即拒绝启动。**这是「系统太旧」的唯一门禁**；运行时不弹窗、不阻断，只记一条 warn 日志（口径见 `spec/errors.md` E_OS_TOO_OLD 注） |
| `NSAppleEventsUsageDescription` | （不添加） | **不需要**：虚拟声卡安装由 macOS 系统安装器完成，软件不代执行、不重启音频服务，不再需要向其他应用发 Apple Event |
| `NSHighResolutionCapable` | `true` | — |

不需要的：屏幕录制（改用 Core Audio tap，不抓屏）、相机、通讯录。entitlements 仅 `com.apple.security.device.audio-input`，关闭沙箱（无 hardened runtime，见下）。
**Input Monitoring / Accessibility**：主路径 `global-hotkey`（Carbon RegisterEventHotKey）**不需要**这两项权限；不使用 rdev/CGEventTap，因此 v1 不需要"输入监控"；若日后确需，须重新评估。流程：`hotkey` 模块检测松开事件丢失 → 事件 `perm_changed{kind:"input_monitoring"}` → 向导/设置页提示"按住说话需要'输入监控'权限 [打开系统设置]"（`x-apple.systempreferences:com.apple.preference.security?Privacy_ListenEvent`）→ 授权后需重启应用。Accessibility 不使用（NSPanel 非激活浮层、全局热键均不依赖它）。PermKind 枚举 = `mic | system_audio | input_monitoring`。
**权限检测实现分工**：麦克风/输入监控（及辅助功能，若将来需要）的检测与跳转用 `tauri-plugin-macos-permissions`（仅 macOS 目标，app 直接调用其检测/请求函数，**不注册该插件**，不向前端暴露其命令，故 `capabilities/default.json` 无需新增 permission）；**“系统音频录制”不在该插件覆盖范围**，仍走 `SystemAudioPermProbe`（私有 TCC 预检 + 试创建 tap）。插件只返回布尔值，无法区分“已拒绝/未询问”，未授权统一按 `NotDetermined` 处理；麦克风被拒绝后系统不再弹窗，需引导用户去系统设置（该插件无麦克风设置页跳转，待真机验收）。单实例用 `tauri-plugin-single-instance`（第一个注册），开机自启用 `tauri-plugin-autostart`（LaunchAgent，登录项带 `--launched-at-login` 参数，默认不注册，仅用户在设置里打开 `general.autostart` 才注册）。胶水代码只在 `apps/desktop/src-tauri/src/platform.rs`，业务 crate 不依赖这些插件。

## 固定自签证书（稳定 TCC 授权）
1. `scripts/make-signing-cert.sh`（默认 `--dry-run`，`--apply` 才执行；幂等）：一次性生成有效期到 2036-12-31、扩展用途 codeSigning 的自签证书（名称 `TongChuanXiang Local Sign`），存登录钥匙串、信任用于代码签名，导出加密 .p12 备份，SHA-1 记到 `.secrets/signing/cert-sha1.txt`（口令文件、DR 基线、默认备份目录 `backup/` 同在 `.secrets/signing/`，git 忽略，清理脚本不得删）。
2. 所有构建都用同一证书，`build-dmg.sh` 以其 SHA-1 指定签名身份。**SHA-1 判定顺序**（`build-dmg.sh` 与 `packaging-readiness.sh` 一致，第一个命中即用）：① 环境变量 `PTT_SIGN_SHA1`；② `.secrets/signing/cert-sha1.txt` 首行；③ 钥匙串里**唯一**的同名证书（`security find-identity -p codesigning` 能列出它才算有效身份）——命中后把 SHA-1 回写 `cert-sha1.txt` 供下次走快路径（目录不存在则不建；`--no-fix` / `--dry-run` 不写文件）。同名证书多于一份视为歧义：自检判黄、打包拒绝，并提示在“钥匙串访问”里保留一份或显式指定 SHA-1。证书私钥备份并随构建机保管，丢失=授权全部失效。验收：`scripts/verify-signing-dr.sh` 在重装两次后 `codesign -d -r-` 的 DR 不变（`--record` 一次、`--check` 两次）。
3. 无证书时默认**失败**并提示创建证书；显式 `build-dmg.sh --adhoc` 才回落 `codesign -s -`（ad-hoc），向导带"授权可能需重做"提示。（偏离原“自动回落”：自用场景下悄悄回落会让授权无声失效。）

## 签名顺序（由内到外，逐个，不用 --deep）
1. 内置 frameworks/dylib → 2. 主可执行文件 → 3. .app 包。
`codesign --force -s "TongChuanXiang Local Sign" --timestamp=none <path>`（无公证，不加 hardened runtime）；entitlements：`com.apple.security.device.audio-input`、禁用沙箱。校验：`codesign --verify --deep --strict`。

## 内容与 dmg
- 随包：两包都带 `assets/licenses/`（许可正文与生成的 `third-party-notices.html`）；推荐包另带 `profiles.recommended` 的模型（解压形态，见下节）。**不随包** BlackHole 官方 pkg（上游 All rights reserved，不得再分发；DMG 内不得出现 `BlackHole*.pkg`）。
- `hdiutil create -volname 同传箱 -srcfolder dist/<pack>/stage -format UDZO dist/<pack>/TongChuanXiang-<ver>-<pack>-<arch>.dmg`；生成同名 `.sha256`。文件名与输出目录按包区分，见下节。
- **DMG 根目录**：`同传箱.app`、指向 `/Applications` 的快捷方式、《首次打开.txt》。说明文件源为仓库 `assets/首次打开.txt`，`build-dmg.sh` 在 `hdiutil create` 前复制进 staging；`verify-dmg.sh` 挂载后断言快捷方式存在、说明文件非空且与源文件逐字一致。DMG 窗口背景与布局不在 v1。
- **发布页**：正文由 `.github/release-footer.md` 渲染，含两个 DMG、各自同名 `.sha256`、≤3 条本版变更、首次打开三步、升级三步与已知限制；`release.yml` 渲染后断言占位符不残留、摘要非空。
- **首次打开与升级（四处同一套文字：发布页、README、`docs/pitfalls.md`、DMG 内《首次打开.txt》）**：① 打开 DMG，把「同传箱」拖进「应用程序」；② 从「应用程序」打开；系统拦一次时，去 系统设置 → 隐私与安全性 → 「仍要打开」；③ 授予麦克风与「屏幕与系统音频录制」。升级：退出同传箱 → 打开新 DMG，把「同传箱」拖进「应用程序」替换旧版本 → 按首次打开的第 2 步再放行一次。权限名称以 `apps/desktop/src-tauri/Info.plist` 的三条用途说明为准；系统弹窗的实际名称需在 macOS 15.0 干净机器上核对。
- **不做 Developer ID 签名与公证**（C7），保留 ad-hoc 或固定自签证书的本地签名；**不做自动更新与检查更新**，关于页不新增网络请求。

## 模型清单契约 v2

`spec/models-manifest.json` 自 `schema_version: 2` 起启用 v2 结构。解析器同时接受 `schema_version: 1` 的旧清单（只保留原有的 id 重复检查，不跑 v2 校验），保证旧清单继续可读；未知版本一律拒绝。

### 结构

- **`profiles`**：必填，含 `recommended` 与 `minimal` 两套计划；每套是 `slots` 对象，键为槽名、值为模型 id。槽集合固定为 `vad`、`asr`、`asr_stream`、`punct`、`speaker`、`tts_zh`、`tts_en`。槽与模型 `purpose` 按家族对应：`tts_zh`/`tts_en` ↔ `tts`，其余一一对应。
- **`models[].purpose`**：必填，取值 `vad` / `asr` / `asr_stream` / `punct` / `speaker` / `tts` / `driver`。
- **`models[].languages`**：`purpose=tts` 时必填，非空数组，取值为 `zh` / `en`，表示该声音模型能说的语言。声音槽只列语言匹配的候选；换同布局模型只改清单即可，不在前端写死模型 id。
- **`models[].tts_engine`**：`purpose=tts` 时必填，取值 `melo` / `vctk` / `kokoro`，表示装配时使用的 TTS 引擎；同一引擎可被不同模型 id 复用。非 TTS 模型忽略。
- **`models[].core`**：v2 显式登记；缺省按 `false`（旧 schema 1 清单可省略）。只有 `purpose=vad` / `purpose=asr` 可为 `true`，且这两类必须为 `true`；同一 `purpose` 的 core 最多一个。
- **`models[].installed_bytes`**：可选，解包/落盘后的安装体积；缺省时计划按 `size_bytes` 计。只用于计划与展示的体积口径，不参与 sha256 校验。
- **`models[].license`**：必填对象 `{id,name,url,copyright,notice}`；`id`、`notice` 缺任一即解析失败。`id` 必须是常用 SPDX 标识（白名单见 `crates/models/src/manifest.rs` 的 `SPDX_IDS`）或以 `LicenseRef-` 开头；`notice` 非空，且对**所有**模型生效（含不在任何计划内的 `driver` 与可下载候选）。`name`/`url`/`copyright` 由清单逐项填全供署名生成使用；当前校验只强制 `id` / `notice`。

### 计划解析（`crates/models/src/plan.rs`）

- 以 `profiles` 为唯一成员真源：命名计划 `recommended` / `minimal`，或自定义槽映射（必须含 `vad` 与 `asr`）。
- 行按槽的规范顺序输出：`vad` → `asr` → `asr_stream` → `punct` → `speaker` → `tts_zh` → `tts_en`。同一模型占多个槽时保留多行；成员 id 去重，下载/安装体积只计一次。
- `supported` 按当前档位与架构判定（清单校验已拒绝计划成员的 `tiers` 为空，因此没有“不限档位”的分支）；`ready` 由调用方的就绪集合给出。`runnable` 即受支持的行（当前机器可跑的子集）。
- `core_ready`：两个核心槽（`vad`/`asr`）行都受支持且就绪；`plan_complete`：全部受支持行就绪；`degraded`：`core_ready` 且未 `plan_complete`。三者互不等价。
- `installed_bytes` 可选，缺省回落到 `size_bytes`；`origin` 区分随包（Bundled）与用户目录（User）。
- **声音候选**（`purpose=tts`）：`languages` 含该槽语言、本机可运行（`supported`），且**在计划成员内或已可用（就绪 / 随包）**。候选多于一个时由 `models.preferences.<slot>` 决定用哪个；偏好只允许指向候选内 id，悬空或不在候选内时回落到该槽计划内模型并记 `preference_repaired`。候选外的模型不出现在声音槽下拉里，由模型页「设为首选」或下载后启用。
- 槽候选与偏好解析是纯函数（`slot_candidates` / `resolve_slot_preference`）：多候选按偏好选择，偏好失效时回退并标记 `preference_repaired`。

### 校验（任一不满足 = 解析失败，应用进入“组件读不出来”，不半可用）

本阶段落地以下规则：版本（接受 1 与 2，拒绝其它）、两套计划、未知/重复槽与非字符串槽值、悬空 id、引用 `driver`、计划缺 `purpose=vad`/`asr` 的核心、core 归属、模型 id 重复或不符合 `^[a-z0-9_]+$`、槽家族不匹配、计划成员 `tiers`/`urls` 为空、结构化 `license` 与 `notice`。依赖 `artifact` 与构建期 notices 的规则（`artifact.name` 合法性、体积与安装体积校验、发布构建 sha256、署名清单覆盖、artifact 名唯一、marker 路径穿越）留给后续的打包与许可生成工作；`installed_bytes` 字段已加入并被计划解析消费（体积合计，缺省回落 `size_bytes`）。

### 计划成员规则

- `profiles` 是计划成员的唯一真源；清单不用其它字段表达成员分类，未知字段仍被忽略。
- `recommended` 为 7 槽：`vad`、`asr`、`asr_stream`、`punct`、`spk_embed`、`tts_melo`、`tts_vctk`；`minimal` 为 4 槽：`vad`、`asr`、`punct`、`spk_embed`。
- 首启、状态与四个打包脚本只按 `profiles` 取成员：脚本只经 `scripts/lib/model-plan.sh` 字面量展开槽值（不做档位/架构/就绪判断），Rust 走 `plan.rs`；脚本不得按 `core` / `purpose` / `tiers` 自行选成员。
- 清单由 `include_str!` 内嵌进应用；v2 解析失败与改造前一样走 `Manifest::empty()` 降级并记错误日志，不新增用户可见入口。

## 两个包与构建（`build-dmg.sh --pack minimal|recommended|both`）

- **选择器**：`--pack minimal|recommended|both`，默认 `both`（一次构建两包，先 minimal 后 recommended）；`--full` / `--lite` 只作兼容别名（= recommended / minimal），内部不保留第二套成员逻辑。其他脚本（`release.sh`、`packaging-readiness.sh`、workflow）一律使用 `--pack`。
- **产物**：每包独立输出目录 `dist/<pack>/TongChuanXiang-<ver>-<pack>-<arch>.dmg` 与同名 `.sha256`；独立暂存根 `.cache/bundle-staging/<pack>/`。版本取 `PTT_RELEASE_VERSION`，否则 `apps/desktop/src-tauri/tauri.conf.json` 的 `version`。
- **成员唯一真源**：`profiles.minimal` / `profiles.recommended`，脚本只经 `scripts/lib/model-plan.sh` 字面量展开；`build-dmg.sh`、`verify-models.sh`、`packaging-readiness.sh`、`fetch-models.sh` 不得按 `core` / `purpose` / `tiers` 自行选成员（`scripts/check-model-plan.sh` 静态守卫）。
- **最小包**：不含 `Contents/Resources/models`、不含 `model-pack.json`、不含 `bundle-manifest.json`；只有许可与 notices。构建后断言这三者都不存在。
- **推荐包**：构建前先跑 `scripts/verify-models.sh --profile recommended`（要求推荐计划全部成员通过，未通过即失败并提示 `fetch-models.sh`）；再按 `profiles.recommended`（7 项：vad/asr/asr_stream/punct/spk_embed/tts_melo/tts_vctk；不含 `driver`）暂存**解压后形态**到 `.cache/bundle-staging/recommended/models/`：目录已存在则复制，只有 `*.tar.bz2` 则用系统 `tar -xjf` 解压。排除压缩包本体、`sha256.txt`、清单外文件、BlackHole pkg。
- **包标记**：推荐包在 `Contents/Resources/model-pack.json` 写 `{ "pack":"recommended", "schema_version":2 }`；无标记 = 最小包；有标记但 `Resources/models` 缺失/不可读 = `PackBroken`（运行期只给“随包模型缺失或损坏。退出同传箱，再双击安装包重新安装；设置与历史会保留。”，不降级、不下载）。标记不含哈希；随包成员由已接入 `ModelRoots` 的读取路径从 `Resources/models` 就地读：`profiles.recommended` 的全部成员各自按 `<Resources>/models/<artifact.name>` 精确解析，TTS 走 `from_dir`；`tts_fixed`（Kokoro）不随包，仍读用户根。探测只做标记读取 + 每成员 `stat`/轻量内容校验（目录型按 `marker_files`），运行期不做逐文件哈希。
- **随包清单**：推荐包在 `Contents/Resources/bundle-manifest.json` 写 `{ "schema_version":2, "pack":"recommended", "root":"Contents/Resources", "files":[{"path","bytes","sha256"}] }`，覆盖 `model-pack.json` 与 `models/**` 的全部普通文件，路径相对 `root`、按字节序排序，`bytes`/`sha256` 取暂存文件真实值。构建前做双向核对：清单内每项存在且字节数与 sha256 一致；暂存载荷内每个文件都在清单内（无漏列、无多项）。推荐包资源校验失败即拒绝打包。
- **资源叠加**：经 `tauri build --config` 的临时 JSON（`bundle.resources`）叠加，`tauri.conf.json` 不变。推荐包映射许可目录、`models/` 目录、`model-pack.json`、`bundle-manifest.json` 四项；最小包只映射许可目录。构建后按包复核产物内资源：推荐包要求标记合法、清单双向核对通过、7 个成员齐全；最小包要求三者都不存在。
- **许可**：仓库 `assets/licenses/`（`Apache-2.0.txt`、`Silero-MIT.txt`、`FunASR-Model-License-1.1.txt`、`VCTK-CC-BY-4.0.txt`、`MeloTTS-MIT.txt`、来源说明）整个目录随包进 `Contents/Resources/licenses/`；**最小包与推荐包都带**（许可与署名是分发条件）。构建前断言这些文件存在且非空，构建后核对产物内同样存在且非空（推荐包另含每个随包模型的许可正文）。
- **`third-party-notices.html`**：`build-dmg.sh` 在许可 staging 目录中调 `bash scripts/gen-licenses.sh --notices --output <staging>/third-party-notices.html` 生成，再随 `assets/licenses/` 一起进 `Contents/Resources/licenses/`。notices 只读清单、`Cargo.lock`、生产依赖 LICENSE 文件、前端 `pnpm licenses list --prod --json` 与各包 LICENSE 文件、本目录，不联网、不手写正文；推荐成员、可下载候选与 `driver` 的归属行齐全，非 driver 的 `LicenseRef-*` 必须附正文，前端正文按内容去重。生成后断言文件非空且包含 `third-party-notices` 所需标题。来源说明见 `assets/licenses/README.md`。
- **安装包排除**：构建后断言 DMG staging 与包内均无 `*.pkg`；`BH_ATTACH`（缓存 BlackHole pkg 并附带）的代码路径已删除。
- **`--stage-only`**（须包含推荐包）只暂存推荐包载荷（模型、标记、清单）后退出，不构建不签名，用于复查裁剪结果；`--dry-run` 按包打印产物路径与裁剪计划；`--selftest` 用临时 fixture 跑内环断言（命名、解压、标记、清单双向核对、最小包否定、pkg 否定、资源叠加键数），不构建、不联网。
- `bundle_files` / `bundle_overrides`：推荐包暂存按 `bundle_files` 白名单只取列出的文件；`bundle_overrides` 指定的文件在暂存时替换为清单版本（下载并校验 sha256，如 VCTK 的 HF 版 lexicon）。`fetch-models.sh` 在本地解压后应用同一份 `bundle_overrides`，保证两包/本地开发取到的模型与推荐包随包口径一致。
- **清单状态门禁**：暂存集合（`profiles.recommended` 的成员，不含 `driver`）内每项 `status` 必须为 `verified`，否则拒绝打包。状态含义：`verified`=本机文件 sha256/大小与清单一致（`verify-models.sh` 通过）；`needs_fetch`=尚未在本机取得并比对；`needs_review`=已取得，待许可/质量评审，不得仅凭校验升级。
- **推荐包成员边界**：只随 `profiles.recommended` 的 7 个成员；不在推荐计划内的 `tts_fixed`（Kokoro）不随包，由应用内「中文声音 / 英文声音」列表按需下载。非成员不在暂存集合内，`verify-models --profile recommended` 与状态门禁都不覆盖它们；其缺失/未校验不阻断推荐包（已存在但损坏仍由运行期 `models_status` 体现）。当前 7 项均 `verified`，门禁通过。
- **`--allow-needs-review`**（仅推荐包，个人自用不分发构建）：放行 `needs_review` 条目；缺省仍拒绝。**只放行 needs_review**，`needs_fetch` 等其它非 verified 仍拒绝。放行时输出醒目警告并列出条目，注明“仅限个人自用，不得对外分发”。
- **打包就绪总检** `scripts/packaging-readiness.sh [--json] [--arch …] [--adhoc] [--no-fix]`：逐项列出推荐包所需资源并给 绿/黄/红 与“谁来做”——清单全部模型（本地复算 size/sha256、是否解压、是否随包；不信 status 字）、sherpa 静态库（arm64+x64）、tauri-nspanel（黄：需联网）、签名证书（黄：需用户）。默认会补可补的（下载公开资源并校验哈希、生成音色）；`--no-fix` 只检查。**不在 `profiles.recommended` 内的模型（如 Kokoro/tts_fixed、driver）缺失/未校验记黄 `optional_download`，但不算红、不阻断出包**；只有红项改变“可以打包”的结论。退出码 0 全绿或仅可选模型未装 / 1 有红 / 3 有需处理的黄。`build-dmg.sh --pack recommended` 开头以 `--json --no-fix` 调用它（`--stage-only` 除外）：红一律拒绝；黄须放行——`needs_review` 用 `--allow-needs-review`，其余用 `--allow-yellow`（`--adhoc` 自动放行 `adhoc_signing`；`optional_download` 默认放行）。
- **未验证**：真实 universal 签名构建与签名后的 DR（本机无固定证书、缺 x86_64 sherpa 静态库）；安装后运行期读取随包模型的冒烟需在真机执行。挂载内容由 `scripts/verify-dmg.sh` 校验。

## 发布编排（`scripts/release.sh`）
- 一条命令「门禁 → 构建 → 产物校验 → 元数据」，只编排、不重写 `build-dmg.sh`：`bash scripts/release.sh [--pack minimal|recommended|both] [--arch universal|aarch64|x86_64] [--dry-run]`（例：`bash scripts/release.sh --pack both`）。默认 `minimal`；`--full` / `--lite` 是兼容别名（= recommended / minimal）。`--pack both` 一次门禁后交给 `build-dmg.sh --pack both` 串行构建两包，再逐包挂载校验；成员选择仍只在 `build-dmg.sh`/`scripts/lib/model-plan.sh`，release 不读槽位、不复制选择逻辑。
- 门禁（必须全过）：`packaging-readiness.sh --no-fix` 退出码 0；同提交 L1+L2 报告存在且无 FAIL/ERROR（`python3 -m ptt_e2e.gate --l12-only`，与 `build-dmg.sh` 使用同一份 `tests/e2e/ptt_e2e/gate.py` 判据）。这份报告可由 `bash scripts/e2e.sh --level l1,l2` 一次写出：两个计算层合并进同一份 `report.json`，`--l12-only` 直接认它。注意：`--pack recommended` 下 `build-dmg.sh` 自己还会再跑一次完整 e2e 门禁（含 L3 与引导期规则）。`--pack both` 的门禁只跑一次。
- **证据门禁的机械模式**（`python3 -m ptt_e2e.gate --ci`）：输入全部显式给出——`--sha`（40 位十六进制提交 sha）、`--l1-report`、`--junit <band>=<path>`（可重复，band 为 `ci` / `realtime`）、`--manifest tests/e2e/ci-expectations.toml`、`--run-dir`。它不扫描目录、不回退旧报告：输入缺失或损坏、sha 不一致、L1 报告混层、任一层出现 FAIL/ERROR、PASS 数低于清单 `min_pass`、或清单要求的用例没有以 PASS 出现（SKIP 说明没执行，不算），均判失败；全部满足才写 `report.json` / `report.md` 并退出 0。清单字段为 `[l1].min_pass`、`[l2].min_pass`、`[l2].required_in_ci`、`[l2].required_in_realtime`（后两者是正则，匹配用例 ID）。`--l12-only` 遇到最新的 `report.json` 损坏时同样判失败，不再退回更旧的一份。
- 构建后校验（每包独立）：DMG 存在、`hdiutil attach -nobrowse -readonly` 可挂载、卷内一个 `.app`、`Contents/Resources/licenses/` 下 `assets/licenses/` 每份许可文本与 `third-party-notices.html` 非空、卷内不得出现 `BlackHole*.pkg` 或其它第三方安装包、`Info.plist` 的 `CFBundleShortVersionString` 与发布版本一致；推荐包另验收据见下条。不过即退出非 0。
- **推荐包的 e2e 证据：两层分开判**。L1/L2 有三个来源，只能选一个：本机 `.cache/e2e/` 的同提交报告（默认）；同一提交的 CI 产物（`build-dmg.sh --e2e-ci-evidence <dir>`，`<dir>` 是 `ci.yml` 三个 artifact 的下载结果，必须有 `l1/report-l1.json`、`ci/junit.xml`、`realtime/junit.xml`，交给 `ptt_e2e.gate --ci` 重算并以 `ptt_e2e.gate --l12-only` 判定，`.cache/e2e/` 的旧报告不参与，构建机上的历史证据不能顶替）；显式跳过（`--allow-e2e-unverified`，非默认、名字即其行为，旧名 `--allow-e2e-stale` 已移除，且与 `--e2e-ci-evidence` 互斥）。真机层（L3）在任何来源下都单独检查（`ptt_e2e.gate --l3-only`：24 小时内至少一条 PASS/RECORDED 且无 FAIL/ERROR）：没有证据就失败，`--allow-real-device-missing` 才能放行，且输出醒目警告、产物不声称真机层已验证；`evaluate` 的引导期豁免（从未有过真实 L3 记录）不适用于发布构建。CI 产物目录每次先清空 `.cache/e2e-ci/`，清不掉即失败；缺任一文件也失败，消息点名 `E2E evidence gate` 作业与要重跑什么。发布 workflow 的推荐包固定走 CI 产物这条路。重算需要 Python 3.11+（读 TOML 用 `tomllib`）；macOS runner 自带的 `python3` 是 3.9，所以发布 workflow 先装 `python@3.13` 并把它的 `libexec/bin`（含不带版本号的 `python3`）放进 `PATH`。
- **独立挂载探针** `scripts/verify-dmg.sh`：只读 DMG 挂载卷（`--dmg`）或已挂载/夹具目录（`--dir`），不依赖构建过程内存状态，release 与 CI 调用同一份。校验卷根 `/Applications` 快捷方式与《首次打开.txt》（非空、与 `assets/首次打开.txt` 逐字一致）；按包内 `bundle-manifest.json` 逐文件校验相对路径、字节、sha256，并与实际载荷（`model-pack.json` + `models/**`）双向一致；推荐包校验 `model-pack.json` 为 `{pack:"recommended",schema_version:2}` 且每个成员目录存在；最小包断言无 `models/`、无标记、无清单；两包都校验许可、版本、单个 `.app`、无 `*.pkg`。`--selftest` 用临时夹具目录与 `hdiutil` 生成的 fixture DMG 跑红/绿断言（含缺《首次打开.txt》、空文件、缺快捷方式、正文不一致），不依赖真实构建。
- 版本（不修改版本文件；由发布车道 A 维护）：`PTT_RELEASE_VERSION` → HEAD 精确 git tag（去前导 `v`）→ `tauri.conf.json` version。
- 产物命名（**每包一个 DMG**）：`dist/<pack>/TongChuanXiang-<ver>-<pack>-<arch>.dmg` + 同名 `.sha256`；`pack` 为 `minimal` 或 `recommended`，架构记在文件名。`--pack both` 产出四份文件（两个 DMG + 两个 `.sha256`）。同一份 universal 同时支持 Intel Mac 与 Apple 芯片 Mac，不为 Intel 单独出包。版本/架构/提交另记在 `dist/release-manifest.json` 与 `.app` 的 `Info.plist`。
- `dist/release-manifest.json`：`version`、`git_sha`、`built_at`（`SOURCE_DATE_EPOCH` 优先，ISO8601 UTC）、`arch`、`model_pack_mode`（minimal/recommended/both）、`model_packs[]`（每包 `pack`、`dmg{name,bytes,sha256}`、`sha256_file{name,bytes,sha256}`）、`artifacts[]`（全部产物文件名/字节数/sha256）、`licenses[]`、`sbom[]`。
- `SOURCE_DATE_EPOCH` 设置时注入构建环境并用于 `built_at`，manifest 时间戳可复现；镜像内文件时间是否完全跟随取决于 `ditto`/`hdiutil`。
- SBOM：`dist/sbom/cargo.spdx.json`（`cargo metadata`，最小 SPDX 2.3）与 `dist/sbom/npm.spdx.json`（`pnpm licenses list --json`，等价 license-checker，不新增依赖）；体积小、`dist/` 已被 git 忽略。
- `--dry-run`：不跑门禁、不构建、不写盘，按所选包打印门禁与构建计划及发布清单预览（两包各一项 `model_packs`，字节/sha256 为 null）。
- **CI（`.github/workflows/release.yml`）**：`build` job 用 `matrix.pack` 同时构建 minimal/recommended（稳定 tag、定时与 keyless 手动运行为两包；预发布 tag 仍只出最小包），各自上传 DMG 与 `.sha256`；`probe` job 下载每个产物后在 macOS runner 上挂载并调用 `scripts/verify-dmg.sh`。断网首启「无下载事件」需要 GUI 会话与首次运行交互，GitHub runner 不保证，CI 不做强制；本机/真机入口为 `scripts/verify-pack-offline.sh --app <同传箱.app>`（隔离 HOME 启动，检查 `app.log` 无 `models_download started`）。

## TTS（按译文语言分槽）
- **三个本地来源 + 系统兜底，无独立进程**：`melo`（中文槽默认）、`vctk`（英文槽默认）、`kokoro`（可选）、`system`（兜底）；均为进程内 `sherpa-onnx OfflineTts` 或平台系统朗读。不启动独立进程、不监听回环端口、不注册参考音频；`TtsProvider` 契约四个来源都按它注册。
- **推荐包内模型条目**：`tts_melo` = `vits-melo-tts-zh_en`（MIT，约 167MB，已 verified，随包）与 `tts_vctk` = `vits-vctk`（Apache-2.0 + VCTK CC BY 4.0，tar 151.8MB / 解包约 203MB，已 verified，随包；官方归档 `vits-vctk.tar.bz2`，sha256 `4f0a02db…2490`）。两者都在 `profiles.recommended` 内，走首启备齐。
- **Kokoro 按需下载**：`tts_fixed` = `kokoro-int8-multi-lang-v1_1`（Apache-2.0，hexgrad/Kokoro-82M，103 音色；压缩包 147,052,523 B ≈147MB，解包 ≈210MB；sha256 `259c9c8bc906d6078e4e0570421885dabb68b539c2f970fcbb890a58eeaf3e9c`；marker_files 至少 `model.int8.onnx`、`voices.bin`、`tokens.txt`、`lexicon-us-en.txt`、`lexicon-zh.txt`）不在 `profiles` 内，不随推荐包、不参与首启备齐；由应用内声音列表按需下载。
- **下载与校验**：推荐包内模型随包（解包形态进 `<Resources>/models/`）或由 `models_download` 按 `download.mirror_order` 拉取，支持断点续传；按需下载的 Kokoro 走同一套下载/校验。无论随包复制还是下载，**落盘后必须按清单 `size_bytes` 与 `sha256` 校验**（`scripts/verify-models.sh`；运行期 `ModelCatalog::verify`）；`status` 非 `verified` 时 `build-dmg.sh` 拒绝打包。校验失败按损坏处理，重新备齐（`models_repair`）。
- **下载期间不阻塞首用**：缺 Kokoro 时该语言槽用系统声音兜底，后台下载；完成后行尾轻提示「新声音已就绪」，声音列表显示进度/失败状态。下载/校验失败不影响字幕、翻译与旁听。
- **打包体积**：推荐包需计入 tts_melo ≈167MB（tar）与 tts_vctk ≈152MB（tar；解包 203MB）；Kokoro 的可选下载包不计入推荐包，但发布端仍需保留其 URL/sha256 供应用内下载。压缩包本体不随包（排除规则同其他模型）。

## BlackHole 安装方式
**DMG 不带 BlackHole 官方 pkg**：上游官方页面与 README 明确官方编译产物与安装包为 All rights reserved，只有源码是 GPL-3.0；任何再分发都不允许（<https://existential.audio/blackhole/>）。安装包不随包分发：清单只登记官方直链与 sha256，由用户点「安装」后从官方渠道取得 pkg；`build-dmg.sh` 的缓存 pkg 附带逻辑已删除，构建后断言 staged 目录与挂载卷内均无 `*.pkg`。**安装由用户在应用内触发、由 macOS 系统安装器完成**：应用从清单 `driver.urls.official` 下载 pkg 到临时目录，边下边校验清单的 `size_bytes` 与 `sha256`（不符即中止并删除），再经 `osascript … with administrator privileges` 在同一次授权里执行 `installer -pkg <pkg> -target / && { killall coreaudiod || true; }`；管理员授权与密码由系统弹框负责，应用不代填、不保存密码，安装包用完即删。安装/修复都会重启系统音频服务（`killall coreaudiod`，提示语先说明声音会中断 1-2 秒）让驱动重新枚举；不修改系统默认设备。下载的 pkg 不加也不检查 `com.apple.quarantine`：应用未启用 App Sandbox、`Info.plist` 无 `LSFileQuarantineEnabled`，本机 curl 下载实测只带 `com.apple.provenance`；`installer` 二进制不含 quarantine/spctl 相关字符串，故无需 `xattr` 清理（`installer` 不做 Gatekeeper 评估这一点为推断，未在干净机器上逐字验证）。

## xattr 脚本（dmg 内 `打开说明/解除隔离.command`）
```
#!/bin/bash
xattr -dr com.apple.quarantine "/Applications/同传箱.app" && open "/Applications/同传箱.app"
```
用户流程：拖入 Applications → 若被拦，系统设置→隐私与安全性→"仍要打开"（Touch ID/密码）→ 或运行该脚本。
**【v1 未实现（P3-v2-15-5）】** 上面的 `打开说明/解除隔离.command` 目前未随 dmg 产出（`scripts/build-dmg.sh` 无此步骤，`README.md` 也没有 xattr 说明）。v1 暂以“系统设置→仍要打开”为唯一被拦时的流程；补脚本或补用户指引，登记在 `spec/` 的安装指引条目，并待 U10 整包安装验证时定夺。

## 升级与卸载
- 升级：覆盖安装；配置 schema_version 迁移；模型目录在 Application Support，不随 app 重复拷贝。Gatekeeper 会对新包再拦一次，按「首次打开」第 2 步放行；设置与历史保留。
- **换包型**：升级/覆盖安装/换包一律不重开向导（只看 `onboarding.guided`）。最小→推荐：组合归 `recommended`，旧 user 副本变 duplicate，只列可回收、不自动删。推荐→最小：组合保留 `recommended`，随包文件消失导致核心缺失 → `Blocked` + `PackDowngraded` 原因标记（`pack_status.pack_change="downgraded"` / `pack_downgraded=true`）；后端不改组合、不自动下载，界面据此提供“下载推荐组合 / 改用最小组合”。同包型升级不弹换包说明；悬空槽/偏好按 `plan_repaired` 修复，其余组合不改写。
- 卸载脚本 `卸载并清理.command`：删除 app、数据目录 `~/Library/Application Support/com.local.tongchuanxiang`（以及开发期遗留的旧 identifier 目录 `~/Library/Application Support/app.ptt.interpreter`，两个都清理）、对应 `~/Library/Caches/<bundle id>`、`~/Library/Preferences/<bundle id>.plist`；可选 sudo 删除 `/Library/Audio/Plug-Ins/HAL/BlackHole2ch.driver`；提示用 `tccutil reset` 清授权。

## Windows（v1 不做，仅占位）
- 补全清单与新增平台步骤见 `docs/architecture.md` 的平台抽象说明。
- 产物：msi 或 NSIS exe；Tauri 在 Windows 使用 WebView2（安装包内置引导程序，个人自用无需商店）。
- 签名：个人自用不买证书，未签名会触发 SmartScreen"未知发布者"，用户点"更多信息→仍要运行"；与 macOS 自签方案思路相同，不引入付费项（C1）。
- 虚拟声卡：VB-Cable 类驱动，安装需管理员权限，流程与 BlackHole 对应，待未来调研选型（C16：优先成熟开源/免费方案）。
- 权限：无 TCC；系统音频走 WASAPI loopback，无授权弹窗；麦克风受"设置→隐私→麦克风"总开关影响，向导"授权"步改为检测该开关。
- 模型目录：`%APPDATA%\<App>`；密钥进 Credential Manager；卸载脚本对应改为 PowerShell。


## 命名约定（产品名统一为"同传箱"）
界面与 .app 显示名：同传箱；文件名/标识一律用 ASCII slug `TongChuanXiang`：bundle id `com.local.tongchuanxiang`（**永不更改**，`tauri.conf.json` identifier 与此一致，`build-dmg.sh` 预检不符即失败）、dmg `TongChuanXiang-<ver>-<pack>-<arch>.dmg`、证书 `TongChuanXiang Local Sign`。"PTT"仅作功能名（按住说话），不再作产品名。

**数据目录（以代码实际行为为准）**：应用用 Tauri `app_data_dir()`，即 `~/Library/Application Support/com.local.tongchuanxiang/`（目录名 = bundle id，不是 `TongChuanXiang`；配置、API Key、模型、pid 文件都在其下；docs 他处写的 `<App>` 均指此目录）。**旧 identifier `app.ptt.interpreter` 的开发期目录 `~/Library/Application Support/app.ptt.interpreter/` 不会自动迁移**：要保留其中的配置/API Key/模型就手动把内容搬进新目录，不要的手动删除；卸载脚本新旧两个目录都清理。bundle id 变更同时令旧 TCC 授权（麦克风/系统音频）作废，需重新授权。

## 透明浮层与私有 API
Tauri 在 macOS 上创建透明窗口（字幕浮层 `transparent: true`）需在 `tauri.conf.json` 设置 `app.macOSPrivateApi=true`，同时 `apps/desktop/src-tauri/Cargo.toml` 的 tauri 依赖须带 `macos-private-api` 特性（两边不一致时 tauri-build 报 “features … does not match the allowlist” 并失败；已核实 tauri 2.12.5 源码：该特性自 2.12.1 起为 no-op、API 恒开，但配置/特性一致性检查仍在，故两处都设）。它与 tauri-nspanel 同属私有 API 路线，自用分发可接受（不上架 App Store，C13）。**配置侧已落地**；真机验证项仍待做：开启后透明、非激活、全屏 Space 可见、点击穿透均工作（悬浮球/字幕窗待真机验收）。
