// 字幕浮层的内联控制与反馈闭环（T-0050B，对照 快捷操作体系 §8 F3/F5/F6/F7）。
import zh from '$lib/i18n/zh-CN.json';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { tick } from 'svelte';
import { chains } from '$lib/stores/chains.svelte';
import { fakeQuick } from '$lib/quick/testkit';
import type { QuickResult, SceneList, TrayState } from '$lib/quick/types';
import trayMeeting from '../../../../../tests/fixtures/quick/tray_state.meeting.json';
import sceneListFx from '../../../../../tests/fixtures/quick/scene_list.json';
import okToastUndo from '../../../../../tests/fixtures/quick/quick_result.ok_toast_undo.json';
import blockedOpen from '../../../../../tests/fixtures/quick/quick_result.blocked_with_open.json';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(async () => null) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}), emit: vi.fn(), once: vi.fn(), emitTo: vi.fn() }));

import OverlayWindow from './OverlayWindow.svelte';
import { createOverlayQuick, type OverlayEvents } from './quick';
import { OverlayStore } from './store.svelte';

const meeting = { ...(trayMeeting as unknown as TrayState), health: 'ok' as const };

async function setup(tray: TrayState | undefined = meeting, over: Parameters<typeof fakeQuick>[0] = {}) {
  const f = fakeQuick({ tray, scenes: sceneListFx as unknown as SceneList, ...over });
  const quick = createOverlayQuick(f.api, f.events);
  const store = new OverlayStore({ clock: () => 0 });
  const r = render(OverlayWindow, { store, quick });
  await waitFor(() => expect(f.api.getConfig).toHaveBeenCalled());
  await waitFor(() => expect(f.api.trayState).toHaveBeenCalled()); // 事件已订阅、快照已取
  await tick();
  await tick();
  return { f, quick, store, ...r };
}

beforeEach(() => chains.reset());
afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

// fix-04：云端腿断线后自动重建成功 → 字幕窗一行非模态轻提示（4 秒自动消失，不弹窗、不打断字幕）。
describe('云端腿自动重建提示（link_recovered）', () => {
  it('收到 link_recovered 时显示「已重启，本场继续」toast', async () => {
    const f = fakeQuick({ tray: meeting });
    let fire: (() => void) | null = null;
    const overlayEvents = {
      focusHandle: async () => () => {},
      relocated: async () => () => {},
      modeChanged: async () => () => {},
      recordChanged: async () => () => {},
      linkRecovered: async (cb: (p: { direction: string; attempts: number }) => void) => {
        fire = () => cb({ direction: 'listen', attempts: 1 });
        return () => {};
      },
    } as unknown as OverlayEvents;
    const quick = createOverlayQuick(f.api, f.events, overlayEvents);
    render(OverlayWindow, { store: new OverlayStore({ clock: () => 0 }), quick });
    await waitFor(() => expect(f.api.trayState).toHaveBeenCalled());
    await waitFor(() => expect(fire).not.toBeNull());
    fire!();
    await waitFor(() =>
      expect(screen.getByTestId('toast')).toHaveTextContent(zh['overlay.link_recovered']),
    );
  });
});

// 场景 chip 已随 V2-2a 退役（D12：场景降级，手柄条不再放）；场景切换的控制器行为由 lib/quick/controller.test.ts 守护。

