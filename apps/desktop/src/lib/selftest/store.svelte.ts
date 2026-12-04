// 自测单例 store（07 §D3 / 02 §4.1：三处承载——会前准备页 prep、设置·高级·诊断内嵌卡 diag、向导末步 wizard——共用一个 store、同一个 run_id）。
// 进度完全由后端 `selftest_progress` 事件驱动（不做最短停留/平滑，假进度即欺骗）；结果以 `selftest_done` 为准，
// 冷启动/重进页面用 `selftest_last_get` 补一次。别的界面或自动触发起的运行，这里按事件“加入”（同一 run_id）。
import { SvelteSet } from 'svelte/reactivity';
import { commands, events } from '$lib/bindings';
import { platform } from '$lib/stores/platform.svelte';
import type { SelfTestResult, SelftestDoneData, SelftestProgressData, SelftestStartResult } from '$lib/bindings';
import { unwrap } from '$lib/ipc';
import { subscribeAll } from '$lib/quick/subscribe';
import { RETEST_AFTER, isToday, toProgress, type ParsedAction, type StageProgress } from './logic';
import type { SelfTestActions } from './actions';

type Listen<T> = (cb: (d: T) => void) => Promise<() => void>;
const on = <T>(src: { listen: (cb: (e: { payload: { data: T } }) => void) => Promise<() => void> }): Listen<T> => (cb) =>
  src.listen((e) => cb(e.payload.data));

export interface SelfTestApi {
  start(trigger: string): Promise<SelftestStartResult>;
  cancel(runId: string): Promise<void>;
  lastGet(): Promise<SelfTestResult | null>;
  progress: Listen<SelftestProgressData>;
  done: Listen<SelftestDoneData>;
}

export const tauriSelfTestApi: SelfTestApi = {
  start: async (trigger) => unwrap(await commands.selftestStart(trigger)),
  cancel: async (runId) => {
    unwrap(await commands.selftestCancel(runId));
  },
  lastGet: async () => unwrap(await commands.selftestLastGet()) ?? null,
  progress: on(events.selftestProgress),
  done: on(events.selftestDone),
};

/** 进入页面/卡时的自动开始策略：`now` = `?selftest=run`（进入即开始，已在运行则加入）；`if_stale` = 今天没结果才开始；`wizard` = 向导末步首次自动运行。 */
export type EnterMode = 'now' | 'if_stale' | 'wizard' | 'never';

export class SelfTestStore {
  running = $state(false);
  runId = $state<string | null>(null);
  /** 本轮各阶段读数（事件驱动）。 */
  stages = $state<Record<string, StageProgress>>({});
  result = $state<SelfTestResult | null>(null);
  /** `selftest_start` 返回 `rejected:'stopped'`（全停期间）。 */
  rejected = $state<string | null>(null);
  /** 启动/动作失败的一句话（界面按 `quick.toast.generic_fail` 等通用文案显示，不含内部细节）。 */
  error = $state<string | null>(null);
  loaded = $state(false);
  /** 正在做的修复动作（点了主按钮后到新一轮自测给出结果前；禁用按钮、不回到绿色）。 */
  busy = $state<string | null>(null);

  private refs = 0;
  private off: (() => void) | null = null;
  private attaching: Promise<void> | null = null;
  private finished = new SvelteSet<string>();
  private token = 0;

  constructor(
    readonly api: SelfTestApi,
    private now: () => number = Date.now,
  ) {}

  /** 订阅事件并读一次 `selftest.last`；多处承载引用计数（最后一处卸载才退订）。返回解除函数。 */
  attach(): () => void {
    this.refs++;
    if (this.refs === 1) {
      const token = ++this.token;
      this.attaching = this.open(token);
    }
    let released = false;
    return () => {
      if (released) return;
      released = true;
      this.refs--;
      if (this.refs === 0) {
        this.token++;
        this.off?.();
        this.off = null;
        this.attaching = null;
      }
    };
  }

  private async open(token: number): Promise<void> {
    try {
      const off = await subscribeAll([() => this.api.progress((d) => this.onProgress(d)), () => this.api.done((d) => this.onDone(d))]);
      if (token !== this.token) off();
      else this.off = off;
    } catch {
      /* 事件通道不可用：仍可手动开始，结果靠 start 返回后的 last_get 补 */
    }
    try {
      const last = await this.api.lastGet();
      if (token === this.token && !this.running && last) this.result = last;
    } catch {
      /* 读不到：按“还没有自测过” */
    }
    if (token === this.token) this.loaded = true;
  }

