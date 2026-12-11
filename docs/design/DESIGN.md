---
name: 同传箱 · PTT Interpreter
colors:
  canvas: "#0C1214"
  surface: "#141C1E"
  raised: "#1B2528"
  hairline: "rgba(255,255,255,0.08)"
  ink: "#E8F0EE"
  ink-2: "#A3B5B0"
  ink-3: "#7C8F8A"
  accent-listen: "#3ECFB2"
  accent-speak: "#E8A33D"
  accent-primary: "#EDEDED"
  accent-danger: "#E5484D"
  danger-ink: "#EC5D5E"
  focus-ring: "{colors.accent-listen}"
  state-ok: "#4CC07A"
  state-warn: "#E6B450"
  state-unknown: "{colors.ink-3}"
  state-limited: "{colors.accent-danger}"
  state-attention: "{colors.state-warn}"
typography:
  title-lg:
    fontFamily: "Inter, PingFang SC, Noto Sans SC"
    fontSize: "22px"
    fontWeight: "600"
    lineHeight: "1.3"
  title:
    fontFamily: "Inter, PingFang SC, Noto Sans SC"
    fontSize: "18px"
    fontWeight: "600"
    lineHeight: "1.3"
  subtitle:
    fontFamily: "Inter, PingFang SC, Noto Sans SC"
    fontSize: "15px"
    fontWeight: "500"
    lineHeight: "1.4"
  body:
    fontFamily: "Inter, PingFang SC, Noto Sans SC"
    fontSize: "13px"
    fontWeight: "400"
    lineHeight: "1.5"
  caption:
    fontFamily: "Inter, PingFang SC, Noto Sans SC"
    fontSize: "12px"
    fontWeight: "400"
    lineHeight: "1.5"
  label:
    fontFamily: "Inter, PingFang SC, Noto Sans SC"
    fontSize: "11px"
    fontWeight: "500"
    letterSpacing: "0.06em"
    lineHeight: "1.4"
  mono:
    fontFamily: "JetBrains Mono"
    fontWeight: "500"
rounded:
  window: "14px"
  panel: "12px"
  control: "8px"
spacing:
  xs: "4px"
  sm: "8px"
  md: "12px"
  lg: "16px"
  xl: "24px"
  xxl: "32px"
  hit-min: "28px"
components:
  panel:
    background: "{colors.surface}"
    border: "1px solid {colors.hairline}"
    rounded: "{rounded.panel}"
    padding: "{spacing.md}"
  raised:
    background: "{colors.raised}"
    rounded: "{rounded.panel}"
    padding: "{spacing.md}"
  button-primary:
    background: "{colors.accent-primary}"
    text: "{colors.canvas}"
    typography: "{typography.label}"
    rounded: "{rounded.control}"
    padding: "{spacing.sm} {spacing.md}"
    min-height: "{spacing.hit-min}"
  button-quiet:
    background: "{colors.surface}"
    border: "1px solid {colors.hairline}"
    text: "{colors.ink}"
    typography: "{typography.label}"
    rounded: "{rounded.control}"
    padding: "{spacing.sm} {spacing.md}"
    min-height: "{spacing.hit-min}"
  field:
    background: "{colors.surface}"
    border: "1px solid {colors.hairline}"
    text: "{colors.ink}"
    typography: "{typography.body}"
    rounded: "{rounded.control}"
    padding: "{spacing.sm} {spacing.md}"
---

# Overview

同传箱是 macOS 菜单栏常驻的会议翻译工具，给非技术用户个人使用。视觉身份是一台安静的控制台：暗、稳、克制，像同传译员面前的调音台，只有此刻正在发生的事才亮。是桌面原生工具，不是网页。

这一版不做：多语言界面、Windows、账号体系、云端同步。

# Colors

中性灰阶承载全部结构，颜色只出现在四件事上：听、说、主操作、错误。语义色不装饰、不铺大面积；状态永远同时有文字或形状，不只靠颜色。

状态色与 `state-warn` 同值：`state-attention` = `state-warn` `#E6B450`，表达「必须注意但未失败」（菜单栏三角、说话条 `mic-stopped` / `unrecognized`），不构成第五种状态色。失败仍用既有 `accent-danger` / `danger-ink`，不混用。

# Typography

界面用无衬线字体，数字、热键与时长为等宽；中文随之回退到系统黑体。字号固定，窗口只决定能看到几行。译文比原文大一号：谁在说，比说的是哪种语言更重要。

# Layout

