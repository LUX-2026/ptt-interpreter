// 主窗口的快捷操作闭环（T-0050B）：反馈兜底、`quick://open` 导航、缺项引导、热键速查、当前场景卡片。
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { tick } from 'svelte';
import { chains } from '$lib/stores/chains.svelte';
import { QuickController, mainWindowOptions } from '$lib/quick/controller.svelte';
import { fakeQuick } from '$lib/quick/testkit';
import type { AppErrorDto } from '$lib/bindings';
import type { SceneList, TrayState } from '$lib/quick/types';
import trayMeeting from '../../../../../tests/fixtures/quick/tray_state.meeting.json';
import trayIdle from '../../../../../tests/fixtures/quick/tray_state.idle.json';
import sceneListFx from '../../../../../tests/fixtures/quick/scene_list.json';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(async () => null) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}), emit: vi.fn(), once: vi.fn(), emitTo: vi.fn() }));

import MainWindow from './MainWindow.svelte';

const tray = (j: unknown) => j as TrayState;
const loadSetup = async () => ({ onboardingGuided: true, aiConfigured: true });

async function setup(t: TrayState, config: Record<string, unknown> = {}) {
  const f = fakeQuick({ tray: t, scenes: sceneListFx as unknown as SceneList, config });
  // 与生产同一份选项（字幕窗可见时不重复弹反馈）；导航由 MainWindow 自己的 goRoute 处理，这里走 api.openMain 的默认路径
  const quick: QuickController = new QuickController(f.api, f.events, {
    showEventToasts: mainWindowOptions(() => {}, () => quick).showEventToasts,
  });
  render(MainWindow, { quick, loadSetup });
  await waitFor(() => expect(f.api.trayState).toHaveBeenCalled());
  await tick();
  await tick();
  return { f, quick };
}

/** 与生产同一条路：控制器的 navigate 走 `quick://open`，由主窗口自己的 `goRoute` 完成落点。 */
async function setupRouted(t: TrayState) {
  const f = fakeQuick({ tray: t, scenes: sceneListFx as unknown as SceneList, config: {} });
  const quick = new QuickController(f.api, f.events, { navigate: (r) => f.emit.open(r) });
  render(MainWindow, { quick, loadSetup });
  await waitFor(() => expect(f.api.trayState).toHaveBeenCalled());
  await tick();
  await tick();
  return { f };
}

/** 票 24：独立体检页已删除；完整提示条目的组件级用例在 `quick/BannerGuide.test.ts` 与 `quick/HealthNotice.test.ts`。 */

beforeEach(() => {
  location.hash = '';
  chains.reset();
});
afterEach(cleanup);

describe('quick://open 导航', () => {
  it('settings/scenes 旧落点打开常用方案页（票 25）；history 切到历史页', async () => {
    const { f } = await setup(tray(trayMeeting));
    f.emit.open('settings/scenes');
    await waitFor(() => expect(screen.getByTestId('scenes-page')).toBeTruthy());
    await waitFor(() => expect(location.hash).toBe('#/settings/sub/scenes'));
    f.emit.open('history');
    await waitFor(() => expect(screen.queryByTestId('settings-page')).toBeNull());
    f.emit.open('settings');
    await waitFor(() => expect(screen.getByTestId('settings-shell')).toBeTruthy());
    f.emit.open('home');
    await waitFor(() => expect(screen.getByTestId('home-page')).toBeTruthy());
  });

  it('未识别的落点不报错、停在原页', async () => {
    const { f } = await setup(tray(trayMeeting));
    f.emit.open('settings/nope');
    await tick();
    expect(screen.getByTestId('home-page')).toBeTruthy();
  });
});

// 旧首页 hero「一句原因 + 徽标计数」随票 25 退役：原因与「还有 N 项」由三页常驻的全局状态条承载
// （见 status-bar.test.ts），首页只留配置 + 设备状态六组。

