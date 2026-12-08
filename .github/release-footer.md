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

双击「同传箱」→ 系统设置 → 隐私与安全性 → 「仍要打开」→ 授予麦克风与「屏幕与系统音频录制」。

## 升级

退出同传箱 → 打开新 DMG 替换 → 按首次打开三步放行。设置与历史保留。

## 已知限制

本地签名、未公证；Intel 机器未做完整实机验证。

需要 macOS 15.0 或更高版本。许可为 PolyForm Noncommercial 1.0.0（仅限非商业使用）。
