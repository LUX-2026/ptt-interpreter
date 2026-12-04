// 同网络看字幕（ADR-0022；票 07 契约，票 09 界面）：唯一真值在后端 `lan_captions_status` / `lan_captions_state`。
// 主窗口设置·更多与快捷面板出口组共用本类（同一开关、同一份状态），组件只渲染、不另存本地开态。
import { commands, events, type LanCaptionsStateData } from '$lib/bindings';
import type { MessageKey } from '$lib/i18n';
import { unwrap } from '$lib/ipc';

export interface LanCaptionsApi {
  status(): Promise<LanCaptionsStateData>;
  set(enabled: boolean): Promise<LanCaptionsStateData>;
  subscribe(cb: (s: LanCaptionsStateData) => void): Promise<() => void>;
  copy(text: string): Promise<void>;
}

export const tauriLanCaptionsApi: LanCaptionsApi = {
  status: async () => unwrap(await commands.lanCaptionsStatus()),
  set: async (enabled) => unwrap(await commands.lanCaptionsSet(enabled)),
  subscribe: (cb) =>
    events.lanCaptionsState.listen((e) => {
      cb(e.payload.data);
    }),
  copy: async (text) => navigator.clipboard.writeText(text),
};

/** 后端固定原因码 → 界面逐字文案（同网络看字幕表，逐字以组件与测试为准）。未知码按「其它」处理。 */
export const LAN_REASON_KEYS: Record<string, MessageKey> = {
  port_in_use: 'lan.reason.port_in_use',
  no_lan_address: 'lan.reason.no_lan_address',
  bind_denied: 'lan.reason.bind_denied',
  bind_failed: 'lan.reason.bind_failed',
  token_failed: 'lan.reason.token_failed',
};

export function lanReasonKey(reason: string | null | undefined): MessageKey {
  return LAN_REASON_KEYS[reason ?? ''] ?? 'lan.reason.other';
}

export type LanCaptionsKind = 'off' | 'on' | 'failed';
export type CopyState = 'idle' | 'ok' | 'fail';

export class LanCaptionsFlow {
  state = $state<LanCaptionsKind>('off');
  address = $state<string | null>(null);
  reason = $state<string | null>(null);
  /** 写入/启动期间置灰，防重复点。 */
  busy = $state(false);
  copied = $state<CopyState>('idle');
  private unsubscribe: (() => void) | undefined;
  private copyTimer: ReturnType<typeof setTimeout> | undefined;

  constructor(private readonly api: LanCaptionsApi = tauriLanCaptionsApi) {}

  get on(): boolean {
    return this.state === 'on';
  }

  get failed(): boolean {
    return this.state === 'failed';
  }

  /** 状态事件与命令返回同形：都走这里落到同一份界面状态。 */
  apply(d: LanCaptionsStateData): void {
    this.state = d.state === 'on' ? 'on' : d.state === 'failed' ? 'failed' : 'off';
    this.address = d.address;
    this.reason = d.error?.reason ?? null;
  }

  /** 页面打开时取初值，之后再跟 `lan_captions_state`；取不到保持 off（不误报已开）。 */
  async init(): Promise<void> {
    try {
      this.apply(await this.api.status());
    } catch {
      /* 命令不可用时保持默认关 */
    }
    try {
      this.unsubscribe = await this.api.subscribe((d) => this.apply(d));
    } catch {
      /* 事件订阅失败：仍可用开关本身的状态返回校正 */
    }
  }

  dispose(): void {
    this.unsubscribe?.();
    this.unsubscribe = undefined;
    if (this.copyTimer !== undefined) {
      clearTimeout(this.copyTimer);
      this.copyTimer = undefined;
    }
  }

  /** 开关：on → 关；off / failed → 开（failed 时即重试）。 */
  async toggle(): Promise<void> {
    await this.setEnabled(!this.on);
  }

  async setEnabled(enabled: boolean): Promise<void> {
    if (this.busy) return;
    this.busy = true;
    this.copied = 'idle';
    try {
      this.apply(await this.api.set(enabled));
    } catch {
      /* 命令失败：保留旧状态；下一次状态事件或重新打开窗口会校正 */
    } finally {
      this.busy = false;
    }
  }

  /** 打不开态的「重试」：沿用同一开关（enabled=true），不新增第二套开关。 */
  async retry(): Promise<void> {
    await this.setEnabled(true);
  }

  /** 复制完整访问链接；成功后按钮短暂显示「已复制 ✓」（2 秒），失败就地写手动复制说明。 */
  async copy(): Promise<void> {
    if (!this.address) return;
    try {
      await this.api.copy(this.address);
      this.copied = 'ok';
    } catch {
      this.copied = 'fail';
    }
    if (this.copyTimer !== undefined) clearTimeout(this.copyTimer);
    this.copyTimer = setTimeout(() => {
      this.copied = 'idle';
    }, 2000);
  }
}
