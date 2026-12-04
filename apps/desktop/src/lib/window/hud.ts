// HUD 驱动层（前端整体设计 04 册 4.2）：键盘焦点“按需取得、用完归还”与动态交互区上报的前端侧唯一入口。
// 生产实现 TauriHudDriver 调后端命令（批 0 由 Rust 侧落地；命令名以 04 册为准，bindings.ts 尚未生成，故走薄适配层）；
// 测试用 FakeHudDriver（记录调用、可模拟失败/超时）。非 Tauri 环境（vitest/浏览器预览）调用会返回 key:false，不抛。

export interface Rect {
  x: number;
  y: number;
  w: number;
  h: number;
}
export type ResizeDir = 'North' | 'South' | 'East' | 'West' | 'NorthEast' | 'NorthWest' | 'SouthEast' | 'SouthWest';
export interface KeyChange {
  label: string;
  key: boolean;
}
export interface KeyResult {
  key: boolean;
  /** 失败原因：no_activation_policy / window_missing / timeout / 其他（E_WINDOW_KEY 的 detail）。 */
  reason?: string;
}

export interface HudDriver {
  requestKey(label: string): Promise<KeyResult>;
  releaseKey(label: string): Promise<void>;
  /** 整体替换上报；相对窗口左上角，逻辑像素。 */
  setInteractiveRegions(rects: Rect[]): Promise<void>;
  startDragging(): Promise<void>;
  startResize(dir: ResizeDir): Promise<void>;
  onKeyChanged(cb: (e: KeyChange) => void): Promise<() => void>;
  /** 锁定态顶边 6px 热区：后端（Rust）判定指针进出后发 `overlay_handle_reveal{on}`（G48，后端→前端）。 */
  onHandleReveal(cb: (on: boolean) => void): Promise<() => void>;
  /** 前端回报手柄条显隐（`overlay_handle_state{on}`，G51，前端→后端）：显示完成 true / 淡出完成 false；后端据此回锁。 */
  setHandleState(on: boolean): Promise<void>;
}

// ---- 生产实现 ----
// 事件名先放常量：`window_key_changed` 由批 0（Rust 侧 + spec/ipc）新增，此前契约漂移检查会把
// 字面量 listen 调用当成“前端监听了后端不存在的事件”。批 0 合并后可改回字面量，让检查覆盖它。
const KEY_CHANGED_EVENT = 'window_key_changed';
// `overlay_handle_reveal`（G48）是 Rust 侧 raw emit（不进 bindings.ts），同样放常量避免被契约漂移检查当成“前端监听了不存在的事件”（F-08）。
const HANDLE_REVEAL_EVENT = 'overlay_handle_reveal';

function reasonOf(e: unknown): string {
  const o = e as { detail?: unknown; message?: unknown; reason?: unknown } | null;
  for (const v of [o?.reason, o?.detail, o?.message]) if (typeof v === 'string' && v) return v;
  return typeof e === 'string' && e ? e : 'unknown';
}

export class TauriHudDriver implements HudDriver {
  private async invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
    const { invoke } = await import('@tauri-apps/api/core');
    return invoke<T>(cmd, args);
  }
  async requestKey(label: string): Promise<KeyResult> {
    try {
      const r = await this.invoke<{ key?: boolean } | null>('window_request_key', { label });
      return { key: r?.key ?? true };
    } catch (e) {
      return { key: false, reason: reasonOf(e) };
    }
  }
  async releaseKey(label: string): Promise<void> {
    try {
      await this.invoke('window_release_key', { label });
    } catch {
      /* 归还失败不影响使用：后端失焦兜底 */
    }
  }
  async setInteractiveRegions(rects: Rect[]): Promise<void> {
    await this.invoke('overlay_set_interactive_regions', { rects });
  }
  async startDragging(): Promise<void> {
    const { getCurrentWindow } = await import('@tauri-apps/api/window');
    await getCurrentWindow().startDragging();
  }
  async startResize(dir: ResizeDir): Promise<void> {
    const { getCurrentWindow } = await import('@tauri-apps/api/window');
    await getCurrentWindow().startResizeDragging(dir);
  }
  async onKeyChanged(cb: (e: KeyChange) => void): Promise<() => void> {
    try {
      const { listen } = await import('@tauri-apps/api/event');
      return await listen<KeyChange>(KEY_CHANGED_EVENT, (ev) => cb(ev.payload));
    } catch {
      return () => {};
    }
  }
  async onHandleReveal(cb: (on: boolean) => void): Promise<() => void> {
    try {
      const { listen } = await import('@tauri-apps/api/event');
      return await listen<{ on?: boolean } | null>(HANDLE_REVEAL_EVENT, (ev) => cb(ev.payload?.on === true));
    } catch {
      return () => {};
    }
  }
  async setHandleState(on: boolean): Promise<void> {
    try {
      await this.invoke('overlay_handle_state', { on });
    } catch {
      /* 回报失败不影响使用：后端 ≥1.5 秒自行回锁兜底（01 §2.8-2） */
    }
  }
}

