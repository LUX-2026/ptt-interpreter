import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { QuickStateStore, SCENE_FLASH_MS } from './state.svelte';
import type { TrayState } from './types';
import idle from '../../../../../tests/fixtures/quick/tray_state.idle.json';
import meeting from '../../../../../tests/fixtures/quick/tray_state.meeting.json';
import sceneChanged from '../../../../../tests/fixtures/quick/scene_changed.json';
import sceneChangedNoReceipt from '../../../../../tests/fixtures/quick/scene_changed.no_receipt.json';
import permLost from '../../../../../tests/fixtures/quick/listen_health.perm_lost.json';

const tray = (j: unknown) => j as TrayState;

beforeEach(() => vi.useFakeTimers());
afterEach(() => vi.useRealTimers());

describe('QuickStateStore', () => {
  it('收到 tray_state 后派生场景名、是否改动、热键显示串', () => {
    const s = new QuickStateStore();
    expect(s.sceneName).toBeNull();
    s.applyTray(tray(meeting));
    expect(s.sceneName).toBe(tray(meeting).scene.name ?? null);
    expect(s.hotkeys).toEqual(tray(meeting).hotkeys);
  });

  it('tray_state.health 与 listen_health 事件任一变化都更新提示，恢复 ok 自动消失', () => {
    const s = new QuickStateStore();
    s.applyTray(tray(idle));
    expect(s.notice).toBeNull();
    s.onListenHealth(permLost.kind as 'perm_lost');
    expect(s.notice?.kind).toBe('perm_lost');
    s.onListenHealth('ok');
    expect(s.notice).toBeNull();
    s.applyTray({ ...tray(meeting), health: 'asr_down' });
    expect(s.notice?.kind).toBe('asr_down');
  });

  it('只消费 listen_health 的翻译健康事实：translate_broken / tr_fail_streak（不自行累计）', () => {
    const s = new QuickStateStore();
    expect(s.translateBroken).toBe(false);
    expect(s.trFailStreak).toBe(0);
    s.onListenHealth({ kind: 'ok', since_ms: 0, tr_fail_streak: 2, translate_broken: true });
    expect(s.translateBroken).toBe(true);
    expect(s.trFailStreak).toBe(2);
    s.onListenHealth({ kind: 'ok', since_ms: 0, tr_fail_streak: 0, translate_broken: false });
    expect(s.translateBroken).toBe(false);
    expect(s.trFailStreak).toBe(0);
  });

  it('迟到的窗口从 tray_state 快照拿到同一份翻译健康事实', () => {
    const s = new QuickStateStore();
    s.applyTray({ ...tray(meeting), tr_fail_streak: 3, translate_broken: true });
    expect(s.translateBroken).toBe(true);
    expect(s.trFailStreak).toBe(3);
  });

  it('“忽略”只对当前这次生效：恢复正常后再出现仍会提示', () => {
    const s = new QuickStateStore();
    s.onListenHealth('too_quiet');
    s.ignoreHealth();
    expect(s.notice).toBeNull();
    s.onListenHealth('ok');
    s.onListenHealth('too_quiet');
    expect(s.notice?.kind).toBe('too_quiet');
  });

  it('scene_changed：更新场景名并高亮 1.5 秒；首次快照不高亮', () => {
    const s = new QuickStateStore();
    s.applyTray(tray(idle));
    expect(s.flashScene).toBe(false);
    s.onSceneChanged(sceneChanged as never);
    expect(s.sceneName).toBe(sceneChanged.name);
    expect(s.flashScene).toBe(true);
    vi.advanceTimersByTime(SCENE_FLASH_MS - 100);
    expect(s.flashScene).toBe(true);
    vi.advanceTimersByTime(200);
    expect(s.flashScene).toBe(false);
  });

  it('scene_changed 无回执但场景换了（循环切换热键）也高亮并立即换名', () => {
    const s = new QuickStateStore();
    s.applyTray({ ...tray(idle), scene: { current_id: 'builtin.careful', dirty: false, name: '仔细' } });
    s.onSceneChanged({ ...(sceneChangedNoReceipt as object), current_id: 'user.x', name: 'X', dirty: false } as never);
    expect(s.sceneName).toBe('X');
    expect(s.flashScene).toBe(true);
  });

  it('只是“已改动”标记变化不高亮', () => {
    const s = new QuickStateStore();
    s.applyTray({ ...tray(idle), scene: { current_id: 'a', dirty: false, name: 'A' } });
    s.onSceneChanged({ current_id: 'a', dirty: true, name: 'A' });
    expect(s.flashScene).toBe(false);
    expect(s.sceneDirty).toBe(true);
  });

  it('perm_lost 时查一次系统声音权限并细分提示；恢复/换类清掉；失败回到泛化文案（N-789）', async () => {
    vi.useRealTimers();
    const perm = vi.fn(async () => 'denied');
    const api = { trayState: async () => null, permCheck: perm } as never;
    const ev = { trayState: async () => () => {}, listenHealth: async () => () => {}, sceneChanged: async () => () => {}, error: async () => () => {} } as never;
    const s = new QuickStateStore();
    await s.attach(api, ev);
    s.onListenHealth('perm_lost');
    await Promise.resolve();
    await Promise.resolve();
    expect(perm).toHaveBeenCalledWith('system_audio');
    expect(s.notice?.sub).toBe('no_perm');
    s.onListenHealth('ok');
    expect(s.sysPerm).toBeNull();
    perm.mockRejectedValueOnce(new Error('x'));
    s.onListenHealth('perm_lost');
    await Promise.resolve();
    await Promise.resolve();
    expect(s.notice?.kind).toBe('perm_lost');
    expect(s.notice?.sub).toBeUndefined();
  });
});
