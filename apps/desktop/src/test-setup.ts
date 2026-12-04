import '@testing-library/jest-dom/vitest';
import { MACOS_HOTKEY_RULES } from './lib/settings/hotkeys/macos-rules.fixture';
import { setHotkeyRules } from './lib/settings/hotkeys/rules-state.svelte';

// 热键平台规则真值由后端 platform_caps 下发；测试默认注入 macOS 快照（生产代码不写死）。
setHotkeyRules(MACOS_HOTKEY_RULES);

// jsdom 没有 ResizeObserver；bits-ui 的 Slider/Popover/Tooltip 会用到（只需不报错，布局在 jsdom 里本来就是 0）。
if (typeof globalThis.ResizeObserver === 'undefined') {
  globalThis.ResizeObserver = class {
    observe() {}
    unobserve() {}
    disconnect() {}
  } as unknown as typeof ResizeObserver;
}
