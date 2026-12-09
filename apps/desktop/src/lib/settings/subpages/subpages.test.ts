// 设置二级页（票 32 / 工单 21）：术语表 / 同传箱麦克风指引 / 关于。
// N-1179：快捷键不再是独立二级页，入口跳到高级设置·快捷键标签（热键录入只剩一处）。
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import '@testing-library/jest-dom/vitest';
import MicGuidePage from './MicGuidePage.svelte';
import AboutPage from './AboutPage.svelte';
import type { SubpageServices } from './services';
import type { PackPlanDto, VirtualMicStatusDto } from '$lib/bindings';
import zh from '$lib/i18n/zh-CN.json';

afterEach(cleanup);

export function vmicDto(over: Partial<VirtualMicStatusDto> = {}): VirtualMicStatusDto {
  return {
    state: 'not_installed',
    display_name: 'BlackHole 2ch',
    device_id: null,
    device_name: null,
    target_uid: '',
    target_name: 'BlackHole 2ch',
    acknowledged: false,
    confirmation_pending: false,
    selected_target_missing: false,
    read_only: false,
    devices: [],
    suggestions: [],
    steps: ['安装虚拟麦克风（需要管理员密码）', '装好后重启一次'],
    needs_admin: true,
    official_url: 'https://example.test/driver.pkg',
    restarts: [
      { kind: 'app', command: null, app_can_execute: true },
      { kind: 'audio_service', command: 'sudo killall coreaudiod', app_can_execute: false },
      { kind: 'computer', command: null, app_can_execute: false },
    ],
    ...over,
  };
}

function subpageServices(over: Partial<SubpageServices> = {}): SubpageServices {
  return {
    virtualMicStatus: vi.fn(async () => vmicDto()),
    virtualMicSetTarget: vi.fn(async () => vmicDto({ state: 'ready' })),
    virtualMicAcknowledge: vi.fn(async () =>
      vmicDto({ state: 'ready', acknowledged: true, confirmation_pending: false }),
    ),
    openInstaller: vi.fn(async () => {}),
    openSoundSettings: vi.fn(async () => {}),
    restartApp: vi.fn(async () => {}),
    openLicenses: vi.fn(async () => {}),
    buildInfo: vi.fn(async () => ({ version: '1.2.3', git_sha: 'abc1234', built_at: '2026-11-21T00:00:00Z' })),
    packPlan: vi.fn(async (): Promise<PackPlanDto> => ({
      pack: 'recommended',
      plan: 'recommended',
      slots: [
        { slot: 'vad', model_id: 'vad', origin: 'bundled', status: 'ready' },
        { slot: 'asr', model_id: 'asr', origin: 'bundled', status: 'ready' },
      ],
    })),
    ...over,
  };
}

