// 模型供给的界面状态：设置→语音模型页与首次向导共用一份。
// 持有：清单行（含来源/任务）、每个模型最近一次进度事件；订阅 `download_progress`，终态（完成/失败/取消）后重读清单。
// 动作方法失败会抛出（白话由调用方用 `friendlyMessage` 显示），不在这里吞掉。
import { failuresOf, jobActiveRow, progressFromRow, requiredStatus, type RequiredStatus } from './logic';
import type { ModelsServices } from './services';
import type { DownloadProgressEvent, ModelFailure, ModelRow } from './types';

const TERMINAL: readonly DownloadProgressEvent['state'][] = ['done', 'failed', 'cancelled'];

export class ModelsController {
  rows = $state<ModelRow[]>([]);
  progress = $state<Record<string, DownloadProgressEvent>>({});
  loading = $state(true);
  loadError = $state<string | null>(null);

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
        try {
          this.setRows(await this.svc.status());
          this.loadError = null;
        } catch (e) {
          this.loadError = this.describe(e);
        } finally {
          this.loading = false;
        }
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
    if (TERMINAL.includes(e.state)) {
      const rest = { ...this.progress };
      delete rest[e.model];
      this.progress = rest;
      void this.refresh();
      return;
    }
    this.progress = { ...this.progress, [e.model]: e };
    const status = e.state === 'verifying' ? 'verifying' : 'downloading';
    if (this.rows.some((r) => r.id === e.model && r.status !== status && r.status !== 'ready')) {
      this.rows = this.rows.map((r) => (r.id === e.model ? { ...r, status } : r));
    }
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

  async remove(id: string): Promise<void> {
    this.take(await this.svc.remove(id));
  }

  /** 把声音槽首选设为候选模型（模型页「设为首选」）；返回后清单即为最新。 */
  async setPreference(slot: 'tts_zh' | 'tts_en', model: string): Promise<void> {
    this.take(await this.svc.setPreference(slot, model));
  }

  /** 有任务在跑（界面可显示 [取消]）。 */
  get busy(): boolean {
    return this.rows.some(jobActiveRow);
  }
}
