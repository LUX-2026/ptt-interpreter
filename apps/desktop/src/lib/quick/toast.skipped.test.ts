import zh from '$lib/i18n/zh-CN.json';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ToastStore, type ToastDeps } from './toast.svelte';

const deps = (over: Partial<ToastDeps> = {}): ToastDeps => ({
  undo: vi.fn(async () => ({ ok: true, restored: [], conflicts: [] })),
  open: vi.fn(),
  unmute: vi.fn(async () => {}),
  speakOffReopen: vi.fn(),
  ...over,
});

beforeEach(() => vi.useFakeTimers());
afterEach(() => vi.useRealTimers());

describe('套场景跳过项的出路按钮（B416）', () => {
  it('backend_missing → [去 AI 服务] 打开 settings/ai；与 [撤销] 共存', () => {
    const open = vi.fn();
    const s = new ToastStore(deps({ open }));
    s.fromResult({
      ok: true,
      toast: { text: '已切到「云」（有 1 项没能套用）', undo: { op_id: 9, label: 'x', expires_ms: 5000 } },
      skipped: [{ key: 'llm.tasks.translate.primary', reason: 'backend_missing' }],
    } as never);
    expect(s.current?.actions.map((a) => a.label)).toEqual([zh['quick.toast.undo_btn'], zh['quick.skip.go_ai']]);
    void s.current?.actions[1]?.run();
    expect(open).toHaveBeenCalledWith('settings/ai');
  });

  it('各 reason 的落点；needs_ack 与无跳过项不出按钮', () => {
    const route = (reason: string) => {
      const open = vi.fn();
      const s = new ToastStore(deps({ open }));
      s.fromResult({ ok: true, toast: { text: 't' }, skipped: [{ key: 'k', reason }] } as never);
      void s.current?.actions[0]?.run();
      return open.mock.calls[0]?.[0] ?? null;
    };
    expect(route('blocked_by_privacy')).toBe('settings/ai');
    expect(route('lang_unsupported')).toBe('settings');
    expect(route('needs_ack')).toBeNull();
    const s = new ToastStore(deps());
    s.fromResult({ ok: true, toast: { text: 't' } } as never);
    expect(s.current?.actions).toEqual([]);
  });
});
