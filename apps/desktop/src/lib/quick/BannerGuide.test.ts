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

describe('票 133：系统默认输入被虚拟麦占用（MIC-2 / MIC-5）', () => {
  function stuck(original: 'ready' | 'gone' | 'unknown' = 'ready') {
    const f = fakeQuick();
    const navigate = vi.fn();
    const c = new QuickController(f.api, f.events, { navigate });
    c.state.applyTray({
      ...(trayMeeting as unknown as TrayState),
      default_input: { state: 'stuck', original },
      banner: {
        kind: 'default_input',
        text: zh[
          original === 'gone'
            ? 'quick.banner.default_input_gone'
            : original === 'unknown'
              ? 'quick.banner.default_input_unknown'
              : 'quick.banner.default_input'
        ],
        action: { label: zh['quick.banner.default_input_action'], cmd: 'cmd.auto_default.restore' },
      },
    });
    return { c, navigate, f };
  }

  it('MIC-2：显示事实与「恢复原输入」，点击走后端 restore 动作', async () => {
    const s = stuck();
    render(BannerGuide, { controller: s.c });
    const b = screen.getByTestId('banner-guide');
    expect(b.getAttribute('data-kind')).toBe('default_input');
    expect(b).toHaveTextContent(zh['quick.banner.default_input']);
    expect(screen.getByTestId('banner-guide-go')).toHaveTextContent(zh['quick.banner.default_input_action']);
    await fireEvent.click(screen.getByTestId('banner-guide-go'));
    expect(s.f.api.quickRun).toHaveBeenCalledWith('cmd.auto_default.restore', undefined);
    expect(s.navigate).not.toHaveBeenCalled();
  });

  it('MIC-5：「知道了」记到后端会话，关主窗再开（新控制器）也不再出现', async () => {
    const f = fakeQuick();
    // 假后端：收到 dismiss 后，下一次 tray_state 自己不再带 default_input 横幅。
    let dismissed = false;
    f.api.quickRun.mockImplementation(async (id: string) => {
      if (id === 'cmd.auto_default.dismiss') dismissed = true;
      return { ok: true };
    });
    const tray = {
      ...(trayMeeting as unknown as TrayState),
      banner: {
        kind: 'default_input' as const,
        text: zh['quick.banner.default_input'],
        action: { label: zh['quick.banner.default_input_action'], cmd: 'cmd.auto_default.restore' },
      },
    };
    const first = new QuickController(f.api, f.events, { navigate: vi.fn() });
    first.state.applyTray(tray);
    const mounted = render(BannerGuide, { controller: first });
    const later = screen.getByTestId('banner-guide-later');
    expect(later).toHaveTextContent(zh['quick.banner.default_input_dismiss']);
    await fireEvent.click(later);
    expect(f.api.quickRun).toHaveBeenCalledWith('cmd.auto_default.dismiss', undefined);
    mounted.unmount();

    // 关主窗再开 = 新控制器/新 store；后端按自己的会话状态给 tray（横幅已收起）。
    const reopened = new QuickController(f.api, f.events, { navigate: vi.fn() });
    reopened.state.applyTray({ ...tray, banner: dismissed ? null : tray.banner });
    render(BannerGuide, { controller: reopened });
    expect(screen.queryByTestId('banner-guide')).toBeNull();
  });

  it('原麦不在了：文案说明原麦不在了，动作「打开声音设置」', async () => {
    const s = stuck('gone');
    render(BannerGuide, { controller: s.c });
    const b = screen.getByTestId('banner-guide');
    expect(b).toHaveTextContent(zh['quick.banner.default_input_gone']);
    expect(b).not.toHaveTextContent(zh['quick.banner.default_input']);
    expect(b).not.toHaveTextContent(zh['quick.banner.default_input_unknown']);
    expect(screen.getByTestId('banner-guide-go')).toHaveTextContent(zh['quick.banner.default_input_open_settings']);
  });

  it('没记下原麦（unknown）：文案说明没记下原麦，动作「打开声音设置」', async () => {
    const s = stuck('unknown');
    render(BannerGuide, { controller: s.c });
    const b = screen.getByTestId('banner-guide');
    expect(b).toHaveTextContent(zh['quick.banner.default_input_unknown']);
    expect(b).not.toHaveTextContent(zh['quick.banner.default_input']);
    expect(b).not.toHaveTextContent(zh['quick.banner.default_input_gone']);
    expect(screen.getByTestId('banner-guide-go')).toHaveTextContent(zh['quick.banner.default_input_open_settings']);
  });
});
