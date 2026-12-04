// 链路事件的代际门（spec/ipc/19 §通用：事件信封带 `gen`）。
// 窗口晚打开 / 重开时，订阅与取快照之间可能收到旧代际的迟到 `link_state` / `degraded`；
// 统一以 `getSnapshot().gen` 为基线丢弃 `gen` 更小的事件（与 `chains.svelte.ts` 同一口径）。
// 热切换**不** bump gen（旧腿收尾事件必须到达同一消费者），只有链路重开才变化。
import { commands } from '$lib/bindings';

export type GateChain = 'listen' | 'speak';

export interface GenGateApi {
  /** 当前进程的每链代际基线；读不到按 0（与字幕 feed 的兜底一致）。 */
  baseGen(): Promise<Record<GateChain, number>>;
}

export const tauriGenGateApi: GenGateApi = {
  baseGen: async () => {
    const r = await commands.getSnapshot();
    if (r.status !== 'ok') return { listen: 0, speak: 0 };
    return { listen: r.data.gen.listen, speak: r.data.gen.speak };
  },
};

const CHAINS: readonly GateChain[] = ['listen', 'speak'];

/** 每链最低接受代际。`seed` 只升不降；`accept` 放行并推进，低于基线的迟到事件返回 false。 */
export class GenGate {
  private gens: Record<GateChain, number> = { listen: 0, speak: 0 };

  seed(base: Partial<Record<GateChain, number>> | null | undefined): void {
    if (!base) return;
    for (const chain of CHAINS) {
      const gen = base[chain];
      if (typeof gen === 'number' && Number.isFinite(gen) && gen > this.gens[chain]) {
        this.gens[chain] = gen;
      }
    }
  }

  accept(chain: GateChain, gen: number | null | undefined): boolean {
    const g = typeof gen === 'number' && Number.isFinite(gen) ? gen : 0;
    if (g < this.gens[chain]) return false;
    this.gens[chain] = g;
    return true;
  }

  reset(): void {
    this.gens = { listen: 0, speak: 0 };
  }
}

/** 事件自带的 `direction` 只有两个合法值；未知按旁听（与既有链路事件出口一致）。 */
export function gateChain(direction: string): GateChain {
  return direction === 'speak' ? 'speak' : 'listen';
}
