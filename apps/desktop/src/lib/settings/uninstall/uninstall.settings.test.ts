import zh from '$lib/i18n/zh-CN.json';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { CONFIRM_WORD } from '$lib/privacy/types';
import UninstallPage from './UninstallPage.svelte';
import { afterGuide, canUninstall, confirmSentence, defaultSelection, hasIrreversible, orderPlan, totalSize } from './logic';
import type { UninstallPlanItem } from './types';

afterEach(cleanup);

const GB = 1024 ** 3;
const MB = 1024 ** 2;
const plan: UninstallPlanItem[] = [
  { item: 'driver', path: '/x/driver', size: 5 * MB, default_checked: false },
  { item: 'models', path: '/x/models', size: 2 * GB, default_checked: true },
  { item: 'app_settings', path: '/x/settings', size: 12 * 1024, default_checked: true },
  { item: 'history', path: '/x/history', size: 80 * MB, default_checked: false },
];

describe('settings 卸载页 · 数据去向未读到态', () => {
  it('报告未到/失败时隐私行中性，不出现「会议音频不会离开这台电脑」；重试透传', async () => {
    const onRetryReport = vi.fn();
    render(UninstallPage, { plan, reportFailed: true, onRetryReport });
    const audio = screen.getByTestId('privacy-audio');
    expect(audio).toHaveTextContent(zh['privacy.audio_unread']);
    expect(audio).not.toHaveTextContent('会议音频不会离开这台电脑');
    await fireEvent.click(screen.getByTestId('privacy-audio-retry'));
    expect(onRetryReport).toHaveBeenCalledOnce();
  });
});

describe('settings 卸载逻辑', () => {
  it('按界面顺序排好，默认勾选取后端 default_checked（应用设置、模型）', () => {
    expect(orderPlan(plan).map((p) => p.item)).toEqual(['app_settings', 'models', 'history', 'driver']);
    expect(defaultSelection(plan)).toEqual(['app_settings', 'models']);
  });

  it('模型与不可恢复项（设置/历史）须输入确认词，只有驱动不需要', () => {
    expect(hasIrreversible(['driver'])).toBe(false);
    expect(hasIrreversible(['models'])).toBe(true);
    expect(hasIrreversible(['history'])).toBe(true);
    expect(canUninstall([], CONFIRM_WORD)).toBe(false);
    expect(canUninstall(['models'], '')).toBe(false);
    expect(canUninstall(['models'], CONFIRM_WORD)).toBe(true);
    expect(canUninstall(['driver'], '')).toBe(true);
    expect(canUninstall(['models', 'history'], '')).toBe(false);
    expect(canUninstall(['models', 'history'], '清 除')).toBe(false);
    expect(canUninstall(['models', 'history'], ` ${CONFIRM_WORD} `)).toBe(true);
  });

  it('合计大小与二次确认的一句话', () => {
    expect(totalSize(plan, ['models', 'app_settings'])).toBe(2 * GB + 12 * 1024);
    expect(totalSize(plan, [])).toBeNull();
    const s = confirmSentence(plan, ['models', 'history']);
    expect(s).toContain('模型文件');
    expect(s).toContain('历史记录');
    expect(s).not.toContain('应用设置');
    expect(afterGuide()).toContain('系统设置');
  });
});

