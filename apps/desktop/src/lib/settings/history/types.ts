// 历史页的数据形状：会话列表一行（命令 list_sessions 的返回项，见 spec/ipc.md「设置子页」）。
// 逐句内容复用 `lib/export/transcript.ts` 的 `TranscriptLine`。bindings 生成后改为引用（不手改 bindings.ts）。

export interface SessionSummary {
  id: number;
  /** 开始时间，unix 毫秒。 */
  started_at: number;
  /** 结束时间；进行中或异常中断为 null。 */
  ended_at: number | null;
  /** 后端记录的场次状态：`running` / `ended` / `interrupted`（票 72，与 `ended_at` 分开存）。 */
  status: string;
  /** 非用户主动的结束原因（票 72）：`sleep`=电脑休眠自动停记录；null=用户停止或未知。 */
  ended_reason?: string | null;
  /** 最后一次心跳时刻（票 72）：异常中断时用它写「最后记录 HH:MM」，不推断恢复时刻。 */
  last_alive_at?: number | null;
  title: string | null;
  /** 句数。 */
  utt_count: number;
  /** 本地方案句数（票 17；旧数据缺省按本地解释）。 */
  local_count?: number;
  /** 云端方案句数（票 17）。 */
  cloud_count?: number;
  /** 记录来源：`record`=用户显式开始记录；`summary`=只为保存及时总结条目自动建的「总结」记录（WB-2）。 */
  source: string;
  /** 该场是否已有会后总结（列表标「已总结/未总结」）。 */
  has_summary?: boolean;
  /** 异常中断区间（N-701）：`from`=最后心跳（缺则开始时间），`to`=判定中断的当下；非中断/新会话为 null。 */
  abnormal?: { from: number; to: number | null } | null;
}

/** 日期范围（含起止当天，本地时区）；毫秒时间戳，缺省不限。 */
export interface DateRange {
  fromMs?: number;
  toMs?: number;
}
