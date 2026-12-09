# IPC 契约·局域网字幕页（同网络看字幕）

> 主题：局域网字幕页：开关命令、三态状态事件、生命周期、访问令牌与事件推送｜条数：5

> 本册覆盖局域网字幕页：服务骨架与生命周期、访问令牌与字幕事件推送、手机页面与开关/二维码 UI，以及安全与生命周期联测（拒绝同形、关闭竞态、注入字符的帧/文本边界、日志不泄露）。
>
> 隐私口径：只在本机所在局域网内、由用户显式开启后向页面推送文本；本功能不发送音频与识别中间数据；服务不落盘、不写库、不接受输入。默认关；`lan_captions.enabled` 是持久用户意愿，应用下次启动时若为 true 则随运行恢复服务，关闭或退出即停。
>
> 文案口径（`docs/design/DESIGN.md`）：对外不出现「局域网 / 令牌 / 端口 / 服务」等技术名词，叫「同网络看字幕」「访问链接」。**令牌只存在于访问链接内部，界面不单独展示、不单独命名。**

## 局域网字幕页命令与状态

信封：命令返回与事件 `data` 同形；事件走全局信封 `{seq, chain:"global", gen:0, ts, type:"lan_captions_state", data}`，`gen` 恒 0。

| 命令 | 参数 | 返回 | 说明 |
|---|---|---|---|
| lan_captions_set | {enabled:boolean} | `LanCaptionsState` | 用户显式开关。写 `lan_captions.enabled`（持久）后立即应用：true = 绑定局域网地址起本地服务；false = 停服务、释放端口、页面立即失效。起不来时配置仍保留 true（用户意愿），状态为 `failed`；再调一次 true 即重试。 |
| lan_captions_status | — | `LanCaptionsState` | 只读当前状态，无副作用。页面打开/窗口重开时取初值；不启停服务、不重试。 |

`LanCaptionsState`：
```text
{
  state: "off" | "on" | "failed",
  address: string | null,          // on 时 = "http://<局域网 IPv4>:<实际端口>/?t=<访问令牌>"（完整访问链接）
  error: { code: "E_LAN_CAPTIONS_FAIL", reason: "port_in_use" | "no_lan_address" | "bind_denied" | "bind_failed" | "token_failed" } | null
}
```

三态语义：
- `off`：服务未运行，端口未占用；`address=null`、`error=null`。默认态；应用启动时 `lan_captions.enabled=false` 即为此态，**不绑任何端口**。
- `on`：服务在跑，`address` 是当前完整访问链接（含令牌）；端口 0 时 `address` 里的端口为系统实际分配值（不回写配置，`lan_captions.port` 仍是用户输入）。
- `failed`：最近一次开启失败；`error.code` 恒 `E_LAN_CAPTIONS_FAIL`，`reason` 为固定原因码（见上）。失败不崩溃、不影响其它功能；页面不可达。

事件：

| type | data | 说明 |
|---|---|---|
| lan_captions_state | 同 `LanCaptionsState` | 状态**发生实质变化**时发一次：开启成功（off/failed→on）、关闭（on/failed→off）、启动失败（→failed，含原因）、运行中端口改变导致重启后的新状态、令牌轮换后的新链接。同值不重发。启动时若 `enabled=true` 而服务已随 `compose` 启动，也发一次当前状态（前端未就绪时以 `lan_captions_status` 兜底）。 |

应用规则：
- **入口**：设置/主窗口与快捷面板的「同网络看字幕」开关（界面形态与二维码见下文；本册只定义命令、状态事件与页面事件流）。
- **配置路径同样生效**：经通用 `set_config` 写入 `lan_captions.enabled` / `lan_captions.port` 时，与 `lan_captions_set` 走同一条应用逻辑：运行中改端口会停旧服务并按新端口重绑；重绑失败转 `failed`，不静默保留旧端口（旧链接同时失效）。
- **启动**：应用启动时读 `lan_captions.enabled`，为 true 才起服务（随运行启停）；启动失败照常进入 `failed`，等用户重试或关闭。
- **退出/关闭**：关闭开关或应用退出即停监听、释放端口、断开所有页面连接；无后台常驻、不写盘、不保留页面连接。进程退出后页面立即不可达。

## 访问令牌