密度中等偏紧，留白走同一套基数，左对齐成列。信息先结论、后细节；一屏一个状态，不做并排多窗口。

# Elevation & Depth

平面靠底色与一像素细线分层；只有浮在会议之上的东西才浮起，用背景模糊与克制投影保证在任意画面上可读，不喧宾夺主。

# Shapes

窗口最圆、面板次之、控件更收敛；胶囊全圆，结论 / 顶栏 / 失败状态点为 6px 圆角方点（圆角 2px）；快捷面板「在听 / 没在听」第一行保持中性圆点（在听 `ink` 实心、没在听 `ink-3` 空心），二者不混用。形态柔和但不玩具化，不出现硬边与尖角装饰。

# Components

组件只表达状态，不解释状态：状态就地写在元素上，不另起一行说明。同一动作在同一位置只有一种样子；禁用是真的置灰。交互态只在底色上叠白，不引入彩色。

全应用的可选项下拉只有一种控件与一种外观（`SelectField`，原生下拉 + 统一边框、圆角与箭头）；键盘、读屏与焦点行为由系统原生控件承担，不另造列表下拉。页面不接受第二套下拉样式。

主窗口（L4）：左栏是唯一导航，宽 176px、轻 surface 分层，选中项用中性叠底（约 8% 白），不引入彩色；内容列一屏一个主结论——全局状态条（状态点 + 一句结论 + 页面级唯一动作）在设备状态与设置一级页顶部呈现（正常态收成 32px 单行页头，仅异常/共享/需处理时展开），历史页与设置二级页不挂载，检查表次之；检查行按「名称 → 一句人话 → 状态点 + 状态词 → 静默文字动作」对齐，动作不排成按钮墙；设置行是三段式（标签自然宽 / 一句说明 / 右对齐控件），状态类说明留在中间列、动作留在行尾，组以一张可折叠卡承载；历史列表是一张卡内的「今天 / 昨天 / 更早」分组，勾选框常驻，选中行用中性底色；过渡 140–160ms，减少动效时关闭。

引导（L5）：页面标题是唯一最大字级；欢迎页首屏是居中 hero（产品名 + 说明 + 时间句），页头不重复产品名，「开始」为通栏主按钮；第 2–4 步标题回到页头左上；完成页主结论用**状态条**（状态点 + 文字，细线围绕），不用整块彩色警示底，页标题统一「设置完成」（阻塞结论只由状态条说一次）；缺口行动作是**描边次级按钮**（与次级按钮同一语言），一屏只有一个实心主按钮；进度用细线段并按实际到达步数填充；换步内容 150–160ms 淡入（`prefers-reduced-motion` 下关闭），换步后焦点落在新步骤标题。

# L2 / L3 执行层

会中字幕窗（L2）与快捷面板（L3）沿用上文的控制台语言；以下是实现时定下的可复用套路，不新增控件、色值或信息组。

- **状态点**：6px 圆角方点（圆角 2px），颜色取状态语义（`state-ok` / `state-warn` / `state-unknown` / `accent-danger`）；永远与文字成对出现——顶栏「在听 · 翻译字幕」、面板结论、失败句。失败句的圆点用 `accent-danger`，失败文字用 `danger-ink`，不与「需处理」的 amber 混用。
- **会中浮层**：顶栏底边与底栏上边各一条 1px 细线，把固定区与滚动字幕分开；最新一句用 1px 内细线卡片托起（不叠亮底，保证浮层半透明时文字对比）；空态是一张仅描边的卡片，主行动为浅底实心按钮，次行动为静默文字。
- **总结带**：整块 `pop` 表面 + 1px 细线，条目行以细线分隔，不再各自成漂浮芯片。顶行是**当前话题**（SPEC-MT-01）：状态点 + 「当前话题 · 标题」单行省略号（完整标题进可访问名），标题出现前显示「正在整理话题…」；整行是 `aria-live="polite"` + `aria-atomic="true"` 的播报区，标题真变化时整行播一次（同值轮询不重写 DOM，不重复播报），不新增色值，标题更新只做 160ms 淡入（`prefers-reduced-motion` 下直接换字），行高 ≥28。
- **纪要话题卡（纪要页）**：每个话题一张仅描边卡片（1px `line` + `raised` 表面，不用整块彩色底）；卡头是话题标题（单行省略号，完整标题进可访问名）+ 状态文字（「当前」/「已结束」，与状态点成对，不单靠颜色）；卡内条目沿用总结带的细线分隔，未归属条目收在最后的「未归类」卡。卡头动作只有「改名」与「删除」（`quiet` 文本按钮，删除就地确认），只读或纪要关闭时不出现；不新增色值或图标体系；完整规则见 [产品提升](产品提升.md)。
- **快捷面板**：结论点 + 结论文字先于管道事实；发言方式选中项用 `raised` 表面浮起，轨道用 `canvas` + 细线；方案后果行用 `ink-2`（重要信息不下沉到 `ink-3`）；出口留在底部固定区，「退出」为描边次级按钮（1px `line` + `ink-2`，仍低于「打开主窗口」的主按钮权重）。滚动内容区与固定区共用 8px 滚动条内缩（`--panel-scrollbar-w`），行尾控件右缘对齐。
- **HUD 文本按钮**：会中浮层只有一个共享皮肤 `styles/hud.css` 的 `.hud-btn`（视觉高 24、有效命中 ≥28；`[data-variant='quiet']` 为无边框文本动作）。输出暂停 / 健康提示 / Toast、字幕窗与披露确认共用它，不再在组件里各写一份 `.btn` / `.hud-btn`；浮层不引用主窗组件。
- **动效**：状态变化与浮层出现统一 160ms `ease-out`（`--dur` / `--ease`），不做装饰动画；`prefers-reduced-motion: reduce` 下全部清零。
- **弱色分工**：`ink-3` 只用于图标、非文本装饰与禁用态文字，正文、标签与重要后果说明不用它压暗。

