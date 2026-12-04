// 退出四路同义（P-03 / P-04，票 27）：⌘Q、应用菜单、Dock 菜单、面板「退出」共用后端 quit::decide，
// 确认块只有一份（主窗口）。判定的唯一真源在后端；这里只承接判定结果与保存握手。
import { listen } from '@tauri-apps/api/event';
import {
  commands,
  type AppErrorDto,
  type QuitDecisionDto,
  type QuitSaveResultDto,
} from '$lib/bindings';
import type { MessageKey } from '$lib/i18n';
import { unwrap } from '$lib/ipc';

/** 后端广播的退出确认事件（与 lib.rs QUIT_CONFIRM_EVENT 同名）。 */
export const QUIT_CONFIRM_EVENT = 'quit_confirm';

/** 退出相关 IPC（测试可替换）。 */
export interface QuitApi {
  request(): Promise<QuitDecisionDto>;
  save(opId: number): Promise<QuitSaveResultDto>;
  now(): Promise<void>;
  subtitleHasContent(): Promise<boolean>;
}

export const tauriQuitApi: QuitApi = {
  request: async () => unwrap(await commands.quitRequest()),
  save: async (opId) => unwrap(await commands.quitSave(opId)),
  now: async () => {
    unwrap(await commands.quitNow());
  },
  subtitleHasContent: async () => unwrap(await commands.unsavedSubtitleHasContent()),
};

export type QuitPhase = 'idle' | 'confirm' | 'saving' | 'failed';

let opSeq = 0;

/** 确认问题按「最严重的一条事实」取；记录与一直说同时在时只问合并的一句（L3-08）。 */
export function quitQuestionKey(reasons: string[]): MessageKey {
  const record = reasons.includes('record');
  const speakAuto = reasons.includes('speak_auto');
  if (record && speakAuto) return 'quit.question.record_auto';
  if (record) return 'quit.question.record';
  if (speakAuto) return 'quit.question.auto';
  if (reasons.includes('speak_hold')) return 'quit.question.hold';
  return 'quit.question.other';
}

/** 数据去向（哪些进行中的东西会失去）：记录写保存到此刻，一直说 / 按住说话写当前句不保留。 */
export function quitDestinationKeys(reasons: string[]): MessageKey[] {
  const out: MessageKey[] = [];
  if (reasons.includes('record')) out.push('quit.dest.record');
  if (reasons.includes('speak_auto') || reasons.includes('speak_hold')) {
    out.push('quit.dest.speak');
  }
  return out;
}

export class QuitFlow {
  decision = $state<QuitDecisionDto | null>(null);
  phase = $state<QuitPhase>('idle');
  error = $state<AppErrorDto | null>(null);
  /** 在途状态：保存 / 重试期间忽略重复点击（P-04 二次点击）。 */
  busy = $state(false);
  private opId = 0;

  constructor(private readonly api: QuitApi = tauriQuitApi) {}

  get open(): boolean {
    return this.phase !== 'idle';
  }

  /** 收到后端判定（命令返回或 `quit_confirm` 事件）。 */
  show(d: QuitDecisionDto): void {
    this.decision = d;
    this.error = null;
    this.phase = 'confirm';
  }

  /** 任一退出入口：空闲直接退；有事由后端打开主窗口并广播 `quit_confirm`（本窗口也会收到）。 */
  async request(): Promise<void> {
    const d = await this.api.request();
    if (d.action === 'quit') {
      await this.api.now();
      return;
    }
    this.show(d);
  }

  /** 主窗口订阅 `quit_confirm`：四路入口最终都落到这一份确认块。 */
  attach(): Promise<() => void> {
    return listen<QuitDecisionDto>(QUIT_CONFIRM_EVENT, (e) => this.show(e.payload));
  }

  /** 确认「退出」：走保存握手，成功才结束应用；失败就地进失败态，不退出。 */
  async confirm(): Promise<void> {
    if (this.busy) return;
    this.opId = ++opSeq;
    await this.save();
  }

  /** 失败态「重试」：沿用同一个 `op_id`（后端幂等，对同一场再收尾一次）。 */
  async retry(): Promise<void> {
    if (this.busy || this.opId === 0) return;
    await this.save();
  }

  /** 失败态「仍要退出」：用户明确放弃未保存内容。 */
  async forceQuit(): Promise<void> {
    await this.api.now();
  }

  /** 「先留着」/ Esc / 点确认块外：取消退出，不改任何开关。 */
  cancel(): void {
    this.phase = 'idle';
    this.decision = null;
    this.error = null;
  }

  private async save(): Promise<void> {
    this.busy = true;
    this.phase = 'saving';
    this.error = null;
    try {
      const r = await this.api.save(this.opId);
      if (r.state === 'done') {
        await this.api.now();
        return;
      }
      this.error = r.error;
      this.phase = 'failed';
    } finally {
      this.busy = false;
    }
  }
}

/** 关运行前的字幕告知（WB-1）：本次运行字幕有内容且记录关着 → 需要确认。 */
export async function needsRunOffNotice(
  api: Pick<QuitApi, 'subtitleHasContent'> = tauriQuitApi,
  recording: boolean,
): Promise<boolean> {
  if (recording) return false;
  return api.subtitleHasContent();
}
