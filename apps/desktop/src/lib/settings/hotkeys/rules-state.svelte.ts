// 热键平台规则的活动值：由 `platform.load()` 写入 `platform_caps.hotkey_rules`，前端其它地方只读。
// 前端不再按 macOS 写死保留键/修饰键符号/主键标签（AGENTS.md 铁律 7，票 bl-13）。
import type { HotkeyRulesDto } from '$lib/bindings';

/** 平台未提供规则时的最小集合：不拦保留键、不拒绝仅 Option、修饰键用文字名。 */
export function genericHotkeyRules(): HotkeyRulesDto {
  return {
    reserved: [],
    rejects_option_only: false,
    glyphs: { ctrl: '', alt: '', shift: '', cmd: '' },
    words: { ctrl: 'Ctrl', alt: 'Alt', shift: 'Shift', cmd: 'Cmd' },
    key_labels: {},
    spoken_keys: {},
  };
}

class HotkeyRulesStore {
  current = $state<HotkeyRulesDto>(genericHotkeyRules());

  set(rules: HotkeyRulesDto | null | undefined): void {
    // 测试/旧载荷里 caps 可能只有部分字段；缺规则时退回最小集合，不做平台猜测。
    this.current = rules && rules.words ? rules : genericHotkeyRules();
  }
}

export const hotkeyRules = new HotkeyRulesStore();

/** 供 `platform.load()` 与测试注入；传空 = 回到最小集合。 */
export function setHotkeyRules(rules: HotkeyRulesDto | null | undefined): void {
  hotkeyRules.set(rules);
}

/** 当前规则（在 Svelte 模板/`$derived` 里调用会建立响应式依赖）。 */
export function activeHotkeyRules(): HotkeyRulesDto {
  return hotkeyRules.current;
}