describe('窗口临时撑高（UI设计 §22.5）', () => {
  it('提示（一行反馈）出现/消失时重新请求窗口高度（由 OverlayFit 决定撑还是恢复）', async () => {
    const f = fakeQuick({ tray: meeting });
    const quick = createOverlayQuick(f.api, f.events);
    const fit = { request: vi.fn(async () => {}), release: vi.fn(async () => {}) };
    render(OverlayWindow, { store: new OverlayStore({ clock: () => 0 }), quick, fit: fit as never });
    await waitFor(() => expect(f.api.trayState).toHaveBeenCalled());
    await tick();
    await tick();
    fit.request.mockClear();
    quick.controller.toasts.push('x');
    await waitFor(() => expect(fit.request).toHaveBeenCalled());
  });

  it('卸载时释放（把窗口恢复）', async () => {
    const f = fakeQuick({ tray: meeting });
    const quick = createOverlayQuick(f.api, f.events);
    const fit = { request: vi.fn(async () => {}), release: vi.fn(async () => {}) };
    const r = render(OverlayWindow, { store: new OverlayStore({ clock: () => 0 }), quick, fit: fit as never });
    await tick();
    r.unmount();
    expect(fit.release).toHaveBeenCalled();
  });

  it('默认输入行出现/消失各触发一次撑高请求（票 133 行不被截断）', async () => {
    const f = fakeQuick({ tray: meeting });
    const quick = createOverlayQuick(f.api, f.events);
    const fit = { request: vi.fn(async () => {}), release: vi.fn(async () => {}) };
    render(OverlayWindow, { store: new OverlayStore({ clock: () => 0 }), quick, fit: fit as never });
    await waitFor(() => expect(f.api.trayState).toHaveBeenCalled());
    await tick();
    await tick();
    expect(screen.queryByTestId('default-input-notice')).toBeNull();
    const subtitles = screen.getByTestId('subtitles');

    fit.request.mockClear();
    f.emit.tray({ ...meeting, default_input: { state: 'taken_over', original: 'ready' } } as unknown as TrayState);
    await waitFor(() => expect(screen.getByTestId('default-input-notice')).toBeInTheDocument());
    await waitFor(() => expect(fit.request).toHaveBeenCalledTimes(1));
    // 只多一行提示：字幕行本身不重建。
    expect(screen.getByTestId('subtitles')).toBe(subtitles);

    fit.request.mockClear();
    f.emit.tray(meeting);
    await waitFor(() => expect(screen.queryByTestId('default-input-notice')).toBeNull());
    await waitFor(() => expect(fit.request).toHaveBeenCalledTimes(1));
  });
});

const openAa = async () => {
  if (!screen.queryByTestId('display-popover')) await fireEvent.click(screen.getByTestId('handle-display'));
};

describe('手柄条：暂停/继续、Aa 弹层（字号、显示内容）与一行反馈', () => {
  // 语言互换按钮已退役（手柄条无语言 chip，D12）；带 [撤销] 的反馈链路改由控制器直接触发来守护
  it('带 [撤销] 的反馈：quick_run 结果的 toast 显示在字幕窗', async () => {
    const { f, quick } = await setup();
    f.api.quickRun.mockResolvedValue(okToastUndo as unknown as QuickResult);
    await quick.controller.run('cmd.lang.swap');
    expect(f.api.quickRun).toHaveBeenCalledWith('cmd.lang.swap', undefined);
    expect((await screen.findByTestId('toast')).textContent).toContain(okToastUndo.toast.text);
    expect(screen.getAllByTestId('toast-action').map((b) => b.textContent)).toEqual([zh['quick.toast.undo_btn']]);
  });

  it('点 [撤销] 调 quick_undo，随后显示“已撤销”', async () => {
    const { f, quick } = await setup();
    f.api.quickRun.mockResolvedValue(okToastUndo as unknown as QuickResult);
    await quick.controller.run('cmd.lang.swap');
    await fireEvent.click(await screen.findByTestId('toast-action'));
    expect(f.api.quickUndo).toHaveBeenCalledWith(okToastUndo.toast.undo.op_id);
    await waitFor(() => expect(screen.getByTestId('toast').textContent).toContain(zh['quick.toast.undone']));
  });

  it('不做「暂停旁听」（Q72）：顶栏没有暂停控件，开关只表达消费者', async () => {
    const { f } = await setup();
    expect(screen.queryByTestId('listen-toggle')).toBeNull();
    expect(screen.queryByRole('button', { name: zh['tray.menu.listen_resume'] })).toBeNull();
    f.emit.tray({ ...meeting, listen: 'paused' });
    await tick();
    expect(screen.queryByTestId('listen-toggle')).toBeNull();
  });

  it('字号 小/中/大（16/20/26）写 subtitle.font_size（持久化），字幕随之变化', async () => {
    const { f } = await setup();
    await openAa();
    expect(screen.getByTestId('segmented-20').getAttribute('data-state')).toBe('on');
    await fireEvent.click(screen.getByTestId('segmented-26'));
    await waitFor(() => expect(f.api.setConfig).toHaveBeenCalledWith({ subtitle: { font_size: 26 } }));
    await waitFor(() => expect(screen.getByTestId('overlay-shell').getAttribute('style')).toContain('--sub-fs: 26px'));
    await fireEvent.click(screen.getByTestId('segmented-16'));
    await waitFor(() => expect(f.api.setConfig).toHaveBeenLastCalledWith({ subtitle: { font_size: 16 } }));
  });

  it('设置页里的数值字号（如 36）在弹层里落到最近的一档“大”', async () => {
    await setup(meeting, { config: { subtitle: { font_size: 36 } } });
    await openAa();
    await waitFor(() => expect(screen.getByTestId('segmented-26').getAttribute('data-state')).toBe('on'));
  });

  it('“显示内容”三段写 subtitle.show（重开后保持）', async () => {
    const { f } = await setup();
    await openAa();
    await fireEvent.click(screen.getByTestId('segmented-trans'));
    await waitFor(() => expect(f.api.setConfig).toHaveBeenCalledWith({ subtitle: { show: 'trans' } }));
    await waitFor(() => expect(screen.getByTestId('segmented-trans').getAttribute('data-state')).toBe('on'));
  });

  it('写盘失败：回滚并给一行白话反馈', async () => {
    const { f } = await setup();
    f.api.setConfig.mockRejectedValueOnce(new Error('x'));
    await openAa();
    await fireEvent.click(screen.getByTestId('segmented-orig'));
    await waitFor(() => expect(screen.getByTestId('toast').textContent).toContain(zh['quick.toast.generic_fail']));
    expect(screen.getByTestId('segmented-both').getAttribute('data-state')).toBe('on');
  });
});

