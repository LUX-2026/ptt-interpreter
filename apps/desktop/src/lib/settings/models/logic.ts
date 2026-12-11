// 模型下载与修复界面的纯函数：字节/速度/剩余时间格式化、进度文案、失败白话（≤2 按钮）、磁盘提示。
import { t, tf } from '$lib/i18n';
import type { DownloadProgressEvent, FailureAction, ModelFailure, ModelRow } from './types';

const KB = 1024;
const MB = KB * 1024;
const GB = MB * 1024;

/** 1.2 GB / 340 MB / 12 KB；未知返回“未知大小”。 */
export function formatBytes(n: number | null | undefined): string {
  if (n === null || n === undefined || !Number.isFinite(n) || n < 0) return t('settings.models.size_unknown');
  if (n >= GB) return `${(n / GB).toFixed(1)} GB`;
  if (n >= MB) return `${Math.round(n / MB)} MB`;
  return `${Math.max(1, Math.round(n / KB))} KB`;
}

export function formatSpeed(bytesPerSec: number): string {
  return `${formatBytes(bytesPerSec)}/s`;
}

/** 剩余时间白话：不到 1 分钟 / 约 N 分钟 / 约 N 小时；未知返回空串。 */
export function formatEta(seconds: number | null): string {
  if (seconds === null || !Number.isFinite(seconds) || seconds < 0) return '';
  if (seconds < 60) return t('settings.models.eta.lt_min');
  const min = Math.round(seconds / 60);
  if (min < 60) return tf('settings.models.eta.min', { n: String(min) });
  return tf('settings.models.eta.hour', { n: String(Math.round(min / 6) / 10) });
}

/** 0–100 的整数百分比；总量未知为 null（显示不确定进度条）。 */
export function progressPercent(p: Pick<DownloadProgressEvent, 'done_bytes' | 'total_bytes'>): number | null {
  if (!(p.total_bytes > 0)) return null;
  return Math.min(100, Math.max(0, Math.floor((p.done_bytes / p.total_bytes) * 100)));
}

/**
 * 速度跟踪：用相邻进度事件的字节差/时间差，指数平滑；时钟由调用方注入，便于测试。
 * 同一个模型换文件或进度回退（续传校验）时重置。
 */
export class SpeedTracker {
  private last: { t: number; done: number } | null = null;
  private speed = 0;

  push(nowMs: number, doneBytes: number): number {
    const prev = this.last;
    this.last = { t: nowMs, done: doneBytes };
    if (!prev || doneBytes < prev.done || nowMs <= prev.t) {
      if (prev && doneBytes < prev.done) this.speed = 0;
      return this.speed;
    }
    const inst = ((doneBytes - prev.done) * 1000) / (nowMs - prev.t);
    this.speed = this.speed === 0 ? inst : this.speed * 0.7 + inst * 0.3;
    return this.speed;
  }

  get bytesPerSec(): number {
    return this.speed;
  }

  reset(): void {
    this.last = null;
    this.speed = 0;
  }
}

/** “已下 340 MB / 1.2 GB · 3.2 MB/s · 约 4 分钟”。速度未知时省略后两段。 */
export function progressText(p: DownloadProgressEvent, bytesPerSec: number): string {
  const key = p.state === 'copying' ? 'settings.models.progress_copy' : p.state === 'queued' ? 'settings.models.progress_queued' : 'settings.models.progress';
  const base = tf(key, { done: formatBytes(p.done_bytes), total: formatBytes(p.total_bytes > 0 ? p.total_bytes : null) });
  if (!(bytesPerSec > 0)) return base;
  const left = p.total_bytes > p.done_bytes ? (p.total_bytes - p.done_bytes) / bytesPerSec : null;
  const eta = formatEta(left);
  return [base, formatSpeed(bytesPerSec), eta].filter(Boolean).join(' · ');
}

export function statusLabel(s: ModelRow['status']): string {
  return t(`settings.models.status.${s}` as const);
}

/** 下载状态词：有总量显示百分比，未知显示“正在下载”。 */
function downloadPercentText(p: DownloadProgressEvent): string {
  const pct = progressPercent(p);
  return pct === null ? t('settings.models.status.downloading_plain') : tf('settings.models.status.downloading', { percent: String(pct) });
}

/** 行的可见状态：暂停优先（显示已下载字节），空间不足显示差多少，下载中优先用最近进度算百分比。 */
export function rowStatusLabel(row: ModelRow, p?: DownloadProgressEvent | null): string {
  if (row.status === 'ready') return statusLabel('ready');
  if (row.job?.state === 'cancelled' && row.job.done_bytes > 0) {
    return tf('settings.models.status.paused', { size: formatBytes(row.job.done_bytes) });
  }
  if (row.job?.failure?.kind === 'disk_full') {
    return tf('settings.models.status.disk_full', { size: formatBytes(row.job.failure.short_bytes ?? 0) });
  }
  if (row.status === 'downloading') {
    return p ? downloadPercentText(p) : t('settings.models.status.downloading_plain');
  }
  if (row.status === 'verifying') return t('settings.models.status.checking');
  return statusLabel(row.status);
}

