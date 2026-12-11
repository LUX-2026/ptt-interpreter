// 票 02「前端显示真值表」：同一个后端事实（全停 / 静音）只允许一份读取公式。
// 本文件钉死三件事：
// 1. 旧快照字段（output_locked / stopped、muted / speak.muted）任意一个为真都要被认出来；
// 2. 状态胶囊与字幕窗输出暂停提示两处显示（以及首页 store 字段）对同一份 tray 结论一致；
// 3. 反向组合（顶层 false + speak.muted true）不再出现「胶囊说不静音、字幕窗说静音」的分叉。
import { describe, expect, it } from 'vitest';
import { derivePill } from '$lib/pill/pill';
import { trayPatch } from '$lib/pill/signals';
import { outputPauseView } from '$lib/quick/outputPause';
import { outputStopped, speakMuted } from './tray-facts';

/** 只喂本测试关心的字段，模拟真实 tray_state 的最小形状。 */
const tray = (o: Record<string, unknown>) => o as never;

describe('全停事实：output_locked ∪ stopped，三处显示同源', () => {
  it('output_locked=true（新快照）→ 状态条事实、胶囊、输出暂停提示同时说「全停」', () => {
    const t = tray({ output_locked: true, stopped: false, meeting_active: true, hotkeys: {}, speak: { muted: false } });
    expect(outputStopped(t)).toBe(true);
    expect(trayPatch(t).stopped).toBe(true);
    expect(outputPauseView(t)?.kind).toBe('panic');
    expect(derivePill({ stopped: outputStopped(t) }).k).toBe('stopped');
  });

  it('只有 stopped=true（旧快照）→ 结论相同，不因字段改名漏判', () => {
    const t = tray({ output_locked: false, stopped: true, meeting_active: true, hotkeys: {}, speak: { muted: false } });
    expect(outputStopped(t)).toBe(true);
    expect(trayPatch(t).stopped).toBe(true);
    expect(outputPauseView(t)?.kind).toBe('panic');
  });

  it('两个字段都假 → 三处都不显示全停', () => {
    const t = tray({ output_locked: false, stopped: false, meeting_active: true, hotkeys: {}, speak: { muted: false } });
    expect(outputStopped(t)).toBe(false);
    expect(trayPatch(t).stopped).toBe(false);
    expect(outputPauseView(t)).toBeNull();
  });
});

describe('静音事实：顶层 muted ∪ speak.muted，三处显示同源', () => {
  it('顶层 muted=true、speak.muted=false：胶囊与输出暂停都显示静音（旧实现这里两处不一致）', () => {
    const t = tray({ muted: true, speak: { muted: false }, meeting_active: true, hotkeys: {} });
    expect(speakMuted(t)).toBe(true);
    expect(trayPatch(t).muted).toBe(true);
    expect(outputPauseView(t)?.kind).toBe('muted');
    expect(derivePill({ muted: speakMuted(t) }).k).toBe('mute_user');
  });

  it('反向：顶层 muted=false、speak.muted=true 仍是静音，不因顶层默认值掩盖真实状态', () => {
    const t = tray({ muted: false, speak: { muted: true }, meeting_active: true, hotkeys: {} });
    expect(speakMuted(t)).toBe(true);
    expect(trayPatch(t).muted).toBe(true);
    expect(outputPauseView(t)?.kind).toBe('muted');
  });

  it('两个字段都假 → 三处都不显示静音', () => {
    const t = tray({ muted: false, speak: { muted: false }, meeting_active: true, hotkeys: {} });
    expect(speakMuted(t)).toBe(false);
    expect(trayPatch(t).muted).toBe(false);
    expect(outputPauseView(t)).toBeNull();
  });

  it('全停优先于静音：两个事实同时为真时输出暂停提示说「全停」', () => {
    const t = tray({ output_locked: true, muted: true, speak: { muted: true }, meeting_active: true, hotkeys: { panic: '⌃⌥X' } });
    expect(outputPauseView(t)?.kind).toBe('panic');
  });
});
