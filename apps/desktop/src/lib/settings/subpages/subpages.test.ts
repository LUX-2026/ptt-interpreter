// 设置二级页（票 32）：术语表 / 同传箱麦克风指引 / 关于。
// N-1179：快捷键不再是独立二级页，入口跳到高级设置·快捷键标签（热键录入只剩一处）。
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import '@testing-library/jest-dom/vitest';
import MicGuidePage from './MicGuidePage.svelte';
import AboutPage from './AboutPage.svelte';
import type { SubpageServices } from './services';
import type { PackPlanDto } from '$lib/bindings';
import zh from '$lib/i18n/zh-CN.json';

afterEach(cleanup);

function subpageServices(over: Partial<SubpageServices> = {}): SubpageServices {
  return {
    virtualMicStatus: vi.fn(async () => ({
      installed: false,
      display_name: 'BlackHole 2ch',
      steps: ['安装 BlackHole 2ch 驱动（需要管理员密码）', '安装后在会议软件中把麦克风选为 “BlackHole 2ch”'],
      needs_admin: true,
    })),
    openInstaller: vi.fn(async () => {}),
    openSoundSettings: vi.fn(async () => {}),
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

describe('设置二级页·同传箱麦克风指引（§4.6.4 / IA-4）', () => {
  it('未装好：说清重启与装好后去会议软件选麦，[去安装] 打开系统安装器', async () => {
    const openInstaller = vi.fn(async () => {});
    render(MicGuidePage, { services: subpageServices({ openInstaller }) });
    expect(await screen.findByTestId('mic-guide-missing')).toBeInTheDocument();
    expect(screen.getByTestId('mic-guide-state')).toHaveTextContent('还没装好');
    expect(screen.getByTestId('mic-guide-restart')).toHaveTextContent('装完要重启一次才生效');
    expect(screen.getByTestId('mic-guide-select-after')).toHaveTextContent('装好后，在会议软件的麦克风里选「BlackHole 2ch」（即同传箱麦克风）');
    expect(screen.getByTestId('mic-guide-why')).toHaveTextContent('你的译文靠它送进会议');
    // N-1172：平台返回的安装步骤按序呈现，管理员密码先说明。
    expect(screen.getByTestId('mic-guide-steps')).toBeInTheDocument();
    expect(screen.getByTestId('mic-guide-steps-admin')).toHaveTextContent('管理员密码');
    expect(screen.getByTestId('mic-guide-step-0')).toHaveTextContent('安装 BlackHole 2ch 驱动');
    expect(screen.getByTestId('mic-guide-step-1')).toHaveTextContent('把麦克风选为');
    expect(document.body.textContent).not.toContain('已接通');
    await fireEvent.click(screen.getByTestId('mic-guide-install'));
    expect(openInstaller).toHaveBeenCalledTimes(1);
  });

  it('已安装：如实说无法确认会议软件选了哪个麦克风；给打开系统声音设置与重新检查，不写「已接通」', async () => {
    const openSoundSettings = vi.fn(async () => {});
    const virtualMicStatus = vi.fn(async () => ({ installed: true, display_name: 'BlackHole 2ch', steps: [], needs_admin: false }));
    render(MicGuidePage, { services: subpageServices({ openSoundSettings, virtualMicStatus }) });
    expect(await screen.findByTestId('mic-guide-installed')).toBeInTheDocument();
    expect(screen.getByTestId('mic-guide-state')).toHaveTextContent('已安装');
    expect(screen.getByTestId('mic-guide-uncertain')).toHaveTextContent('同传箱无法确认会议软件选用了哪个麦克风');
    expect(screen.getByTestId('mic-guide-guidance')).toHaveTextContent('在会议软件的麦克风里选「BlackHole 2ch」（即同传箱麦克风）');
    expect(document.body.textContent).not.toContain('已接通');
    // 2026-12-03：选麦指引必须写系统真实设备名，否则用户在会议软件里找不到设备。
    expect(document.body.textContent).toContain('BlackHole 2ch');
    await fireEvent.click(screen.getByTestId('mic-guide-open-settings'));
    expect(openSoundSettings).toHaveBeenCalledTimes(1);
    await fireEvent.click(screen.getByTestId('mic-guide-recheck'));
    await waitFor(() => expect(virtualMicStatus).toHaveBeenCalledTimes(2));
  });

  it('读不到设备：显示原因并可重试，不误报成「还没装好」', async () => {
    const err = { code: 'E_INTERNAL', user_message: '读不到系统的声音设备，请稍后再试。', buttons: [], retryable: false, detail: 'rejected:virtual_mic_probe_failed' };
    let fail = true;
    const virtualMicStatus = vi.fn(async () => {
      if (fail) throw err;
      return { installed: false, display_name: 'BlackHole 2ch', steps: [], needs_admin: false };
    });
    render(MicGuidePage, { services: subpageServices({ virtualMicStatus }) });
    expect(await screen.findByTestId('mic-guide-failed')).toHaveTextContent('读不到系统的声音设备');
    expect(screen.queryByTestId('mic-guide-state')).toBeNull();
    fail = false;
    await fireEvent.click(screen.getByRole('button', { name: zh['common.retry'] }));
    expect(await screen.findByTestId('mic-guide-missing')).toBeInTheDocument();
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
