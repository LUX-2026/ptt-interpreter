import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import PassthroughField from './PassthroughField.svelte';
import { modeOf, reasonKey, stateLabelKey, toneOf, canQuickOff, routeOf, nextStepKey } from './logic';
import type { PassthroughServices } from './services';
import type { PassMode, PassView } from './logic';
import zh from '$lib/i18n/zh-CN.json';

afterEach(cleanup);

function svc(over: Partial<PassthroughServices> & { mode?: PassMode; view?: PassView } = {}) {
  let push: ((v: PassView) => void) | undefined;
  const s: PassthroughServices = {
    state: async () => over.view ?? { state: 'passing', reason: null },
    onState: async (cb) => {
      push = cb;
      return () => {};
    },
    mode: async () => over.mode ?? 'auto',
    setMode: over.setMode ?? (async () => {}),
  };
  return { s, push: (v: PassView) => push?.(v) };
}

describe('passthrough logic', () => {
  it('配置取值：缺省/未知按自动', () => {
    expect(modeOf(null)).toBe('auto');
    expect(modeOf({ speak: { passthrough: 'on' } })).toBe('on');
    expect(modeOf({ speak: { passthrough: 'off' } })).toBe('off');
    expect(modeOf({ speak: { passthrough: 'zzz' } })).toBe('auto');
  });
  it('状态/原因/色调映射；所有键都有中文文案', () => {
    const states = ['off', 'passing', 'translating', 'paused'];
    for (const state of states) expect((zh as Record<string, string>)[stateLabelKey({ state, reason: null })]).toBeTruthy();
    for (const reason of ['live', 'muted', 'panic', 'speaker_output', 'self_loop', 'rehearsal', 'no_vmic', 'no_mic', 'config_off']) {
      const k = reasonKey({ state: 'paused', reason });
      expect(k && (zh as Record<string, string>)[k]).toBeTruthy();
    }
    expect(reasonKey({ state: 'paused', reason: 'unknown_x' })).toBeNull();
    expect(toneOf({ state: 'passing', reason: null })).toBe('ok');
    expect(toneOf({ state: 'paused', reason: 'live' })).toBe('warn');
    expect(canQuickOff('auto') && canQuickOff('on') && !canQuickOff('off')).toBe(true);
  });
});

describe('PassthroughField', () => {
  it('自动态：显示状态胶囊与一键关闭，无手动徽标；事件推送更新胶囊（含暂停原因）', async () => {
    const { s, push } = svc();
    render(PassthroughField, { services: s });
    await waitFor(() => expect(screen.getByTestId('passthrough-pill').textContent).toContain('送出原声中'));
    expect(screen.queryByTestId('passthrough-field-badge')).toBeNull();
    expect(screen.getByTestId('passthrough-off')).toBeTruthy();
    push({ state: 'paused', reason: 'speaker_output' });
    await waitFor(() => expect(screen.getByTestId('passthrough-pill').textContent).toContain('外放时已暂停，戴上耳机可恢复'));
    push({ state: 'translating', reason: null });
    await waitFor(() => expect(screen.getByTestId('passthrough-pill').textContent).toContain('译音中'));
  });

  it('一键关闭写 speak.passthrough=off；之后显示已手动设置与 [恢复自动]，点它写回 auto', async () => {
    const setMode = vi.fn(async () => {});
    const { s } = svc({ setMode });
    render(PassthroughField, { services: s });
    await waitFor(() => expect(screen.getByTestId('passthrough-off')).toBeTruthy());
    await fireEvent.click(screen.getByTestId('passthrough-off'));
    expect(setMode).toHaveBeenLastCalledWith('off');
    await waitFor(() => expect(screen.getByTestId('passthrough-field-badge')).toBeTruthy());
    expect(screen.queryByTestId('passthrough-off')).toBeNull();
    await fireEvent.click(screen.getByTestId('passthrough-field-restore'));
    expect(setMode).toHaveBeenLastCalledWith('auto');
  });

  it('保存失败：回滚显示并给白话提示', async () => {
    const { s } = svc({
      setMode: async () => {
        throw new Error('x');
      },
    });
    render(PassthroughField, { services: s });
    await waitFor(() => expect(screen.getByTestId('passthrough-off')).toBeTruthy());
    await fireEvent.click(screen.getByTestId('passthrough-off'));
    await waitFor(() => expect(screen.getByRole('alert').textContent).toContain('没保存成功'));
    expect(screen.queryByTestId('passthrough-field-badge')).toBeNull();
  });
});

