// 链路状态 store：订阅 `state` 事件（spec/ipc.md）。事实来源在 Rust，前端只渲染。
// 先订阅再取快照：快照带 seq 基线，缓冲中 seq<=基线 的事件丢弃，避免两者之间丢事件。
import { commands, events, type PhaseDto, type Snapshot, type StateEvent } from '$lib/bindings';
import { EXPECTED_API_VERSION, type IpcResult } from '$lib/ipc';
import { GenGate } from '$lib/link/gen-gate';
import { primaryStatus } from '$lib/status';

export interface StateApi {
  getSnapshot(): Promise<IpcResult<Snapshot>>;
  /** 返回取消订阅函数。 */
  onState(cb: (e: StateEvent) => void): Promise<() => void>;
}

export const tauriStateApi: StateApi = {
  getSnapshot: () => commands.getSnapshot(),
  onState: (cb) => events.state.listen((e) => cb(e.payload)),
};

const PHASES: readonly PhaseDto[] = [
  'idle',
  'capturing',
  'locked',
  'recognizing',
  'translating',
  'await_confirm',
  'synthesizing',
  'holding',
  'outputting',
];
const isPhase = (v: unknown): v is PhaseDto => PHASES.includes(v as PhaseDto);

class ChainsStore {
  listen = $state<PhaseDto>('idle');
  speak = $state<PhaseDto>('idle');
  ready = $state(false);
  tier = $state<string | null>(null);
  versionMismatch = $state(false);
  /** 读取快照失败时的错误文案。 */
  error = $state<string | null>(null);
  primary = $derived(primaryStatus(this.listen, this.speak));

  private lastSeq = 0;
  /** 与 `link_state` / `degraded` 消费方共用同一套代际门（`lib/link/gen-gate.ts`）。 */
  private gate = new GenGate();
  private unlisten: (() => void) | null = null;
  /** init 令牌：并发/重入时只有最新一次生效，过期的立即 unlisten。 */
  private initToken = 0;

  async init(api: StateApi = tauriStateApi): Promise<void> {
    this.dispose();
    // 与旧实现一致：每次 init 都以本次快照的 gen 为精确基线（不沿用上一次的门）。
    this.gate.reset();
    const token = ++this.initToken;
    this.ready = false;
    this.error = null;
    this.versionMismatch = false;
    let buffer: StateEvent[] | null = [];
    const unlisten = await api.onState((e) => (buffer ? buffer.push(e) : this.apply(e)));
    if (token !== this.initToken) {
      unlisten();
      return;
    }
    this.unlisten = unlisten;
    try {
      const r = await api.getSnapshot();
      if (token !== this.initToken) return;
      if (r.status === 'error') {
        this.error = r.error.user_message;
        return;
      }
      const snap: Snapshot = r.data;
      if (snap.api_version !== EXPECTED_API_VERSION) {
        this.versionMismatch = true;
        return;
      }
      this.lastSeq = snap.seq;
      // 代际基线：晚打开的窗口（如重开的字幕窗）只接受 gen 不小于快照的事件，避免旧 gen 的迟到事件生效。
      this.gate.seed({ listen: snap.gen.listen, speak: snap.gen.speak });
      this.tier = snap.tier ?? null;
      this.listen = snap.state.listen;
      this.speak = snap.state.speak;
      this.ready = true;
    } catch (e) {
      if (token !== this.initToken) return;
      this.error = e instanceof Error ? e.message : String(e);
    } finally {
      const pending = buffer;
      buffer = null;
      if (this.ready && token === this.initToken) pending.forEach((e) => this.apply(e));
    }
  }

  /** 应用一条 state 事件：seq 去重，按 chain 丢弃过期 gen。 */
  apply(e: StateEvent): void {
    if (e.type !== 'state' || e.seq <= this.lastSeq) return;
    if (e.chain !== 'global') {
      if (!this.gate.accept(e.chain, e.gen)) return;
    }
    this.lastSeq = e.seq;
    const { chain, state } = e.data;
    if (!isPhase(state)) {
      console.warn('chains: 未知 phase，保留旧值', chain, state);
      return;
    }
    if (chain === 'listen') this.listen = state;
    else if (chain === 'speak') this.speak = state;
  }

  dispose(): void {
    this.initToken++;
    this.unlisten?.();
    this.unlisten = null;
  }

  /** 回到初始（测试与窗口重建用）。 */
  reset(): void {
    this.dispose();
    this.listen = 'idle';
    this.speak = 'idle';
    this.ready = false;
    this.versionMismatch = false;
    this.error = null;
    this.tier = null;
    this.lastSeq = 0;
    this.gate.reset();
  }
}

export const chains = new ChainsStore();