  /** 等订阅与首次读取完成（进入页面时自动开始要等它，免得把“今天已有结果”误判成没有）。 */
  async ready(): Promise<void> {
    await this.attaching;
  }

  private onProgress(d: SelftestProgressData): void {
    if (this.finished.has(d.run_id)) return; // 已收尾的运行的迟到事件
    if (!this.running || (this.runId !== null && this.runId !== d.run_id)) {
      // 别处/自动触发起的运行（或更新的一轮）：加入同一 run_id
      this.running = true;
      this.runId = d.run_id;
      this.stages = {};
      this.rejected = null;
      this.error = null;
    } else if (this.runId === null) {
      this.runId = d.run_id;
    }
    this.stages = { ...this.stages, [d.stage]: toProgress(d) };
  }

  private onDone(d: SelftestDoneData): void {
    if (this.finished.has(d.run_id)) return;
    if (this.running && this.runId !== null && this.runId !== d.run_id) return; // 不是当前这一轮
    this.finished.add(d.run_id);
    // `SelfTestResult` = done 载荷 + {total_ms, trigger}；事件里没有后两者，保留上次值仅作展示兜底（界面不读它们）
    this.result = { total_ms: this.result?.total_ms ?? 0, trigger: this.result?.trigger ?? '', ...d };
    this.running = false;
    this.runId = null;
    this.rejected = null;
    this.busy = null;
  }

  /** 开始一次自测（单例：已在运行则加入，不并发）。 */
  async start(trigger: 'manual' | 'wizard' | 'resume' = 'manual'): Promise<void> {
    if (this.running) return;
    this.error = null;
    this.running = true;
    this.stages = {};
    let r: SelftestStartResult;
    try {
      const got = await this.api.start(trigger);
      if (!got) throw new Error('start_empty'); // 通道不可用/无返回：按失败处理，不装作在跑
      r = got;
    } catch (e) {
      this.running = false;
      this.runId = null;
      this.busy = null;
      this.error = e instanceof Error ? e.message : 'start_failed';
      return;
    }
    if (r.rejected) {
      this.running = false;
      this.runId = null;
      this.busy = null;
      this.rejected = r.rejected;
      return;
    }
    this.rejected = null;
    if (r.run_id && !this.finished.has(r.run_id) && this.running && this.runId === null) this.runId = r.run_id;
  }

  /** 向导“以后再说”：取消运行（不出结果、不存盘）。 */
  async cancel(): Promise<void> {
    const id = this.runId;
    if (!id) return;
    try {
      await this.api.cancel(id);
    } finally {
      this.finished.add(id);
      this.running = false;
      this.runId = null;
      this.stages = {};
    }
  }

  /** 页面/卡进入：按策略决定要不要自动开始。 */
  async enter(mode: EnterMode): Promise<void> {
    // e2e（H6 / N-1134）：e2e 构建下跳过**页面进入的静默自测**（`if_stale`）。
    // 明确入口（`now`/`wizard`/手动按钮）不受影响；后端自动触发另有闸门。
    if (mode === 'if_stale' && platform.caps?.e2e_no_selftest) return;
    await this.ready();
    if (mode === 'never' || this.running) return; // 已在运行 = 直接加入（显示的就是同一 run_id）
    if (mode === 'now') return this.start('manual');
    if (mode === 'wizard') return this.start('wizard');
    if (this.result && isToday(this.result.at, this.now())) return; // 今天已有结果：只显示结果
    return this.start('manual');
  }

  /** 点主按钮：执行动作；会改变被测状态的动作做完后自动再测一轮（回到绿色前必须先出新结果）。 */
  async runAction(action: ParsedAction, key: string, actions: SelfTestActions): Promise<void> {
    if (this.busy || this.running) return;
    this.busy = key;
    this.error = null;
    let retest: 'manual' | 'resume' | null = null;
    try {
      if (action.kind === 'resume_and_test') {
        await actions.panicResume();
        retest = 'resume';
      } else {
        await actions.run(action);
        retest = RETEST_AFTER(action) ? 'manual' : null;
      }
    } catch (e) {
      this.error = e instanceof Error ? e.message : 'action_failed';
    }
    if (retest) await this.start(retest);
    if (!this.running) this.busy = null; // 无再测（或再测被拒/失败）：解除处理中
  }
}

let shared: SelfTestStore | null = null;
/** 生产单例：三处承载共用。 */
export const getSelfTestStore = (): SelfTestStore => (shared ??= new SelfTestStore(tauriSelfTestApi));