/** 进度条的 `aria-valuetext`：百分比 + 速度 + 镜像，没有的段省略；名称已在 aria-label。 */
export function progressValueText(p: DownloadProgressEvent, bytesPerSec: number): string {
  const pct = progressPercent(p);
  const percent = pct === null ? t('settings.models.status.downloading_plain') : `${pct}%`;
  const speed = bytesPerSec > 0 ? formatSpeed(bytesPerSec) : '';
  const mirror = p.mirror ? tf('settings.models.progress.from', { mirror: p.mirror }) : '';
  return [percent, speed, mirror].filter(Boolean).join('，');
}

/** 组内排序权重：在用 → 就绪 → 组合内未就绪 → 可追加且可运行 → 其余。 */
export function rowRank(r: ModelRow): number {
  if (r.in_use_slots?.length) return 0;
  if (r.status === 'ready') return 1;
  if (r.in_plan) return 2;
  if (r.runnable !== false) return 3;
  return 4;
}

/** 稳定排序：同一权重保持清单原顺序。 */
export function sortRows(rows: readonly ModelRow[]): ModelRow[] {
  return rows.map((r, i) => ({ r, i })).sort((a, b) => rowRank(a.r) - rowRank(b.r) || a.i - b.i).map((x) => x.r);
}

/** 折叠区：权重 4 的“其余”行。 */
export const isFolded = (r: ModelRow): boolean => rowRank(r) >= 4;

/** 已安装汇总：就绪行数与字节。 */
export function installedTotals(rows: readonly ModelRow[]): { count: number; bytes: number } {
  return rows.reduce(
    (acc, r) => (r.status === 'ready' ? { count: acc.count + 1, bytes: acc.bytes + (r.size_bytes ?? 0) } : acc),
    { count: 0, bytes: 0 },
  );
}

/** 当前组合里还没就绪的模型需要下载的字节（未知大小不计）。 */
export function planMissingBytes(rows: readonly ModelRow[]): number {
  return rows.reduce((sum, r) => (r.in_plan && r.status !== 'ready' ? sum + (r.size_bytes ?? 0) : sum), 0);
}

/** 声音槽的白话名（`tts_zh`/`tts_en`）；其它值按中文槽兜底。 */
export const voiceSlotLabel = (slot: string): string => t(slot === 'tts_en' ? 'voice.slot.en' : 'voice.slot.zh');
export const voiceSlotLabels = (slots: readonly string[]): string => slots.map(voiceSlotLabel).join('、');

/** 删除影响一句话：组合内会移除、bundled 原件保留、否则需要重下。 */
export function deleteImpact(row: ModelRow): string {
  if (row.in_use_slots?.length) {
    return tf('settings.models.confirm.delete_in_use', { name: row.name, slots: voiceSlotLabels(row.in_use_slots) });
  }
  const parts = [
    row.in_plan ? t('settings.models.confirm.delete_plan') : '',
    row.source === 'bundled' ? t('settings.models.confirm.delete_bundled') : t('settings.models.confirm.delete_redownload'),
  ].filter(Boolean);
  return tf('settings.models.confirm.delete', { name: row.name, impact: parts.join('') });
}

/** 需要修复的行（缺失/已损坏）。 */
export function needsRepair(rows: readonly ModelRow[]): ModelRow[] {
  return rows.filter((r) => r.status === 'missing' || r.status === 'corrupt');
}

/** 当前计划成员（后端 `in_plan` 的唯一判定）。 */
const isPlanMember = (r: ModelRow): boolean => r.in_plan === true;

/** 任务还在排队/复制/下载/校验。 */
const rowActive = (r: ModelRow): boolean => r.status === 'downloading' || r.status === 'verifying';
export const jobActiveRow = rowActive;

export type RequiredKind =
  /** 清单里没有计划成员（或还没读到）。 */
  | 'none'
  | 'ready'
  /** 有任务在跑。 */
  | 'working'
  /** 没在跑且有失败。 */
  | 'failed'
  /** 缺着但还没开始。 */
  | 'idle';

export interface RequiredStatus {
  kind: RequiredKind;
  total: number;
  ready: number;
  /** 0–100；总大小未知为 null。 */
  percent: number | null;
  /** 没在跑且有失败的行（白话原因在 `job.failure.message`）。 */
  failed: ModelRow[];
}

