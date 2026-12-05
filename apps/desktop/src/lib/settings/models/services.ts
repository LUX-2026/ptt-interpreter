// 模型供给的真实服务：命令 models_status / models_verify / models_repair / models_download / models_cancel /
// models_delete（后端 `ipc_models.rs`）与事件 download_progress（global）。设置→语音模型页与首次向导共用。
// 备齐顺序（后端）：数据目录已有且校验通过→跳过；完整包随包→复制；否则按镜像下载（续传、校验）。
import { commands, events } from '$lib/bindings';
import { unwrap } from '$lib/ipc';
import type {
  DownloadProgressEvent,
  LeftoverDelete,
  Leftovers,
  ModelFailureKind,
  ModelJob,
  ModelRow,
  ModelStatus,
  PackInfo,
} from './types';

/** 后端 `ModelRowDto` 的形状（bindings 生成后可直接换成生成类型）。 */
export interface ModelRowWire {
  id: string;
  name: string;
  size_bytes: number | null;
  status: 'ready' | 'missing' | 'corrupt';
  note: string;
  /** 是否为旁听核心（vad/asr）；旧后端没有。 */
  core?: boolean;
  delivery: 'required' | 'optional';
  source: 'installed' | 'bundled' | 'download';
  job: {
    state: string;
    done_bytes: number | null;
    total_bytes: number | null;
    mirror: string | null;
    failure: { kind: string; short_bytes: number | null; message: string } | null;
  } | null;
  /** `corrupt` 时的白话原因；旧后端没有。 */
  reason?: string | null;
  /** 票 08：计划成员 / 本机可运行 / TTS 引擎与语言 / 候选槽 / 在用槽。旧后端没有。 */
  in_plan?: boolean;
  runnable?: boolean;
  engine?: string | null;
  languages?: string[];
  voice_slots?: string[];
  in_use_slots?: string[];
}

const JOB_STATES: readonly ModelJob['state'][] = ['queued', 'copying', 'running', 'verifying', 'failed', 'cancelled'];
const FAIL_KINDS: readonly ModelFailureKind[] = ['download', 'hash', 'disk_full'];

/** 任务是否还在进行（排队/复制/下载/校验）。 */
export const jobActive = (j: ModelJob | null | undefined): boolean =>
  !!j && (j.state === 'queued' || j.state === 'copying' || j.state === 'running' || j.state === 'verifying');

function normJob(w: NonNullable<ModelRowWire['job']>): ModelJob {
  const state = (JOB_STATES as readonly string[]).includes(w.state) ? (w.state as ModelJob['state']) : 'running';
  const f = w.failure;
  return {
    state,
    done_bytes: w.done_bytes ?? 0,
    total_bytes: w.total_bytes ?? 0,
    mirror: w.mirror,
    failure: f
      ? {
          kind: (FAIL_KINDS as readonly string[]).includes(f.kind) ? (f.kind as ModelFailureKind) : 'download',
          short_bytes: f.short_bytes,
          message: f.message,
        }
      : null,
  };
}

export function normRow(r: ModelRowWire): ModelRow {
  const job = r.job ? normJob(r.job) : null;
  let status: ModelStatus = r.status === 'ready' || r.status === 'corrupt' ? r.status : 'missing';
  // 正在备齐的模型界面显示“下载中/校验中”（盘上暂时还没有）；失败/取消的仍按盘上状态。
  if (status !== 'ready' && job) {
    if (job.state === 'verifying') status = 'verifying';
    else if (jobActive(job)) status = 'downloading';
  }
  return {
    id: r.id,
    name: r.name,
    size_bytes: r.size_bytes,
    status,
    note: r.note,
    core: r.core ?? false,
    delivery: r.delivery,
    source: r.source,
    job,
    reason: r.reason ?? null,
    in_plan: r.in_plan ?? false,
    runnable: r.runnable ?? true,
    engine: r.engine ?? null,
    languages: r.languages ?? [],
    voice_slots: r.voice_slots ?? [],
    in_use_slots: r.in_use_slots ?? [],
  };
}

/** 后端事件信封里的 `data`。 */
interface ProgressEnvelope {
  data: DownloadProgressEvent;
}

/** `pack_status` 的形状（bindings 生成后可直接换成生成类型）。 */
export interface PackStatusWire {
  pack: string;
  plan: string;
  core_ready: boolean;
  disk_free_bytes?: number | null;
  pack_change?: string | null;
  pack_downgraded?: boolean;
}

export function normPack(r: PackStatusWire): PackInfo {
  const pack = r.pack === 'recommended' || r.pack === 'minimal' || r.pack === 'broken' ? r.pack : 'broken';
  const plan = r.plan === 'minimal' || r.plan === 'custom' || r.plan === 'recommended' ? r.plan : 'recommended';
  return {
    pack,
    plan,
    diskFreeBytes: typeof r.disk_free_bytes === 'number' ? r.disk_free_bytes : null,
    packChange: r.pack_change === 'upgraded' || r.pack_change === 'downgraded' ? r.pack_change : null,
    packDowngraded: r.pack_downgraded === true,
  };
}

