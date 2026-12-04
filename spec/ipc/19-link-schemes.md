# IPC 契约·双同传方案（方案级事件、字幕新字段与译音帧）

> 主题：双同传方案（ADR-0020）：`link_state` / `degraded`、字幕方案字段、端口级 `voice_frame`｜条数：5｜最后整理：2026-11-26

> 本册是方案级契约的落点。**本批只立契约**：事件与字段先登记，生产者为端口与本地适配、云端腿接线；接线状态由对应测试记录，接线时同一次提交删除 `scripts/contract-exemptions.txt` 的对应行。
>
> 口径：`scheme` 只表达「哪条腿」（本地 / 云端），不表达供应商；供应商放 `provider`，供应商内模式放 `mode`。字幕不感知方案；**记录/导出按句落 `scheme/provider/mode`（票 17，见 08 册）**，纪要仍不感知方案。

## 方案级事件（IPC）

信封同 `state`：`{seq, chain, gen, ts, type, data}`。`chain` 取 `direction`（`listen` / `speak`）；`gen` 为该链路代际号，切换方案（开始/结束/回本地）按既有「会话开始/结束」规则 +1；前端丢弃 `gen` 小于当前基线的事件。

| type | data | 说明 |
|---|---|---|
| `link_state` | `{direction:"listen"\|"speak", scheme:"local"\|"cloud", provider:"gemini"\|"doubao"\|null, mode:"translate"\|"live"\|"s2s"\|"s2t"\|null, phase:"idle"\|"connecting"\|"live"\|"reconnecting"\|"degraded"\|"stopped", error?:string}` | 方案级链路状态。`scheme=local`、`provider/mode=null` 是默认腿；`error` 只放 `E_LINK_*` 代号（不带文本）。生产者：本地腿 = `LocalInterpreter`（卡 02，由既有相位派生）；云端腿 = `CloudInterpreter`（卡 04）。消费者：字幕窗顶栏常驻方案标识、菜单栏、快捷面板、设置·云端服务（卡 05/08）；记录导出方案列（卡 17）。**B0 实况（卡 02）**：端口内已发，但尚未转成 IPC 事件；本地腿相位为粗粒度（`idle` → 首个字幕事件 `live`，旁听侧停止由卡 05 接运行状态补 `stopped`）。 |
| `degraded` | `{direction:"listen"\|"speak", code:"E_LINK_AUTH"\|"E_LINK_OFFLINE"\|"E_LINK_RATE"\|"E_LINK_DROP"\|"E_LINK_AUDIO", from:"local"\|"cloud", to:"local"\|"cloud", detail?:string}` | 降级事实：只在**句边界**发生，不中断本场；`from/to` 表达本次切换的方向；`detail` 可选、只放代号（不带文本）：`E_LINK_OFFLINE`/`E_LINK_DROP`/`E_LINK_AUDIO` 为 `reason=<offline\|dns\|tls\|proxy\|timeout\|closed\|exhausted\|device\|vmic>`，`E_LINK_RATE` 为 `attempt=<本场第几次限流>`，`E_LINK_AUTH` 不带。生产者：卡 06（失败回本地）/卡 04（重连耗尽）。消费者：字幕窗底栏局部提示（可点开看原因）、菜单栏；设置页据 `code` 深链到具体项（卡 06/08）。**`code` 永不携带 `E_LINK_UNCONFIGURED`**：建连前未配置不是降级事实（没有可降级的在跑腿），只走 `link_state{scheme:"cloud",phase:"idle",error:"E_LINK_UNCONFIGURED"}`（见下文「热切换重建」）。 |
| `link_recovered` | `{direction:"listen"\|"speak", attempts:u32}` | 云端腿断线后**自动重建成功**的事实（看门狗恢复）：只在 `reconnecting` → `live` 的真实断线恢复时发出，`attempts` = 本次恢复前重连阶梯失败的次数（0 = 断线后第一拍即恢复）。生产者：`CloudRuntime`（卡 04）。消费者：字幕窗轻提示「已重启，本场继续」（非模态、4 秒自动消失，不打断字幕）。与 `degraded` **互斥**：恢复成功只发本事件，不发 `degraded`；重建失败（阶梯耗尽）只走既有 `degraded` 路径，不发本事件。会话轮换（预建接管，相位始终 `live`）不属于断线恢复，不发本事件。 |

