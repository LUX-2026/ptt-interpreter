// 字幕窗顶栏（docs/design/DESIGN.md §4、§8）：四个开关与设置/快捷面板同源，窄窗收进「⋯」，
// 关翻译字幕时若听译文/总结还在跑先就地确认「一起关」；顶栏是交互区（可点，不穿透）。
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import zh from '$lib/i18n/zh-CN.json';
import SubtitleTopBar from './SubtitleTopBar.svelte';
import type { TopSlot, TopStatusTone } from './topbar';

const base = {
  title: '字幕',
  schemeLabel: '',
  phaseLine: null as string | null,
  phaseWord: '未开始',
  translateOn: true,
  voiceOn: false,
  minutesOn: false,
  recordOn: false,
  narrow: false,
  switchesIdle: false,
  listenActive: true,
  statusTone: 'mute' as TopStatusTone,
  sceneName: null as string | null,
  sceneFlash: false,
  displayOpen: false,
  displayDisabled: false,
  minutesBadge: null as number | null,
  slots: [] as TopSlot[],
  failedCount: 0,
  onTranslate: vi.fn(),
  onVoice: vi.fn(),
  onMinutes: vi.fn(),
  onRecord: vi.fn(),
  onCollapse: vi.fn(),
  onTurnOffAll: vi.fn(),
  onFailed: vi.fn(),
  onDisplay: vi.fn(),
  onIconMinutes: vi.fn(),
  onFocusIn: vi.fn(),
};

function mount(over: Partial<typeof base> = {}) {
  const props = { ...base, ...over };
  const r = render(SubtitleTopBar, props);
  return { ...r, props };
}

afterEach(cleanup);

describe('链路阶段只读行（票 76）', () => {
  it('只在顶栏内渲染，无值时不占位；不进入字幕正文', () => {
    mount();
    expect(screen.queryByTestId('subtitle-phase-line')).toBeNull();

    cleanup();
    mount({ phaseLine: '重连中第 2 次' });
    const line = screen.getByTestId('subtitle-phase-line');
    expect(line).toHaveTextContent('重连中第 2 次');
    expect(screen.getByTestId('subtitle-topbar')).toContainElement(line);
    expect(line.parentElement).toBe(screen.getByTestId('subtitle-topbar'));
  });
});

