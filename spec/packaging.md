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
| `NSMicrophoneUsageDescription` | 用于录下你说的话并翻译（音频不会上传） | 麦克风（说话链路） |
| `NSAudioCaptureUsageDescription` | 用于听取会议声音并生成字幕（音频不会上传） | Core Audio tap 系统音频录制（v1 运行环境 macOS ≥15.0） |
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
- 随包：推荐包按 `profiles.recommended` 带模型（以 models-manifest.json 的 size_bytes 为准，如 ASR 165.8MB、VAD 0.64MB、中文 melo 167MB、英文 VCTK 151.8MB（tar 体积，解包约 203MB；Kokoro 147MB 为可选下载，不计入推荐包），文档他处数字仅为估计）；最小包无模型。两包都带许可证文本与署名，都不带第三方安装器。
- `hdiutil create -volname 同传箱 -srcfolder dist/<pack>/ -format UDZO TongChuanXiang-<ver>-<pack>-universal.dmg`；生成对应 `.sha256`。

## 两个模型包（`build-dmg.sh --pack minimal|recommended`）

- 产物、命名、包标记、清单 v2、解析与来源、升级规则见下文「模型包契约」；本节只保留构建侧接口。
- `--pack minimal`：不含 `Resources/models`，不带包标记。
- `--pack recommended`：按 `profiles.recommended` 暂存成员**解压后形态**到 `Contents/Resources/models`，写 `model-pack.json` 与 `bundle-manifest.json`；成员由 `scripts/lib/model-plan.sh members recommended` 给出。
- 暂存前 `scripts/verify-models.sh --profile recommended`；未通过即失败并提示 `fetch-models.sh`。暂存到 `.cache/bundle-staging/models`（`.cache/` 被 git 忽略，保留供复查，下次覆盖）：目录已存在则复制；只有 `*.tar.bz2` 则用系统 `tar -xjf` 解压。
- 排除：压缩包本体、`sha256.txt`、清单外文件、任何第三方安装器（含 `BlackHole*.pkg`）。
- 资源目录约定：包内 `<resource_dir>/models/<原目录结构>`（macOS 即 `Contents/Resources/models/`）；运行期按 `ModelRoots` 查找随包模型。
- 许可文本：仓库 `assets/licenses/`（Apache-2.0、VCTK CC BY 4.0 + 署名、MeloTTS MIT、来源说明）整个目录随包进 `Contents/Resources/licenses/`；**两包都带**（vits-vctk/MeloTTS 是推荐成员，许可与署名是分发条件）。构建前断言四份文件存在且非空，构建后核对产物内同样四份存在且非空。
- 资源经 `tauri build --config` 的临时 JSON（`bundle.resources`）叠加，`tauri.conf.json` 不变（`{assets/licenses/: licenses/}`，推荐包再加 `{<暂存模型目录>/: models/}`）；构建后核对随包文件数与暂存结果一致。
- `--stage-only`（须与 `--pack recommended` 同用）只暂存、不构建不签名，用于复查裁剪结果；`--dry-run --pack recommended` 打印裁剪后的清单与估算大小。
- `bundle_files` / `bundle_overrides`：推荐包暂存按 `bundle_files` 白名单只取列出的文件；`bundle_overrides` 指定的文件在暂存时替换为清单版本（下载并校验 sha256，如 VCTK 的 HF 版 lexicon）。`fetch-models.sh` 在本地解压后应用同一份 `bundle_overrides`，保证最小包/本地开发取到的模型与推荐包随包口径一致。
- 清单状态门禁：暂存成员（`profiles.recommended.slots` 的 id，去掉 `driver`）每项 `status` 必须为 `verified`，否则拒绝打包。状态含义：`verified`=本机文件 sha256/大小与清单一致（`verify-models.sh` 通过）；`needs_fetch`=尚未在本机取得并比对；`needs_review`=已取得，待许可/质量评审，不得仅凭校验升级。
- **推荐包随包规则**：只随 `profiles.recommended` 成员（vad/asr/asr_stream/punct/spk_embed/tts_melo/tts_vctk）；Kokoro 等不在任何 profile 内的候选**不随包**，由应用内「中文声音 / 英文声音」列表或按需下载；其缺失/未校验不阻断打包（已存在但损坏仍由运行期 `models_status` 体现）。当前 `tts_vctk` 已实测归档并 `verified`。
- `--allow-needs-review`（仅 `--pack recommended`，个人自用不分发构建）：放行 `needs_review` 条目；缺省仍拒绝。**只放行 needs_review**，`needs_fetch` 等其它非 verified 仍拒绝。放行时输出醒目警告并列出条目，注明“仅限个人自用，不得对外分发”。
- **打包就绪总检** `scripts/packaging-readiness.sh [--json] [--arch …] [--adhoc] [--no-fix]`：逐项列出推荐包所需资源并给 绿/黄/红 与“谁来做”——清单全部模型（本地复算 size/sha256、是否解压、是否随包；不信 status 字）、sherpa 静态库（arm64+x64）、tauri-nspanel（黄：需联网）、签名证书（黄：需用户）。默认会补可补的（下载公开资源并校验哈希、生成音色）；`--no-fix` 只检查。**非推荐成员（如 Kokoro/tts_fixed、driver）缺失/未校验记黄 `optional_download`，但不算红、不阻断出包**（推荐包只随 `profiles.recommended` 成员，其余由应用内按需下载）；只有红项改变“可以打包”的结论。退出码 0 全绿或仅可选模型未装 / 1 有红 / 3 有需处理的黄。`build-dmg.sh --pack recommended` 开头以 `--json --no-fix` 调用它（`--stage-only` 除外）：红一律拒绝；黄须放行——`needs_review` 用 `--allow-needs-review`，其余用 `--allow-yellow`（`--adhoc` 自动放行 `adhoc_signing`；`optional_download` 默认放行）。
- 未验证：真实两包构建、签名后 DR、随包模型运行期可读性。