describe('一行反馈（toast）', () => {
  it('quick://toast 事件显示在字幕窗；带 [撤销]；到时自动淡出消失', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    const { f } = await setup();
    f.emit.toast({ text: '已锁定录音，再按一次结束', undo: null });
    await tick();
    expect(screen.getByTestId('toast').textContent).toContain('已锁定录音');
    vi.advanceTimersByTime(3900); // 普通反馈 4 秒（D17，旧 3 秒）
    await tick();
    expect(screen.getByTestId('toast')).toBeTruthy();
    vi.advanceTimersByTime(300);
    await tick();
    expect(screen.queryByTestId('toast')).toBeNull();
  });

  it('反馈区是 aria-live=polite 的状态区（读屏播报）', async () => {
    await setup();
    const host = screen.getByTestId('toast-host');
    expect(host.getAttribute('role')).toBe('status');
    expect(host.getAttribute('aria-live')).toBe('polite');
  });

  it('失败且带出路：[去看看] 打开主窗口落点（不死胡同）', async () => {
    const { f } = await setup();
    f.api.quickRun.mockResolvedValue(blockedOpen as unknown as QuickResult);
    await fireEvent.click(screen.getByRole('switch', { name: zh['overlay.switch.record'] }));
    await fireEvent.click(await screen.findByTestId('toast-action'));
    expect(f.api.openMain).toHaveBeenCalledWith(blockedOpen.open.route);
  });

  it('同一次场景切换的 scene_changed 回执与 quick://toast 只显示一次', async () => {
    const { f } = await setup();
    const receipt = { op_id: 21, kind: 'scene_apply' as const, label: '已切到「快速发言」', expires_ms: 10000 };
    f.emit.scene({ current_id: 'builtin.fast', dirty: false, name: '快速发言', receipt });
    await tick();
    expect(screen.getAllByTestId('toast')).toHaveLength(1);
    f.emit.toast({ text: receipt.label, undo: receipt });
    await tick();
    expect(screen.getAllByTestId('toast')).toHaveLength(1);
  });

  it('循环切换预设：顶栏确认角标立即显示当前名称（bl-08）', async () => {
    const { f } = await setup();
    expect(screen.queryByTestId('scene-badge')).toBeNull();
    // 循环切换热键不产生回执，角标仍要立即显示 scene_changed.name
    f.emit.scene({ current_id: 'builtin.fast', dirty: false, name: '快速发言' });
    await tick();
    expect(screen.getByTestId('scene-badge').textContent).toBe('快速发言');
  });
});

