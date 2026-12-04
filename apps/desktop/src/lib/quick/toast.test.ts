import zh from '$lib/i18n/zh-CN.json';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { IpcError } from '$lib/ipc';
import { ToastStore, TOAST_ACTION_MS, TOAST_MS, TOAST_PERSIST, TOAST_UNDO_MAX_MS, TOAST_WARN_MS, type ToastDeps } from './toast.svelte';
import toastJson from '../../../../../tests/fixtures/quick/quick_toast.json';
import type { QuickToast } from './types';

const toastFixture = toastJson as QuickToast & { undo: NonNullable<QuickToast['undo']> };

const deps = (over: Partial<ToastDeps> = {}): ToastDeps => ({
  undo: vi.fn(async () => ({ ok: true, restored: ['lang.peer'], conflicts: [] })),
  open: vi.fn(),
  unmute: vi.fn(async () => {}),
  speakOffReopen: vi.fn(),
  ...over,
});

beforeEach(() => vi.useFakeTimers());
afterEach(() => vi.useRealTimers());

describe('静音提示的 [恢复]（波 4b-E）', () => {
  it('带 action=speak_unmute 时多一个 [恢复]，点击调 unmute 并回一行“已恢复”', async () => {
    const unmute = vi.fn(async () => {});
    const s = new ToastStore(deps({ unmute }));
    s.fromQuickToast({ text: zh['quick.toast.speak_muted_notice'], action: 'speak_unmute' } as QuickToast);
    expect(s.current?.actions.map((a) => a.label)).toEqual([zh['quick.toast.unmute_btn']]);
    await s.current?.actions[0]?.run();
    expect(unmute).toHaveBeenCalledTimes(1);
    expect(s.current?.text).toBe(zh['quick.toast.speak_unmuted']);
  });

  it('恢复失败给一行警告，不静默', async () => {
    const s = new ToastStore(deps({ unmute: vi.fn(async () => Promise.reject(new Error('x'))) }));
    s.fromQuickToast({ text: 'x', action: 'speak_unmute' } as QuickToast);
    await s.current?.actions[0]?.run();
    expect(s.current?.tone).toBe('error');
    expect(s.current?.text).toBe(zh['quick.toast.generic_fail']);
  });

  it('没有 action 的反馈不出现 [恢复]', () => {
    const s = new ToastStore(deps());
    s.fromQuickToast({ text: '字幕已显示' } as QuickToast);
    expect(s.current?.actions).toEqual([]);
  });
});