## 模型包契约（v2）

### 1. 产物

| 产物 | 内容 | 命名 |
|---|---|---|
| 最小包 | 应用 + 许可与署名，**无** `Contents/Resources/models` | `TongChuanXiang-<ver>-minimal-universal.dmg` |
| 推荐包 | 应用 + `profiles.recommended` 全部成员（解压形态）+ `model-pack.json` + `bundle-manifest.json` + 许可与署名 | `TongChuanXiang-<ver>-recommended-universal.dmg` |

- 两包同一套代码路径、同一套首次使用体验；差别只在模型从哪来。
- 推荐包不因模型随包而省略虚拟麦/权限引导；最小包不因缺模型而阻断旁听之外的设置。
- 两包都**不**夹带第三方安装器（含 `BlackHole*.pkg`）；驱动安装始终是引导用户运行官方安装包。
- 构建：`build-dmg.sh --pack minimal|recommended`，两包各自输出目录，构建前清空，禁止互相污染。

### 2. 包标记与探测

推荐包写入 `Contents/Resources/model-pack.json`：

```json
{ "pack": "recommended", "schema_version": 2, "manifest_sha256": "…" }
```

- 无标记 → `Minimal`。
- 有标记且 `Resources/models` 可读 → `Recommended { bundled_root }`。
- 有标记但目录缺失/不可读，或标记的 `schema_version` 运行期不支持 → `Broken`：只给「重新安装应用」，**不降级为最小包、不下载**。
- 构建断言：最小包没有 `Resources/models`；推荐包有标记、成员齐全、`bundle-manifest.json` 与暂存结果一致。

### 3. 根与来源

`ModelRoots { user_root, bundled_root: Option<PathBuf>, pack, dev_override }` 在组合根构造并注入；业务 crate 只接收它，不自己拼路径。

- `origin=bundled` 当且仅当 `pack==Recommended` 且 `id ∈ members(profiles.recommended)`；文件缺失/损坏不改变来源。
- 其余 `origin=user`。
- **不跨来源回退**：bundled 只查 `bundled_root/<artifact.name>`，user 只查 `user_root/<artifact.name>`。
- 两处都有 = `duplicate`：就绪用 bundled，user 副本只列可回收字节，不自动删除。
- 写操作只允许落 `user_root`；`install_dir != bundle_dir` 是不变量。
- `dev_override` 保留 `PTT_MODELS_DIR` / `.cache/models` 语义，供测试、示例与本地评估使用。
- **`artifact.name` 是唯一落盘名来源**；禁止从 URL 推导文件名（如 `url_filename`）形成第二条规则。

