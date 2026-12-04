# 平台抽象层规范（跨平台接口，v1 仅实现 macOS）


> **本文已切成小文件**：正文（一字未改）见下方分册一览；节标题不变。分册原文拼接与切分前逐字节相同。

<!-- PA-INDEX:BEGIN -->
**6 个分册，共 14 条（分册索引；增删分册时同步本表）**

| 分册 | 主题 | 条数 | 体积 |
|---|---|---|---|
| [01-rules-layout-types.md](platform-abstraction/01-rules-layout-types.md) | 铁律、crate 布局、注入结构、通用类型 | 4 | 5.7K |
| [02-traits.md](platform-abstraction/02-traits.md) | Trait 签名草案与文档对应 | 1 | 12.0K |
| [02a-more-traits.md](platform-abstraction/02a-more-traits.md) | 更多 Trait 签名（续） | 0 | 3.2K |
| [03-addenda-a.md](platform-abstraction/03-addenda-a.md) | 权限探测、新增平台能力与扩展规则 | 4 | 6.5K |
| [04-addenda-b.md](platform-abstraction/04-addenda-b.md) | 契约套件、设备电源权限纯逻辑、platform-macos 真实服务 | 3 | 9.5K |
| [05-u8-overlay-meeting-probe.md](platform-abstraction/05-u8-overlay-meeting-probe.md) | 浮层原生窗口样式（`platform-macos::window`）、会议检测探针 `MeetingProbe`（U8） | 2 | 2.3K |

**节标题 → 分册**（原各节标题，代码注释与文档按标题引用）：

## 1. 铁律 → [01-rules-layout-types.md](platform-abstraction/01-rules-layout-types.md)
## 2. crate 布局与 cfg 约定 → [01-rules-layout-types.md](platform-abstraction/01-rules-layout-types.md)
## 3. 注入结构 → [01-rules-layout-types.md](platform-abstraction/01-rules-layout-types.md)
## 4. 通用类型 → [01-rules-layout-types.md](platform-abstraction/01-rules-layout-types.md)
## 5. Trait 签名草案 → [02-traits.md](platform-abstraction/02-traits.md)
## 6. 与现有文档的对应 → [03-addenda-a.md](platform-abstraction/03-addenda-a.md)
## 附：系统音频权限探测（T-0013） → [03-addenda-a.md](platform-abstraction/03-addenda-a.md)
## 附：新增平台能力（ux-reliability / ux-meeting，ADR-0008） → [03-addenda-a.md](platform-abstraction/03-addenda-a.md)
## 附：新增平台的扩展规则与补全清单（ADR-0010） → [03-addenda-a.md](platform-abstraction/03-addenda-a.md)
## 附：平台实现契约套件（T-0044） → [04-addenda-b.md](platform-abstraction/04-addenda-b.md)
## 附：设备、电源与权限的纯逻辑（T-0033/0034/0035） → [04-addenda-b.md](platform-abstraction/04-addenda-b.md)
## 附：platform-macos 真实服务（W4） → [04-addenda-b.md](platform-abstraction/04-addenda-b.md)
## 浮层/悬浮球原生窗口样式（U8 15a） → [05-u8-overlay-meeting-probe.md](platform-abstraction/05-u8-overlay-meeting-probe.md)
## 会议检测探针 `MeetingProbe`（U8 15c；`ptt_platform::meeting`） → [05-u8-overlay-meeting-probe.md](platform-abstraction/05-u8-overlay-meeting-probe.md)
<!-- PA-INDEX:END -->
