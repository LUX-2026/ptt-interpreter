// 模型下载与修复界面的数据形状：镜像 crates/models（ModelState / DownloadProgress / ModelError）与
// spec/ipc.md 的 `models_status` 与事件 `download_progress`。接线并生成 bindings 后改为引用 bindings（不手改 bindings.ts）。

export type ModelStatus = 'ready' | 'verifying' | 'missing' | 'corrupt' | 'downloading';

/** 后端 `ModelJobDto`：备齐任务（排队/复制/下载/校验中，或最近一次失败/取消）。 */
export interface ModelJob {
  state: 'queued' | 'copying' | 'running' | 'verifying' | 'failed' | 'cancelled';
  done_bytes: number;
  total_bytes: number;
  /** 当前镜像白话名；复制或未开始为 null。 */
  mirror: string | null;
  failure: ModelJobFailure | null;
}

export interface ModelJobFailure {
  kind: ModelFailureKind;
  short_bytes: number | null;
  /** 后端给的白话 + 下一步。 */
  message: string;
}

/** `models_status` 返回的一行。`size_bytes` 来自清单，未知为 null。 */
export interface ModelRow {
  id: string;
  /** 界面白话名（语音识别 / 断句 / 说话人 / 固定音色 / 克隆…）；原始 id 不直接展示。 */
  name: string;
  size_bytes: number | null;
  status: ModelStatus;
  /** 一句话用途（“必需：…”/“可选：…”）；旧后端没有时省略。 */
  note?: string;
  /** 旁听核心（vad/asr）：没有删除入口，后端也拒绝删除。旧后端没有时按非核心处理。 */
  core?: boolean;
  /** 必需（首启备齐）/ 可选（按需下载）；缺省按必需处理（旧数据）。 */
  delivery?: 'required' | 'optional';
  /** 已在数据目录 / 随包资源里有（复制即可）/ 需要下载。 */
  source?: 'installed' | 'bundled' | 'download';
  /** 备齐任务；没有任务为 null。 */
  job?: ModelJob | null;
  /** `corrupt` 时的白话原因（例如“关键文件缺失、损坏或大小不对”）；其它状态为 null/省略。 */
  reason?: string | null;
  /** 属于当前下载计划（`models.plan` 解析出的成员）。 */
  in_plan?: boolean;
  /** 本机可运行（架构/档位支持）；false 时不能下载也不能启用。 */
  runnable?: boolean;
  /** 声音模型（`purpose=tts`）的装配引擎；非 TTS 为 null/省略。 */
  engine?: string | null;
  /** 声音模型能说的语言（`zh`/`en`）；非 TTS 为空。 */
  languages?: string[];
  /** 可作为哪些声音槽的候选（`tts_zh`/`tts_en`）；由后端按计划与可用性判定。 */
  voice_slots?: string[];
  /** 当前实际在用哪些声音槽；没有为空。 */
  in_use_slots?: string[];
}

/** 事件 `download_progress` 的载荷（global，gen 恒 0）。 */
export interface DownloadProgressEvent {
  model: string;
  file: string;
  done_bytes: number;
  total_bytes: number;
  /** 当前镜像名（白话名，如“国内镜像（魔搭）”）；复制/未开始为空串。 */
  mirror: string;
  state: 'queued' | 'copying' | 'running' | 'verifying' | 'done' | 'failed' | 'cancelled';
}

/** 失败分类（由 `ModelError::code()` 与磁盘检查映射；不向用户展示错误码）。 */
export type ModelFailureKind = 'download' | 'hash' | 'disk_full' | 'reinstall';

export interface ModelFailure {
  kind: ModelFailureKind;
  /** disk_full 时还差多少字节。 */
  short_bytes?: number;
  /** 后端给的白话原因 + 下一步；有就优先显示它（比前端通用文案更具体）。 */
  message?: string;
}

/** 失败行允许的按钮（≤2，UI设计 §14）。 */
export type FailureAction = 'retry' | 'switch_mirror' | 'open_storage';

/** 包型 + 当前组合 + 模型目录所在卷剩余空间（`pack_status`）。 */
export interface PackInfo {
  pack: 'recommended' | 'minimal' | 'broken';
  plan: 'recommended' | 'minimal' | 'custom';
  /** 模型目录所在卷可用字节；读不到为 null。 */
  diskFreeBytes: number | null;
  /** 本次启动检测到的一次性包型变化；没有为 null。 */
  packChange: 'upgraded' | 'downgraded' | null;
  packDowngraded: boolean;
}

/** 一条可回收的旧副本（推荐包成员留在用户根的同 artifact）。 */
export interface Leftover {
  id: string;
  name: string;
  bytes: number;
}

/** 旧副本组：总占用 + 逐条字节。 */
export interface Leftovers {
  totalBytes: number;
  items: Leftover[];
}

/** 删除一条旧副本的结果：本次释放字节 + 删除后的剩余组。 */
export interface LeftoverDelete {
  freedBytes: number;
  totalBytes: number;
  items: Leftover[];
}
