// 票 10 / 票 47：快捷面板运行组——关运行立即执行（不二次确认）、七态「未运行」、设备组与出口仍可用、撤销恢复运行。
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { deriveSharedState, type SharedDerivedInput } from '$lib/stores/shared-derived';
import RunGroup from './RunGroup.svelte';
import {
  deviceHintVisible,
  groupMuted,
  runActionKey,
  sevenStateText,
} from './panel-model';

const input = (runEnabled: boolean, over: Partial<SharedDerivedInput> = {}): SharedDerivedInput => ({
  runEnabled,
  consumers: {
    subtitle: { on: true, available: true },
    listen_voice: { on: false, available: true },
    record: { on: false, available: true },
    minutes: { on: false, available: true },
  },
  speakMode: 'hold',
  vmicMissing: false,
  problems: {
    sharing: false,
    restricted: false,
    permissionUnknown: false,
    translateDown: false,
    setupIncomplete: false,
  },
  ...over,
});

afterEach(cleanup);

describe('运行组纯判据', () => {
  it('动作词是「停止运行 / 开始运行」（UX-4）', () => {
    expect(runActionKey(true)).toBe('panel.run.stop');
    expect(runActionKey(false)).toBe('panel.run.start');
  });

  it('运行关时听 / 说 / 记 / 语言 / 术语表置灰；设备组与出口例外（U-07 / 出口始终可达）', () => {
    expect(groupMuted(false, 'device')).toBe(false);
    expect(groupMuted(false, 'exit')).toBe(false);
    for (const g of ['listen', 'speak', 'record', 'language', 'glossary'] as const) {
      expect(groupMuted(false, g)).toBe(true);
    }
    expect(groupMuted(true, 'listen')).toBe(false);
  });

  it('七态：运行关 = 未运行，运行开但没在跑 = 待命（U-18）', () => {
    expect(sevenStateText(deriveSharedState(input(false)))).toBe('未运行');
    expect(
      sevenStateText(
        deriveSharedState(
          input(true, {
            consumers: {
              subtitle: { on: false, available: true },
              listen_voice: { on: false, available: true },
              record: { on: false, available: true },
              minutes: { on: false, available: true },
            },
          }),
        ),
      ),
    ).toBe('待命');
  });

  it('设备组尾提示只在运行关且改过设备时出现', () => {
    expect(deviceHintVisible(false, true)).toBe(true);
    expect(deviceHintVisible(true, true)).toBe(false);
    expect(deviceHintVisible(false, false)).toBe(false);
  });
});

describe('RunGroup 组件', () => {
  it('点「停止运行」立即回调（不弹二次确认），并显示撤销行', async () => {
    const onToggleRun = vi.fn();
    const { rerender } = render(RunGroup, {
      runEnabled: true,
      state: deriveSharedState(input(true)),
      onToggleRun,
    });
    await fireEvent.click(screen.getByRole('switch', { name: '停止运行' }));
    expect(onToggleRun).toHaveBeenCalledTimes(1);
    expect(onToggleRun).toHaveBeenCalledWith(false);
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(screen.queryByText(/说完|走完|当前句/)).toBeNull();

    await rerender({
      runEnabled: false,
      state: deriveSharedState(input(false)),
      undoVisible: true,
      onToggleRun,
    });
    expect(screen.queryByTestId('panel-run-status')).toBeNull();
    expect(screen.getByTestId('panel-run-label').textContent).toBe('运行');
    const undo = screen.getByTestId('panel-run-undo');
    expect(undo.textContent?.trim()).toBe('运行已停止 · 撤销');
    await fireEvent.click(undo);
    expect(onToggleRun).toHaveBeenLastCalledWith(true);
  });

  it('运行开：行名「运行中」，正常态不常显七态，在听仍在', () => {
    render(RunGroup, {
      runEnabled: true,
      state: deriveSharedState(input(true)),
      onToggleRun: vi.fn(),
    });
    expect(screen.getByTestId('panel-run-label').textContent).toBe('运行中');
    expect(screen.queryByTestId('panel-run-status')).toBeNull();
    expect(screen.getByTestId('panel-run-listen')).toHaveTextContent('在听 · 翻译字幕');
  });

  // AUD-4 / 契约 v7 §4：仅 when 系统腿没在收、由麦克风兜底时加括注；room 听源不加。
  it('AUD-4：麦克风兜底的在听行写「在听（麦克风） · 翻译字幕」，仍是 active', () => {
    render(RunGroup, {
      runEnabled: true,
      state: deriveSharedState(input(true, { micFallback: true })),
      onToggleRun: vi.fn(),
    });
    const line = screen.getByTestId('panel-run-listen');
    expect(line).toHaveTextContent('在听（麦克风） · 翻译字幕');
    expect(line).toHaveAttribute('data-listening', 'true');
  });
});
