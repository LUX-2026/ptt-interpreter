// 隐私/诊断面板的纯函数（可单测，不依赖 Svelte）。
import { t, tOr, tf, type MessageKey } from '$lib/i18n';
import { IpcError, isNotReady } from '$lib/ipc';
import { CONFIRM_WORD, IRREVERSIBLE, type DataFlowReport, type Destination, type EraseItem, type RealtimeLeg, type SelfCheckId } from './types';

/** 面板顶部“发往哪里”的一句话。 */
export function summaryText(report: DataFlowReport): string {
  if (report.summary === 'all_on_device') return t('privacy.summary.all_on_device');
  if (report.summary === 'unknown') return t('privacy.summary.unknown');
  if (report.summary === 'audio_and_text_to_cloud') {
    return tf('privacy.summary.audio_and_text_to_cloud', { hosts: report.cloud_hosts.join('、') });
  }
  return tf('privacy.summary.text_to_cloud', { hosts: report.cloud_hosts.join('、') });
}

/** 面板顶部“会议音频是否出本机”的一句话：按实时同传开关与授权真实反映，不写死；
 *  报告未到（读取中）或读取失败时不作肯定承诺，分别显示中性占位。 */
export function audioStatusText(report: DataFlowReport | null, failed = false): string {
  if (!report) return failed ? t('privacy.audio_unread') : t('privacy.audio_loading');
  const rt = report.realtime;
  const legs = rt ? [rt.listen, rt.speak] : [];
  if (report.audio_leaves_device) {
    const hosts = [...new Set(legs.filter((l) => l.active && l.host).map((l) => l.host as string))];
    return tf('privacy.audio_leaves', { hosts: (hosts.length > 0 ? hosts : report.cloud_hosts).join('、') });
  }
  if (legs.some((l) => l.scheme === 'cloud' && !l.consent)) {
    return t('privacy.audio_pending_consent');
  }
  return t('privacy.audio_stays');
}

/** 单方向实时同传去向行。 */
export function realtimeLegText(leg: RealtimeLeg): string {
  if (leg.scheme !== 'cloud') return t('privacy.realtime.local');
  const host = leg.host ?? t('privacy.flow.preset_addr');
  return tf(leg.active ? 'privacy.realtime.active' : 'privacy.realtime.pending', { host });
}

/** 目的地显示名：服务商白话名 +（地址）；本机显示“这台电脑”。 */
export function destinationLabel(d: Destination): string {
  const kind = tOr(`privacy.kind.${d.kind}`, 'privacy.kind.other');
  if (d.locality === 'local' && !d.remote_local_warning) return `${kind} · ${t('privacy.flow.on_device')}`;
  return `${kind} · ${d.host ?? t('privacy.flow.preset_addr')}`;
}

/** 是否可点“清除所选”：至少勾选一项；含不可恢复项时确认词必须一致。 */
export function canErase(selected: Iterable<EraseItem>, confirmText: string): boolean {
  const items = [...selected];
  if (items.length === 0) return false;
  const needs = items.some((i) => IRREVERSIBLE.includes(i));
  return !needs || confirmText.trim() === CONFIRM_WORD;
}

/** 把任何错误变成“一句白话”：后端未实现→“还没准备好”；含错误码或技术细节→通用句。永不返回含 `E_` 的文字。 */
export function friendlyMessage(e: unknown): string {
  if (isNotReady(e)) return t('common.not_ready');
  // 命令失败经 `unwrap` 变成 IpcError（文案在 dto.user_message）；其余对象直接带 user_message。
  const src = e instanceof IpcError ? e.dto : e;
  const raw = src && typeof src === 'object' && 'user_message' in src ? String((src as { user_message: unknown }).user_message) : '';
  if (raw && !/E_[A-Z0-9_]+/.test(raw) && raw.length <= 120) return raw;
  return t('privacy.error.generic');
}

/** 自检项“下一步”动作（S3）：每个不正常的行尾给一个能直接办的按钮，不让用户去猜该去哪。 */
export type DiagNext =
  | { kind: 'perm'; perm: 'microphone' | 'system_audio' }
  | { kind: 'vmic' }
  | { kind: 'sub'; sub: 'hotkeys' | 'ai' | 'models' };

/** 体检结论 id → 一键动作（没有对应动作 = null，只显示文字建议）。 */
export function findingAction(id: string): { action: DiagNext; labelKey: MessageKey } | null {
  switch (id) {
    case 'mic_perm':
    case 'selftest:mic':
      return diagNext('mic');
    case 'system_audio_perm':
    case 'selftest:listen':
      return diagNext('listen');
    case 'virtual_mic':
    case 'vmic_write':
    case 'selftest:out':
      return diagNext('virtual_mic');
    case 'ai':
    case 'translate_probe':
      return diagNext('ai');
    case 'models':
      return diagNext('models');
    case 'hotkeys':
      return diagNext('hotkeys');
    default:
      return null;
  }
}

export function diagNext(id: SelfCheckId): { action: DiagNext; labelKey: MessageKey } {
  switch (id) {
    case 'virtual_mic':
      return { action: { kind: 'vmic' }, labelKey: 'diag.next.vmic' };
    case 'listen':
      return { action: { kind: 'perm', perm: 'system_audio' }, labelKey: 'diag.next.perm' };
    case 'mic':
      return { action: { kind: 'perm', perm: 'microphone' }, labelKey: 'diag.next.perm' };
    case 'hotkeys':
      return { action: { kind: 'sub', sub: 'hotkeys' }, labelKey: 'diag.next.hotkeys' };
    case 'ai':
      return { action: { kind: 'sub', sub: 'ai' }, labelKey: 'diag.next.ai' };
    case 'models':
      return { action: { kind: 'sub', sub: 'models' }, labelKey: 'diag.next.models' };
  }
}