describe('settings 卸载页面', () => {
  it('列出可删项与大小；默认只勾选应用设置与模型', () => {
    render(UninstallPage, { plan });
    expect((screen.getByTestId('up-item-app_settings') as HTMLInputElement).checked).toBe(true);
    expect((screen.getByTestId('up-item-models') as HTMLInputElement).checked).toBe(true);
    for (const id of ['history', 'driver']) expect((screen.getByTestId(`up-item-${id}`) as HTMLInputElement).checked, id).toBe(false);
    expect(screen.getByTestId('up-plan')).toHaveTextContent('2.0 GB');
  });

  it('二次确认：先 [卸载…] 再确认；含设置→须输入“清除”才可点；取消回到列表', async () => {
    const onRun = vi.fn().mockResolvedValue(undefined);
    render(UninstallPage, { plan, onRun });
    await fireEvent.click(screen.getByTestId('up-ask'));
    expect(onRun).not.toHaveBeenCalled();
    expect(screen.getByTestId('up-confirm-sentence')).toHaveTextContent('应用设置');
    expect(screen.getByTestId('up-run')).toBeDisabled();
    await fireEvent.input(screen.getByTestId('up-word'), { target: { value: CONFIRM_WORD } });
    expect(screen.getByTestId('up-run')).toBeEnabled();
    await fireEvent.click(screen.getByTestId('up-back'));
    expect(screen.queryByTestId('up-confirm')).toBeNull();
    await fireEvent.click(screen.getByTestId('up-ask'));
    expect((screen.getByTestId('up-word') as HTMLInputElement).value).toBe('');
  });

  it('只选模型也须输入确认词；执行后给出到系统设置移除授权的指引', async () => {
    const onRun = vi.fn().mockResolvedValue(undefined);
    render(UninstallPage, { plan, onRun });
    await fireEvent.click(screen.getByTestId('up-item-app_settings'));
    await fireEvent.click(screen.getByTestId('up-ask'));
    expect(screen.getByTestId('up-run')).toBeDisabled();
    await fireEvent.input(screen.getByTestId('up-word'), { target: { value: CONFIRM_WORD } });
    await fireEvent.click(screen.getByTestId('up-run'));
    await waitFor(() => expect(onRun).toHaveBeenCalledWith(['models'], CONFIRM_WORD));
    expect(screen.getByTestId('up-done')).toBeInTheDocument();
    expect(screen.getByTestId('up-guide')).toHaveTextContent('隐私与安全性');
  });

  it('勾选驱动 → 提示需要管理员密码（由系统弹窗输入，本界面不收集）', async () => {
    render(UninstallPage, { plan, onRun: vi.fn() });
    await fireEvent.click(screen.getByTestId('up-item-driver'));
    await fireEvent.click(screen.getByTestId('up-ask'));
    expect(screen.getByTestId('up-admin')).toHaveTextContent('管理员密码');
    expect(document.querySelector('input[type="password"]')).toBeNull();
  });

  it('未接线 → “还没准备好”；空计划 → 空态', async () => {
    const { unmount } = render(UninstallPage, { plan: [plan[2] as UninstallPlanItem] });
    await fireEvent.click(screen.getByTestId('up-ask'));
    await fireEvent.click(screen.getByTestId('up-run'));
    expect(screen.getByTestId('up-error')).toHaveTextContent(zh['common.not_ready']);
    unmount();
    render(UninstallPage, { plan: [] });
    expect(screen.getByTestId('up-empty')).toBeInTheDocument();
  });

  it('清除数据入口复用 T-0038 的勾选式清除面板（不可恢复项同样要输入“清除”）', async () => {
    const onErase = vi.fn().mockResolvedValue({ cleared: ['audio_cache'], failed: [] });
    render(UninstallPage, { plan, onErase });
    expect(screen.getByTestId('up-clear-data')).toBeInTheDocument();
    expect(screen.getByTestId('privacy-erase')).toBeInTheDocument();
    await fireEvent.click(screen.getByTestId('erase-audio_cache'));
    await fireEvent.click(screen.getByTestId('erase-run'));
    await waitFor(() => expect(onErase).toHaveBeenCalledWith(['audio_cache'], ''));
    await fireEvent.click(screen.getByTestId('erase-history_and_minutes'));
    expect(screen.getByTestId('erase-run')).toBeDisabled();
  });

  it('文案无错误码与术语表外词', () => {
    for (const [k, v] of Object.entries(zh as Record<string, string>).filter(([k]) => k.startsWith('settings.uninstall.'))) {
      expect(v, k).not.toMatch(/E_[A-Z0-9_]+|穿透|ON AIR|档位|熔断|后端|token/i);
    }
    const { container } = render(UninstallPage, { plan });
    expect(container.textContent).not.toMatch(/E_[A-Z]|穿透|ON AIR|档位|熔断|后端/);
  });
});