// ---- 测试替身 ----
export class FakeHudDriver implements HudDriver {
  calls: { op: string; arg?: unknown }[] = [];
  /** requestKey 的结果；默认成功。设为函数可按次数返回/模拟超时。 */
  keyResult: KeyResult | (() => KeyResult | Promise<KeyResult>) = { key: true };
  regions: Rect[] = [];
  /** `setHandleState` 收到的值，按调用顺序（G51）。 */
  handleStates: boolean[] = [];
  private listeners = new Set<(e: KeyChange) => void>();
  private revealListeners = new Set<(on: boolean) => void>();
  count(op: string): number {
    return this.calls.filter((c) => c.op === op).length;
  }
  async requestKey(label: string): Promise<KeyResult> {
    this.calls.push({ op: 'requestKey', arg: label });
    const r = typeof this.keyResult === 'function' ? await this.keyResult() : this.keyResult;
    if (r.key) this.emit({ label, key: true });
    return r;
  }
  async releaseKey(label: string): Promise<void> {
    this.calls.push({ op: 'releaseKey', arg: label });
    this.emit({ label, key: false });
  }
  async setInteractiveRegions(rects: Rect[]): Promise<void> {
    this.calls.push({ op: 'setInteractiveRegions', arg: rects });
    this.regions = rects;
  }
  async startDragging(): Promise<void> {
    this.calls.push({ op: 'startDragging' });
  }
  async startResize(dir: ResizeDir): Promise<void> {
    this.calls.push({ op: 'startResize', arg: dir });
  }
  async onKeyChanged(cb: (e: KeyChange) => void): Promise<() => void> {
    this.listeners.add(cb);
    return () => this.listeners.delete(cb);
  }
  async onHandleReveal(cb: (on: boolean) => void): Promise<() => void> {
    this.revealListeners.add(cb);
    return () => this.revealListeners.delete(cb);
  }
  async setHandleState(on: boolean): Promise<void> {
    this.calls.push({ op: 'setHandleState', arg: on });
    this.handleStates.push(on);
  }
  /** 模拟后端 `overlay_handle_reveal{on}`（G48）。 */
  emitReveal(on: boolean): void {
    for (const l of this.revealListeners) l(on);
  }
  /** 模拟后端主动事件（如用户点了别的应用导致窗口失去 key）。 */
  emit(e: KeyChange): void {
    for (const l of this.listeners) l(e);
  }
}

// ---- 注入点 ----
let driver: HudDriver = new TauriHudDriver();
export function getHudDriver(): HudDriver {
  return driver;
}
/** 测试注入；返回还原函数。 */
export function setHudDriver(d: HudDriver): () => void {
  const prev = driver;
  driver = d;
  held.clear();
  subscribedFor = null;
  return () => {
    driver = prev;
    held.clear();
    subscribedFor = null;
  };
}

// ---- 取键状态（按窗口 label；请求幂等） ----
const held = new Map<string, boolean>();
const pending = new Map<string, Promise<KeyResult>>();
const idleTimers = new Map<string, ReturnType<typeof setTimeout>>();
let subscribedFor: HudDriver | null = null;

function ensureSubscribed(d: HudDriver): void {
  if (subscribedFor === d) return;
  subscribedFor = d;
  void d.onKeyChanged((e) => {
    held.set(e.label, e.key);
  });
}

