// 设置行内保存状态（03 §0.3 SaveState / §0.4）：保存中… / 已保存 ✓（常驻到该行下次改动）/ 没保存上：原因 [重试]。
// 归属是显式的（N-413）：各标签调用 `patch(path, value, rowId)` 时带上所在设置行的 id（= SettingRow 的 testid），
// 外壳把它交给 `run(work, reason, rowId)`；没带 rowId 的写入照常保存，只是没有行内状态（外壳顶部仍会给失败提示）。
// 时序按 03 §0.4：保存中要 ≥300ms 才显示（快请求不闪）；8 秒没响应改为“没有响应 [重试]”（晚到的结果不再覆盖）。
import { getContext, setContext } from 'svelte';
import { t } from '$lib/i18n';

export type SaveStatus = { s: 'pending' | 'saving' | 'saved' | 'failed'; reason?: string; retry?: () => void };

const KEY = Symbol('settings-save-states');
/** 03 §0.4：短于 300ms 的保存不显示“保存中”，避免闪一下。 */
const SHOW_AFTER_MS = 300;
/** 03 §0.4：8 秒无响应显示“没有响应 [重试]”。 */
const TIMEOUT_MS = 8000;

export class SaveStates {
  map = $state<Record<string, SaveStatus>>({});
  private timers: Record<string, ReturnType<typeof setTimeout>> = {};
  private timeouts: Record<string, ReturnType<typeof setTimeout>> = {};
  /** 每次 run 的令牌：超时/新一次保存后，旧请求晚到的结果不再改状态。 */
  private tokens: Record<string, symbol> = {};

  private clear(row: string) {
    clearTimeout(this.timers[row]);
    clearTimeout(this.timeouts[row]);
  }

  /** 包住一次保存：返回原 promise 的结果；失败时记下原因与重试并重新抛出，由调用方回滚。 */
  async run<T>(work: () => Promise<T>, reason: (e: unknown) => string, rowId?: string): Promise<T> {
    const row = rowId;
    if (!row) return work();
    this.clear(row);
    const token = Symbol(row);
    this.tokens[row] = token;
    this.map[row] = { s: 'pending' };
    this.timers[row] = setTimeout(() => {
      if (this.tokens[row] === token) this.map[row] = { s: 'saving' };
    }, SHOW_AFTER_MS);
    this.timeouts[row] = setTimeout(() => {
      if (this.tokens[row] !== token) return;
      this.clear(row);
      this.tokens[row] = Symbol(row);
      this.map[row] = { s: 'failed', reason: t('common.no_response'), retry: () => void this.run(work, reason, row).catch(() => {}) };
    }, TIMEOUT_MS);
    try {
      const r = await work();
      // 已超时：保留“没有响应”，晚到的成功不改行内状态（调用方仍会用返回的配置刷新视图）。
      if (this.tokens[row] === token) {
        this.clear(row);
        // 常驻到该行下一次改动；下一次 run() 会先覆盖成 pending。
        this.map[row] = { s: 'saved' };
      }
      return r;
    } catch (e) {
      if (this.tokens[row] === token) {
        this.clear(row);
        this.map[row] = { s: 'failed', reason: reason(e), retry: () => void this.run(work, reason, row).catch(() => {}) };
      }
      throw e;
    }
  }
}

export function provideSaveStates(s: SaveStates): void {
  setContext(KEY, s);
}
export function useSaveStates(): SaveStates | undefined {
  return getContext<SaveStates | undefined>(KEY);
}