### 4. 清单 v2

`spec/models-manifest.json` 升级到 `schema_version: 2`；实现 PR 同步更新文件本身与 Rust 解析器。

```jsonc
{
  "schema_version": 2,
  "install_dir": "…",
  "download": { "mirror_order": ["modelscope", "official", "github", "huggingface"] },
  "models": [{
    "id": "tts_melo",                    // ^[a-z0-9_]+$，唯一
    "name": "…",
    "purpose": "tts",                    // vad|asr|asr_stream|punct|speaker|tts|driver
    "core": false,                       // 仅 purpose=vad/asr 为 true，且同 purpose 唯一
    "license": { "id": "MIT", "name": "…", "url": "…", "copyright": "…", "notice": "…" },
    "size_bytes": 167006755,
    "installed_bytes": 182000000,
    "artifact": { "kind": "directory", "name": "vits-melo-tts-zh_en" },
    "marker_files": ["model.onnx", "tokens.txt", "lexicon.txt"],
    "capabilities": { "streaming": false, "offline": true, "punctuation": false, "word_times": false },
    "tiers": ["A", "B", "C"],
    "requires_arch": null,
    "sha256": "…",
    "urls": { "modelscope": "…", "github": "…" }
  }],
  "profiles": {
    "recommended": { "slots": {
      "vad": "vad", "asr": "asr", "asr_stream": "asr_stream",
      "punct": "punct", "speaker": "spk_embed",
      "tts_zh": "tts_melo", "tts_en": "tts_vctk"
    } },
    "minimal": { "slots": { "vad": "vad", "asr": "asr", "punct": "punct", "speaker": "spk_embed" } }
  }
}
```

- 删除 `delivery`、`bundled_in_dmg` 及散落的“必需/可选”描述；成员身份只由 `profiles` 决定。
- `license` 必须是对象且含 `id`、`notice`；`id` 为 SPDX 标识或 `LicenseRef-*`。自由字符串视为解析失败。
- `purpose` 与槽家族一一对应（`tts_*` ↔ `tts`）；槽不得引用 `driver`。
- 解析失败（任一校验不过）= 应用进入“组件读不出来”，不半可用、不猜。

校验清单（负例必须有测试）：`schema_version` 非 2；缺 `profiles` 或缺 `recommended`/`minimal`；未知槽/槽值为数组/同计划重复；引用不存在 id 或 `driver`；计划缺 vad 或 asr；`core` 标记与 vad/asr 不一致或同 purpose 多个 core；id 重复或非法；`purpose` 与槽不匹配；`artifact.name` 为空/含分隔符/为 `.`/`..`；`kind` 非 file/directory；目录型 `marker_files` 为空；大小为 0 或文件型 `installed_bytes != size_bytes`；计划成员缺 `tiers` 或缺 `urls`；发布构建文件型缺 `sha256`；`license` 不合格；计划成员许可在署名清单中找不到。

### 5. 解析器

`crates/models/src/plan.rs`，纯函数、无 I/O：

- 输入：清单、选择、档位、架构、来源映射、就绪映射。
- 输出：规范顺序槽行 `{slot, model_id, purpose, core, supported, origin, status, download_bytes, installed_bytes}`、去重 id、合计字节、`core_ready`、`plan_complete`、`degraded`。
- `members`（包内容）与 `runnable`（本机可跑）分开；同一模型填两个槽时槽行重复、id 去重。
- 错误：`UnknownProfile` / `UnknownSlot` / `UnknownModel` / `CustomMissingCore` / `InvalidSlotValue`。

脚本侧只读 `profiles.*.slots` 字面量（`jq`），不重写解析；`scripts/lib/model-plan.sh` 只提供 `members <profile>` 与 `bytes <profile>`。校验归 Rust 测试，`scripts/check-model-plan.sh` 只做静态守卫（四个打包脚本不得自造选成员逻辑）。

### 6. 持久化与修复

配置 schema v6 新增（schema 与代码在实现 PR 同步）：

- `models.plan`：`recommended | minimal | custom`
- `models.slots`：仅 `custom` 写全量槽→id
- `models.preferences`：槽→id 的偏好，不与计划冲突