describe('底栏：发言三态（§4、验收 36/40）', () => {
  it('底栏常驻三态发言方式；打字入口已删除', async () => {
    await setup();
    expect(screen.queryByTestId('typing-button')).toBeNull();
    expect(screen.getByTestId('speak-mode')).toHaveAttribute('role', 'radiogroup');
    for (const id of ['off', 'hold', 'auto']) {
      expect(screen.getByTestId(`speak-mode-${id}`)).toBeInTheDocument();
    }
  });

  it('三态互斥：选中态随 tray.speak_mode 刷新，点哪个发哪个命令（不再有长按/一直说布尔）', async () => {
    const { f } = await setup({ ...meeting, speak_mode: 'off' });
    expect(screen.getByTestId('speak-mode-off')).toHaveAttribute('aria-checked', 'true');
    expect(screen.queryByTestId('mic-button')).toBeNull();
    await fireEvent.click(screen.getByTestId('speak-mode-hold'));
    expect(f.api.quickRun).toHaveBeenLastCalledWith('cmd.speak_mode.hold', undefined);
    f.emit.tray({ ...meeting, speak_mode: 'auto' });
    await tick();
    expect(screen.getByTestId('speak-mode-auto')).toHaveAttribute('aria-checked', 'true');
    expect(screen.getByTestId('speak-mode-off')).toHaveAttribute('aria-checked', 'false');
    await fireEvent.click(screen.getByTestId('speak-mode-off'));
    expect(f.api.quickRun).toHaveBeenLastCalledWith('cmd.speak_mode.off', undefined);
  });

  it('键盘（票 10）：只有选中项 tabindex=0；←/→ 循环发命令并移动焦点，Home/End 到首尾', async () => {
    const { f } = await setup({ ...meeting, speak_mode: 'off' });
    const off = screen.getByTestId('speak-mode-off');
    const hold = screen.getByTestId('speak-mode-hold');
    const auto = screen.getByTestId('speak-mode-auto');
    expect(off).toHaveAttribute('tabindex', '0');
    expect(hold).toHaveAttribute('tabindex', '-1');
    expect(auto).toHaveAttribute('tabindex', '-1');

    off.focus();
    await fireEvent.keyDown(off, { key: 'ArrowRight' });
    expect(f.api.quickRun).toHaveBeenLastCalledWith('cmd.speak_mode.hold', undefined);
    expect(document.activeElement).toBe(hold);

    await fireEvent.keyDown(hold, { key: 'ArrowRight' });
    expect(f.api.quickRun).toHaveBeenLastCalledWith('cmd.speak_mode.auto', undefined);
    expect(document.activeElement).toBe(auto);

    await fireEvent.keyDown(auto, { key: 'Home' });
    expect(f.api.quickRun).toHaveBeenLastCalledWith('cmd.speak_mode.off', undefined);
    expect(document.activeElement).toBe(off);

    await fireEvent.keyDown(off, { key: 'End' });
    expect(f.api.quickRun).toHaveBeenLastCalledWith('cmd.speak_mode.auto', undefined);
    expect(document.activeElement).toBe(auto);
  });
});

