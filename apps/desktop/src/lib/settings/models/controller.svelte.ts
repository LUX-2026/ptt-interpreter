// 模型供给的界面状态：设置→语音模型页与首次向导共用一份。
// 持有：清单行（含来源/任务）、每个模型最近一次进度事件；订阅 `download_progress`，终态（完成/失败/取消）后重读清单。
// 动作方法失败会抛出（白话由调用方用 `friendlyMessage` 显示），不在这里吞掉。
import { tf } from '$lib/i18n';
import { failuresOf, formatBytes, jobActiveRow, progressFromRow, requiredStatus, type RequiredStatus } from './logic';
import type { ModelsServices } from './services';
import type { DownloadProgressEvent, Leftovers, ModelFailure, ModelRow, PackInfo } from './types';

const TERMINAL: readonly DownloadProgressEvent['state'][] = ['done', 'failed', 'cancelled'];

export class ModelsController {
  rows = $state<ModelRow[]>([]);
  progress = $state<Record<string, DownloadProgressEvent>>({});
  loading = $state(true);
  loadError = $state<string | null>(null);
  /** 包型 / 当前组合 / 模型卷剩余空间（状态行）。读不到为 null。 */
  pack = $state<PackInfo | null>(null);
  /** 推荐包用户根里可回收的旧副本；读不到按空组显示。 */
  leftovers = $state<Leftovers>({ totalBytes: 0, items: [] });
  /** 下载开始/完成/失败/暂停的读屏播报；`seq` 每次递增，页面据此更新 live region。 */
  announcement = $state<{ text: string; assertive: boolean; seq: number }>({ text: '', assertive: false, seq: 0 });

  private unlisten: (() => void) | null = null;
  private stopped = false;
  private refreshing: Promise<void> | null = null;
  private again = false;

  private readonly svc: ModelsServices;
  private readonly describe: (e: unknown) => string;

  /** `describe`：把读取失败转成白话（界面传 `friendlyMessage`）。 */
  constructor(svc: ModelsServices, describe: (e: unknown) => string = (e) => (e instanceof Error ? e.message : String(e))) {
    this.svc = svc;
    this.describe = describe;
  }

  /** 先挂监听再读清单：读取期间到达的事件不会丢。 */
  async start(): Promise<void> {
    this.stopped = false;
    try {
      this.unlisten = await this.svc.onProgress((e) => this.apply(e));
    } catch {
      this.unlisten = null; // 没事件也能用：靠动作返回的清单与手动刷新
    }
    await this.refresh();
  }

  stop(): void {
    this.stopped = true;
    this.unlisten?.();
    this.unlisten = null;
  }

  get failures(): Record<string, ModelFailure> {
    return failuresOf(this.rows);
  }

  get required(): RequiredStatus {
    return requiredStatus(this.rows, this.progress);
  }

  /** 读一次清单。并发调用合并：进行中再来一次，则当前这轮结束后再补读一次。 */
  refresh(): Promise<void> {
    if (this.refreshing) {
      this.again = true;
      return this.refreshing;
    }
    this.refreshing = (async () => {
      do {
        this.again = false;
        const [rowsR, packR, leftR] = await Promise.allSettled([
          Promise.resolve().then(() => this.svc.status()),
          Promise.resolve().then(() => this.svc.pack()),
          Promise.resolve().then(() => this.svc.leftovers()),
        ]);
        if (rowsR.status === 'fulfilled') {
          this.setRows(rowsR.value);
          this.loadError = null;
        } else {
          this.loadError = this.describe(rowsR.reason);
        }
        if (packR.status === 'fulfilled') this.pack = packR.value;
        if (leftR.status === 'fulfilled') this.leftovers = leftR.value;
        this.loading = false;
      } while (this.again && !this.stopped);
    })().finally(() => {
      this.refreshing = null;
    });
    return this.refreshing;
  }

  private setRows(rows: ModelRow[]): void {
    this.rows = rows;
    // 进行中的任务用清单里的快照补一条进度（刚打开页面、没赶上事件时也能看到进度条）。
    const next: Record<string, DownloadProgressEvent> = {};
    for (const r of rows) {
      const p = progressFromRow(r);
      if (!p) continue;
      const old = this.progress[r.id];
      next[r.id] = old && old.state !== 'queued' ? old : p;
    }
    this.progress = next;
  }