悬空槽或未知 id **不阻断启动**：按 `profiles.recommended` 修复、记 `plan_repaired`，下次启动给一次说明；用户偏好保留，除非引用已删除的模型。

### 7. 升级与旧副本

- 覆盖安装、换包、升级一律**不重开引导**；按包型给一次性说明或模型页角标。
- 推荐 → 最小：解析进入 `Blocked`，给「下载推荐组合 / 改用最小组合」，**不自动下载**。
- 最小 → 推荐：不弹主窗卡；旧 user 副本列为「不再使用的副本」，显示可回收字节，逐条删除，不自动删。
- 升级不改写组合（悬空槽与偏好除外）。

### 8. 构建、发布与门禁

- `verify-models.sh --profile <name>`；`fetch-models.sh` 默认组 = `recommended`；`packaging-readiness.sh` 对推荐成员缺失判红。
- 推荐包暂存时生成 `bundle-manifest.json`（相对路径、字节、sha256）；运行期只做存在性与标记检查，不用目录体积启发式。
- `release.sh --pack both`：串行构建、逐包校验；`release-manifest.json` 改 `model_packs[]`。
- 门禁：清单不变量测试；成员静态守卫；构建后挂载探针（独立二进制，按 `bundle-manifest.json` 校验可读与哈希）；推荐包断网启动无下载事件；最小包零网络直到显式开始；只读 Resources 零写入；诱饵测试（user 目录放假副本，bundled id 必须解析到 Resources）；署名完整性（每个成员与可下载候选都能在 notices 找到 `license.notice` 与正文）；两包内「第三方许可」入口可达；DMG 内无第三方安装器。

### 9. 不变量

1. 最小包不含模型；推荐包含 `profiles.recommended` 全量成员。
2. 解析不跨来源回退；写只落 `user_root`。
3. `artifact.name` 是唯一落盘名；URL 不参与命名。
4. `core_ready`（能不能听）与 `pack_complete`（包是否完整）分开表达。
5. 包损坏只给重装，不降级、不下载。
6. 包型差异不改变首次使用体验的结构，只改变模型来源与补齐方式。

## 发布编排（`scripts/release.sh`）
- 一条命令「门禁 → 构建 → 产物校验 → 元数据」，只编排、不重写 `build-dmg.sh`：`bash scripts/release.sh [--pack minimal|recommended|both] [--arch universal|aarch64|x86_64] [--dry-run]`。
- 门禁（必须全过）：`packaging-readiness.sh --no-fix` 退出码 0；同提交 L1+L2 报告存在且无 FAIL/ERROR（`python3 -m ptt_e2e.gate --l12-only`，与 `build-dmg.sh` 使用同一份 `tests/e2e/ptt_e2e/gate.py` 判据）。注意：`--pack recommended` 下 `build-dmg.sh` 自己还会再跑一次完整 e2e 门禁（含 L3 与引导期规则）。
- 构建后校验：DMG 存在、`hdiutil attach -nobrowse -readonly` 可挂载、卷内一个 `.app`、`Contents/Resources/licenses/` 下 `assets/licenses/` 每份许可文本非空、`Info.plist` 的 `CFBundleShortVersionString` 与发布版本一致；不过即退出非 0。
- 版本（不修改版本文件；由发布车道 A 维护）：`PTT_RELEASE_VERSION` → HEAD 精确 git tag（去前导 `v`）→ `tauri.conf.json` version。
- 产物命名：两个 DMG，分别 `dist/TongChuanXiang-<ver>-minimal-universal.dmg` 与 `dist/TongChuanXiang-<ver>-recommended-universal.dmg`，各带 `.sha256`；版本/架构/提交记在 `dist/release-manifest.json` 与 `.app` 的 `Info.plist`。当前 `universal` 同时支持 Intel 与 Apple 芯片，不为 Intel 单独出包。
- `dist/release-manifest.json`：`version`、`git_sha`、`built_at`（`SOURCE_DATE_EPOCH` 优先，ISO8601 UTC）、`arch`、`model_packs[]`（每包的 pack 名、文件名、字节数、sha256）、`artifacts[]`（文件名/字节数/sha256）、`licenses[]`、`sbom[]`。
- `SOURCE_DATE_EPOCH` 设置时注入构建环境并用于 `built_at`，manifest 时间戳可复现；镜像内文件时间是否完全跟随取决于 `ditto`/`hdiutil`。
- SBOM：`dist/sbom/cargo.spdx.json`（`cargo metadata`，最小 SPDX 2.3）与 `dist/sbom/npm.spdx.json`（`pnpm licenses list --json`，等价 license-checker，不新增依赖）；体积小、`dist/` 已被 git 忽略。
- `--dry-run`：不跑门禁、不构建、不写盘，打印门禁与构建计划及发布清单预览。

