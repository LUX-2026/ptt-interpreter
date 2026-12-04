// 票 16：热重建失败且旧腿续用时的可见事实。
// 只从 `link_state` 派生：失败码挂在仍服务的旧腿（connecting/live/reconnecting）上；
// 旧腿自己降级/停止时不显示这条（那由既有降级提示承接），避免两条话打架。
import type { LinkStateData } from '$lib/bindings';
import { events } from '$lib/bindings';
import { t, tf, type MessageKey } from '$lib/i18n';
import { GenGate, gateChain, tauriGenGateApi, type GenGateApi } from './gen-gate';
import type { Direction } from './scheme';

/** 旧腿仍在服务的相位：新配置没建成，但旁听 / 发言仍走旧链路。 */
const SERVING_PHASES = new Set(['connecting', 'live', 'reconnecting']);

/** 这条 `link_state` 是否表示「新配置没建成，仍用旧链路」；返回 `E_LINK_*` 代号。 */
export function staleRebuildCode(
  state: Pick<LinkStateData, 'scheme' | 'phase' | 'error'> | null | undefined,
): string | null {
  if (!state || state.scheme !== 'cloud' || !state.error) return null;
  if (!SERVING_PHASES.has(state.phase)) return null;
  return state.error;
}

const REASON: Record<string, MessageKey> = {
  E_LINK_AUTH: 'overlay.clouddegrade.reason.auth',
  E_LINK_UNCONFIGURED: 'overlay.clouddegrade.reason.unconfigured',
  E_LINK_OFFLINE: 'overlay.clouddegrade.reason.offline',
  E_LINK_RATE: 'overlay.clouddegrade.reason.rate',
  E_LINK_DROP: 'overlay.clouddegrade.reason.drop',
  E_LINK_AUDIO: 'overlay.clouddegrade.reason.audio',
};

/** 逐字：「新配置没建成，仍用旧链路：{白话原因}」；不出现错误码 / 技术词。 */
export function staleRebuildText(code: string): string {
  const key = REASON[code] ?? 'overlay.clouddegrade.reason.default';
  return tf('scheme.rebuild.stale', { reason: t(key) });
}

export interface LinkStateApi {
  onLinkState(cb: (d: LinkStateData, gen: number) => void): Promise<() => void>;
}

export const tauriLinkStateApi: LinkStateApi = {
  onLinkState: (cb) => events.linkState.listen((e) => cb(e.payload.data, e.payload.gen)),
};

/** 首页 / 设置页共用的窗口级状态：只收 `link_state`，按方向存失败码；恢复事件自然清空。 */
export class LinkRebuildWatch {
  listen = $state<string | null>(null);
  speak = $state<string | null>(null);
  private gate = new GenGate();
  private unlisten: (() => void) | null = null;
  private token = 0;

  /** 仍用旧链路的方向（旁听优先）；双方向同时失败时两条都要展示（复核 P2）。 */
  get entries(): { direction: Direction; code: string }[] {
    const out: { direction: Direction; code: string }[] = [];
    if (this.listen) out.push({ direction: 'listen', code: this.listen });
    if (this.speak) out.push({ direction: 'speak', code: this.speak });
    return out;
  }

  /** 任方向仍用旧链路时的第一条（旁听优先）；null = 不显示。 */
  get any(): { direction: Direction; code: string } | null {
    return this.entries[0] ?? null;
  }

  /** `gen` 低于快照基线 = 晚打开窗口的旧代际迟到事件，直接丢弃。 */
  apply(state: LinkStateData, gen = 0): void {
    if (!this.gate.accept(gateChain(state.direction), gen)) return;
    const code = staleRebuildCode(state);
    if (state.direction === 'listen') this.listen = code;
    else if (state.direction === 'speak') this.speak = code;
  }

  async attach(
    api: LinkStateApi = tauriLinkStateApi,
    gateApi: GenGateApi = tauriGenGateApi,
  ): Promise<void> {
    this.dispose();
    const token = ++this.token;
    // 先订阅、后取基线：基线到达前的事件先缓冲，避免旧代际事件先按 0 生效。
    let buffer: Array<{ state: LinkStateData; gen: number }> | null = [];
    const off = await api.onLinkState((state, gen) => {
      if (buffer) buffer.push({ state, gen });
      else if (token === this.token) this.apply(state, gen);
    });
    if (token !== this.token) {
      off();
      return;
    }
    this.unlisten = off;
    let base: Partial<Record<'listen' | 'speak', number>> = {};
    try {
      base = await gateApi.baseGen();
    } catch {
      // 快照读不到：基线保持 0，只靠事件 gen 单调推进（不丢可见状态）。
    }
    if (token !== this.token) return;
    this.gate.seed(base);
    const pending = buffer;
    buffer = null;
    pending.forEach(({ state, gen }) => this.apply(state, gen));
  }

  dispose(): void {
    this.token++;
    this.unlisten?.();
    this.unlisten = null;
    this.gate.reset();
  }

  reset(): void {
    this.dispose();
    this.listen = null;
    this.speak = null;
  }
}

export const linkRebuild = new LinkRebuildWatch();