describe('虚拟麦克风通路状态行（N-210）', () => {
  const items = (over: Record<string, { level: string; detail: string | null }> = {}) => {
    const base: Record<string, { level: string; detail: string | null }> = {
      virtual_mic: { level: 'ok', detail: 'BlackHole 2ch' },
      input_device: { level: 'warn', detail: 'EDIFIER W820NB' },
      output_device: { level: 'warn', detail: 'EDIFIER W820NB' },
      ...over,
    };
    return Object.entries(base).map(([id, v]) => ({ id, ...v }));
  };

  it('routeOf：找到/没找到/探测不到 BlackHole；输出是虚拟声卡才告警', () => {
    expect(routeOf(items()).vmicFound).toBe(true);
    expect(routeOf(items({ virtual_mic: { level: 'bad', detail: 'BlackHole 2ch' } })).vmicFound).toBe(false);
    expect(routeOf(items({ virtual_mic: { level: 'unknown', detail: null } })).vmicFound).toBeNull();
    expect(routeOf(null).vmicName).toBe('BlackHole 2ch');
    expect(routeOf(items({ output_device: { level: 'bad', detail: 'BlackHole 2ch' } })).outputVirtual).toBe(true);
    expect(routeOf(items({ output_device: { level: 'bad', detail: null } })).outputVirtual).toBe(false);
    expect(routeOf(items()).input).toBe('EDIFIER W820NB');
  });

  it('nextStepKey：工作中无提示；不工作时每个原因都有中文下一步', () => {
    expect(nextStepKey({ state: 'passing', reason: null })).toBeNull();
    for (const reason of ['live', 'muted', 'panic', 'speaker_output', 'self_loop', 'rehearsal', 'no_vmic', 'no_mic', 'config_off']) {
      const k = nextStepKey({ state: 'off', reason });
      expect(k && (zh as Record<string, string>)[k]).toBeTruthy();
    }
  });

  it('显示设备名、直通开关与原因、会议软件两条指引（麦克风选 BlackHole、扬声器别选）与复制', async () => {
    const writeText = vi.fn(async () => {});
    Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true });
    const { s } = svc({ view: { state: 'off', reason: 'config_off' } });
    render(PassthroughField, { services: { ...s, route: async () => items() } });
    await waitFor(() => expect(screen.getByTestId('route-vmic').textContent).toContain('已找到虚拟麦克风：BlackHole 2ch'));
    expect(screen.getByTestId('route-mic').textContent).toContain('EDIFIER W820NB');
    expect(screen.getByTestId('route-pass').textContent).toContain('原声送出：关（已在设置里关闭）');
    expect(screen.getByTestId('passthrough-next').textContent).toContain('改回');
    expect(screen.getByTestId('route-meeting').textContent).toContain('麦克风：选 BlackHole 2ch');
    expect(screen.getByTestId('route-meeting').textContent).toContain('扬声器：不要选 BlackHole');
    expect(screen.getByTestId('route-speaker-tip-text').textContent).toContain('跟随系统');
    expect(screen.getByTestId('route-lang-note').textContent).not.toContain('只放英文');
    await fireEvent.click(screen.getByTestId('route-copy'));
    expect(writeText).toHaveBeenCalledWith('BlackHole 2ch');
    expect(screen.queryByTestId('route-output-warn')).toBeNull();
  });

  it('系统输出被设成 BlackHole：红色告警；没找到 BlackHole：明确提示而非静默', async () => {
    const { s } = svc();
    render(PassthroughField, {
      services: {
        ...s,
        route: async () =>
          items({ virtual_mic: { level: 'bad', detail: 'BlackHole 2ch' }, output_device: { level: 'bad', detail: 'BlackHole 2ch' } }),
      },
    });
    await waitFor(() => expect(screen.getByTestId('route-output-warn').textContent).toContain('系统输出被设成了 BlackHole 2ch'));
    expect(screen.getByTestId('route-vmic').textContent).toContain('没找到虚拟麦克风');
  });

  it('体检失败：如实显示探测不到，不冒充通过', async () => {
    const { s } = svc();
    render(PassthroughField, {
      services: {
        ...s,
        route: async () => {
          throw new Error('x');
        },
      },
    });
    await waitFor(() => expect(screen.getByTestId('route-vmic').textContent).toContain('探测不到'));
  });
});
