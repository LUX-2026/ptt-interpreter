// 只读下首页写配置被拒：toast 与顶部只读横幅同一条原因（config_read_only / store_read_only），不显示通用失败。
import { afterEach, describe, expect, it, vi } from 'vitest';
import zh from '$lib/i18n/zh-CN.json';
import { IpcError } from '$lib/ipc';
import { QuickController } from '$lib/quick/controller.svelte';
import { fakeQuick } from '$lib/quick/testkit';
import { readOnlyBannerText, setReadOnlyInfo } from '$lib/read-only';
import { HomeStore } from './home.svelte';
import { fakeHome } from './testkit';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(async () => null) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}), emit: vi.fn(), once: vi.fn(), emitTo: vi.fn() }));

afterEach(() => setReadOnlyInfo(null));

const dto = (detail: string) => ({
  code: 'E_INTERNAL',
  user_message: '保存失败，请重试。',
  buttons: [],
  retryable: false,
  detail,
});

function setup() {
  const q = fakeQuick();
  const controller = new QuickController(q.api, q.events);
  const home = new HomeStore(fakeHome().api, controller);
  return { q, controller, home };
}

describe('首页写入被只读拒绝', () => {
  it('patchConfig 显示与横幅同一条原因，不显示通用失败', async () => {
    const { q, controller, home } = setup();
    setReadOnlyInfo({ reason: 'newer_version', found: 99 });
    vi.mocked(q.api.setConfig).mockRejectedValueOnce(new IpcError(dto('config_read_only')));

    const ok = await home.patchConfig({ subtitle: { enabled: true } });

    expect(ok).toBe(false);
    expect(controller.toasts.current?.text).toBe(readOnlyBannerText('newer_version'));
    expect(controller.toasts.current?.text).not.toContain('保存失败');
    expect(controller.toasts.current?.text).not.toBe(zh['quick.toast.generic_fail']);
  });

  it('store_read_only（记录开关）同样给出横幅原因', async () => {
    const { q, controller, home } = setup();
    setReadOnlyInfo({ reason: 'migration_failed' });
    vi.mocked(q.api.setConfig).mockRejectedValueOnce(new IpcError(dto('store_read_only')));

    await home.patchConfig({ run: { enabled: true } });

    expect(controller.toasts.current?.text).toBe(readOnlyBannerText('migration_failed'));
    expect(controller.toasts.current?.text).not.toBe(zh['quick.toast.generic_fail']);
  });

  it('非只读错误行为不变：仍显示通用失败', async () => {
    const { q, controller, home } = setup();
    setReadOnlyInfo({ reason: 'newer_version' });
    vi.mocked(q.api.setConfig).mockRejectedValueOnce(new Error('boom'));

    await home.patchConfig({ subtitle: { enabled: true } });

    expect(controller.toasts.current?.text).toBe(zh['quick.toast.generic_fail']);
    expect(controller.toasts.current?.text).not.toBe(readOnlyBannerText('newer_version'));
  });
});