describe('设置二级页·同传箱麦克风指引（工单 21）', () => {
  it('未装好：四态明确、步骤与管理员提示、[下载并安装] 打开官方下载页', async () => {
    const openInstaller = vi.fn(async () => {});
    render(MicGuidePage, { services: subpageServices({ openInstaller }) });
    await waitFor(() => expect(screen.getByTestId('vmic-block')).toHaveAttribute('data-state', 'not_installed'));
    expect(screen.getByTestId('vmic-state')).toHaveTextContent('还没装好同传箱麦克风');
    expect(screen.getByTestId('vmic-steps')).toBeInTheDocument();
    expect(screen.getByTestId('vmic-steps-admin')).toHaveTextContent('管理员密码');
    expect(screen.getByTestId('vmic-step-0')).toHaveTextContent('安装虚拟麦克风');
    expect(document.body.textContent).not.toContain('已接通');
    await fireEvent.click(screen.getByTestId('vmic-install'));
    expect(openInstaller).toHaveBeenCalledTimes(1);
  });

  it('已就绪：显示设备名与选麦指引，并可打开系统声音设置 / 重新检查', async () => {
    const openSoundSettings = vi.fn(async () => {});
    const virtualMicStatus = vi.fn(async () =>
      vmicDto({
        state: 'ready',
        device_id: 'bh',
        device_name: 'BlackHole 2ch',
        devices: [{ id: 'bh', uid: 'bh-uid', name: 'BlackHole 2ch', transport: 'virtual', known_virtual: true }],
        steps: [],
        needs_admin: false,
      }),
    );
    render(MicGuidePage, { services: subpageServices({ openSoundSettings, virtualMicStatus }) });
    await waitFor(() => expect(screen.getByTestId('vmic-block')).toHaveAttribute('data-state', 'ready'));
    expect(screen.getByTestId('vmic-state')).toHaveTextContent('同传箱麦克风 (BlackHole 2ch) 已可用');
    expect(screen.getByTestId('vmic-pick-hint')).toHaveTextContent(
      '在会议软件的麦克风设置里选「同传箱麦克风 (BlackHole 2ch)」',
    );
    expect(document.body.textContent).not.toContain('已接通');
    await fireEvent.click(screen.getByTestId('vmic-open-sound'));
    expect(openSoundSettings).toHaveBeenCalledTimes(1);
    // openSoundSettings 的异步动作结束后按钮才恢复可点（busy 期间 disabled）。
    await waitFor(() => expect(screen.getByTestId('vmic-recheck')).not.toBeDisabled());
    const before = virtualMicStatus.mock.calls.length;
    await fireEvent.click(screen.getByTestId('vmic-recheck'));
    await waitFor(() => expect(virtualMicStatus).toHaveBeenCalledTimes(before + 1));
  });

  it('读不到设备：四态是 read_failed，可重试，不误报成「还没装好」', async () => {
    let fail = true;
    const virtualMicStatus = vi.fn(async () => {
      if (fail) throw { code: 'E_INTERNAL', user_message: '读不到系统的声音设备，请稍后再试。' };
      return vmicDto();
    });
    render(MicGuidePage, { services: subpageServices({ virtualMicStatus }) });
    expect(await screen.findByTestId('vmic-failed')).toHaveTextContent('读不到系统的声音设备');
    expect(screen.queryByTestId('vmic-state')).toBeNull();
    fail = false;
    await fireEvent.click(screen.getByRole('button', { name: zh['vmic.recheck'] }));
    expect(await screen.findByTestId('vmic-state')).toHaveTextContent('还没装好');
  });

  it('设备可用且未确认 → 进设置给一次性卡；确认后写 ack 且卡片消失', async () => {
    const virtualMicAcknowledge = vi.fn(async () =>
      vmicDto({ state: 'ready', acknowledged: true, confirmation_pending: false }),
    );
    render(
      MicGuidePage,
      {
        services: subpageServices({
          virtualMicAcknowledge,
          virtualMicStatus: vi.fn(async () =>
            vmicDto({ state: 'ready', confirmation_pending: true, acknowledged: false }),
          ),
        }),
      },
    );
    // 确认卡在场时，就地的选麦指引收起：同一动作只由卡片说一次。
    expect(await screen.findByTestId('vmic-confirm-card')).toHaveTextContent('会议软件用上「BlackHole 2ch」了吗？');
    expect(screen.queryByTestId('vmic-pick-hint')).toBeNull();
    expect(document.body.textContent?.match(/在会议软件的麦克风设置里选/g) ?? []).toHaveLength(0);
    await fireEvent.click(screen.getByTestId('vmic-confirm-ok'));
    expect(virtualMicAcknowledge).toHaveBeenCalledTimes(1);
    await waitFor(() => expect(screen.queryByTestId('vmic-confirm-card')).toBeNull());
  });

  it('一次性卡「以后再说」可键盘关闭：卡片消失，不写 ack，选麦指引回来', async () => {
    const virtualMicAcknowledge = vi.fn();
    render(
      MicGuidePage,
      {
        services: subpageServices({
          virtualMicAcknowledge,
          virtualMicStatus: vi.fn(async () =>
            vmicDto({ state: 'ready', confirmation_pending: true, acknowledged: false }),
          ),
        }),
      },
    );
    expect(await screen.findByTestId('vmic-confirm-card')).toBeInTheDocument();
    await fireEvent.click(screen.getByTestId('vmic-confirm-later'));
    await waitFor(() => expect(screen.queryByTestId('vmic-confirm-card')).toBeNull());
    expect(virtualMicAcknowledge).not.toHaveBeenCalled();
    // 卡片收起后仍未确认：选麦指引只剩状态块这一处。
    expect(screen.getByTestId('vmic-pick-hint')).toHaveTextContent(
      '在会议软件的麦克风设置里选「同传箱麦克风 (BlackHole 2ch)」',
    );
    expect(document.body.textContent?.match(/在会议软件的麦克风设置里选/g) ?? []).toHaveLength(1);
  });

  it('选物理输出就地解释「译文会外放」，不调用写配置', async () => {
    const virtualMicSetTarget = vi.fn(async () => vmicDto());
    render(
      MicGuidePage,
      {
        services: subpageServices({
          virtualMicSetTarget,
          virtualMicStatus: vi.fn(async () =>
            vmicDto({
              state: 'ready',
              devices: [
                { id: 'bh', uid: 'bh-uid', name: 'BlackHole 2ch', transport: 'virtual', known_virtual: true },
                { id: 'spk', uid: 'spk-uid', name: 'MacBook Pro Speakers', transport: 'built_in', known_virtual: false },
              ],
            }),
          ),
        }),
      },
    );
    const select = await screen.findByTestId('vmic-select');
    await fireEvent.change(select, { target: { value: 'spk-uid' } });
    expect(screen.getByTestId('vmic-pick-error')).toHaveTextContent('译文会外放');
    expect(virtualMicSetTarget).not.toHaveBeenCalled();
  });

  it('之前选的设备不在了：显示提示并可重选', async () => {
    render(
      MicGuidePage,
      {
        services: subpageServices({
          virtualMicStatus: vi.fn(async () =>
            vmicDto({
              state: 'not_installed',
              target_uid: 'gone-uid',
              target_name: 'Loopback Audio',
              display_name: 'Loopback Audio',
              selected_target_missing: true,
            }),
          ),
        }),
      },
    );
    expect(await screen.findByTestId('vmic-missing-selected')).toHaveTextContent('之前选的设备不在了');
  });

  it('配置指向物理输出：给出「译文会外放」警告，不冒充虚拟麦', async () => {
    render(
      MicGuidePage,
      {
        services: subpageServices({
          virtualMicStatus: vi.fn(async () =>
            vmicDto({
              state: 'not_installed',
              target_uid: 'spk-uid',
              target_name: 'MacBook Pro Speakers',
              display_name: 'MacBook Pro Speakers',
              devices: [
                { id: 'bh', uid: 'bh-uid', name: 'BlackHole 2ch', transport: 'virtual', known_virtual: true },
                { id: 'spk', uid: 'spk-uid', name: 'MacBook Pro Speakers', transport: 'built_in', known_virtual: false },
              ],
            }),
          ),
        }),
      },
    );
    expect(await screen.findByTestId('vmic-physical-target')).toHaveTextContent('译文会外放');
  });

  it('配置只读：提示改不了，不假装成功', async () => {
    render(
      MicGuidePage,
      { services: subpageServices({ virtualMicStatus: vi.fn(async () => vmicDto({ read_only: true })) }) },
    );
    expect(await screen.findByTestId('vmic-read-only')).toHaveTextContent('只读');
    expect(screen.getByTestId('vmic-install')).toBeDisabled();
  });
});

