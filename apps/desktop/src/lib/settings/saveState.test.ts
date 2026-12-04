// 设置行内保存状态（03 §0.4）：显式按 rowId 归属（N-413）；保存中 ≥300ms 才显示；成功「已保存 ✓」常驻到该行下次改动；
// 8 秒没响应 → “没有响应 [重试]”；失败带原因与重试。
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { SaveStates } from './saveState.svelte';

beforeEach(() => vi.useFakeTimers());
afterEach(() => vi.useRealTimers());

describe('SaveStates', () => {
  it('成功：300ms 后才显示保存中，结束后已保存并常驻到该行下次改动', async () => {
    const s = new SaveStates();
    let release!: () => void;
    const p = s.run(() => new Promise<void>((r) => (release = r)), String, 'set-a');
    expect(s.map['set-a']?.s).toBe('pending');
    vi.advanceTimersByTime(299);
    expect(s.map['set-a']?.s).toBe('pending');
    vi.advanceTimersByTime(1);
    expect(s.map['set-a']?.s).toBe('saving');
    release();
    await p;
    expect(s.map['set-a']?.s).toBe('saved');
    vi.advanceTimersByTime(5000);
    expect(s.map['set-a']?.s).toBe('saved');
    // 下一次改动：先回 pending，再保存成 saved。
    await s.run(async () => 1, String, 'set-a');
    expect(s.map['set-a']?.s).toBe('saved');
  });

  it('快于 300ms 的成功：直接“已保存”，不闪“保存中”', async () => {
    const s = new SaveStates();
    await s.run(async () => 1, String, 'set-fast');
    expect(s.map['set-fast']?.s).toBe('saved');
    vi.advanceTimersByTime(300);
    expect(s.map['set-fast']?.s).toBe('saved');
  });

  it('8 秒没响应：显示“没有响应”，晚到的成功不改行内状态', async () => {
    const s = new SaveStates();
    let release!: () => void;
    const p = s.run(() => new Promise<void>((r) => (release = r)), String, 'set-slow');
    vi.advanceTimersByTime(8000);
    expect(s.map['set-slow']).toMatchObject({ s: 'failed', reason: '没有响应' });
    release();
    await p;
    expect(s.map['set-slow']).toMatchObject({ s: 'failed', reason: '没有响应' });
    expect(s.map['set-slow']?.retry).toBeTypeOf('function');
  });

  it('失败：记原因并重新抛出（调用方回滚），[重试] 再跑一次且可成功', async () => {
    const s = new SaveStates();
    const work = vi.fn().mockRejectedValueOnce(new Error('boom')).mockResolvedValue(undefined);
    await expect(s.run(work, () => '网络不通', 'set-b')).rejects.toThrow('boom');
    expect(s.map['set-b']).toMatchObject({ s: 'failed', reason: '网络不通' });
    s.map['set-b']?.retry?.();
    await vi.advanceTimersByTimeAsync(0);
    expect(work).toHaveBeenCalledTimes(2);
    expect(s.map['set-b']?.s).toBe('saved');
  });

  it('没带 rowId 时直接执行，不记状态（不再靠“最近交互的行”推断）', async () => {
    const s = new SaveStates();
    await s.run(async () => 1, String);
    expect(Object.keys(s.map)).toHaveLength(0);
  });

  it('两行各自独立：A 行保存中不影响 B 行', async () => {
    const s = new SaveStates();
    let releaseA!: () => void;
    const a = s.run(() => new Promise<void>((r) => (releaseA = r)), String, 'row-a');
    await s.run(async () => 1, String, 'row-b');
    vi.advanceTimersByTime(300);
    expect(s.map['row-a']?.s).toBe('saving');
    expect(s.map['row-b']?.s).toBe('saved');
    releaseA();
    await a;
  });
});