describe('底栏「自动发送」勾选（票 04）', () => {
  const hold = { ...meeting, speak_mode: 'hold' as const };
  const configWith = (confirm: boolean) => ({ subtitle: { show: 'both', font_size: 20 }, speak: { confirm } });
  const autoSendBox = () => screen.getByTestId('auto-send').querySelector('input') as HTMLInputElement;

  it('仅按住模式出现：关闭 / 一直说都没有勾选框', async () => {
    await setup({ ...meeting, speak_mode: 'off' });
    expect(screen.queryByTestId('auto-send')).toBeNull();
  });

  it('一直说模式不显示；按住模式显示「自动发送」', async () => {
    await setup({ ...meeting, speak_mode: 'auto' });
    expect(screen.queryByTestId('auto-send')).toBeNull();
  });

  it('按住模式显示，勾选状态由同一份 speak.confirm 决定（默认确认 = 未勾）', async () => {
    await setup(hold, { config: configWith(true) });
    expect(screen.getByTestId('auto-send')).toHaveTextContent('自动发送');
    expect(autoSendBox().checked).toBe(false);
  });

  it('勾选状态持久：重启时读到 speak.confirm=false 即勾上', async () => {
    await setup(hold, { config: configWith(false) });
    await waitFor(() => expect(autoSendBox().checked).toBe(true));
  });

  it('勾上写 speak.confirm=false、取消写回 true，显示随真值回落', async () => {
    const { f } = await setup(hold, { config: configWith(true) });
    await fireEvent.click(autoSendBox());
    await waitFor(() => expect(f.api.setConfig).toHaveBeenCalledWith({ speak: { confirm: false } }));
    await waitFor(() => expect(autoSendBox().checked).toBe(true));
    await fireEvent.click(autoSendBox());
    await waitFor(() => expect(f.api.setConfig).toHaveBeenLastCalledWith({ speak: { confirm: true } }));
    await waitFor(() => expect(autoSendBox().checked).toBe(false));
  });

  it('切到一直说再切回按住，勾选状态保留', async () => {
    const { f } = await setup(hold, { config: configWith(false) });
    await waitFor(() => expect(autoSendBox().checked).toBe(true));
    f.emit.tray({ ...hold, speak_mode: 'auto' });
    await tick();
    expect(screen.queryByTestId('auto-send')).toBeNull();
    f.emit.tray({ ...hold, speak_mode: 'hold' });
    await tick();
    expect(autoSendBox().checked).toBe(true);
  });
});

describe('听不到声音分类提示（F5）', () => {
  it('perm_lost（空态）：只有事实 + 唯一动作「去授权」；点它直达授权页；恢复回「从这里开始」', async () => {
    const { f } = await setup();
    expect(screen.queryByTestId('health-notice')).toBeNull();
    f.emit.health({ kind: 'perm_lost', since_ms: 3500 });
    await tick();
    await tick();
    // L2-09：窗内受限表面承载事实 + 一个动作，不再叠一条权限提示行
    expect(screen.queryByTestId('health-notice')).toBeNull();
    expect(screen.getByTestId('subtitle-restricted-fact')).toHaveTextContent(zh['overlay.restricted.fact']);
    const btns = screen.getAllByTestId('subtitle-restricted-action');
    expect(btns).toHaveLength(1);
    expect(btns[0]!.textContent).toBe(zh['overlay.restricted.action']);
    // 唯一出口必须是可辨认的主操作，不能与正文同型
    expect(btns[0]).toHaveClass('restricted-action');
    expect(btns[0]).not.toHaveClass('hud-btn');
    await fireEvent.click(btns[0]!);
    expect(f.api.openPermSettings).toHaveBeenCalledWith('system_audio');
    f.emit.health({ kind: 'ok', since_ms: 0 });
    await tick();
    await tick();
    expect(screen.queryByTestId('subtitle-restricted')).toBeNull();
    expect(screen.getByTestId('subtitle-empty')).toHaveTextContent(zh['overlay.empty.guide_listen']);
  });

  it('受限但已有消息：旧内容保留，正文上方一行事实 + 去授权；显示内容置灰但保留位置；发言方式仍可用', async () => {
    const { f, store } = await setup();
    store.final({ id: '1', chain: 'listen', speaker: 'spk0', raw: 'hi', translated: '嗨' });
    await tick();
    f.emit.health({ kind: 'perm_lost', since_ms: 3500 });
    await tick();
    await tick();
    expect(screen.getAllByTestId('subtitle-row')).toHaveLength(1); // 不静默丢弃已显示内容
    const banner = screen.getByTestId('subtitle-restricted-banner');
    expect(banner).toHaveTextContent(zh['overlay.restricted.fact']);
    expect(banner.querySelectorAll('button')).toHaveLength(1);
    expect(screen.getByTestId('subtitle-restricted-banner-action')).toHaveClass('restricted-action');
    expect(screen.getByTestId('handle-display')).toBeDisabled();
    expect(screen.getByTestId('handle-display')).toBeInTheDocument(); // 位置保留
    expect(screen.queryByTestId('typing-button')).toBeNull();
    expect(screen.getByTestId('speak-mode-hold')).toBeEnabled();
  });

  it('idle（空态）：不叠说明，显示两行空态引导', async () => {
    const { f } = await setup();
    f.emit.health({ kind: 'idle', since_ms: 3500 });
    await tick();
    expect(screen.queryByTestId('health-notice')).toBeNull();
    expect(screen.getByTestId('subtitle-empty')).toHaveTextContent(zh['overlay.empty.guide_listen']);
    expect(screen.getByTestId('subtitle-empty-action-keys')).toHaveTextContent('按住');
  });

  it('翻译字幕打开后空态不再显示引导', async () => {
    const { f } = await setup(meeting, { config: { subtitle: { show: 'both', font_size: 20 }, listen: { enabled: true } } });
    f.emit.health({ kind: 'idle', since_ms: 3500 });
    await tick();
    expect(screen.queryByTestId('subtitle-empty-action-keys')).toBeNull();
    expect(screen.getByTestId('subtitle-empty')).not.toHaveTextContent(zh['overlay.empty.guide_listen']);
  });

  it('too_quiet 空态不叠说明；asr_down [重试]；sharing_hidden [显示字幕] 走 toggle.subtitle_visible', async () => {
    const { f } = await setup();
    f.emit.health({ kind: 'too_quiet', since_ms: 10000 });
    await tick();
    expect(screen.queryByTestId('health-notice')).toBeNull();
    f.emit.health({ kind: 'asr_down', since_ms: 1 });
    await tick();
    expect(screen.getAllByTestId('health-action')[0]!.textContent).toBe(zh['quick.health.btn.retry']);
    f.emit.health({ kind: 'sharing_hidden', since_ms: 1 });
    await tick();
    await fireEvent.click(screen.getByTestId('health-action'));
    expect(f.api.quickRun).toHaveBeenCalledWith('toggle.subtitle_visible', undefined);
  });

  it('tray_state.health 同样驱动提示；有健康问题时语种提示让位', async () => {
    const { f } = await setup();
    f.emit.tray({ ...meeting, health: 'asr_down' });
    await tick();
    expect(screen.getByTestId('health-notice').getAttribute('data-kind')).toBe('asr_down');
  });
});

