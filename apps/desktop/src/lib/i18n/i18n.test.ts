// P3-v2-14-2 / v2-14-8：i18n 的兜底行为与“无孤儿键”守卫；平台 store 与读屏播报区的盲区测试（P3-v2-14-8）。
import { afterEach, describe, expect, it } from 'vitest';
import { cleanup, render, screen } from '@testing-library/svelte';
import { platform } from '$lib/stores/platform.svelte';
import LiveRegion from '$lib/a11y/LiveRegion.svelte';
import zh from './zh-CN.json';
import { t, tf, tOr, type MessageKey } from './index';

afterEach(cleanup);

// 「已裁定但界面尚未接线」的键：不是废弃，不能删；接线后必须从这里移出。
// 票 04（底栏三态）、票 05（按住到字幕）、票 08（空态引导）完成后，此表应为空。
// 字面量写死在测试里，评审可见；不要做成任意键都能加进来的豁免。
const PENDING_WIRING = new Set([
  'hud.idle',
  'hud.idle.orig',
  'hud.idle.hold',
  'hud.idle.auto',
  'hud.line.tr',
  'hud.line.not_translated',
]);

describe('i18n 取值', () => {
  it('t 命中返回文案；键缺失返回键名（不是 undefined）', () => {
    expect(t('common.retry')).toBe('重试');
    expect(t('no.such.key' as MessageKey)).toBe('no.such.key');
  });

  it('tf 替换占位；缺参数替成空串；键缺失不抛', () => {
    expect(tf('usage.budget.line', { label: 'L', used: 'U', cap: 'C', pct: 'P' })).toBe('L：已用 U / 上限 C（P）');
    expect(tf('usage.budget.line', {})).toBe('：已用  / 上限 （）');
    expect(() => tf('no.such.key' as MessageKey, {})).not.toThrow();
  });

  it('tOr：动态键不存在时回落到给定文案', () => {
    expect(tOr('usage.task.translate', 'usage.task.other')).toBe('翻译');
    expect(tOr('usage.task.nope', 'usage.task.other')).toBe('其他');
  });
});

describe('发言方式 off 统一叫「不说话」（票 06）', () => {
  // 面板 / 字幕窗已在票 05 改完；首页、设置、菜单、toast、自检与热键说明同一口径，不再与窗口「关闭」混淆。
  const keys: (keyof typeof zh)[] = [
    'panel.speak.mode_off',
    'overlay.speakmode.off',
    'settings.v3.speak_mode.off',
    'menu.speak.off',
    'home.speak.mode.off',
    'quick.toast.speak_mode_off',
    'quick.toast.speak_off_hold',
    'selftest.alt.speak_off',
    'settings.hotkeys.name.speak_mode',
  ];

  it.each(keys)('%s 写「不说话」，不写「关闭」', (key) => {
    expect(zh[key]).toContain('不说话');
    expect(zh[key]).not.toContain('关闭');
  });
});

describe('zh-CN.json 没有孤儿键', () => {
  // 键必须在 src（非测试）或 src-tauri/src 里被引用：完整写出，或作为动态键前缀（模板/拼接/format!）。
  it('每个键都有使用方', () => {
    const web = import.meta.glob('/src/**/*.{ts,svelte}', { query: '?raw', import: 'default', eager: true }) as Record<string, string>;
    const rust = import.meta.glob('../../../src-tauri/src/**/*.rs', { query: '?raw', import: 'default', eager: true }) as Record<string, string>;
    const all = [
      ...Object.entries(web)
        .filter(([p]) => !/\.test\.ts$/.test(p) && !p.endsWith('bindings.ts'))
        .map(([, s]) => s),
      ...Object.values(rust),
    ].join('\n');
    expect(all.length).toBeGreaterThan(100_000); // 守卫自己：glob 确实读到了源码
    const orphans = Object.keys(zh).filter((k) => {
      if (PENDING_WIRING.has(k)) return false;
      if (all.includes(`'${k}'`) || all.includes(`"${k}"`)) return false;
      const parts = k.split('.');
      for (let i = parts.length - 1; i >= 1; i--) {
        const pre = `${parts.slice(0, i).join('.')}.`;
        if (all.includes(`\`${pre}`) || all.includes(`'${pre}'`) || all.includes(`"${pre}`) || all.includes(`format!("${pre}`)) return false;
      }
      return true;
    });
    expect(orphans).toEqual([]);
  }, 60_000); // 要读全部源码做子串扫描，机器忙时 5–9 秒，默认 5 秒会误超时

  // 守卫：豁免键被删/改名后，残留条目会变成静默白名单；这里钉住它们必须真实存在。
  it('PENDING_WIRING 的键都真实存在于 zh-CN.json', () => {
    for (const key of PENDING_WIRING) {
      expect(key in zh, `豁免键已不存在：${key}`).toBe(true);
    }
  });
});

describe('platform store（前端不做平台判断，读 platform_caps）', () => {
  it('能力没加载时按“需要虚拟麦”处理；加载后以后端为准；加载失败记错误且不抛', async () => {
    platform.reset();
    expect(platform.needsVirtualMic).toBe(true);
    await platform.load(async () => ({ status: 'ok', data: { needs_virtual_mic_driver: false } as never }));
    expect(platform.needsVirtualMic).toBe(false);
    platform.reset();
    await platform.load(async () => ({ status: 'error', error: { user_message: '读不到' } as never }));
    expect(platform.error).toBe('读不到');
    expect(platform.needsVirtualMic).toBe(true);
    platform.reset();
    await platform.load(async () => Promise.reject(new Error('boom')));
    expect(platform.error).toBe('boom');
  });
});

describe('LiveRegion（读屏播报区）', () => {
  it('开启时是 polite 区、关闭时 off；初始没有任何文字', () => {
    const on = render(LiveRegion, { enabled: true });
    expect(on.container.querySelector('[aria-live]')?.getAttribute('aria-live')).toBe('polite');
    on.unmount();
    const off = render(LiveRegion, { enabled: false });
    expect(off.container.querySelector('[aria-live]')?.getAttribute('aria-live')).toBe('off');
    expect(screen.queryByText(/./)).toBeNull();
  });
});
