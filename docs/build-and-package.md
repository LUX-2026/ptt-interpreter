# 构建与打包

本页是构建、打包、签名与发布的完整步骤；硬规则与入口在 [CONTRIBUTING.md](../CONTRIBUTING.md) 的「构建与打包」一节。

以下命令都是仓库内真实存在的脚本；建议先跑一次 `bash scripts/doctor.sh` 确认本机状态。

## 1. 准备模型

```bash
bash scripts/fetch-models.sh          # 计划成员（最小包首启也会走同一套下载逻辑）
bash scripts/fetch-models.sh --group all
bash scripts/verify-models.sh         # 逐个复算 size / sha256
```

模型清单是 `spec/models-manifest.json`。`profiles.recommended` 的成员缺失会阻塞推荐包；不在推荐计划内的组合外模型缺失不会阻塞打包，应用会在需要时按需下载。

## 2. 构建应用（不打 DMG）

```bash
pnpm -C apps/desktop tauri build
```

构建需要 sherpa-onnx 静态库；`bootstrap.sh` 或 `scripts/fetch-sherpa-libs.sh` 会准备 `.cache/sherpa-libs`。没有该缓存时 `cargo` 会尝试联网下载。

## 3. 打包 DMG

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

## 4. 签名（打包默认需要固定证书）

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

## 5. 完整发布流程（可选）

```bash
bash scripts/release.sh --pack both       # 或 --pack minimal / recommended / --arch aarch64 / --arch x86_64
```

`release.sh --pack both` 先跑打包就绪检查与同提交 e2e 门禁，再串行构建两包，对每个 DMG 跑 `scripts/verify-dmg.sh` 挂载探针，最后生成 `dist/release-manifest.json`（`model_packs[]` 记录 pack/文件名/字节/sha256）与 SBOM。

e2e 证据：L1/L2 读本机 `.cache/e2e/` 的同提交报告，或用 `--e2e-ci-evidence <dir>` 读同一提交的 CI 产物并机械重算；L3 只在推荐包（`recommended`/`both`）的 `build-dmg.sh` 预检中检查，缺失默认失败，`--allow-real-device-missing` 才放行并警告；确需跳过计算证据只能用具名的 `--allow-e2e-unverified`。没有 e2e 证据发布直接失败，只做本地安装包请用 `build-dmg.sh`；`--dry-run` 预览门禁与构建计划。

## 6. 发布流程演练（dry run）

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

一次成功的演练必须：`verify`（完整 CI）通过，产出 `TongChuanXiang-<version>-minimal-universal.dmg` 与 `-recommended-universal.dmg`，并由 `Attest release artifacts` 生成 `SHA256SUMS`、SBOM 与 provenance 证明。两个 DMG 分别以 `dmg-minimal` / `dmg-recommended` 上传，`SHA256SUMS` 与 `sbom.spdx.json` 在 `release-artifacts`，provenance 由 `attest-build-provenance` 生成、挂在本次 run 上；以 `.github/workflows/release.yml` 的上传步骤为准。

演练与 tag 发布只差一步：`Draft GitHub release` 只在 tag 推送时执行。发布页标题 `同传箱 <tag>`，正文由 `.github/release-footer.md` 生成（首段、CHANGELOG 前 3 条、两个 DMG 的同名 `.sha256`、首次打开与升级步骤、已知限制），`.sha256` 与 DMG 一起上传。推荐包的 L1/L2 证据从本次 run 的 `e2e-l1-report`、`e2e-l2-ci-junit`、`e2e-l2-realtime-junit` 重算；L3 不在自动演练内，发布时缺失会被报告而不是静默放行。

预计耗时：`prepare` 约 1 分钟，`verify`（完整 CI）约 20–40 分钟；演练时两个 DMG 串行构建（tag 发布并行），单个 job timeout 180 分钟，通常 40–90 分钟，推荐包更久。在 Actions 的 `release` workflow run 页面查看日志与 artifacts；失败时按 job 名定位：`Resolve version and check notes`（版本一致性）、`Full CI on the release commit`（测试）、`Build <pack> DMG`（打包）。

## 7. 端到端测试（本地可选）

e2e 需要模型、固定签名证书、BlackHole 2ch 与真实音频设备，CI 不运行。完整说明见 [tests/e2e/README.md](../tests/e2e/README.md)。

```bash
bash scripts/e2e-setup.sh      # 建 Python 环境、构建并签名测试 app
bash scripts/e2e-doctor.sh     # 只读预检：缺什么、需要你授权哪几项
bash scripts/e2e.sh --level l1 # 纯 Python 度量库测试
bash scripts/e2e.sh --level l2 # Rust 装配测试
bash scripts/e2e.sh            # L1 + L2 + L3
```


缺授权、缺设备或缺可选模型时，对应用例会 SKIP 并写明缺项；SKIP 表示未验证，不算通过。`scripts/e2e.sh` 的退出码 0 只代表没有失败（全 SKIP 也是 0），不代表通过；发布门禁看 `bash scripts/e2e.sh --check-gate` 与报告，不看退出码。层选择与 `--list` 是同一套：`l1`/`l2`/`l3` 可单跑或组合（`--level l1,l2` 一次写出 gate 消费的同一份报告），`all` = L1+L2+L3，`l4` 只能单独跑，含 L4 的组合直接拒绝。
