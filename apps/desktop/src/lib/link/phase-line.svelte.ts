// 链路阶段行的窗口级状态（票 76）：字幕窗与面板各持一个实例，读同一组事件事实。
import {
  PHASE_LINE_DELAY_MS,
  nextReconnectCount,
  phaseLineOf,
  type PhaseLike,
} from './phase-line';

export type PhaseDirection = 'listen' | 'speak';

interface ChainPhase {
  phase: PhaseLike;
  reconnects: number;
}

export class LinkPhaseLine {
  private chains: Record<PhaseDirection, ChainPhase> = {
    listen: { phase: 'idle', reconnects: 0 },
    speak: { phase: 'idle', reconnects: 0 },
  };
  private micReady = true;
  private timer: ReturnType<typeof setTimeout> | null = null;
  private candidate = $state<string | null>(null);
  private visible = $state(false);

  /** 当前应显示的只读事实；null = 不显示。 */
  get text(): string | null {
    return this.visible ? this.candidate : null;
  }

  onLinkState(direction: PhaseDirection, phase: string): void {
    const chain = this.chains[direction];
    const next = phase as PhaseLike;
    chain.reconnects = nextReconnectCount(chain.phase, next, chain.reconnects);
    chain.phase = next;
    this.refresh();
  }

  onMicReady(ready: boolean): void {
    if (this.micReady === ready) return;
    this.micReady = ready;
    this.refresh();
  }

  dispose(): void {
    if (this.timer !== null) {
      clearTimeout(this.timer);
      this.timer = null;
    }
  }

  private refresh(): void {
    const next = phaseLineOf({
      listen: this.chains.listen.phase,
      speak: this.chains.speak.phase,
      listenReconnects: this.chains.listen.reconnects,
      speakReconnects: this.chains.speak.reconnects,
      micReady: this.micReady,
    });
    if (next === this.candidate) return;
    this.candidate = next;
    this.visible = false;
    if (this.timer !== null) {
      clearTimeout(this.timer);
      this.timer = null;
    }
    if (next !== null) {
      this.timer = setTimeout(() => {
        this.timer = null;
        // 期间事实已经变化（candidate 被换掉）就不再显示旧句。
        if (phaseLineOf(this.facts()) === next) this.visible = true;
      }, PHASE_LINE_DELAY_MS);
    }
  }

  private facts() {
    return {
      listen: this.chains.listen.phase,
      speak: this.chains.speak.phase,
      listenReconnects: this.chains.listen.reconnects,
      speakReconnects: this.chains.speak.reconnects,
      micReady: this.micReady,
    };
  }
}