describe('HUD-1 管线阶段（票 #134 6.1）', () => {
  // 四态沿用既有 `status.*` 文案；托盘 tooltip 在 Rust 侧读同一个 `TrayState.phase`（`tray/icon.rs` 单测），
  // 两边都渲染同一个词条，所以这里断言 HUD 文案 = 该词条即等价于「两处渲染出的阶段字符串相等」。
  const phaseText = {
    idle: zh['status.idle'],
    listening: zh['status.listening'],
    translating: zh['status.translating'],
    speaking: zh['status.speaking'],
  } as const;
  const withPhase = (phase: keyof typeof phaseText): TrayState =>
    ({ ...meeting, phase }) as unknown as TrayState;

  it('四态：HUD 与托盘 tooltip 用同一个阶段词', async () => {
    const { f } = await setup(withPhase('idle'));
    expect(screen.getByTestId('hud-phase')).toHaveTextContent(phaseText.idle);
    for (const phase of ['idle', 'listening', 'translating', 'speaking'] as const) {
      f.emit.tray(withPhase(phase));
      await tick();
      expect(screen.getByTestId('hud-phase')).toHaveTextContent(phaseText[phase]);
    }
  });

  it('翻译一直不返回：闲置 5 秒后仍停在 translating，绝不落回 listening', async () => {
    const { f } = await setup(withPhase('translating'));
    expect(screen.getByTestId('hud-phase')).toHaveTextContent(phaseText.translating);
    vi.useFakeTimers();
    try {
      for (let i = 0; i < 10; i++) {
        f.emit.tray(withPhase('translating'));
        await vi.advanceTimersByTimeAsync(500);
        await tick();
      }
      expect(screen.getByTestId('hud-phase')).toHaveTextContent(phaseText.translating);
      expect(screen.getByTestId('hud-phase')).not.toHaveTextContent(phaseText.listening);
    } finally {
      vi.useRealTimers();
    }
  });
});