/** 计划成员备齐进度：按清单大小加权（已就绪算满，进行中取最近一次进度）。 */
export function requiredStatus(rows: readonly ModelRow[], progress: Readonly<Record<string, DownloadProgressEvent>> = {}): RequiredStatus {
  const req = rows.filter(isPlanMember);
  if (req.length === 0) return { kind: 'none', total: 0, ready: 0, percent: null, failed: [] };
  const ready = req.filter((r) => r.status === 'ready').length;
  const failed = req.filter((r) => r.status !== 'ready' && !rowActive(r) && !!r.job?.failure);
  let kind: RequiredKind = 'idle';
  if (ready === req.length) kind = 'ready';
  else if (req.some(rowActive)) kind = 'working';
  else if (failed.length > 0) kind = 'failed';
  const weight = (r: ModelRow) => r.size_bytes ?? 0;
  const total = req.reduce((s, r) => s + weight(r), 0);
  const done = req.reduce((s, r) => {
    if (r.status === 'ready') return s + weight(r);
    const p = progress[r.id];
    const got = p ? p.done_bytes : (r.job?.done_bytes ?? 0);
    return s + Math.min(got, weight(r) || got);
  }, 0);
  return { kind, total: req.length, ready, percent: total > 0 ? Math.min(100, Math.floor((done / total) * 100)) : null, failed };
}

/** 行上的失败（没在跑且有后端失败信息）→ `ModelsPage` 的 `failures`。 */
export function failuresOf(rows: readonly ModelRow[]): Record<string, ModelFailure> {
  const out: Record<string, ModelFailure> = {};
  for (const r of rows) {
    const f = r.job?.failure;
    if (!f || rowActive(r) || r.status === 'ready') continue;
    out[r.id] = { kind: f.kind, short_bytes: f.short_bytes ?? undefined, message: f.message };
  }
  return out;
}

/** 任务快照 → 进度事件形状（页面/向导共用同一套进度条）。 */
export function progressFromRow(r: ModelRow): DownloadProgressEvent | null {
  const j = r.job;
  if (!j || !(j.state === 'queued' || j.state === 'copying' || j.state === 'running' || j.state === 'verifying')) return null;
  return { model: r.id, file: '', done_bytes: j.done_bytes, total_bytes: j.total_bytes, mirror: j.mirror ?? '', state: j.state };
}

/** 修复这些模型大约还要下载多少字节（大小未知的不计）。 */
export function repairBytes(rows: readonly ModelRow[]): number {
  return needsRepair(rows).reduce((sum, r) => sum + (r.size_bytes ?? 0), 0);
}

/** 剩余空间提示：够用显示“剩余 X GB”，不够显示“还差约 X GB”。未知返回空串。 */
export function diskHint(freeBytes: number | null, neededBytes: number): string {
  if (freeBytes === null || !Number.isFinite(freeBytes)) return '';
  if (neededBytes > freeBytes) return tf('settings.models.disk_short', { x: formatGb(neededBytes - freeBytes) });
  return tf('settings.models.disk_free', { x: formatBytes(freeBytes) });
}

/** 开始修复前的预检：空间明确不够就不开始（避免下到一半失败）。 */
export function preflightDisk(freeBytes: number | null, neededBytes: number): ModelFailure | null {
  if (freeBytes === null || neededBytes <= freeBytes) return null;
  return { kind: 'disk_full', short_bytes: neededBytes - freeBytes };
}

function formatGb(n: number): string {
  return (Math.max(n, 0.1 * GB) / GB).toFixed(1);
}

/** 后端错误码 → 失败分类（`ModelError::code()` 与磁盘不足）；未识别按下载失败。 */
export function failureFromCode(code: string | undefined, shortBytes?: number): ModelFailure {
  if (code === 'E_MODEL_HASH') return { kind: 'hash' };
  if (code === 'E_DISK_FULL') return { kind: 'disk_full', short_bytes: shortBytes };
  return { kind: 'download' };
}

export interface FailureView {
  text: string;
  /** 0–2 个（UI设计 §14）；`reinstall` 只给文案，不给重试/换镜像。 */
  actions: FailureAction[];
}

/** 失败 → 一句白话 + ≤2 个按钮。不含错误码。 */
export function failureView(f: ModelFailure): FailureView {
  switch (f.kind) {
    case 'hash':
      return { text: f.message || t('settings.models.fail.hash'), actions: ['retry', 'switch_mirror'] };
    case 'disk_full':
      return {
        text: f.message || tf('settings.models.fail.disk', { x: formatGb(f.short_bytes ?? 0) }),
        actions: ['retry', 'open_storage'],
      };
    case 'reinstall':
      return { text: f.message || t('settings.models.fail.reinstall'), actions: [] };
    default:
      return { text: f.message || t('settings.models.fail.download'), actions: ['retry', 'switch_mirror'] };
  }
}

export function actionLabel(a: FailureAction): string {
  return t(`settings.models.action.${a}` as const);
}