- **生成**：每次服务**启动**（off→on、failed→重试成功、端口变更重绑）用操作系统随机源生成 32 字节（256 bit，满足 ≥128 bit 要求）令牌，以小写十六进制放入访问链接。只在内存，不落盘、不进日志、不进诊断包。
- **复用**：同一段运行期内（已是 `on`）重复调用 `lan_captions_set{enabled:true}` 不重建服务、不换令牌，返回同一访问链接。
- **轮换**：任何导致服务重启的动作（关闭后再开、端口变更重绑、启动失败后重试成功）都换新令牌；`lan_captions_state` 的 `address` 随之改变，**旧链接立即失效**。
- **URL 形式**：页面 = `http://<局域网 IPv4>:<实际端口>/?t=<令牌>`；字幕事件流 = `http://<局域网 IPv4>:<实际端口>/events?t=<令牌>`。端口与地址不另给命令，以 `address` 为准。
- **拒绝**：所有 HTTP 请求（含 `/health` 与事件流）都必须携带正确令牌。**只认查询参数 `t` 的完整精确匹配**（64 位小写十六进制）：缺令牌、空令牌、错误令牌、截断/追加字符、参数名不同（如 `token`）、大小写不同（`T`）、放在路径或请求头里、百分号编码等一律按**未知路径**处理：`404 Not Found`、正文 `not found`，与任何其它不存在的路径**完全同形**，不得出现「令牌 / unauthorized / forbidden」等可枚举字眼，不得回显请求内容。令牌比较用常量时间。
- **顺序**：先校验令牌，再判断方法与路径。无令牌时的任何方法都返回上面的同形 404（不因方法不同泄露路由存在性）；带正确令牌的非 `GET` 一律 `405 Method Not Allowed`（正文 `method not allowed`），未知路径仍是同形 404。
- **失效**：关闭服务或应用退出时，监听端口释放、所有事件流连接立即断开；**关闭瞬间已接受但尚未完成的 HTTP 连接同样失效，不得再返回页面/健康内容**（与关闭后的新连接一样不可达）；旧链接在新令牌下不再可用。

## 页面字幕事件流（SSE）

页面是字幕事件的**第二个渲染端**，不是第二条链路（红线 12）：数据只取自电脑字幕正在使用的同一份 `subtitle_final` / `subtitle_patch` 事件，**不新建识别/翻译链路、不做历史回放、不构造或改写文本**。

- **连接**：`GET /events?t=<令牌>`，返回 `Content-Type: text/event-stream`，连接保持；每 15 秒一行注释心跳 `: keepalive`。
- **帧格式**：标准 SSE 帧，`event:` 为事件名，`data:` 为**与 IPC 事件 `data` 完全相同的 JSON**（同一字段、同一语义）：

| event | data | 语义（与字幕窗一致） |
|---|---|---|
| subtitle_final | 同 `spec/ipc/08-history-listen-events.md` 的 `subtitle_final` data（`utt_id, chain, speaker, speaker_uncertain, raw, translated?, same_lang, ts, ended_ago_ms, engine?, interrupted, …`） | 一句定稿。`translated=null` 的三种语义：`translation_pending=true` = 逃生口先行定稿（译文还在路上，译文位显示「翻译中」），之后由 `subtitle_patch` 补回；实时翻译终局失败时先收到 `status="failed"` 的 `subtitle_patch`（译文位落成「这句没翻成」），之后后台补译补回时同一 `utt_id` 的 `status="done"` patch 再切回正文；不带该字段 = 管道已判定这句翻译失败，页面只显示原文、译文位是「这句没翻成」语义。`same_lang=true` = 没调翻译，`translated` 即原文。`chain="speak"` 的行为「我」 |
| subtitle_patch | 同 `subtitle_patch` data（`utt_id, field:"raw"\|"translated"\|"speaker", text, status:"done"\|"failed", speaker_uncertain?, origin?`） | 按 `(chain, utt_id)` 原位替换对应字段。页面处理 `field="translated"`（补译；`status="failed"` 不写正文，把该行译文位落成「这句没翻成」，之后 `status="done"` 的 patch 到达时切回正文）与 `field="speaker"`（AC-03 标注晚到：只改称呼与 `?`，原文/译文不动，空标签忽略）；`field="raw"` v1 未实现 |

- **只读**：只接受 `GET`；不接受请求体、不接受页面输入、不写库、不落盘。
- **帧边界（防注入/断帧）**：`data` 是**单行 JSON 字符串**（标准 SSE 帧 `event:` 一行 + `data:` 一行 + 空行）。字幕文本中的换行、回车、C0 控制字符由 JSON 转义，文本内容不参与帧结构；页面 `JSON.parse` 后用 `textContent` 显示，标签/引号/脚本/超长/控制字符只作字面文本。同一份文本经 `JSON.parse` 后必须逐字节还原（不截断、不改写；「逐字节」指解析后的字符串，线上格式是单行 JSON）。
- **不阻塞主链路**：每连接一个容量 32 帧的发送队列，推送路径只做非阻塞入队；队列满或写入超时（2s）的慢客户端直接断开，不拖慢电脑字幕。事件流并发上限 8 个连接，超出返回 `503`（正文 `busy`）；一次性页面/健康请求不计入该上限。
- **请求头**：上限 8KB、读超时 2s；事件流建立后不设读超时。