describe('顶栏四开关：同源真值与顺序', () => {
  it('宽窗直接显示「翻译字幕 / 听译文 / 总结 / 记录」四个开关 + 收起，顺序固定', () => {
    mount({ translateOn: true, voiceOn: true, minutesOn: true, recordOn: true });
    const bar = screen.getByTestId('subtitle-topbar');
    const ids = ['translate-switch', 'voice-switch', 'minutes-switch', 'record-switch', 'collapse-button'];
    const nodes = ids.map((id) => screen.getByTestId(id));
    for (let i = 1; i < nodes.length; i++) {
      expect(nodes[i - 1]!.compareDocumentPosition(nodes[i]!) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    }
    expect(bar).toContainElement(nodes[0]!);
    expect(screen.queryByTestId('topbar-overflow')).toBeNull();
  });

  it('选中态直接来自 props（同一份真值）：外部改动后重渲染即刷新，不需要本地副本', async () => {
    const r = mount({ translateOn: false, voiceOn: false, minutesOn: true, recordOn: false });
    expect(screen.getByRole('switch', { name: zh['overlay.switch.translate'] })).toHaveAttribute('aria-checked', 'false');
    expect(screen.getByRole('switch', { name: zh['overlay.switch.minutes'] })).toHaveAttribute('aria-checked', 'true');
    await r.rerender({ ...r.props, translateOn: true, voiceOn: true, minutesOn: false });
    await tick();
    expect(screen.getByRole('switch', { name: zh['overlay.switch.translate'] })).toHaveAttribute('aria-checked', 'true');
    expect(screen.getByRole('switch', { name: zh['overlay.switch.voice'] })).toHaveAttribute('aria-checked', 'true');
    expect(screen.getByRole('switch', { name: zh['overlay.switch.minutes'] })).toHaveAttribute('aria-checked', 'false');
  });

  it('点开关把新值交给回调（听译文 / 总结 / 记录）；其余依赖不偷偷打开', async () => {
    const onVoice = vi.fn();
    const onMinutes = vi.fn();
    const onRecord = vi.fn();
    mount({ voiceOn: false, minutesOn: true, recordOn: true, onVoice, onMinutes, onRecord });
    await fireEvent.click(screen.getByRole('switch', { name: zh['overlay.switch.voice'] }));
    expect(onVoice).toHaveBeenCalledWith(true);
    await fireEvent.click(screen.getByRole('switch', { name: zh['overlay.switch.minutes'] }));
    expect(onMinutes).toHaveBeenCalledWith(false);
    await fireEvent.click(screen.getByRole('switch', { name: zh['overlay.switch.record'] }));
    expect(onRecord).toHaveBeenCalledWith(false);
  });
});

describe('方案标识（ADR-0020 票 05）', () => {
  it('顶栏在「在听」之后显示唯一一处方案标识', () => {
    mount({ schemeLabel: '旁听 · Gemini · 翻译' });
    expect(screen.getByTestId('subtitle-scheme-badge').textContent).toBe('旁听 · Gemini · 翻译');
  });

  it('没有方案文案时不渲染空胶囊', () => {
    mount();
    expect(screen.queryByTestId('subtitle-scheme-badge')).toBeNull();
  });

  it('窄窗把方案标识收进「⋯」，标题与在听状态仍留在顶栏；展开后可读（票 21）', async () => {
    mount({ narrow: true, schemeLabel: '旁听 · Gemini · 翻译' });
    expect(screen.queryByTestId('subtitle-scheme-badge')).toBeNull();
    expect(screen.getByTestId('subtitle-title')).toBeInTheDocument();
    expect(screen.getByTestId('subtitle-top-status')).toBeInTheDocument();
    await fireEvent.click(screen.getByTestId('topbar-overflow'));
    expect(screen.getByTestId('topbar-overflow-menu')).toHaveTextContent('旁听 · Gemini · 翻译');
  });
});

describe('关翻译字幕的依赖确认（字幕窗 §8.2）', () => {
  it('没有依赖时点关直接写 false', async () => {
    const onTranslate = vi.fn();
    mount({ translateOn: true, voiceOn: false, minutesOn: false, onTranslate });
    await fireEvent.click(screen.getByRole('switch', { name: zh['overlay.switch.translate'] }));
    expect(onTranslate).toHaveBeenCalledWith(false);
    expect(screen.queryByTestId('switch-confirm')).toBeNull();
  });

  it('听译文还开着：不直接关，就地确认；[一起关] 一次关掉全部依赖', async () => {
    const onTranslate = vi.fn();
    const onTurnOffAll = vi.fn();
    mount({ translateOn: true, voiceOn: true, onTranslate, onTurnOffAll });
    await fireEvent.click(screen.getByRole('switch', { name: zh['overlay.switch.translate'] }));
    expect(onTranslate).not.toHaveBeenCalled();
    expect(screen.getByTestId('switch-confirm')).toHaveTextContent(zh['overlay.switch.confirm']);
    await fireEvent.click(screen.getByTestId('switch-confirm-all'));
    expect(onTurnOffAll).toHaveBeenCalledTimes(1);
    expect(screen.queryByTestId('switch-confirm')).toBeNull();
  });

  it('取消确认不写任何开关', async () => {
    const onTranslate = vi.fn();
    const onTurnOffAll = vi.fn();
    mount({ translateOn: true, minutesOn: true, onTranslate, onTurnOffAll });
    await fireEvent.click(screen.getByRole('switch', { name: zh['overlay.switch.translate'] }));
    await fireEvent.click(screen.getByTestId('switch-confirm-cancel'));
    expect(onTranslate).not.toHaveBeenCalled();
    expect(onTurnOffAll).not.toHaveBeenCalled();
    expect(screen.queryByTestId('switch-confirm')).toBeNull();
  });

  it('确认框按 Esc 取消，焦点回到翻译字幕开关（票 15 键盘走查）', async () => {
    const onTranslate = vi.fn();
    const onTurnOffAll = vi.fn();
    mount({ translateOn: true, voiceOn: true, onTranslate, onTurnOffAll });
    const trigger = screen.getByRole('switch', { name: zh['overlay.switch.translate'] });
    trigger.focus();
    await fireEvent.click(trigger);
    expect(screen.getByTestId('switch-confirm')).toBeTruthy();
    await fireEvent.keyDown(screen.getByTestId('switch-confirm'), { key: 'Escape' });
    expect(screen.queryByTestId('switch-confirm')).toBeNull();
    expect(onTranslate).not.toHaveBeenCalled();
    expect(onTurnOffAll).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(trigger);
  });
});

describe('窄窗折叠（不换行、不挤压标题/收起）', () => {
  it('窄窗把四开关收进「⋯」，标题与收起仍在；点开才渲染四个开关', async () => {
    mount({ narrow: true });
    for (const id of ['translate-switch', 'voice-switch', 'minutes-switch', 'record-switch']) {
      expect(screen.queryByTestId(id)).toBeNull();
    }
    expect(screen.getByTestId('subtitle-title')).toBeTruthy();
    expect(screen.getByTestId('collapse-button')).toBeTruthy();
    const more = screen.getByTestId('topbar-overflow');
    expect(more).toHaveAttribute('aria-expanded', 'false');
    await fireEvent.click(more);
    expect(more).toHaveAttribute('aria-expanded', 'true');
    const menu = screen.getByTestId('topbar-overflow-menu');
    for (const id of ['translate-switch', 'voice-switch', 'minutes-switch', 'record-switch']) {
      expect(menu).toContainElement(screen.getByTestId(id));
    }
  });

  it('「⋯」展开层按 Esc 收起，焦点还给触发键（票 15 键盘走查）', async () => {
    mount({ narrow: true });
    const trigger = screen.getByTestId('topbar-overflow');
    await fireEvent.click(trigger);
    expect(screen.getByTestId('topbar-overflow-menu')).toBeTruthy();
    await fireEvent.keyDown(screen.getByTestId('topbar-overflow-menu'), { key: 'Escape' });
    expect(screen.queryByTestId('topbar-overflow-menu')).toBeNull();
    expect(document.activeElement).toBe(trigger);
  });

  it('窗宽恢复后「⋯」弹层自动关闭，不留孤儿浮层', async () => {
    const r = mount({ narrow: true });
    await fireEvent.click(screen.getByTestId('topbar-overflow'));
    expect(screen.getByTestId('topbar-overflow-menu')).toBeTruthy();
    await r.rerender({ ...r.props, narrow: false });
    await tick();
    expect(screen.queryByTestId('topbar-overflow-menu')).toBeNull();
    expect(screen.queryByTestId('topbar-overflow')).toBeNull();
  });

  it('收起按钮走 onCollapse（写入 subtitle.collapsed，恢复路径由面板/热键负责）', async () => {
    const onCollapse = vi.fn();
    mount({ onCollapse });
    await fireEvent.click(screen.getByTestId('collapse-button'));
    expect(onCollapse).toHaveBeenCalledTimes(1);
  });
});

describe('状态行：字幕开/关 · 相位（票 #134 6.1）', () => {
  it('格式为「字幕：开 · 相位」，两项用「·」分隔，不连读成一句', () => {
    mount({ translateOn: true, phaseWord: '未开始' });
    expect(screen.getByTestId('subtitle-top-status')).toHaveTextContent(
      `${zh['overlay.status.subtitle_on']} · 未开始`,
    );
  });

  it('翻译字幕关 → 字幕：关；相位变化只换后一项', async () => {
    const r = mount({ translateOn: false, phaseWord: '未开始' });
    expect(screen.getByTestId('subtitle-top-status')).toHaveTextContent(
      `${zh['overlay.status.subtitle_off']} · 未开始`,
    );
    await r.rerender({ ...r.props, phaseWord: '说话中' });
    await tick();
    expect(screen.getByTestId('subtitle-top-status')).toHaveTextContent(
      `${zh['overlay.status.subtitle_off']} · 说话中`,
    );
  });

  it('顶栏登记为交互区（可点，不穿透）', () => {
    mount();
    expect(screen.getByTestId('subtitle-topbar')).toHaveAttribute('data-hud-region', '');
  });
});

describe('单顶栏（D2 / 票 05）', () => {
  it('场景确认角标在标题之后、只读，不占第二条状态', () => {
    mount({ sceneName: '快速发言', sceneFlash: true });
    const badge = screen.getByTestId('scene-badge');
    expect(badge).toHaveTextContent('快速发言');
    expect(badge.closest('button')).toBeNull();
    expect(screen.getByTestId('subtitle-title').compareDocumentPosition(badge) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(screen.getAllByTestId('subtitle-top-status')).toHaveLength(1);
  });

  it('闲置淡出只作用于四开关层，键盘焦点进入可通知外部恢复', async () => {
    const onFocusIn = vi.fn();
    mount({ switchesIdle: true, onFocusIn });
    expect(screen.getByTestId('topbar-switches')).toHaveAttribute('data-idle', 'true');
    await fireEvent.focusIn(screen.getByRole('switch', { name: zh['overlay.switch.translate'] }));
    expect(onFocusIn).toHaveBeenCalledTimes(1);
  });

  it('既有入口（显示内容 Aa / 纪要徽章）仍在唯一顶栏里可用', async () => {
    const onDisplay = vi.fn();
    const onIconMinutes = vi.fn();
    mount({ displayOpen: false, onDisplay, minutesBadge: 3, onIconMinutes });
    await fireEvent.click(screen.getByTestId('handle-display'));
    expect(onDisplay).toHaveBeenCalledTimes(1);
    expect(screen.getByTestId('handle-display')).toHaveAttribute('aria-expanded', 'false');
    expect(screen.getByTestId('icon-button-badge')).toHaveTextContent('3');
    await fireEvent.click(screen.getByTestId('handle-minutes'));
    expect(onIconMinutes).toHaveBeenCalledTimes(1);
  });

  it('降级/受限只读事实与在听同一行，不另起第二份在听状态', () => {
    mount({
      translateOn: false,
      slots: [{ kind: 'unusable', text: zh['overlay.status.translate_broken'] }],
    });
    expect(screen.getByTestId('subtitle-top-status')).toHaveTextContent(zh['overlay.status.subtitle_off']);
    const fact = screen.getByTestId('topbar-fact');
    expect(fact).toHaveTextContent(zh['overlay.status.translate_broken']);
    expect(fact.parentElement).toBe(screen.getByTestId('subtitle-topbar'));
  });

  // 契约 v7 §4：「只收麦克风」是新 fact kind，不复用 unavailable，状态行不进来来源。
  it('AUD-4：麦克风兜底时 fact 槽渲染「只收麦克风」，状态行是「字幕：开 · 相位」且不出现来源', () => {
    mount({
      translateOn: true,
      slots: [{ kind: 'mic_only', text: zh['overlay.status.mic_only'] }],
    });
    const fact = screen.getByTestId('topbar-fact');
    expect(fact).toHaveTextContent('只收麦克风');
    expect(fact).toHaveAttribute('data-kind', 'mic_only');
    expect(fact.className).not.toContain('bad');
    const status = screen.getByTestId('subtitle-top-status');
    // 整行相等：`toHaveTextContent(字符串)` 只是子串包含，追加一个「在听」span 也会通过。
    const line = `${zh['overlay.status.subtitle_on']} · ${base.phaseWord}`;
    expect(status).toHaveTextContent(new RegExp(`^${line.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}$`));
    expect(status.textContent).not.toContain(zh['overlay.status.listening']);
    expect(status.textContent).not.toContain('只收麦克风');
    expect(status.textContent).not.toContain('麦克风');
  });
});

describe('收起按钮类名（ui-refresh 01：不与 Tailwind .collapse 撞名）', () => {
  // Tailwind 的 .collapse = visibility: collapse；本组件若挂同名类，按钮会被全局样式藏起来且点不到。
  // jsdom 不加载全局样式，这里锁定渲染出的类名做回归防线。
  it('按钮不挂 Tailwind 的 collapse 工具类，可 Tab 聚焦，点击触发 onCollapse', async () => {
    const onCollapse = vi.fn();
    mount({ onCollapse });
    const btn = screen.getByTestId('collapse-button') as HTMLButtonElement;
    expect(btn.classList.contains('collapse')).toBe(false);
    expect(btn.classList.contains('collapse-btn')).toBe(true);
    expect(btn.tabIndex).toBe(0);
    btn.focus();
    expect(document.activeElement).toBe(btn);
    await fireEvent.click(btn);
    expect(onCollapse).toHaveBeenCalledTimes(1);
  });
});

describe('顶栏失败计数与窄窗收纳（验收补测）', () => {
  it('failedCount>0 显示计数并可点；为 0 时不占位', async () => {
    const onFailed = vi.fn();
    const r = mount({ failedCount: 3, onFailed });
    const btn = screen.getByTestId('mine-failed-count');
    expect(btn).toHaveTextContent('3');
    await fireEvent.click(btn);
    expect(onFailed).toHaveBeenCalledTimes(1);
    await r.rerender({ ...r.props, failedCount: 0 });
    await tick();
    expect(screen.queryByTestId('mine-failed-count')).toBeNull();
  });

  it('窄窗把四开关收进「⋯」：点开后菜单里仍有四个开关', async () => {
    mount({ narrow: true });
    expect(screen.queryByTestId('translate-switch')).toBeNull();
    expect(screen.queryByTestId('topbar-overflow-menu')).toBeNull();
    await fireEvent.click(screen.getByTestId('topbar-overflow'));
    const menu = screen.getByTestId('topbar-overflow-menu');
    for (const id of ['translate-switch', 'voice-switch', 'minutes-switch', 'record-switch']) {
      expect(menu).toContainElement(screen.getByTestId(id));
    }
  });
});

describe('状态点（票 13 · A · Console）', () => {
  it('状态点是装饰：读屏不念，状态文字一个不少', () => {
    mount({ translateOn: true, statusTone: 'on' });
    const dot = screen.getByTestId('topbar-status-dot');
    expect(dot).toHaveAttribute('data-tone', 'on');
    expect(dot).toHaveAttribute('aria-hidden', 'true');
    expect(screen.getByTestId('subtitle-top-status')).toHaveTextContent(
      `${zh['overlay.status.subtitle_on']} · ${zh['status.idle']}`,
    );
  });

  it('点色跟着状态走：受限危险、没在听中性', async () => {
    const r = mount({ statusTone: 'bad' });
    expect(screen.getByTestId('topbar-status-dot')).toHaveAttribute('data-tone', 'bad');
    await r.rerender({ ...r.props, statusTone: 'mute' });
    await tick();
    expect(screen.getByTestId('topbar-status-dot')).toHaveAttribute('data-tone', 'mute');
    expect(screen.getAllByTestId('topbar-status-dot')).toHaveLength(1);
  });
});

describe('内容放不下时四开关自动收进「⋯」（票 13 修复，字幕窗 §4 / 验收 8）', () => {
  it('状态被挤扁 → ⋯；换回四开关放得下 → 恢复宽态', async () => {
    // jsdom 没有布局：用可控的 ResizeObserver 触发测量，并给关键元素假的几何。
    let cb: ResizeObserverCallback | undefined;
    class TestRO {
      constructor(c: ResizeObserverCallback) {
        cb = c;
      }
      observe(): void {}
      unobserve(): void {}
      disconnect(): void {}
    }
    vi.stubGlobal('ResizeObserver', TestRO as unknown as typeof ResizeObserver);
    try {
      mount({ translateOn: true, voiceOn: true, minutesOn: true, recordOn: true, schemeLabel: '本地方案' });
      const text = document.querySelector('.status-text') as HTMLElement;
      const switches = screen.getByTestId('topbar-switches');
      const spacer = document.querySelector('.spacer') as HTMLElement;
      const rect = (width: number) => ({ width } as DOMRect);
      Object.defineProperty(text, 'clientWidth', { configurable: true, value: 83 });
      Object.defineProperty(text, 'scrollWidth', { configurable: true, value: 166 });
      switches.getBoundingClientRect = () => rect(324);
      spacer.getBoundingClientRect = () => rect(0);
      cb?.([], {} as unknown as ResizeObserver);
      await tick();
      expect(screen.getByTestId('topbar-overflow')).toBeTruthy();
      expect(screen.queryByTestId('translate-switch')).toBeNull();

      // 窗更宽 / 状态变短：状态完整，且四开关（324）比 ⋯（28）多出的 296 ≤ 空白 305 - 6。
      Object.defineProperty(text, 'clientWidth', { configurable: true, value: 166 });
      switches.getBoundingClientRect = () => rect(28);
      spacer.getBoundingClientRect = () => rect(305);
      cb?.([], {} as unknown as ResizeObserver);
      await tick();
      expect(screen.queryByTestId('topbar-overflow')).toBeNull();
      expect(screen.getByTestId('translate-switch')).toBeTruthy();
    } finally {
      vi.unstubAllGlobals();
    }
  });
});
