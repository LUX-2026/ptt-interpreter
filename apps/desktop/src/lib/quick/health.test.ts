import zh from '$lib/i18n/zh-CN.json';
import { describe, expect, it } from 'vitest';
import { asSysPerm, healthNotice } from './health';
import fixtureIdle from '../../../../../tests/fixtures/quick/listen_health.idle.json';
import fixturePermLost from '../../../../../tests/fixtures/quick/listen_health.perm_lost.json';
import fixtureSilent from '../../../../../tests/fixtures/quick/listen_health.silent_frames.json';
import fixtureTooQuiet from '../../../../../tests/fixtures/quick/listen_health.too_quiet.json';
import fixtureAsr from '../../../../../tests/fixtures/quick/listen_health.asr_down.json';
import fixtureCaptureFailed from '../../../../../tests/fixtures/quick/listen_health.capture_failed.json';
import fixtureSharing from '../../../../../tests/fixtures/quick/listen_health.sharing_hidden.json';

describe('听不到声音的分类提示（UI设计 §22.4）', () => {
  it('ok 不提示', () => {
    expect(healthNotice('ok')).toBeNull();
  });

  it('idle 只是等待态：一句说明、没有按钮', () => {
    const n = healthNotice('idle')!;
    expect(n.tone).toBe('info');
    expect(n.textKey).toBe('quick.health.idle');
    expect(n.buttons).toEqual([]);
    expect(zh['quick.health.idle']).toContain('等待对方说话');
  });

  it('playback_paused 是外放降级的正常保护：一句「播报中 · 已暂停收听」、没有按钮', () => {
    const n = healthNotice('playback_paused')!;
    expect(n.tone).toBe('info');
    expect(n.textKey).toBe('quick.health.playback_paused');
    expect(n.buttons).toEqual([]);
    expect(zh['quick.health.playback_paused']).toBe('播报中 · 已暂停收听');
  });

  it('样例里的各类都有文案，且至多 2 个按钮', () => {
    for (const f of [fixturePermLost, fixtureSilent, fixtureTooQuiet, fixtureAsr, fixtureCaptureFailed, fixtureSharing]) {
      const n = healthNotice(f.kind as 'perm_lost');
      expect(n, f.kind).not.toBeNull();
      expect(n!.buttons.length).toBeGreaterThanOrEqual(1);
      expect(n!.buttons.length).toBeLessThanOrEqual(2);
      expect((zh as Record<string, string>)[n!.textKey!]).toBeTruthy();
      for (const b of n!.buttons) expect((zh as Record<string, string>)[b.labelKey]).toBeTruthy();
    }
    // 空闲同样有文案（无按钮）
    expect((zh as Record<string, string>)[healthNotice(fixtureIdle.kind as 'idle')!.textKey!]).toBeTruthy();
  });

  it('perm_lost：重新检测 + 检查授权；asr_down：重试 + 修复；sharing_hidden：显示字幕', () => {
    expect(healthNotice('perm_lost')!.buttons.map((b) => b.action)).toEqual([
      { type: 'run', id: 'cmd.listen.recheck' },
      { type: 'perm', kind: 'system_audio' },
    ]);
    expect(healthNotice('asr_down')!.buttons.map((b) => b.action)).toEqual([
      { type: 'run', id: 'cmd.listen.recheck' },
      { type: 'open', route: 'settings/models' },
    ]);
    expect(healthNotice('sharing_hidden')!.buttons.map((b) => b.action)).toEqual([
      { type: 'run', id: 'toggle.subtitle_visible' },
    ]);
  });

  it('silent_frames / capture_failed：重新检测与检查音量都在，不给死胡同；检查音量落到设置「声音」', () => {
    expect(healthNotice('silent_frames')!.buttons.map((b) => b.action)).toEqual([
      { type: 'open', route: 'settings/voice' },
      { type: 'run', id: 'cmd.listen.recheck' },
    ]);
    expect(healthNotice('capture_failed')!.buttons.map((b) => b.action)).toEqual([
      { type: 'run', id: 'cmd.listen.recheck' },
      { type: 'open', route: 'settings/voice' },
    ]);
  });

  it('too_quiet 可忽略：检查音量 + 忽略；检查音量落到设置「声音」', () => {
    const n = healthNotice('too_quiet')!;
    expect(n.buttons[0]!.action).toEqual({ type: 'open', route: 'settings/voice' });
    expect(n.buttons[1]!.action).toEqual({ type: 'dismiss' });
    expect((zh as Record<string, string>)[n.textKey!]).toContain('安静');
  });

  it('每一类故障都有“下一步”按钮（无死胡同）：至少一个 run 或 open；idle 除外', () => {
    for (const k of ['perm_lost', 'silent_frames', 'too_quiet', 'asr_down', 'capture_failed', 'sharing_hidden'] as const) {
      expect(healthNotice(k)!.buttons.some((b) => b.action.type !== 'dismiss')).toBe(true);
    }
  });

  it('文案白话：不含错误码、术语', () => {
    for (const [k, v] of Object.entries(zh as Record<string, string>)) {
      if (!k.startsWith('quick.health.')) continue;
      expect(v, k).not.toMatch(/E_[A-Z]|ON AIR|穿透|tap|VAD/);
    }
  });

  it('perm_lost 按系统声音权限细分（N-789）：没授权直说 + 打开系统设置；已授权没生效给重开/移除再添加', () => {
    for (const p of ['denied', 'not_determined', 'needs_system_settings'] as const) {
      const n = healthNotice('perm_lost', p)!;
      expect(n.sub).toBe('no_perm');
      expect(n.textKey).toBe('quick.health.no_perm');
      expect(n.buttons.map((b) => b.action)).toEqual([{ type: 'perm', kind: 'system_audio' }, { type: 'run', id: 'cmd.listen.recheck' }]);
    }
    const g = healthNotice('perm_lost', 'granted')!;
    expect(g.sub).toBe('stale_perm');
    expect(zh['quick.health.perm_stale' as keyof typeof zh]).toMatch(/重开.*移除再添加/);
    expect(g.buttons[0]!.action).toEqual({ type: 'perm', kind: 'system_audio' });
    // 查不到/不适用：沿用泛化文案；其他分类不受影响
    expect(healthNotice('perm_lost', null)!.sub).toBeUndefined();
    expect(healthNotice('perm_lost', 'not_applicable')!.sub).toBeUndefined();
    expect(healthNotice('too_quiet', 'denied')!.kind).toBe('too_quiet');
    expect(asSysPerm('not_ready:perms_check')).toBeNull();
    expect(asSysPerm('denied')).toBe('denied');
  });
});