describe('设置二级页·关于（§4.6.5）', () => {
  it('产品名、版本号、两句隐私声明与安装包/模型计划；没有检查更新/诊断包/用量', async () => {
    render(AboutPage, { services: subpageServices() });
    expect(screen.getByTestId('about-product')).toHaveTextContent('同传箱');
    expect(await screen.findByTestId('about-version')).toHaveTextContent('版本 1.2.3 (abc1234)');
    expect(screen.getByTestId('about-privacy')).toHaveTextContent('会议里的声音只在这台电脑上处理，不上传。');
    expect(screen.getByTestId('about-privacy')).toHaveTextContent('翻译和生成总结时，只有文字会发给你选的翻译服务。');
    // 验收 41：关于页能看到包型、计划与每槽来源。
    expect(await screen.findByTestId('about-pack-plan-type')).toHaveTextContent('推荐包');
    expect(screen.getByTestId('about-pack-plan-plan')).toHaveTextContent('推荐计划');
    expect(screen.getByTestId('about-pack-plan-slot-vad')).toHaveTextContent('vad');
    expect(screen.getByTestId('about-pack-plan-slot-vad')).toHaveTextContent('随包');
    expect(screen.getByTestId('about-pack-plan-slot-vad')).toHaveTextContent('已就绪');
    const text = document.body.textContent ?? '';
    for (const banned of ['检查更新', '诊断包', '用量统计']) expect(text).not.toContain(banned);
  });

  it('包/计划读不到时不崩：显示“未知”', async () => {
    const packPlan = vi.fn(async () => null);
    render(AboutPage, { services: subpageServices({ packPlan }) });
    expect(await screen.findByTestId('about-pack-plan-type')).toHaveTextContent('未知');
    expect(screen.getByTestId('about-pack-plan-plan')).toHaveTextContent('未知');
  });

  it('有「第三方许可」入口：点击打开包内 notices，不发网络请求（验收 14）', async () => {
    const openLicenses = vi.fn(async () => {});
    const fetchSpy = vi.spyOn(globalThis, 'fetch');
    render(AboutPage, { services: subpageServices({ openLicenses }) });
    const entry = screen.getByTestId('about-licenses');
    expect(entry).toHaveTextContent('第三方许可');
    await fireEvent.click(entry);
    expect(openLicenses).toHaveBeenCalledTimes(1);
    expect(fetchSpy).not.toHaveBeenCalled();
    fetchSpy.mockRestore();
  });
});