# 控件与文字层级

- 分段选择统一一套皮肤：轨道 `canvas` + 1px `line`；选中 `surface-2` + `ink` + `shadow-card`；未选中 `ink-2`。禁用时仅未选中项 `opacity .4`，选中项保留完整填充。
- `ink-3` 只用于图标、分隔与禁用态（含其文字）；启用状态的正文 / 说明 / 数值一律 `ink-2` 起。
- 占位符（placeholder）属启用态文字，用 `ink-2`；输入框没有可见标签时占位符是唯一说明，不能弱化到 `ink-3`。
- 说明行、后果行、成本行用 `ink-2`；每页至多一个 `accent-primary` 实心主按钮，次级动作用 button-quiet，正文内链接用 `accent` 文字链。

# 窗口尺寸（2026-12-11 裁定，取代票 08 / 票 56 / §8 / U-25 中的面板尺寸条款）

macOS 原生基线：桌面 app 没有「小屏」视口概念；窗口按内容与屏幕可用区定尺寸。

| 界面 | 宽度 | 高度 | 参照 |
|---|---|---|---|
| 快捷面板 L3 | 固定 360 | 随内容；上限 = 屏幕可用高 − 48px | Stats / Dato / Bartender 菜单栏 popover |
| 主窗 L1 | 880（最小 760） | 600（最小 520） | macOS 工具类主窗 |
| 设置窗口 | 880（侧栏 200 + 内容 680） | 600 | System Settings |
| 字幕 HUD L2 | 默认 720×240，最小 360×160 | — | 系统音量 HUD |
| 首次向导 | 560×640，最小 480×480 | — | 系统设置引导 |

- 面板高度随内容收放；内容不超过上限时不出现滚动条。仅当内容超过屏幕可用高（如术语表全展开）时，中部滚动区滚动，运行 / 设备固定在顶、出口固定在底。
- 取消 320 固定宽、70% 高度上限与 `@media (max-height: 560px)` 兜底。

# 间距刻度

| 项 | 值 | token |
|---|---|---|
| 面板内边距 | 12 | spacing.md |
| 组与组间距 | 16 | spacing.lg |
| 组标题 → 首行 | 8 | spacing.sm |
| 组内行距 | 8 | spacing.sm |
| 控件最小行高 | 28 | spacing.hit-min |
| 设置页卡片间距 | 16 | spacing.lg |
| 设置页行高 | 36 | — |

# Do's and Don'ts

- 不画会议软件、浏览器、桌面或真人；背景纯色，不出现网页外壳（导航、页脚、卡片墙）。
- 不用英文装饰标签（如 ON AIR、HARD STOP）、技术名词、错误码，以及技术性数字/单位与版本号（「关于」页除外；倍速、时长等产品必需数字不受限）。
- 不画我们读不到的东西：不说「对方听到了」。
- 不用 emoji 当图标，不用装饰插画、营销口号、渐变霓虹、玻璃拟态堆叠。
- 不用颜色单独表达状态；状态就地表达，不另起一行。
- 一屏一状态，不做状态流转图；折叠收起后不留影子。
- 不做通用 SaaS 仪表盘；不新增常驻入口或新表面。