describe('HUD-3 空态可行动（票 #134 6.3）', () => {
  const modelMissing = {
    ...meeting,
    banner: {
      kind: 'model',
      text: zh['quick.banner.model'],
      action: { label: zh['quick.banner.model_action'], cmd: 'cmd.window.models' },
    },
  } as unknown as TrayState;

  it('缺模型：一句事实 + 去下载，落到设置 › 模型的下载入口', async () => {
    const { f } = await setup(modelMissing);
    const empty = screen.getByTestId('subtitle-empty');
    const action = screen.getByTestId('subtitle-empty-model-action');
    // 目标 id = 后端横幅给的下载入口（cmd.window.models → settings/models）。
    expect(action.getAttribute('data-target')).toBe('cmd.window.models');
    await fireEvent.click(action);
    expect(f.api.quickRun).toHaveBeenCalledWith('cmd.window.models', undefined);
    // 空态只有一句（一个句末标点），不叠第二行引导，也不放权限动作。
    expect((empty.textContent ?? '').match(/[。！？!?]/g) ?? []).toHaveLength(1);
    expect(screen.queryByTestId('subtitle-empty-action-keys')).toBeNull();
    expect(screen.queryByTestId('subtitle-empty-action-listen')).toBeNull();
  });

  it('清单损坏：按钮跟横幅动作走，不把「查看」硬写成「去下载」', async () => {
    const broken = {
      ...meeting,
      banner: {
        kind: 'model',
        text: zh['quick.banner.manifest_broken'],
        action: { label: zh['quick.banner.manifest_broken_action'], cmd: 'cmd.window.settings' },
      },
    } as unknown as TrayState;
    const { f } = await setup(broken);
    const action = screen.getByTestId('subtitle-empty-model-action');
    expect(action).toHaveTextContent(zh['quick.banner.manifest_broken_action']);
    await fireEvent.click(action);
    expect(f.api.quickRun).toHaveBeenCalledWith('cmd.window.settings', undefined);
  });
});

describe('票 133：系统默认输入被虚拟麦占用（MIC-2 / MIC-5 / MIC-6）', () => {
  const taken = {
    ...meeting,
    default_input: { state: 'taken_over', original: 'ready' },
  } as unknown as TrayState;

  it('MIC-6：通话中（占用中）只给一行安静提示，不弹模态；「恢复原输入」走后端动作', async () => {
    const { f } = await setup(taken);
    const row = screen.getByTestId('default-input-notice');
    expect(row).toHaveTextContent(zh['overlay.default_input']);
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(screen.getByTestId('default-input-restore')).toHaveTextContent(zh['overlay.default_input_restore']);
    await fireEvent.click(screen.getByTestId('default-input-restore'));
    expect(f.api.quickRun).toHaveBeenCalledWith('cmd.auto_default.restore', undefined);
  });

  it('MIC-5：横幅被「知道了」收起后，HUD 行仍在', async () => {
    await setup(taken);
    // 横幅住在主窗口（BannerGuide），HUD 行只读同一个 tray 事实，不看“知道了”的会话标记。
    await waitFor(() => expect(screen.getByTestId('default-input-notice')).toBeInTheDocument());
  });

  it('原麦不在了：HUD 文案改说去系统声音设置，动作标签随之改为「打开声音设置」', async () => {
    await setup({ ...meeting, default_input: { state: 'stuck', original: 'gone' } } as unknown as TrayState);
    expect(screen.getByTestId('default-input-notice')).toHaveTextContent(zh['overlay.default_input_gone']);
    expect(screen.getByTestId('default-input-restore')).toHaveTextContent(zh['overlay.default_input_open_settings']);
  });

  it('没记下原麦（unknown）：动作标签同样是「打开声音设置」', async () => {
    await setup({ ...meeting, default_input: { state: 'stuck', original: 'unknown' } } as unknown as TrayState);
    expect(screen.getByTestId('default-input-notice')).toHaveTextContent(zh['overlay.default_input_unknown']);
    expect(screen.getByTestId('default-input-restore')).toHaveTextContent(zh['overlay.default_input_open_settings']);
  });

  it('正常（字段缺省）不占这一行', async () => {
    await setup(meeting);
    expect(screen.queryByTestId('default-input-notice')).toBeNull();
  });
});