## TTS（按译文语言分槽）
- **三个本地来源 + 系统兜底，无独立进程**：`melo`（中文槽默认）、`vctk`（英文槽默认）、`kokoro`（可选）、`system`（兜底）；均为进程内 `sherpa-onnx OfflineTts` 或平台系统朗读。不启动独立进程、不监听回环端口、不注册参考音频；`TtsProvider` 契约四个来源都按它注册。
- **必需模型条目**：`tts_melo` = `vits-melo-tts-zh_en`（MIT，约 167MB，已 verified，随包）与 `tts_vctk` = `vits-vctk`（Apache-2.0 + VCTK CC BY 4.0，tar 151.8MB / 解包约 203MB，已 verified，随包；官方归档 `vits-vctk.tar.bz2`，sha256 `4f0a02db…2490`）。两者属于 `profiles.recommended`，随推荐包提供；最小包按计划下载。
- **Kokoro 可选**：`tts_fixed` = `kokoro-int8-multi-lang-v1_1`（Apache-2.0，hexgrad/Kokoro-82M，103 音色；压缩包 147,052,523 B ≈147MB，解包 ≈210MB；sha256 `259c9c8bc906d6078e4e0570421885dabb68b539c2f970fcbb890a58eeaf3e9c`；marker_files 至少 `model.int8.onnx`、`voices.bin`、`tokens.txt`、`lexicon-us-en.txt`、`lexicon-zh.txt`）不在任何 profile 内，不随两包、不参与首启备齐；由应用内声音列表按需下载。
- **下载与校验**：推荐成员随包（解包形态进 `<Resources>/models/`）或由 `models_download` 按 `download.mirror_order` 拉取，支持断点续传；可选 Kokoro 走同一套下载/校验。无论随包复制还是下载，**落盘后必须按清单 `size_bytes` 与 `sha256` 校验**（`scripts/verify-models.sh`；运行期 `ModelCatalog::verify`）；`status` 非 `verified` 时 `build-dmg.sh` 拒绝打包。校验失败按损坏处理，重新备齐（`models_repair`）。
- **下载期间不阻塞首用**：缺 Kokoro 时该语言槽用系统声音兜底，后台下载；完成后行尾轻提示「新声音已就绪」，声音列表显示进度/失败状态。下载/校验失败不影响字幕、翻译与旁听。
- **打包体积**：推荐包需计入 tts_melo ≈167MB（tar）与 tts_vctk ≈152MB（tar；解包 203MB）；Kokoro 的可选下载包不计入推荐包，但发布端仍需保留其 URL/sha256 供应用内下载。压缩包本体不随包（排除规则同其他模型）。

## BlackHole 安装方式
安装包里带 BlackHole **官方原始 pkg**（不重新打包、不修改、保持官方签名，C13）。**安装由 macOS 系统安装器完成**：引导页给「打开安装包」，用户在系统安装器里点两下完成，管理员授权与密码由系统负责。**软件不静默安装、不代填管理员密码、不调用 `osascript … with administrator privileges` 代执行 `installer`**。软件只负责三态检测（未安装 / 装了但系统没认到 / 就绪）与文字引导；装完提示「需要重启电脑后生效」（coreaudiod 需重启），不自动 `killall coreaudiod`、不修改系统默认设备。

