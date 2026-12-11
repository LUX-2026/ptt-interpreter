// 字幕窗顶栏的只读状态位（docs/design/DESIGN.md §2.0，GD-3 / UX-7）。
// 只消费既有事实（运行总闸、在听、记录中、翻译健康、受限），不复制第二份状态机、不自己数失败句数。
// 同屏最多两项，优先级：能不能用 > 在不在记 > 在不在听；「在不在听」是唯一常驻位。
import { t } from '$lib/i18n';

export type TopSlotKind = 'unusable' | 'mic_only' | 'record' | 'listen';

export interface TopSlot {
  kind: TopSlotKind;
  /** 只读文案；`listen` 只可能是「在听 / 没在听」。 */
  text: string;
}

/** 状态点的语义档（A · Console）：在听 / 中性 / 警告 / 危险；只用于图形，不用于文字。
 *  「在听」用中性 ink 点（R15）：`accent-listen` 青绿只属于译文与焦点环，不作状态色。 */
export type TopStatusTone = 'on' | 'mute' | 'warn' | 'bad';

export interface TopStatusInput {
  /** 运行总闸（tray.run_enabled）：关掉时没有消费者在跑，按「没在听」呈现。 */
  runEnabled: boolean;
  /** 旁听已在跑（tray.listen = on/paused）。 */
  listenOn: boolean;
  /** 记录中（tray.record_on）。 */
  recordOn: boolean;
  /** `listen_health.translate_broken`（旁听侧连续 2 句最终翻译失败）。 */
  translateBroken: boolean;
  /** 明确不能用：能力受限（权限/设备）。 */
  restricted: boolean;
  /** #153：系统腿没在收、房间麦兜底（「只收麦克风」）；与 `restricted` 互斥。 */
  micOnly?: boolean;
}

/** 状态点的颜色只映射 `deriveTopStatus` 同一份事实，优先级也一致（受限 > 翻译健康 > 只收麦克风 > 在听）。 */
export function topStatusTone(i: TopStatusInput): TopStatusTone {
  if (i.runEnabled && i.restricted) return 'bad';
  if (i.runEnabled && i.translateBroken) return 'warn';
  if (!i.runEnabled) return 'mute';
  if (i.micOnly) return 'warn';
  return i.listenOn && !i.restricted ? 'on' : 'mute';
}

/** 宽态下「在听」状态文字被挤扁（自然宽 > 可见宽）：按字幕窗 §4 / 验收 8，应收起四开关而不是截断状态。 */
export function topbarStatusSqueezed(statusClientWidth: number, statusScrollWidth: number): boolean {
  return statusScrollWidth > statusClientWidth + 1;
}

/**
 * 窄态下把「⋯」换回四开关后是否仍放得下（字幕窗 §4：不挤压「在听」「方案标识」与「收起」）。
 * 替换不改变子项数量、间距抵消，只需比较四开关比「⋯」多出的宽度与当前弹性空白（spacer）。
 * `guardPx` 留一点余量，避免恰在边界时来回切换。
 */
export function switchesFitWhenWide(input: {
  overflowButtonWidth: number;
  switchesWidth: number;
  spacerWidth: number;
  guardPx?: number;
}): boolean {
  const guard = input.guardPx ?? 6;
  return input.switchesWidth - input.overflowButtonWidth <= input.spacerWidth - guard;
}

export function deriveTopStatus(i: TopStatusInput): TopSlot[] {
  // L2-09：受限时不能同时说「在听」——能力受限会停采集，常驻位必须是「没在听」。
  const listenOn = i.runEnabled && i.listenOn && !i.restricted;
  const listen: TopSlot = { kind: 'listen', text: listenOn ? t('overlay.status.listening') : t('overlay.status.not_listening') };
  if (!i.runEnabled) return [listen];

  // 受限是更根本的「不能用」，优先于翻译健康；`micOnly` 只在不受限时出现（互斥）。
  // 同屏仍最多两项（UX-7），顺序：restricted > translateBroken > micOnly > record。
  const extra: TopSlot | null = i.restricted
    ? { kind: 'unusable', text: t('overlay.status.restricted') }
    : i.translateBroken
      ? { kind: 'unusable', text: t('overlay.status.translate_broken') }
      : i.micOnly
        ? { kind: 'mic_only', text: t('overlay.status.mic_only') }
        : i.recordOn
          ? { kind: 'record', text: t('hud.rec') }
          : null;
  return extra ? [extra, listen] : [listen];
}
