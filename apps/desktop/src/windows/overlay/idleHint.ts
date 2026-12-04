// 字幕窗空态引导（docs/design/DESIGN.md「首次打开」；文案以现有组件与测试为准）：
// 仅当翻译字幕关闭且无历史时出现，两行：怎么看对方、怎么说话；不出现空白窗。
import { t, tf } from '$lib/i18n';

export interface IdleHint {
  main: string;
  sub: string;
}

/** 按住说话键位（`hotkeys.hold` 的显示串）；未知时用契约默认 ⌃⌥↩。
 *  发送键位（`hotkeys.confirm_send`）有值时第二句同时教快捷键；缺失时只说点『发送』，不编造默认键位。 */
export function idleHint(holdKey: string | undefined, sendKey?: string | null): IdleHint {
  const hold = holdKey ?? '⌃⌥↩';
  return {
    main: t('overlay.empty.guide_listen'),
    sub: sendKey
      ? tf('overlay.empty.guide_speak_send', { hold, send: sendKey })
      : tf('overlay.empty.guide_speak', { hold }),
  };
}
