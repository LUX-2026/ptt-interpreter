// 录入热键期间的全局热键暂停必须能恢复（波 4b-E）：录入超时、失焦、组件销毁都要通知“结束录入”，否则全局热键会永久失效。
import { cleanup, fireEvent, render } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import ShortcutRecorder from './ShortcutRecorder.svelte';

beforeEach(() => vi.useFakeTimers());
afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

describe('ShortcutRecorder 录入期间暂停全局热键', () => {
  it('开始录入通知暂停；30 秒没有任何按键自动结束并通知恢复', async () => {
    const onRecordingChange = vi.fn();
    const { getByRole } = render(ShortcutRecorder, {
      props: { name: '按住说话', onCommit: vi.fn(), onRecordingChange },
    });
    await fireEvent.click(getByRole('button'));
    expect(onRecordingChange).toHaveBeenLastCalledWith(true);
    vi.advanceTimersByTime(29_000);
    expect(onRecordingChange).toHaveBeenCalledTimes(1);
    vi.advanceTimersByTime(1_500);
    expect(onRecordingChange).toHaveBeenLastCalledWith(false);
  });

  it('失焦即结束录入并恢复', async () => {
    const onRecordingChange = vi.fn();
    const { getByRole } = render(ShortcutRecorder, {
      props: { name: '按住说话', onCommit: vi.fn(), onRecordingChange },
    });
    const button = getByRole('button');
    await fireEvent.click(button);
    await fireEvent.blur(button);
    expect(onRecordingChange).toHaveBeenLastCalledWith(false);
  });

  it('录入中组件销毁也必须恢复', async () => {
    const onRecordingChange = vi.fn();
    const { getByRole, unmount } = render(ShortcutRecorder, {
      props: { name: '按住说话', onCommit: vi.fn(), onRecordingChange },
    });
    await fireEvent.click(getByRole('button'));
    unmount();
    expect(onRecordingChange).toHaveBeenLastCalledWith(false);
  });
});
