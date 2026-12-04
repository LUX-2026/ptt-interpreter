import { describe, expect, it, vi } from 'vitest';
import { createSettingsServices, type SettingsApi } from './services';

const ok = <T>(data: T) => Promise.resolve({ status: 'ok' as const, data });
const err = (m: string) =>
  Promise.resolve({ status: 'error' as const, error: { code: 'E_X', user_message: m, buttons: [], retryable: false, detail: null } });

function api(over: Partial<SettingsApi> = {}): SettingsApi {
  return {
    getConfig: () => ok({ lang: { peer: 'en' } } as never),
    setConfig: (p) => ok({ patched: p } as never),
    speakMode: () => ok({ mode: 'hold', auto_confirm_s: null } as never),
    applyPreset: (id) => ok({ config: { preset: id }, changes: [] } as never),
    configExport: () => ok({ text: '{"a":1}' }),
    configImport: () => ok({ kind: 'rejected', issues: [], truncated: false } as never),
    restoreRecommended: () => ok({ restored: true } as never),
    ...over,
  };
}

describe('设置首屏服务', () => {
  it('读写配置、应用预设、导出、恢复：命令结果原样回到界面', async () => {
    const s = createSettingsServices(api());
    expect(await s.loadConfig()).toEqual({ lang: { peer: 'en' } });
    expect(await s.patch('lang.peer', 'zh')).toEqual({ patched: { lang: { peer: 'zh' } } });
    expect((await s.applyPreset('careful')).config).toEqual({ preset: 'careful' });
    expect(await s.exportConfig()).toBe('{"a":1}');
    expect(await s.restore()).toEqual({ restored: true });
  });

  it('patch 把点分路径展开成 merge patch', async () => {
    const setConfig = vi.fn((p: unknown) => ok(p as never));
    const s = createSettingsServices(api({ setConfig }));
    await s.patch('subtitle.font_size', 24);
    expect(setConfig).toHaveBeenCalledWith({ subtitle: { font_size: 24 } });
  });

  it('导入走 text 入参；命令失败抛出（界面显示白话与重试）', async () => {
    const configImport = vi.fn(() => ok({ kind: 'rejected', issues: [], truncated: false } as never));
    const s = createSettingsServices(api({ configImport }));
    await s.importConfig('{"x":1}');
    expect(configImport).toHaveBeenCalledWith({ text: '{"x":1}', path: null });
    const bad = createSettingsServices(api({ getConfig: () => err('读取失败') }));
    await expect(bad.loadConfig()).rejects.toBeTruthy();
  });
});