describe('ToastStore 一行反馈', () => {
  it('时长常量表（D17）：成功 4 秒 / 警告 8 秒 / 带动作 8 秒 / 撤销上限 10 秒 / 错误常驻', () => {
    expect([TOAST_MS, TOAST_WARN_MS, TOAST_ACTION_MS, TOAST_UNDO_MAX_MS, TOAST_PERSIST]).toEqual([4000, 8000, 8000, 10000, 0]);
  });

  it.each([
    ['成功/普通', {}, 4000],
    ['警告', { tone: 'warn' as const }, 8000],
    ['带 [去看看]', { open: 'settings' }, 8000],
    ['带自带按钮', { extra: [{ label: 'x', run: () => {} }] }, 8000],
    ['显式时长（说话人回填 [撤销] 固定 10 秒）', { extra: [{ label: 'x', run: () => {} }], ttlMs: 10000 }, 10000],
    ['带撤销回执（到期 10 秒）', { undo: { op_id: 1, label: 'x', expires_ms: 10000 } }, 10000],
    ['带撤销回执（到期 5 秒：按回执）', { undo: { op_id: 2, label: 'x', expires_ms: 5000 } }, 5000],
  ])('%s：显示 %i 毫秒后自动淡出', (_n, opts, ms) => {
    const s = new ToastStore(deps());
    const item = s.push('字幕已显示', opts as never);
    expect(item.ttlMs).toBe(ms);
    vi.advanceTimersByTime(ms - 100);
    expect(s.current).not.toBeNull();
    vi.advanceTimersByTime(200);
    expect(s.current).toBeNull();
  });

  it('错误常驻：到时间不消失，✕（dismiss）或下一条反馈才替换；带按钮也不自动消失', () => {
    const s = new ToastStore(deps());
    s.push('没能完成', { tone: 'error', open: 'settings' });
    expect(s.current?.ttlMs).toBe(0);
    vi.advanceTimersByTime(60_000);
    expect(s.current?.text).toBe('没能完成');
    s.push('下一条');
    expect(s.current?.text).toBe('下一条');
    vi.advanceTimersByTime(4100);
    expect(s.current).toBeNull();
    s.push('又错了', { tone: 'error' });
    s.dismiss();
    expect(s.current).toBeNull();
  });

  it('失败类反馈（quick_run 失败 / 撤销失败 / 恢复失败）都是错误：常驻，可 ✕', async () => {
    const s = new ToastStore(deps({ undo: vi.fn(async () => Promise.reject(new Error('boom'))), unmute: vi.fn(async () => Promise.reject(new Error('x'))) }));
    s.fromResult({ ok: false, toast: { text: '没成' } });
    expect(s.current).toMatchObject({ tone: 'error', ttlMs: 0 });
    s.fromQuickToast(toastFixture);
    await s.current!.actions[0]!.run();
    expect(s.current).toMatchObject({ tone: 'error', ttlMs: 0 });
    s.fromQuickToast({ text: 'x', action: 'speak_unmute' } as QuickToast);
    await s.current!.actions[0]!.run();
    expect(s.current).toMatchObject({ tone: 'error', ttlMs: 0 });
    vi.advanceTimersByTime(60_000);
    expect(s.current).not.toBeNull();
  });

  it('撤销样例 quick_toast.json 按回执 10 秒到期', () => {
    const s = new ToastStore(deps());
    s.fromQuickToast(toastFixture);
    expect(s.current?.text).toBe(toastFixture.text);
    expect(s.current?.actions.map((a) => a.label)).toEqual([zh['quick.toast.undo_btn']]);
    vi.advanceTimersByTime(9900);
    expect(s.current).not.toBeNull();
    vi.advanceTimersByTime(200);
    expect(s.current).toBeNull();
  });

  it('按钮至多 2 个：撤销 + 去看看', () => {
    const s = new ToastStore(deps());
    s.push('x', { undo: toastFixture.undo as never, open: 'settings/scenes' });
    expect(s.current?.actions).toHaveLength(2);
  });

  it('点撤销调用 quick_undo，成功后换成“已撤销”', async () => {
    const d = deps();
    const s = new ToastStore(d);
    s.fromQuickToast(toastFixture);
    await s.current!.actions[0]!.run();
    expect(d.undo).toHaveBeenCalledWith(7);
    expect(s.current?.text).toBe(zh['quick.toast.undone']);
    expect(s.current?.actions).toHaveLength(0);
  });

  it('撤销有冲突：说明没覆盖；已过期：说明不能撤销；其他失败：通用白话', async () => {
    const s = new ToastStore(deps({ undo: vi.fn(async () => ({ ok: true, restored: [], conflicts: ['a'] })) }));
    s.fromQuickToast(toastFixture);
    await s.current!.actions[0]!.run();
    expect(s.current?.text).toBe(zh['quick.toast.undone_conflicts']);

    const expired = new IpcError({ code: 'E_INTERNAL', user_message: 'x', buttons: [], retryable: false, detail: 'undo_expired' });
    const s2 = new ToastStore(deps({ undo: vi.fn(async () => Promise.reject(expired)) }));
    s2.fromQuickToast(toastFixture);
    await s2.current!.actions[0]!.run();
    expect(s2.current?.text).toBe(zh['quick.toast.undo_expired']);

    const s3 = new ToastStore(deps({ undo: vi.fn(async () => Promise.reject(new Error('boom'))) }));
    s3.fromQuickToast(toastFixture);
    await s3.current!.actions[0]!.run();
    expect(s3.current?.text).toBe(zh['quick.toast.generic_fail']);
  });

  it('撤销恢复了重开键（perf.*）且会中：补「重开应用后生效」；未会中维持原样', async () => {
    const undo = vi.fn(async () => ({ ok: true, restored: ['perf.diarization'], conflicts: [] }));
    const inSession = new ToastStore(deps({ undo, sessionRunning: () => true }));
    inSession.fromQuickToast(toastFixture);
    await inSession.current!.actions[0]!.run();
    expect(inSession.current?.text).toBe(`${zh['quick.toast.undone']}；${zh['quick.toast.restart_note']}`);

    const idle = new ToastStore(deps({ undo }));
    idle.fromQuickToast(toastFixture);
    await idle.current!.actions[0]!.run();
    expect(idle.current?.text).toBe(zh['quick.toast.undone']);
  });

  it('同一 op_id 的反馈只显示一次（quick_run 结果 + scene_changed 回执不重复）', () => {
    const s = new ToastStore(deps());
    s.fromQuickToast(toastFixture);
    s.dismiss();
    s.fromReceipt(toastFixture.undo as never);
    expect(s.current).toBeNull();
  });

  it('quick_run 失败结果：带出路时给“去看看”，文案取后端白话', () => {
    const d = deps();
    const s = new ToastStore(d);
    s.fromResult({ ok: false, toast: { text: '发言功能还没准备好' }, open: { window: 'main', route: 'settings' } });
    expect(s.current?.tone).toBe('error');
    expect(s.current?.actions.map((a) => a.label)).toEqual([zh['quick.toast.open_btn']]);
    void s.current!.actions[0]!.run();
    expect(d.open).toHaveBeenCalledWith('settings');
  });

  it('quick_run 成功且没有文案：不弹；失败且没有文案：通用白话（永远有反馈）', () => {
    const s = new ToastStore(deps());
    s.fromResult({ ok: true });
    expect(s.current).toBeNull();
    s.fromResult({ ok: false });
    expect(s.current?.text).toBe(zh['quick.toast.generic_fail']);
  });

  it('新反馈替换旧反馈并重新计时', () => {
    const s = new ToastStore(deps());
    s.push('一');
    vi.advanceTimersByTime(3000);
    s.push('二');
    vi.advanceTimersByTime(3000);
    expect(s.current?.text).toBe('二');
    vi.advanceTimersByTime(1100);
    expect(s.current).toBeNull();
  });
});

describe('关闭态「保持关闭」后的 [重新选择]（票 11）', () => {
  it('带 action=speak_off_reopen 时多一个 [重新选择]，点击重新打开三选一面板', () => {
    const speakOffReopen = vi.fn();
    const s = new ToastStore(deps({ speakOffReopen }));
    s.fromQuickToast({ text: zh['quick.toast.speak_off_hold'], action: 'speak_off_reopen' } as QuickToast);
    expect(s.current?.actions.map((a) => a.label)).toEqual([zh['quick.toast.reselect_btn']]);
    s.current?.actions[0]?.run();
    expect(speakOffReopen).toHaveBeenCalledTimes(1);
  });
});

describe('提示音耳机守卫（票 71）', () => {
  it('一次性说明经 quick://toast 原样显示，不带按钮', () => {
    const s = new ToastStore(deps());
    s.fromQuickToast({ text: zh['quick.toast.cue_output_not_headphone'] } as QuickToast);
    expect(s.current?.text).toBe('提示音只能从耳机出，已为你关闭（换回耳机后可在设置里打开）。');
    expect(s.current?.actions).toEqual([]);
  });
});
