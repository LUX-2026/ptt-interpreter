// 状态胶囊的带时钟派生层（07 §A0「谁负责去抖/超时」）：对 `derivePill` 的结果做稳定化后输出。
//  ① 红行（tone=bad：没收到声音/无法送出）**进入**需持续 ≥1 秒才显示，离开即时；红行之间互换即时。
//  ② `waking`：`wake()` 后 ≤10 秒内为 true，到点自动回落（旁听恢复可提前 `clearWake()`）。
//  ③ `announce`（读屏文案）节流：两次变更间隔 ≥1.5 秒，期间只保留最新一条。
//  不闩锁 `voicedRecent`：后端已判（静默满 2 秒即 false），原样透传、立刻回待命。
//  ④ 初始化约定（接线批直接用）：创建时**不传 `initial`** → 首次 `set()` 之前输出保守态 `standby`（灰虚线，绝不是红行/正送出），
//     首批输入若是红行同样走 ①的 1 秒去抖，因此启动瞬间（麦克风事件还没到）不会闪红。传了非空 `initial` 视为已知输入，直接按它显示。
// 时钟注入（单测用 fake clock）；默认走真实 setTimeout/Date.now。无 Svelte 运行时依赖，遵守 svelte store 契约（可用 `$store`）。
import { derivePill, type PillInputs, type PillState } from './pill';

export interface PillClock {
  now(): number;
  setTimeout(fn: () => void, ms: number): unknown;
  clearTimeout(handle: unknown): void;
}

export const realClock: PillClock = {
  now: () => Date.now(),
  setTimeout: (fn, ms) => setTimeout(fn, ms),
  clearTimeout: (h) => clearTimeout(h as ReturnType<typeof setTimeout>),
};

export const RED_ENTER_MS = 1000;
export const WAKE_MS = 10000;
export const ANNOUNCE_GAP_MS = 1500;

export type PillPatch = Partial<Omit<PillInputs, 'waking'>>;

export interface PillStore {
  set(patch: PillPatch): void;
  /** 收到 power_event{wake}：开始 ≤10 秒的“正在恢复”窗口。 */
  wake(): void;
  /** 旁听已恢复：提前结束 waking。 */
  clearWake(): void;
  readonly state: PillState;
  /** 读屏用文案（节流后）。 */
  readonly announce: string;
  subscribe(run: (s: PillState) => void): () => void;
  /** 清定时器（组件卸载）。 */
  dispose(): void;
}

export function createPillStore({ clock = realClock, initial = {} }: { clock?: PillClock; initial?: PillPatch } = {}): PillStore {
  let inputs: Partial<PillInputs> = { ...initial };
  let waking = false;
  let wakeTimer: unknown = null;
  let redTimer: unknown = null;
  let announceTimer: unknown = null;
  let lastAnnounceAt = Number.NEGATIVE_INFINITY;
  // 无 initial：首次 set 前给保守态（standby），不用缺省输入推出的红行
  let shown: PillState = Object.keys(inputs).length > 0 ? derivePill({ ...inputs, waking }) : derivePill({ micReady: true });
  let announce = shown.text;
  const subs = new Set<(s: PillState) => void>();

  const emit = () => subs.forEach((f) => f(shown));
  const cancel = (h: unknown) => {
    if (h !== null) clock.clearTimeout(h);
  };

  function queueAnnounce(text: string) {
    cancel(announceTimer);
    announceTimer = null;
    const wait = lastAnnounceAt + ANNOUNCE_GAP_MS - clock.now();
    if (wait <= 0) {
      announce = text;
      lastAnnounceAt = clock.now();
      return;
    }
    announceTimer = clock.setTimeout(() => {
      announceTimer = null;
      announce = text;
      lastAnnounceAt = clock.now();
      emit();
    }, wait);
  }

  function show(next: PillState) {
    const textChanged = next.text !== shown.text;
    shown = next;
    if (textChanged) queueAnnounce(next.text);
    emit();
  }

  function recompute() {
    const raw = derivePill({ ...inputs, waking });
    if (raw.tone !== 'bad') {
      cancel(redTimer);
      redTimer = null;
      show(raw);
      return;
    }
    if (shown.tone === 'bad') {
      // 红行之间互换：已在红，立即跟随
      cancel(redTimer);
      redTimer = null;
      show(raw);
      return;
    }
    // 进入红行：持续 ≥1 秒才显示；等待期间保持上一个显示（已在等则不重置计时，到点取当时的最新输入）
    if (redTimer === null) {
      redTimer = clock.setTimeout(() => {
        redTimer = null;
        const now = derivePill({ ...inputs, waking });
        if (now.tone === 'bad') show(now);
      }, RED_ENTER_MS);
    }
  }

  return {
    set(patch) {
      inputs = { ...inputs, ...patch };
      recompute();
    },
    wake() {
      waking = true;
      cancel(wakeTimer);
      wakeTimer = clock.setTimeout(() => {
        wakeTimer = null;
        waking = false;
        recompute();
      }, WAKE_MS);
      recompute();
    },
    clearWake() {
      cancel(wakeTimer);
      wakeTimer = null;
      waking = false;
      recompute();
    },
    get state() {
      return shown;
    },
    get announce() {
      return announce;
    },
    subscribe(run) {
      subs.add(run);
      run(shown);
      return () => subs.delete(run);
    },
    dispose() {
      cancel(wakeTimer);
      cancel(redTimer);
      cancel(announceTimer);
      wakeTimer = redTimer = announceTimer = null;
      subs.clear();
    },
  };
}
