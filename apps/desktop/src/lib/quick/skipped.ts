// 套场景时被跳过的键 → 出路按钮（B416）：reason 到落点路由与文案的映射（spec/ipc 快捷操作体系 §3.3、U6 补充）。
import type { MessageKey } from '$lib/i18n';
import type { Skipped } from './types';

export interface SkipExit {
  route: string;
  labelKey: MessageKey;
}

const EXITS: Record<Skipped['reason'], SkipExit | null> = {
  backend_missing: { route: 'settings/ai', labelKey: 'quick.skip.go_ai' },
  blocked_by_privacy: { route: 'settings/ai', labelKey: 'quick.skip.go_privacy' },
  lang_unsupported: { route: 'settings', labelKey: 'quick.skip.go_lang' },
  // 需要用户确认的项只说明、不给按钮（spec：needs_ack → 无按钮）。
  needs_ack: null,
};

/** 取第一项有出路的跳过原因；都没有出路（或没有跳过项）返回 null。 */
export function firstSkipExit(skipped: readonly Skipped[] | null | undefined): SkipExit | null {
  for (const s of skipped ?? []) {
    const e = EXITS[s.reason];
    if (e) return e;
  }
  return null;
}