## 手机页面

页面是随包静态资源 `apps/desktop/src-tauri/assets/lan-captions/index.html`，编译期经 `include_str!` 内嵌进二进制，`GET /`（或 `/index.html`，令牌正确时）返回。**页面自包含**：样式与脚本内联，不引用任何外部 CDN、字体、图片或网络请求（运行时不取图、不取字体）。页面只读：无输入框、无按钮、无历史查询、无 cookie/localStorage/IndexedDB，不写盘、不写库。

响应头：页面响应带 `Content-Security-Policy: default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'` 与 `Referrer-Policy: no-referrer`；其余响应头沿用服务骨架（`Connection: close`、`Cache-Control: no-store`、`X-Content-Type-Options: nosniff`）。

**渲染口径（与字幕窗同源；红线 12：第二渲染端，不另建链路）**：

- 页面只消费上面的 `subtitle_final` / `subtitle_patch` 事件，**不消费 `subtitle_draft`（SSE 不发送草稿）**。因此页面不另设草稿位：「定稿替换草稿」在页面上落为**同一个 `utt_id` 的定稿原地覆盖/更新同一条 DOM**（不重复追加）；「补译原位更新」落为 `subtitle_patch{field:"translated"}` 原位替换该行译文；「标注晚到」落为 `subtitle_patch{field:"speaker"}` 只改该行称呼与 `speaker_uncertain`。
- 行按 `utt_id` 索引（与字幕窗 `utt_id` 唯一性口径一致）；`subtitle_final` 到达时若该行已存在则更新、否则新建；`subtitle_patch` 找不到对应行时忽略（页面不补造历史）。
- `same_lang=true`：只显示原文 + 固定说明「这句话和你说的是同一种语言，不需要翻译」，不显示译文行、不空等。
- 旁听链定稿 `translated=null`：原文保留；`translation_pending=true` 的译文位显示「翻译中」，等 `subtitle_patch` 补回（或 `status="failed"` 落成「这句没翻成」；之后补译成功的 `status="done"` patch 再切回正文），不带该字段的直接显示「这句没翻成」。发言链定稿无译文显示「翻译中」（等待补译）。
- `engine="system_mt"` 且译文可见：译文行前标「系统翻译」（与字幕窗同一标记）。
- 称呼：发言链「我」；旁听链按字幕窗默认（未达编号门槛的稳定标签写「对方」，`unknown` 写「发言人 ?」，其它标签原样）；`speaker_uncertain=true` 后缀 ` ?`。
- 只渲染本次连接期间收到的事件；DOM 最多保留最近 200 行，超出从顶部裁掉。滚动只在用户已在底部附近时跟随最新句。
- 文本一律用 `textContent`/文本节点写入，禁止 `innerHTML` 拼接（防注入）。

**连接与失效（页面端）**：

| 情形 | 页面表现 |
|---|---|
| 页面加载后到事件流建立前 | 状态行「正在连接…」；空态正文「字幕会显示在这里。」 |
| 事件流建立 | 状态行「已连接」，隐藏空态 |
| 连接中断 | 状态行「连接已断开，正在重连…」；已有行保留、可继续读 |
| 重连时服务端返回 404（令牌已轮换/服务已关且仍有进程应答），或连续 3 次重连失败 | 显示「链接已失效，请让电脑上的人重新打开「同网络看字幕」。」；页面继续每 10 秒后台重试，连接恢复即自动回到正常显示、不要求刷新 |
| 以缺/错令牌首次打开 | 服务端按上面的「访问令牌」规则返回与未知路径同形的 404，页面不渲染；「链接已失效…」只在页面已打开后连接失效时出现 |

## 本地服务骨架

- **绑定**：只绑本机**局域网 IPv4**（非回环、非链路本地；优先私有网段），绝不绑 `0.0.0.0`、回环或公网地址；找不到可用局域网地址 → `no_lan_address`。暂不提供多网卡选择，取一个确定可用的地址。
- **端口**：`lan_captions.port` 0 = 自动选空闲端口；指定端口被占用 → `port_in_use`，不自动换端口。
- **HTTP 路由**（均需令牌）：`GET /` 或 `GET /index.html` = 随包手机页面（`apps/desktop/src-tauri/assets/lan-captions/index.html`，`include_str!` 编入二进制）；`GET /health` = `ok`；`GET /events` = SSE；其它路径 404；非 GET 405；一次性响应带 `Connection: close`。页面资源随包，运行时不从互联网取任何东西。
- **不出网**：服务只在本机局域网监听，不做任何外联、DNS 或中继；日志只记固定标签（start/stop/reason），**不记令牌、访问链接、请求内容、识别/翻译文本与密钥**。