  /** 收到一条进度事件。 */
  apply(e: DownloadProgressEvent): void {
    if (this.stopped) return;
    const row = this.rows.find((r) => r.id === e.model);
    const name = row?.name ?? e.model;
    if (TERMINAL.includes(e.state)) {
      if (e.state === 'done') this.announce(tf('settings.models.announce.done', { name }));
      else if (e.state === 'failed') {
        const reason = row?.job?.failure?.message;
        this.announce(reason ? tf('settings.models.announce.failed', { name, reason }) : tf('settings.models.announce.failed_plain', { name }), true);
      } else this.announce(tf('settings.models.announce.paused', { name, size: formatBytes(e.done_bytes) }));
      const rest = { ...this.progress };
      delete rest[e.model];
      this.progress = rest;
      void this.refresh();
      return;
    }
    if (!this.progress[e.model] && (e.state === 'queued' || e.state === 'copying' || e.state === 'running')) {
      this.announce(tf('settings.models.announce.start', { name, size: formatBytes(e.total_bytes) }));
    }
    this.progress = { ...this.progress, [e.model]: e };
    const status = e.state === 'verifying' ? 'verifying' : 'downloading';
    if (this.rows.some((r) => r.id === e.model && r.status !== status && r.status !== 'ready')) {
      this.rows = this.rows.map((r) => (r.id === e.model ? { ...r, status } : r));
    }
  }

  private announce(text: string, assertive = false): void {
    this.announcement = { text, assertive, seq: this.announcement.seq + 1 };
  }

  private take(rows: ModelRow[]): void {
    this.setRows(rows);
    this.loading = false;
    this.loadError = null;
  }

  async check(id?: string): Promise<void> {
    this.take(await this.svc.verify(id));
  }

  async repair(id: string): Promise<void> {
    this.take(await this.svc.repair(id));
  }

  /** 开始备齐：`ids` 为空 = 必需且缺失的全部。 */
  async download(ids: string[], switchMirror = false): Promise<void> {
    this.take(await this.svc.download(ids, switchMirror));
  }

  downloadRequired(): Promise<void> {
    return this.download([]);
  }

  retry(id: string): Promise<void> {
    return this.download([id]);
  }

  switchMirror(id: string): Promise<void> {
    return this.download([id], true);
  }

  async cancel(): Promise<void> {
    await this.svc.cancel();
    await this.refresh();
  }

  /** 打开系统存储设置；返回是否成功拉起（页面据此给手动指引）。 */
  async openStorage(): Promise<boolean> {
    return this.svc.openStorage ? this.svc.openStorage() : false;
  }

  async remove(id: string): Promise<void> {
    this.take(await this.svc.remove(id));
    // 删除计划成员会把后端计划持久化为 `custom`：组合徽标 / [更改组合] 必须跟着重读，
    // 否则页面继续显示旧包型（spec/ipc/04 19）。行清单已由删除响应带回。
    try {
      this.pack = await this.svc.pack();
    } catch {
      // 包状态读不到时保留旧值；行清单与删除结果仍然有效。
    }
  }

  /** 把声音槽首选设为候选模型（模型页「设为首选」）；返回后清单即为最新。 */
  async setPreference(slot: 'tts_zh' | 'tts_en', model: string): Promise<void> {
    this.take(await this.svc.setPreference(slot, model));
  }

  /** 应用预置组合（最小包「更改组合」）；写完重读清单与包状态。 */
  async setPlan(plan: 'recommended' | 'minimal'): Promise<void> {
    await this.svc.setPlan(plan);
    await this.refresh();
  }

  /** 删除一条旧副本；只更新旧副本组，不动计划。 */
  async deleteLeftover(id: string): Promise<number> {
    const r = await this.svc.deleteLeftover(id);
    this.leftovers = { totalBytes: r.totalBytes, items: r.items };
    return r.freedBytes;
  }

  /** 有任务在跑（界面可显示 [取消]）。 */
  get busy(): boolean {
    return this.rows.some(jobActiveRow);
  }
}
