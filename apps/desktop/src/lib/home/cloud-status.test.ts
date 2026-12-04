// 复核 05 P2：`cloud_status` 刷新可能乱序返回；界面只接受最新一次请求的结果，
// 否则先发后到的旧响应会把刚配置好的云端可用性退回旧值（首页方案控件跟着闪）。
import { describe, expect, it, vi } from 'vitest';
import type { CloudStatusDto } from '$lib/bindings';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(async () => null) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}), emit: vi.fn(), once: vi.fn(), emitTo: vi.fn() }));

import { QuickController } from '$lib/quick/controller.svelte';
import { fakeQuick } from '$lib/quick/testkit';
import { HomeStore } from './home.svelte';
import { fakeHome } from './testkit';

const status = (available: boolean): CloudStatusDto => ({
  gemini: { available, reason: available ? null : 'key_missing' },
  doubao: { available: false, reason: 'key_missing' },
});

describe('HomeStore.refreshCloudStatus', () => {
  it('只接受最新一次请求：先发后到的旧响应不得回退界面', async () => {
    const q = fakeQuick();
    const controller = new QuickController(q.api, q.events);
    let resolveFirst!: (v: CloudStatusDto | null) => void;
    let resolveSecond!: (v: CloudStatusDto | null) => void;
    const h = fakeHome();
    const first = new Promise<CloudStatusDto | null>((resolve) => {
      resolveFirst = resolve;
    });
    const second = new Promise<CloudStatusDto | null>((resolve) => {
      resolveSecond = resolve;
    });
    h.api.cloudStatus = vi
      .fn()
      .mockImplementationOnce(() => first)
      .mockImplementationOnce(() => second);
    const home = new HomeStore(h.api, controller);

    const p1 = home.refreshCloudStatus();
    const p2 = home.refreshCloudStatus();
    resolveSecond(status(true));
    await p2;
    expect(home.cloudStatus?.gemini.available).toBe(true);

    resolveFirst(status(false));
    await p1;
    expect(home.cloudStatus?.gemini.available).toBe(true);
  });
});