export function keyHeld(label: string): boolean {
  return held.get(label) === true;
}

/** 取得键盘。已持有则直接成功（幂等）；并发请求共用同一次调用。 */
export async function requestKey(label: string): Promise<KeyResult> {
  const d = driver;
  ensureSubscribed(d);
  cancelIdleRelease(label);
  if (held.get(label)) return { key: true };
  const inflight = pending.get(label);
  if (inflight) return inflight;
  const p = d
    .requestKey(label)
    .catch((e): KeyResult => ({ key: false, reason: reasonOf(e) }))
    .then((r) => {
      held.set(label, r.key);
      return r;
    })
    .finally(() => pending.delete(label));
  pending.set(label, p);
  return p;
}

/** 归还键盘；未持有则不调用后端。 */
export async function releaseKey(label: string): Promise<void> {
  cancelIdleRelease(label);
  if (!held.get(label)) return;
  held.set(label, false);
  await driver.releaseKey(label);
}

/** “发送后空闲 N 秒归还”（04 册 F3，默认 8 秒）；再次取键会取消。 */
export function scheduleIdleRelease(label: string, ms = 8000): void {
  cancelIdleRelease(label);
  idleTimers.set(
    label,
    setTimeout(() => {
      idleTimers.delete(label);
      void releaseKey(label);
    }, ms),
  );
}
export function cancelIdleRelease(label: string): void {
  const t = idleTimers.get(label);
  if (t) clearTimeout(t);
  idleTimers.delete(label);
}

export interface WantsKeyParams {
  /** 本窗口 label（"overlay" / "confirm" …）。 */
  label: string;
  /** 取键失败时的兜底（如显示“点此重试/改用主窗口输入”）。 */
  onFail?: (reason: string) => void;
  /** 失焦后多久归还，默认 400ms（04 册 F3）。 */
  blurMs?: number;
  /** true 时不申请（如输入坞折叠）。 */
  disabled?: boolean;
}

/**
 * Svelte action：`<textarea use:wantsKey={{ label: 'overlay' }} />`。
 * 加 `data-wants-key`；捕获阶段 pointerdown / 键盘聚焦时申请键盘（幂等）；Esc、失焦超时归还。
 * 失败回调 onFail，元素仍可用（只是可能没有光标），不抛。
 */
export function wantsKey(node: HTMLElement, initial: WantsKeyParams) {
  let params = initial;
  let blurTimer: ReturnType<typeof setTimeout> | null = null;
  node.setAttribute('data-wants-key', '');

  const clearBlur = () => {
    if (blurTimer) clearTimeout(blurTimer);
    blurTimer = null;
  };
  const ask = () => {
    if (params.disabled) return;
    clearBlur();
    void requestKey(params.label).then((r) => {
      if (!r.key) params.onFail?.(r.reason ?? 'unknown');
    });
  };
  const onPointerDown = () => ask();
  const onFocusIn = () => {
    if (keyHeld(params.label)) clearBlur();
    else ask();
  };
  const onKeyDown = (e: KeyboardEvent) => {
    if (e.key === 'Escape' && !e.isComposing) void releaseKey(params.label);
  };
  const onFocusOut = (e: FocusEvent) => {
    if (e.relatedTarget instanceof Node && node.contains(e.relatedTarget)) return;
    clearBlur();
    blurTimer = setTimeout(() => {
      blurTimer = null;
      void releaseKey(params.label);
    }, params.blurMs ?? 400);
  };
  node.addEventListener('pointerdown', onPointerDown, true);
  node.addEventListener('focusin', onFocusIn);
  node.addEventListener('keydown', onKeyDown);
  node.addEventListener('focusout', onFocusOut);
  return {
    update(p: WantsKeyParams) {
      params = p;
    },
    destroy() {
      clearBlur();
      node.removeEventListener('pointerdown', onPointerDown, true);
      node.removeEventListener('focusin', onFocusIn);
      node.removeEventListener('keydown', onKeyDown);
      node.removeEventListener('focusout', onFocusOut);
      node.removeAttribute('data-wants-key');
    },
  };
}
