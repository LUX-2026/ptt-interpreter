macOS 菜单栏里的双向会议翻译。默认在本机处理会议声音，只把文字发往你配置的翻译服务；启用「云端实时同传」时音频会上传。

## 本版变更

{{CHANGES}}

## 下载

- **推荐包（模型随包）**：`TongChuanXiang-<version>-recommended-universal.dmg`
- **最小包（首次启动下载模型）**：`TongChuanXiang-<version>-minimal-universal.dmg`

两个包都是 universal，同一份同时支持 Apple 芯片与 Intel Mac。

## 校验

每个 DMG 旁附同名的 `.sha256`。下载后在该目录执行：

```bash
shasum -a 256 -c TongChuanXiang-<version>-recommended-universal.dmg.sha256
shasum -a 256 -c TongChuanXiang-<version>-minimal-universal.dmg.sha256
```

也可以校验构建来源：

```bash
gh attestation verify TongChuanXiang-<version>-recommended-universal.dmg --repo LUX-2026/ptt-interpreter
```

`SHA256SUMS` 与 `sbom.spdx.json` 也在附件里。

## 首次打开

1. 打开 DMG，把「同传箱」拖到「应用程序」。
2. 在「应用程序」里双击「同传箱」。若提示「无法打开」或「Apple 无法验证」，点「完成」，再到「系统设置 → 隐私与安全性」，点「仍要打开」。
3. 用 Touch ID 或登录密码确认。首次启动后按提示授予麦克风与「屏幕与系统音频录制」；若系统提示重启，重启一次。

「仍要打开」只在尝试打开后的短时间内出现；没看到就回到第 2 步重新双击一次。

## 升级

1. 退出同传箱。
2. 打开新 DMG，把「同传箱」拖到「应用程序」替换旧版本。
3. 按首次打开的第 2 步放行。升级后到「系统设置 → 隐私与安全性」确认麦克风与「屏幕与系统音频录制」仍开启；若显示已开启但没有声音，把对应开关关掉再打开一次，必要时退出同传箱再打开。设置与历史保留。

同传箱是本地签名，每个版本的签名身份都会变，系统可能把新版本当成另一个应用。升级后权限没生效时，按第 3 步重新授予一次即可。

## 已知限制

本地签名、未公证；Intel 机器未做完整实机验证。

需要 macOS 15.0 或更高版本。许可为 PolyForm Noncommercial 1.0.0（仅限非商业使用）。