句边界与 `fallback_local`（卡 06）：降级前在途句要么完成定稿、要么先发 `subtitle_draft{stage:"cancel"}` 明确取消；事件序列不得出现「半句被静默丢弃」。`link.cloud.fallback_local=true` 时 `to="local"`，云腿装配层随后补 `link_state{scheme:"local",phase:"live"}` 并让本地腿接管；`fallback_local=false` 时**不换源**——云腿停在 `link_state{scheme:"cloud",phase:"degraded"}`，采音挂起（既不喂云腿也不跑本地），直到用户「重试云端」或下一次开始；此时本场产生的字幕只来自真实承接方（本地句落 `scheme=local`，不得因云腿仍标 `cloud` 而误记）。

`E_LINK_AUDIO` 是**不换源**的降级例外：云端译音写入耳机/虚拟麦失败时字幕与链路都还在，云腿保持 `live`，`degraded` 只作提示（`from="cloud"`、`to="cloud"`），不得补 `link_state{phase:"degraded"}`、不得触发 `fallback_local`；写设备恢复后装配层补一条当前 `link_state{scheme:"cloud",phase:"live"}` 收起提示。同一轮连续写失败只发一次，恢复后再次失败算新的一轮。

排序与互斥：同一 `direction` 的 `link_state` 先于该方案产出的首条字幕；`degraded` 之后必有一条 `link_state{phase:"degraded"}`（本地腿接管后再发 `link_state{scheme:"local",phase:"live"}`），`E_LINK_AUDIO` 例外（见上）。字幕事件不携带 `phase`，只携带产生它的 `scheme`。自动重建成功时，`link_state{scheme:"cloud",phase:"live"}` 先发，`link_recovered` 紧随其后；同一次断线恢复不得同时出现 `degraded`。

**热切换重建（票 10，2026-12-03）**：`link.*` 建腿键运行中变化时，对应方向按新配置重建云腿（停旧腿 → 新腿 `connecting`，不重启应用）。旧腿若在途有半句，按既有句边界规则先发明确的 `subtitle_draft{stage:"cancel"}`（或已定稿的 `subtitle_final`），再发新腿的 `link_state{scheme:"cloud",phase:"connecting"}`；不得出现两条腿同时向同一 `chain` 产字幕。热重建不推进 `gen`（同一会话内保持），前端按 `link_state` 快照刷新方案标识。新配置无效且无旧腿可继续服务时，发 `link_state{scheme:"cloud",phase:"idle",error:"E_LINK_AUTH"|"E_LINK_UNCONFIGURED"}` 并挂起采音；**有旧腿且新配置构建失败时（票 16）**，旧腿继续服务并保持原相位，同时在它的 `link_state.error` 上带本次失败码（复用既有字段，不新增 IPC 字段），供首页 / 设置页显示「新配置没建成，仍用旧链路：{白话原因}」。失败不记为该配置指纹已完成：下一次配置分发（含用户再次保存同一份配置）重新尝试构建；构建成功后清除该 `error` 并换新腿。失败日志带 `provider` / `direction` / 失败码，原因只取静态配置错误文案，不含 Key、地址或设备信息；同一失败指纹的日志按退避窗口合并，不刷屏。

## 字幕事件新字段（`subtitle_draft` / `subtitle_final`）

全部**可选**，缺省 = 本地腿旧行为（不迁移、不改既有消费者）。

| 字段 | 类型 | 含义 | 生产者 | 消费者 |
|---|---|---|---|---|
| `scheme` | `"local"\|"cloud"`，可缺 | 这一句由哪条腿产出。缺省按 `local`。 | 卡 02（本地）/卡 04（云端） | 字幕窗（样式无差别，记录/导出标注）、卡 17 |
| `origin` | `u32`，可缺 | 方案内段序号（同一 `utt_id` 的草稿/定稿一致；跨方案不连续）。卡 07 用它判断整段快照替换。 | 卡 02/04 | 卡 07 字幕窗 |
| `stable_len` | `u32`，可缺 | 当前已稳定的字符数（草稿位卡拉 OK 高亮边界；定稿可缺）。 | 卡 02/04 | 卡 07 |
| `heard` | `[{text:string,start_ms:u32,end_ms:u32}]`，可缺 | 词级时间（相对该句起点）；供应商不提供则缺。 | 卡 04（Gemini 双路转写可给） | 卡 07 |
| `interrupted` | `bool`，可缺 | 这一句是在被打断时收尾的（已识别部分照常定稿，不是整句丢弃）。只出现在 `subtitle_final`；缺省 `false`。生产者：卡 02（本地）/卡 04（云端 `interrupted` 事件）；消费者：卡 17 记录/导出按它分辨，界面不据此改文案样式。 | 卡 02/04 | 卡 17 |
| `person` | `string`，可缺 | 这一句的说话人标识（卡 13）：**本地腿** = 账本稳定标签 `spkN` / `me` / `unknown`（与既有 `speaker` 同形，不写显示名）；**云端腿** = 供应商的原始说话人标识，缺省表示该方案不区分说话人。原文行与译文行共用同一个 `person`（同一句不各带一个）。界面解析：达到显示门槛的 `spkN` 才编号，未达门槛显示「对方」；`person` 缺 / 无 diarization → 只显示「我 / 对方」，**不得**凭空生成编号。 | 卡 04/13 | 卡 13/字幕窗/记录导出 |