## xattr 脚本（dmg 内 `打开说明/解除隔离.command`）
```
#!/bin/bash
xattr -dr com.apple.quarantine "/Applications/同传箱.app" && open "/Applications/同传箱.app"
```
用户流程：拖入 Applications → 若被拦，系统设置→隐私与安全性→"仍要打开"（Touch ID/密码）→ 或运行该脚本。
**【v1 未实现（P3-v2-15-5）】** 上面的 `打开说明/解除隔离.command` 目前未随 dmg 产出（`scripts/build-dmg.sh` 无此步骤，`README.md` 也没有 xattr 说明）。v1 暂以“系统设置→仍要打开”为唯一被拦时的流程；补脚本或补用户指引，登记在 `spec/` 的安装指引条目，并待 U10 整包安装验证时定夺。

## 升级与卸载
- 升级：覆盖安装；配置 schema_version 迁移；模型目录在 Application Support，不随 app 重复拷贝。推荐 → 最小或反向换包按下文「模型包契约 §7」处理，不重开引导、不自动下载。
- 卸载脚本 `卸载并清理.command`：删除 app、数据目录 `~/Library/Application Support/com.local.tongchuanxiang`（以及开发期遗留的旧 identifier 目录 `~/Library/Application Support/app.ptt.interpreter`，两个都清理）、对应 `~/Library/Caches/<bundle id>`、`~/Library/Preferences/<bundle id>.plist`；可选 sudo 删除 `/Library/Audio/Plug-Ins/HAL/BlackHole2ch.driver`；提示用 `tccutil reset` 清授权。

## Windows（v1 不做，仅占位）
- 补全清单与新增平台步骤见 `docs/architecture.md` 的平台抽象说明。
- 产物：msi 或 NSIS exe；Tauri 在 Windows 使用 WebView2（安装包内置引导程序，个人自用无需商店）。
- 签名：个人自用不买证书，未签名会触发 SmartScreen"未知发布者"，用户点"更多信息→仍要运行"；与 macOS 自签方案思路相同，不引入付费项（C1）。
- 虚拟声卡：VB-Cable 类驱动，安装需管理员权限，流程与 BlackHole 对应，待未来调研选型（C16：优先成熟开源/免费方案）。
- 权限：无 TCC；系统音频走 WASAPI loopback，无授权弹窗；麦克风受"设置→隐私→麦克风"总开关影响，向导"授权"步改为检测该开关。
- 模型目录：`%APPDATA%\<App>`；密钥进 Credential Manager；卸载脚本对应改为 PowerShell。


## 命名约定（产品名统一为"同传箱"）
界面与 .app 显示名：同传箱；文件名/标识一律用 ASCII slug `TongChuanXiang`：bundle id `com.local.tongchuanxiang`（**永不更改**，`tauri.conf.json` identifier 与此一致，`build-dmg.sh` 预检不符即失败）、dmg `TongChuanXiang.dmg`、证书 `TongChuanXiang Local Sign`。"PTT"仅作功能名（按住说话），不再作产品名。

**数据目录（以代码实际行为为准）**：应用用 Tauri `app_data_dir()`，即 `~/Library/Application Support/com.local.tongchuanxiang/`（目录名 = bundle id，不是 `TongChuanXiang`；配置、API Key、模型、pid 文件都在其下；docs 他处写的 `<App>` 均指此目录）。**旧 identifier `app.ptt.interpreter` 的开发期目录 `~/Library/Application Support/app.ptt.interpreter/` 不会自动迁移**：要保留其中的配置/API Key/模型就手动把内容搬进新目录，不要的手动删除；卸载脚本新旧两个目录都清理。bundle id 变更同时令旧 TCC 授权（麦克风/系统音频）作废，需重新授权。

## 透明浮层与私有 API
Tauri 在 macOS 上创建透明窗口（字幕浮层 `transparent: true`）需在 `tauri.conf.json` 设置 `app.macOSPrivateApi=true`，同时 `apps/desktop/src-tauri/Cargo.toml` 的 tauri 依赖须带 `macos-private-api` 特性（两边不一致时 tauri-build 报 “features … does not match the allowlist” 并失败；已核实 tauri 2.12.5 源码：该特性自 2.12.1 起为 no-op、API 恒开，但配置/特性一致性检查仍在，故两处都设）。它与 tauri-nspanel 同属私有 API 路线，自用分发可接受（不上架 App Store，C13）。**配置侧已落地**；真机验证项仍待做：开启后透明、非激活、全屏 Space 可见、点击穿透均工作（悬浮球/字幕窗待真机验收）。
