// 缺项引导横幅：storage 分支（无步骤列表、按钮文案、点击去 settings/history）与 model 分支对照。
import zh from '$lib/i18n/zh-CN.json';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import BannerGuide from './BannerGuide.svelte';
import { QuickController } from './controller.svelte';
import { fakeQuick } from './testkit';
import type { TrayState } from './types';
import trayMeeting from '../../../../../tests/fixtures/quick/tray_state.meeting.json';

afterEach(cleanup);

function controllerWith(
  kind: 'storage' | 'model' | 'perm',
  text: string,
  cmd = 'cmd.window.settings',
) {
  const f = fakeQuick();
  const navigate = vi.fn();
  const c = new QuickController(f.api, f.events, { navigate });
  c.state.applyTray({ ...(trayMeeting as unknown as TrayState), banner: { kind, text, action: { label: 'x', cmd } } });
  return { c, navigate, f };
}

describe('BannerGuide', () => {
  it('storage：显示后端文案，没有步骤列表，按钮“查看数据设置”点击导航 settings/history', async () => {
    const { c, navigate } = controllerWith('storage', zh['quick.banner.storage_full']);
    render(BannerGuide, { controller: c });
    const b = screen.getByTestId('banner-guide');
    expect(b.getAttribute('data-kind')).toBe('storage');
    expect(b).toHaveTextContent(zh['quick.banner.storage_full']);
    expect(b.querySelector('ol')).toBeNull();
    expect(b.querySelector('ol li')).toBeNull();
    const go = screen.getByTestId('banner-guide-go');
    expect(go).toHaveTextContent(zh['quick.banner.storage_action']);
    await fireEvent.click(go);
    expect(navigate).toHaveBeenCalledWith('settings/history');
  });

  it('storage 可“稍后”收起（dismissed 绑定），model 对照有步骤列表且去 settings/models', async () => {
    const s = controllerWith('storage', 'x');
    const { unmount } = render(BannerGuide, { controller: s.c });
    await fireEvent.click(screen.getByTestId('banner-guide-later'));
    expect(screen.queryByTestId('banner-guide')).toBeNull();
    unmount();
    const m = controllerWith('model', '语音模型不完整');
    render(BannerGuide, { controller: m.c });
    expect(screen.getByTestId('banner-guide').querySelectorAll('ol li').length).toBeGreaterThan(0);
    await fireEvent.click(screen.getByTestId('banner-guide-go'));
    expect(m.navigate).toHaveBeenCalledWith('settings/models');
  });

  it('perm：两步说明 + [去授权] 走后端横幅动作（不在前端写死麦克风页）；可“稍后”收起', async () => {
    const p = controllerWith('perm', '还没授权系统声音录制', 'cmd.window.permissions');
    render(BannerGuide, { controller: p.c });
    const g = screen.getByTestId('banner-guide');
    expect(g.getAttribute('data-kind')).toBe('perm');
    expect(g.querySelectorAll('ol li').length).toBe(2);
    await fireEvent.click(screen.getByTestId('banner-guide-go'));
    // spec/ipc/10 ⑬：权限横幅的唯一出路是后端给的 cmd（向导权限步骤，同时覆盖麦克风与系统声音）。
    expect(p.f.api.quickRun).toHaveBeenCalledWith('cmd.window.permissions', undefined);
    expect(p.f.api.openPermSettings).not.toHaveBeenCalled();
    await fireEvent.click(screen.getByTestId('banner-guide-later'));
    expect(screen.queryByTestId('banner-guide')).toBeNull();
  });

  it('perm · 系统声音横幅同样走后端动作，不被送去麦克风设置页', async () => {
    const p = controllerWith('perm', zh['quick.banner.perm_system_audio'], 'cmd.window.permissions');
    render(BannerGuide, { controller: p.c });
    expect(screen.getByTestId('banner-guide')).toHaveTextContent(zh['quick.banner.perm_system_audio']);
    await fireEvent.click(screen.getByTestId('banner-guide-go'));
    expect(p.f.api.quickRun).toHaveBeenCalledWith('cmd.window.permissions', undefined);
    expect(p.f.api.openPermSettings).not.toHaveBeenCalled();
    expect(p.navigate).not.toHaveBeenCalled();
  });

  it('“稍后”收起后焦点回到页面主内容区，不留在被移除的按钮上', async () => {
    const main = document.createElement('main');
    main.dataset.testid = 'main-content';
    main.tabIndex = -1;
    document.body.appendChild(main);
    const p = controllerWith('model', '语音模型不完整');
    render(BannerGuide, { controller: p.c });
    await fireEvent.click(screen.getByTestId('banner-guide-later'));
    await waitFor(() => expect(document.activeElement).toBe(main));
    main.remove();
  });
});