`subtitle_patch` 不变；补译产生的行沿用该句已有的 `scheme`（卡 04 负责）。

## 字幕出字节奏（消费侧，票 19）

`subtitle.rhythm.listen` / `subtitle.rhythm.speak` 是**消费侧渲染开关**，不改事件生产：

- `word`（默认，既有行为）：`subtitle_draft` 按整段快照持续更新同一行（`utt_id` 不变、不新起行），`subtitle_final` 原地替换。
- `sentence`：`subtitle_draft` **不上屏**；消费者可以记录内容，但不得渲染半句。`subtitle_final` 到达时才以同一 `utt_id` 整行出现。云端腿的中间 volatile 草稿据此自然丢弃，只保留定稿。
- 节奏在**一句进入时**按当时的配置快照；切换后**下一句生效**，当前句按进入时的节奏走完（本地/云端腿一致）。
- 两个方向各用自己的键；`subtitle_final` 的字段形状、`origin`/`stable_len` 的 K 歌语义均不变。

## 端口级事件：`voice_frame`（不跨 IPC）

云端译音在 **Rust 侧**直接进播放/虚拟麦，**不发给前端**（IPC 里没有音频通道，也不得为此新增）。事件形状（`ptt_core::interpreter`，卡 02 定义）：

```text
VoiceFrame {
  direction: listen | speak,   // listen → 本机耳机；speak → 虚拟麦
  seq: u64,                    // 该方向链路内单调递增，重连后从 0 重新计数
  sample_rate: u32,            // 随帧给出（Gemini 24k、豆包按回包）
  format: "pcm_s16le",         // mono，小端有符号 16 位
  samples: Arc<[i16]>,         // 播放/写入侧负责重采样到目标设备
  is_last: bool,               // 当前句最后一帧（用于收尾淡出）
  utt_id: Option<u64>,         // 所属句标识（来自方案内 origin；缺省表示未按句标记）
}
```

约束：不落盘（ADR-0020 决定 6）；不是 IPC 事件，不进 `bindings.ts`；`Debug` 只打印帧数，不打印样本；`utt_id` 恒等于该帧**所属句**的句标识——译文文本可能先定稿并推进段序号，音频帧晚到仍须标回原句，不得用帧到达时的方案内段序号（`74bba185` 起 Gemini 用 `voice_utt` 锁定）。生产者：卡 04/15；消费者：既有播放/虚拟麦写入路径。

## 消费者登记（本批预登记）

| 新契约 | 消费者（卡） | 本批状态 |
|---|---|---|
| `link_state` | 05 方案选择与常驻标识、08 设置、17 记录标注、06 降级提示 | 部分：端口已发（卡 02）；IPC 已发（卡 04b）；**06 已接（字幕窗 `cloud-degrade` 用 `cloud+live`/`stopped` 收起提示）**；05 常驻标识待接线 |
| `degraded` | 06 降级提示、08 设置深链 | **已接线（06，2026-11-27：字幕窗底栏 `cloud-degrade` + 菜单栏 `cloud_degraded`）** |
| `link_recovered` | 字幕窗「已重启，本场继续」轻提示 | **已接线（fix-04：`CloudRuntime` → `composition/cloud.rs` → `link_recovered` → 字幕窗 HUD toast）** |
| `scheme/origin/stable_len/heard/person` | 07 字幕窗、13 说话人、17 记录 | 部分：07 已接线（`origin`/`stable_len` 消费，2026-11-26）；**17 已接线（2026-11-27：旁听 actor 经 `SchemeSource` 端口、发言 persist 读 `link_state`，逐句写入 db v9；云端腿装配后自动带出 provider/mode）**；13 待接线 |
| `voice_frame` | 04 云端腿接线（播放/虚拟麦） | 待接线 |

契约豁免维护见 `scripts/contract-exemptions.txt`。
