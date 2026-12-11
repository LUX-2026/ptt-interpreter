import { describe, expect, it } from 'vitest';
import type { TrayState } from '$lib/quick/types';
import { llmPatch, passthroughPatch, permPatch, trayPatch } from './signals';
import { mergeRects } from '../../windows/overlay/regions';
import { withKey } from '../../windows/overlay/labels';

const tray = (o: Partial<TrayState>) => o as TrayState;

describe('pillSignals', () => {
  it('trayPatch：stopped=output_locked ∪ stopped；muted=顶层 ∪ speak.muted（共用 tray-facts）；speak_mode 三态；undo 回执不算发言撤回窗口', () => {
    expect(trayPatch(null)).toEqual({});
    expect(trayPatch(tray({ output_locked: true, speak: { phase: 'idle', muted: true }, speak_mode: 'off' }))).toMatchObject({ stopped: true, muted: true, speakMode: 'off' });
    // 反向组合：顶层 muted=false 不再掩盖 speak.muted=true（旧实现用 `??` 会漏）。
    expect(trayPatch(tray({ muted: false, speak: { phase: 'idle', muted: true } })).muted).toBe(true);
    expect(trayPatch(tray({ speak_mode: 'hold', undo: { op_id: 1, label: 'x', expires_ms: 1 } })).undoOpen).toBeUndefined();
    expect(trayPatch(tray({ undo_open: true })).undoOpen).toBe(true);
    expect(trayPatch(tray({ speak_mode: 'weird' })).speakMode).toBe('hold');
  });
  it('事件映射：perm 只认麦克风；llm 只认翻译任务；passthrough no_vmic → 驱动缺失', () => {
    expect(permPatch({ kind: 'system_audio', state: 'denied' })).toBeNull();
    expect(permPatch({ kind: 'microphone', state: 'denied' })).toEqual({ micPerm: 'denied' });
    expect(llmPatch({ task: 'asr', backend: 'x', state: 'down', mode: 'm', detail: null })).toBeNull();
    expect(llmPatch({ task: 'translate', backend: 'x', state: 'down', mode: 'm', detail: null })).toEqual({ llm: 'down' });
    expect(passthroughPatch({ state: 'off', reason: 'no_vmic' })).toEqual({ passthrough: 'off', driver: 'missing' });
    expect(passthroughPatch({ state: 'passing', reason: null })).toEqual({ passthrough: 'on', driver: 'ok' });
  });
});

describe('regions / labels', () => {
  it('mergeRects：>64 条合并到 ≤64，且覆盖原矩形', () => {
    const rects = Array.from({ length: 80 }, (_, i) => ({ x: i * 10, y: 0, w: 10, h: 10 }));
    const out = mergeRects(rects);
    expect(out.length).toBeLessThanOrEqual(64);
    expect(Math.max(...out.map((r) => r.x + r.w))).toBe(800);
  });
  it('withKey：有键位填入，没有键位去掉括注', () => {
    expect(withKey('hud.hide', '⌃⌥P')).toBe('隐藏字幕（⌃⌥P 唤回）');
    expect(withKey('hud.hide', undefined)).toBe('隐藏字幕');
  });
});
