// 票 24：高级设置 · 通用。会议中保持唤醒；重新运行引导走真实的 quick_run 动作（与菜单/托盘同一实现）。
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import '@testing-library/jest-dom/vitest';
import GeneralSection from './GeneralSection.svelte';
import type { QuickController } from '$lib/quick/controller.svelte';
import type { ConfigView, PatchFn } from '$lib/settings/types';

afterEach(cleanup);

const cfg = (over: Record<string, unknown> = {}): ConfigView => ({
  power: { prevent_idle_sleep: true },
  ...over,
});

function patchSpy(): { patch: PatchFn; calls: [string, unknown, string | undefined][] } {
  const calls: [string, unknown, string | undefined][] = [];
  const patch: PatchFn = async (path, value, rowId) => {
    calls.push([path, value, rowId]);
  };
  return { patch, calls };
}

function controller(result: { ok: boolean } | null = { ok: true }): QuickController {
  return { run: vi.fn(async () => result) } as unknown as QuickController;
}

describe('通用', () => {
  it('会议中保持唤醒：读写 power.prevent_idle_sleep', async () => {
    const { patch, calls } = patchSpy();
    render(GeneralSection, { props: { view: cfg(), ready: true, patch } });
    expect(screen.getByTestId('set-adv-general-sleep-switch')).toBeChecked();
    await fireEvent.click(screen.getByTestId('set-adv-general-sleep-switch'));
    await waitFor(() =>
      expect(calls[0]).toEqual(['power.prevent_idle_sleep', false, 'set-adv-general-sleep']),
    );
  });

  it('重新运行引导：走真实 cmd.window.wizard，只清流程层与步骤进度，不写自相矛盾的 done/pending', async () => {
    const c = controller();
    const { patch, calls } = patchSpy();
    render(GeneralSection, { props: { view: cfg(), ready: true, patch, controller: c } });
    await fireEvent.click(screen.getByTestId('set-adv-general-onboard-reset'));
    await fireEvent.click(screen.getByTestId('inline-confirm-ok'));
    expect(c.run).toHaveBeenCalledWith('cmd.window.wizard');
    expect(await screen.findByTestId('set-adv-general-onboard-done')).toHaveTextContent('已打开首次引导窗口');
    const onboarding = calls.find(([path]) => path === 'onboarding');
    expect(onboarding).toEqual(['onboarding', { step: 1, guided: false, done_steps: [], later_steps: [] }, 'set-adv-general-onboard']);
    expect(onboarding?.[1]).not.toHaveProperty('done');
    expect(onboarding?.[1]).not.toHaveProperty('pending');
    cleanup();
  });

  it('票 08：打开失败不说成功，就地写白话原因', async () => {
    const c = controller({ ok: false });
    render(GeneralSection, { props: { view: cfg(), ready: true, patch: patchSpy().patch, controller: c } });
    await fireEvent.click(screen.getByTestId('set-adv-general-onboard-btn'));
    expect(await screen.findByTestId('set-adv-general-onboard-failed')).toHaveTextContent('没能打开引导窗口');
    expect(screen.queryByTestId('set-adv-general-onboard-done')).toBeNull();
  });

  it('没有快捷操作控制器：按钮灰显并说明原因', () => {
    render(GeneralSection, { props: { view: cfg(), ready: true, patch: patchSpy().patch } });
    expect(screen.getByTestId('set-adv-general-onboard-btn')).toBeDisabled();
    expect(screen.getByTestId('set-adv-general-onboard-hint')).toBeInTheDocument();
  });

  it('备份与恢复：挂载既有面板并接真实回调；恢复成功把新配置交给上层', async () => {
    const next = cfg({ preset: 'fast' });
    const backup = {
      exportConfig: vi.fn(async () => '{"schema_version":2}'),
      importConfig: vi.fn(async () => ({ kind: 'rejected' as const, issues: [], truncated: false })),
      restore: vi.fn(async () => next),
    };
    const onConfig = vi.fn();
    render(GeneralSection, {
      props: { view: cfg(), ready: true, patch: patchSpy().patch, controller: controller(), backup, onConfig },
    });
    expect(screen.getByTestId('backup-panel')).toBeInTheDocument();
    expect(screen.getByTestId('backup-export')).toBeEnabled();
    expect(screen.getByTestId('backup-import')).toBeEnabled();
    await fireEvent.click(screen.getByTestId('backup-restore'));
    await fireEvent.click(screen.getByTestId('backup-restore-yes'));
    await waitFor(() => expect(backup.restore).toHaveBeenCalledOnce());
    await waitFor(() => expect(onConfig).toHaveBeenCalledWith(next));
  });

  it('未就绪：唤醒开关、引导按钮与备份操作都灰显', () => {
    render(GeneralSection, { props: { view: null, ready: false, patch: patchSpy().patch, controller: controller() } });
    expect(screen.getByTestId('set-adv-general-sleep-switch')).toBeDisabled();
    expect(screen.getByTestId('set-adv-general-onboard-btn')).toBeDisabled();
    expect(screen.getByTestId('backup-export')).toBeDisabled();
  });
});