// 票 24：缺项横幅不再承载于独立体检页；组件级用例见 `quick/BannerGuide.test.ts`（perm/model/vmic 分支）。
describe('缺项横幅（票 22 接线）', () => {
  it('tray.banner 在主窗顶部渲染一条，「稍后」可键盘收起', async () => {
    const t = {
      ...tray(trayMeeting),
      banner: {
        kind: 'perm',
        text: '还没允许录制系统声音，听不到对方说话',
        action: { label: '去授权', cmd: 'cmd.window.permissions' },
      },
    } as TrayState;
    await setup(t);
    const b = await screen.findByTestId('banner-guide');
    expect(b).toHaveTextContent('还没允许录制系统声音');
    const later = screen.getByTestId('banner-guide-later');
    later.focus();
    await fireEvent.click(later);
    await waitFor(() => expect(screen.queryByTestId('banner-guide')).toBeNull());
  });
});
describe('反馈兜底与听不到声音提示', () => {
  it('字幕窗不可见时，后端反馈在主窗口右下角显示；可见时不重复', async () => {
    const hidden = { ...tray(trayMeeting), toggles: { ...tray(trayMeeting).toggles, overlay_visible: false } };
    const { f } = await setup(hidden);
    f.emit.toast({ text: '已暂停旁听', undo: null });
    await tick();
    expect(screen.getByTestId('toast').textContent).toContain('已暂停旁听');
  });

  it('字幕窗可见（overlay_visible:true）时，后端反馈不在主窗口重复弹出', async () => {
    const { f } = await setup(tray(trayMeeting));
    expect(tray(trayMeeting).toggles.overlay_visible).toBe(true);
    f.emit.toast({ text: '已暂停旁听', undo: null });
    await tick();
    expect(screen.queryByTestId('toast')).toBeNull();
  });
});

describe('运行时提示行（N-1293）: 设备状态页顶部与字幕窗同源', () => {
  const error = (code: string, user_message: string): AppErrorDto => ({
    code,
    user_message,
    buttons: [],
    retryable: false,
    detail: null,
  });

  it('error 事件在设备状态页出现同一条 HealthNotice；切到历史页不在，回来仍在', async () => {
    const { f } = await setup(tray(trayIdle));
    expect(screen.queryByTestId('health-notice')).toBeNull();
    f.emit.error(error('E_LISTEN_ROOM_LOST', '房间麦克风不在了，同室收音已停（没有自动换设备）'));
    await waitFor(() => expect(screen.getByTestId('health-notice')).toHaveTextContent('房间麦克风不在了'));
    f.emit.open('history');
    await waitFor(() => expect(screen.queryByTestId('health-notice')).toBeNull());
    f.emit.open('home');
    await waitFor(() => expect(screen.getByTestId('health-notice')).toBeTruthy());
  });

  it('自动切换默认输入还原失败：提示行的「重新选择」直达输入设备行（导航清参、行高亮、下拉聚焦）', async () => {
    const { f } = await setupRouted(tray(trayMeeting));
    f.emit.error(error('E_AUTO_DEFAULT_RESTORE', '没能还原原来的默认输入设备'));
    await waitFor(() => expect(screen.getByTestId('health-notice')).toHaveTextContent('没能还原原来的默认输入设备'));
    const action = screen.getAllByTestId('health-action')[0]!;
    expect(action).toHaveTextContent('重新选择');
    await fireEvent.click(action);
    await waitFor(() => expect(location.hash).toBe('#/home'));
    const row = document.querySelector('[data-device-input-row]') as HTMLElement;
    // 票 13：首页六组等配置首读落定后才渲染，落点定位在随后的 tick 里执行；等它真正落到行上再断言。
    await waitFor(() => expect(row.dataset.flash).toBe('1'));
    expect(document.activeElement).toBe(screen.getByTestId('device-input-select'));
  });
});

describe('首页是控制中心（V2-9a，取代旧“会议页控制中心”）', () => {
  it('主窗口不再有页脚静音开关（§1.7 无吸底页脚）；静音入口归快捷面板', async () => {
    const { f } = await setup(tray(trayIdle));
    expect(screen.queryByTestId('footer-mute')).toBeNull();
    expect(screen.queryByTestId('sticky-footer')).toBeNull();
    // tray 仍携带 muted 供面板/菜单使用，主窗口不再自行渲染该控件
    f.emit.tray({ ...tray(trayIdle), speak: { phase: 'idle', muted: true } });
    await tick();
    expect(screen.queryByTestId('footer-mute')).toBeNull();
  });
});

// 以下旧用例随旧“会议页”退役，去向（08 计划 V2-9a 范围未含，不是删断言过关）：
//  · 听卡 暂停/继续（cmd.listen.pause_toggle）、听/说卡禁用态、热键速查（hotkey-row-*）→ V2-10e 快捷键标签的键位表 + 字幕窗手柄条（2b）已有同名动作；
//  · 当前场景卡片（current-scene-*）→ V2-13 设置·高级·常用方案（旧 ScenesPage 测试仍在；该卡片组件已于 V2-14 退役并删除）；
//  · “本场已保存 · 查看”（last-meeting）→ 被记录开关的停止回执 toast + 脚注“上次记录”取代（HomePage.test.ts「记录开关」组）。
