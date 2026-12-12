# 桌面端 e2e 与截图

本目录的 `smoke.spec.ts` 是前端冒烟（Playwright，IPC 在页面内 mock），**不是**真实 e2e 证据；真实设备上的 e2e 见 [tests/e2e/README.md](../../../tests/e2e/README.md)。

## 唯一的测试 app（E2E-1）

`bash scripts/e2e-setup.sh` 是**唯一**的测试包构建入口：bundle id `com.local.tongchuanxiang.e2e`、产品名「同传箱E2E」、特性 `e2e-hooks`（默认构建与发布包不含），产物 `.cache/e2e-app/同传箱E2E.app`，用本机固定证书「TongChuanXiang Local Sign」签名，保证重编译后系统授权仍在。

构建末尾会做硬校验，任一不符立刻失败：

```bash
codesign -dv --verbose=4 .cache/e2e-app/同传箱E2E.app   # 必须含 Identifier=com.local.tongchuanxiang.e2e 与 Authority=TongChuanXiang Local Sign
plutil -extract CFBundleIdentifier raw -o - .cache/e2e-app/同传箱E2E.app/Contents/Info.plist  # 必须是同一个 id
```

**铁律：临时包绝不用生产 bundle id（`com.local.tongchuanxiang`）。**

- TCC 授权按 bundle id + 签名记录；用生产 id 编译的临时包每次重编译都会丢授权，用户要反复授权。
- `tccutil reset Microphone com.local.tongchuanxiang` 会连**生产包**的真实授权一起清掉，不是“只清测试包”。
- 所以任何临时/一次性构建都必须走 `e2e-setup.sh`（独立 id），不要手改 `tauri.conf.json` 的 `identifier` 或直接 `tauri build` 后改名。

## H9：权限状态覆盖（E2E-2）

测试包在 `PTT_E2E=1` 下可再用 `PTT_E2E_PERM_OVERRIDE=denied|not_determined|granted` 把权限读取固定成该状态：

```bash
PTT_E2E=1 PTT_E2E_PERM_OVERRIDE=granted .cache/e2e-app/同传箱E2E.app/Contents/MacOS/ptt-app
```

覆盖点位于 Rust 权限读取与采集启动路径：`PlatformServices.perms` 连同麦克风/房间麦一起换成读取覆盖状态的实例，因此 `perms_check`、preflight、`PermissionLost` 回读、界面渲染，以及 `MicCapture::start` 内部的「Denied 不开设备」判定看到的是同一个状态；覆盖层**自身不触发授权请求、也不改真实 TCC**；用例若显式调用 `request` 或打开系统设置，仍走系统真实流程（**可能弹框**）。未设 `PTT_E2E=1`、未设该变量或取值不认识时与今天行为一致。仅 `e2e-hooks` 测试构建含此路径，发布二进制不含 `PTT_E2E_PERM_OVERRIDE`（`scripts/check-e2e-hooks-absent.sh` 断言）。

**权限态与在听态要分开断言**（两者不是一回事：无权限时 `capture.start()` 仍可能成功，`deriveListen` 也只表达用户意图）：

- 权限态：H2 `{"kind":"perm_state","perm":"microphone"}` → `{state}`（与 `perms_check` 同一实现）。
- 在听态：H2 `{"kind":"listen_state"}` → `{phase,tray_listen,health,meeting_active,room_leg}`；`phase` 是链路相位，`health` 是旁听健康（如 `capture_failed`/`perm_lost`/`idle`），`tray_listen` 才是用户意图。用结构化字段断言，不要读界面文案。
- 驱动旁听：H2 `{"kind":"quick_run","action":"cmd.listen.pause_toggle"}` 走与按钮/菜单同一条内部入口（动作名放 `action`，信封的 `id` 是消息 id）。

例：`PTT_E2E_PERM_OVERRIDE=denied` 下先用 `perm_state` 断言权限态为 `denied`。采集结果要另读 `listen_state`，并先确认旁听源会用到麦克风：默认 `link.listen.source=system` 只采系统声音、不碰麦克风；要覆盖麦克风采集就把配置设为 `"link":{"listen":{"source":"room","room_mic":"<房间麦 UID>"}}`（`room` 走 `MicCapture`，`both` 两路都开）。之后驱动开始旁听，用 `listen_state` 的 `phase`/`health` 断言采集结果，再换 `granted` 跑同一动作对比；不同 listen 源的结论不同，不要照搬固定值。权限态看 `perm_state`、采集结果看 `listen_state`，不靠界面文案。

## 窗口级截图（E2E-4）

只截目标窗口、不带桌面背景、不带投影。两种做法：

1. **按窗口 id 截（推荐）**：先取 `CGWindowID`，再 `screencapture -l <CGWindowID> -o <out.png>`（`-o` 去掉窗口阴影）。脚本：`bash scripts/window-shot.sh --owner 同传箱E2E --out /tmp/window.png`（按 owner/title 过滤；`--list` 先列出可见窗口）。

   ```bash
   # 手工等价流程：列出窗口 id（Swift 调 CGWindowListCopyWindowInfo）
   swift - <<'SWIFT'
   import CoreGraphics
   let opts = CGWindowListOption(arrayLiteral: .optionOnScreenOnly, .excludeDesktopElements)
   for w in (CGWindowListCopyWindowInfo(opts, kCGNullWindowID) as? [[String: Any]] ?? []) {
     let owner = w[kCGWindowOwnerName as String] as? String ?? ""
     let name = w[kCGWindowName as String] as? String ?? ""
     let id = w[kCGWindowNumber as String] as? Int ?? 0
     if !owner.isEmpty { print("\(id)\t\(owner)\t\(name)") }
   }
   SWIFT
   screencapture -l <CGWindowID> -o out.png
   ```

2. **窗口由 GUI 自动化工具持有时**（前台被占用），用该工具自带的单窗口截图；它给不出窗口 id 时仍按上面的 `screencapture -l` 走，不要用全屏 `screencapture`。

**不要**用 `screencapture -x`（整屏）或交互式选区作为 e2e 证据：会带入桌面背景与其它窗口。截图命令原文记进报告，图片随 PR 附上。

## 批量截图：快环与慢环

**快环（秒级，不编 Rust）**：`bash scripts/ui-shots-fast.sh` 先用 `e2e/geometry.spec.ts` 断言默认视口下无横向溢出、文字截断、控件出界与文字重叠（失败即红），再用 mock 逐场景出图；清单见 `e2e/shots-data.ts`。截完自动拼带 `窗口 | 场景 | 视口` 标签的 `grids/grid-<窗口>.png`；加 `--baseline <旧目录>` 只对变化场景出 `diffs/` 三栏图（改前 | 改后 | 红框），未变跳过。`--windows`/`--only`/`--all-sizes` 过滤，`--no-grid`/`--no-geometry` 跳过对应步骤。产物在 `.cache/ui-shots/<时间戳>/`。

**慢环（真实窗口）**：`bash scripts/ui-shots-slow.sh` 默认只截 1 张真实窗口接线图；`--all` 截全部，`--window <名字片段>` 指定窗口。先跑 `e2e-setup.sh --debug`（源码没变会跳过），`--skip-build` 复用现有包，`--keep-open` 截完不关，`--env PTT_E2E_PERM_OVERRIDE=denied` 透传覆盖开关（脚本自动带 `PTT_E2E=1`）。产物在 `.cache/ui-shots/slow-<时间戳>/`。快环用于迭代，慢环只交真实接线图。
