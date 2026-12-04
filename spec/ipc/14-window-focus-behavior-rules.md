# IPC 契约·窗口焦点规则、HudDriver 与窗口行为不变量（自旧《前端整体设计》04/03 册摘出）

> 主题：键盘焦点规则 F1–F6、`HudDriver` 前端驱动接口、拖动/缩放细节、契约层验收、窗口行为统一规则｜条数：4｜最后整理：2026-11-15（票 17 退役确认窗与字幕窗输入坞）
> 来源：旧《前端整体设计》（已归档，不随仓库分发）；本文只保留已被代码实现、被 spec/代码注释引用的契约，含义不改。窗口命令/事件/配置键/capability 的签名见 [13-window-key-regions.md](13-window-key-regions.md)。界面与交互布局以 `docs/design/DESIGN.md` 为准；两者不一致处以本 spec 的命令语义为准。

## 4.1 焦点规则 F1–F6（既定前提）
- **F1** H 类窗口（字幕窗、球）`show`、悬停、拖动、点按钮，都**不激活应用、不夺走会议软件的键盘焦点**。
- **F2** 前端在**任何标了 `data-wants-key` 的元素**上 `pointerdown`（捕获阶段）时调 `window_request_key(label)`。Rust：记录当前前台应用 → 让本窗口可成为 key（`canBecomeKey=true`）→ 必要时激活应用（Accessory 下需要）→ `makeKeyAndOrderFront`，完成后发事件 `window_key_changed{label,key:true}`。失败返回 `E_WINDOW_KEY`（带原因：`no_activation_policy` / `window_missing` / `timeout`）。〔落地订正：实现为不抛错、返回 `key:false`+`reason`，没有新增错误码，见 13 号文件。〕
- **F3** 归还：前端在 Esc、发送后空闲 8 秒、窗口失焦 >400ms 时调 `window_release_key(label)`。Rust：窗口 `resignKey`、`canBecomeKey=false`、**把键盘还给 F2 时记录的应用**（用户若已主动点了别的应用，则不抢回）；发事件 `key:false`。
- **F4** 全局热键与窗口焦点**无关**，任何时候可用（发言键与常用语热键即靠此）。
- **F5** 输入法：取键后中文输入法候选窗应能正常弹出；前端 Enter 判定一律 `!e.isComposing`。（真机项）
- **F6** 非激活时的键盘可达：热键 `focus_overlay`，把 key 给字幕窗手柄条/控制簇（VoiceOver/键盘用户入口）；Esc 归还。

## 4.2 前端驱动层 `lib/window/hud.ts`
```ts
interface HudDriver {
  requestKey(label: string): Promise<{ key: boolean; reason?: string }>;
  releaseKey(label: string): Promise<void>;
  setInteractiveRegions(rects: Rect[]): Promise<void>; // 相对窗口左上角，逻辑像素
  startDragging(): Promise<void>;
  startResize(dir: 'SouthEast' | …): Promise<void>;
  onKeyChanged(cb: (e: { label: string; key: boolean }) => void): Promise<() => void>;
}
```
生产实现包 Tauri `invoke/events/getCurrentWindow()`，测试用 `FakeHudDriver`（记录调用、可模拟失败/超时）。接线测试登记“输入控件 → request_key”，测试走真实组件 + Fake 驱动，断言 pointerdown 触发申请、失败时出现兜底。Svelte action：`use:wantsKey={{label}}`，给元素加 `data-wants-key` 并绑定 pointerdown/focusout/Esc；一处实现，字幕窗行内编辑等复用（字幕窗输入坞与确认窗已随票 17 退役）。

## 4.5 拖动与缩放细节 / 4.6 契约层验收
- `data-tauri-drag-region` **只作用于带该属性的元素本身，不继承给子元素**：给手柄条容器与其中的纯文字/空白 span 加；按钮、滑块、chip 不加，故点击不会变成拖动。窗口内正文区不拖（避免与文字选择/回看滚动冲突）；锁定时手柄条不加拖动属性。
- 缩放：右下 `◢` grip（16×16）调 `startResizeDragging('SouthEast')`；窗口 `resizable:true` 保留，边缘命中区由系统给。最小 360×80（胶囊为固定 360×36，不可缩放）。
- 验收：Fake 驱动单测（pointerdown→请求；失败→兜底出现；Esc→释放；重复请求幂等）；Rust 侧单测（`interactive_regions` 并集与空回落；`window_request_key` 在 Accessory 策略下 key=true）；真机项：默认穿透档下点字幕窗内可编辑控件聚焦并能输入中文；Esc 后会议软件前台应用恢复；Zoom/Teams/飞书/腾讯会议全屏下同样成立；VoiceOver 下 `focus_overlay` 可达（逐项待真机验收）。

## 03 窗口行为统一规则（评审检查项；逐窗口矩阵以本文为准，其中未落地的行为以 v2 为准）
1. **非激活窗口里任何 pointerdown 都不得导致应用激活**，除非命中 `data-wants-key`。
2. **拖动**：H 类（字幕窗、悬浮球）一律提供手柄（`data-tauri-drag-region`）；T/N 类用系统标题栏。拖动期间后端强制不穿透。
3. **隐藏必有 ≥3 条唤回路径**（热键、托盘、球/主窗口之一），且隐藏瞬间给一次一行提示（含热键）。
4. **穿透永远不覆盖任何展开的面板**；锁定（🔒）= `full` 档，只有顶边 6px 热区 / ⌃⌥L / 球菜单 / 托盘可解除。
5. **位置/尺寸记忆**：所有可移动的窗口，记忆按“显示器标识+相对坐标”，缺屏回落+一次性提示+不覆盖记忆（沿用 `overlay.rs` 现有算法）。
6. **动画只有淡入淡出与短位移**，总时长 ≤160ms，遵守 `prefers-reduced-motion`；不做弹跳/缩放。
7. **失焦不隐藏**（所有 H/N 类）；只有“释放键盘”一种失焦动作。