export function normLeftovers(r: { total_bytes: number | null; items: { id: string; name: string; bytes: number | null }[] }): Leftovers {
  const items = r.items.map((i) => ({ id: i.id, name: i.name, bytes: i.bytes ?? 0 }));
  return { totalBytes: r.total_bytes ?? items.reduce((sum, i) => sum + i.bytes, 0), items };
}

function normLeftoverDelete(r: { freed_bytes: number | null; total_bytes: number | null; items: { id: string; name: string; bytes: number | null }[] }): LeftoverDelete {
  const left = normLeftovers({ total_bytes: r.total_bytes, items: r.items });
  return { freedBytes: r.freed_bytes ?? 0, ...left };
}

export interface ModelsServices {
  /** 廉价：只看文件在不在，附带来源与备齐任务状态。 */
  status(): Promise<ModelRow[]>;
  /** 重算单文件模型的哈希；不传 = 全部。返回完整列表。 */
  verify(id?: string): Promise<ModelRow[]>;
  /** 缺失/损坏则重新备齐（随包复制或下载）；已就绪原样返回列表。磁盘不够等会抛带白话的错误。 */
  repair(id: string): Promise<ModelRow[]>;
  /** 开始备齐；`ids` 为空 = 当前必需且缺失的全部。`switchMirror`：让下一个镜像打头。立即返回，进度走事件。 */
  download(ids: string[], switchMirror?: boolean): Promise<ModelRow[]>;
  /** 取消全部进行中/排队中的备齐（已下载的部分保留，下次续传）。 */
  cancel(): Promise<void>;
  /** 删除一个模型（核心、随包、会议中、下载中会被拒绝并抛白话错误）。 */
  remove(id: string): Promise<ModelRow[]>;
  /** 应用组合（最小包）；推荐包会抛 `plan_not_applicable`，只读配置抛 `config_read_only`。 */
  setPlan(plan: 'recommended' | 'minimal' | 'custom', slots?: { slot: string; model: string }[]): Promise<void>;
  /** 把声音槽的首选设为某个候选模型（同时写 `voice.<lang>_engine`）；返回最新清单。 */
  setPreference(slot: 'tts_zh' | 'tts_en', model: string): Promise<ModelRow[]>;
  /** 包型 + 当前组合 + 模型卷剩余空间（状态行）。 */
  pack(): Promise<PackInfo>;
  /** 推荐包随包成员留在用户根、当前不再用于解析的旧副本。 */
  leftovers(): Promise<Leftovers>;
  /** 删除一条旧副本；返回释放字节与剩余组（计划不变）。 */
  deleteLeftover(id: string): Promise<LeftoverDelete>;
  /** 订阅 `download_progress`；返回取消订阅函数（订阅在返回前已生效，不丢事件）。 */
  onProgress(cb: (e: DownloadProgressEvent) => void): Promise<() => void>;
}

export const realModelsServices: ModelsServices = {
  status: async () => unwrap(await commands.modelsStatus()).map(normRow),
  verify: async (id) => unwrap(await commands.modelsVerify(id ?? null)).map(normRow),
  repair: async (id) => unwrap(await commands.modelsRepair(id)).map(normRow),
  download: async (ids, switchMirror = false) => unwrap(await commands.modelsDownload(ids, switchMirror)).map(normRow),
  cancel: async () => {
    unwrap(await commands.modelsCancel());
  },
  remove: async (id) => unwrap(await commands.modelsDelete(id)).map(normRow),
  setPlan: async (plan, slots) => {
    unwrap(await commands.modelsSetPlan(plan, slots ?? null));
  },
  setPreference: async (slot, model) => unwrap(await commands.modelsSetPreference(slot, model)).map(normRow),
  pack: async () => normPack(unwrap(await commands.packStatus())),
  leftovers: async () => normLeftovers(unwrap(await commands.modelsLeftovers())),
  deleteLeftover: async (id) => normLeftoverDelete(unwrap(await commands.modelsDeleteLeftover(id))),
  onProgress: async (cb) => {
    const un = await events.downloadProgress.listen((e) => cb((e.payload as ProgressEnvelope).data));
    return un;
  },
};

/** 没接后端的占位（向导组件默认值/测试基线）：什么都不做、没有模型。生产窗口入口注入 `realModelsServices`。 */
export const idleModelsServices: ModelsServices = {
  status: async () => [],
  verify: async () => [],
  repair: async () => [],
  download: async () => [],
  cancel: async () => undefined,
  remove: async () => [],
  setPlan: async () => undefined,
  setPreference: async () => [],
  pack: async () => ({ pack: 'minimal', plan: 'minimal', diskFreeBytes: null, packChange: null, packDowngraded: false }),
  leftovers: async () => ({ totalBytes: 0, items: [] }),
  deleteLeftover: async () => ({ freedBytes: 0, totalBytes: 0, items: [] }),
  onProgress: async () => () => undefined,
};
