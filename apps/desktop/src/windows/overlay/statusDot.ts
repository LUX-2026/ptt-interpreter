/** 状态灯：形状 + 文字 + 颜色三重编码（ux-principles §3/§7）；色盲下靠形状与文字区分。 */
import type { MessageKey } from '$lib/i18n';
import type { DotState } from './subtitle';

export interface DotView {
  /** 形状：互不相同（○ 空闲 / ● 旁听 / ◐ 处理中 / ▲ 出错），装饰用，含义由文字承担。 */
  glyph: string;
  labelKey: MessageKey;
}

export const DOT_VIEW: Record<DotState, DotView> = {
  idle: { glyph: '○', labelKey: 'overlay.dot.idle' },
  listening: { glyph: '●', labelKey: 'overlay.dot.listening' },
  busy: { glyph: '◐', labelKey: 'overlay.dot.busy' },
  error: { glyph: '▲', labelKey: 'overlay.dot.error' },
};

/** 状态变化到界面反映的预算（毫秒，ux-principles §7）。 */
export const STATUS_REFLECT_BUDGET_MS = 300;
