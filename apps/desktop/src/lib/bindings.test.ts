// bindings.ts 由 tauri-specta 生成；此处用 mock invoke 验证命令封装与错误形态。
import { beforeEach, describe, expect, it, vi } from 'vitest';

const invoke = vi.fn();
let handler: ((...a: unknown[]) => Promise<unknown>) | null = null;
vi.mock('@tauri-apps/api/core', () => ({
  invoke: (...a: unknown[]) => (handler ? handler(...a) : invoke(...a)),
}));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(), emit: vi.fn(), once: vi.fn() }));

import { commands } from './bindings';

beforeEach(() => {
  invoke.mockReset();
  handler = null;
});

describe('bindings', () => {
  it('getSnapshot 成功返回 ok', async () => {
    invoke.mockResolvedValue({ api_version: 1, state: { listen: 'idle', speak: 'idle' }, gen: { listen: 0, speak: 0 }, seq: 0, session_id: null, tier: null });
    const r = await commands.getSnapshot();
    expect(invoke).toHaveBeenCalledWith('get_snapshot');
    expect(r.status).toBe('ok');
  });

  it('命令 reject 的 AppError 转为 error', async () => {
    const err = { code: 'E_INTERNAL', user_message: 'x', buttons: [], retryable: false, detail: 'not_ready:session_start' };
    // 用普通函数而非 vi.fn 的 rejected 结果，避免 vitest 把被捕获的 rejection 记为失败
    handler = () => Promise.reject(err);
    const r = await commands.sessionStart();
    expect(r.status).toBe('error');
    if (r.status === 'error') expect(r.error.detail).toBe('not_ready:session_start');
  });

  it('openWindow 传参为 kind', async () => {
    invoke.mockResolvedValue(null);
    await commands.openWindow('wizard');
    expect(invoke).toHaveBeenCalledWith('open_window', { kind: 'wizard' });
  });
});
