// 向导真实服务（T-0052a）：用假的命令层验证接线——权限探测/打开系统设置、AI 测试与“AI 服务页”同源、进度落盘。
import { describe, expect, it, vi } from 'vitest';
import type { AiServices } from '../settings/ai/types';
import { createWizardServices, type WizardApi } from './realServices';

const ok = <T>(data: T) => Promise.resolve({ status: 'ok' as const, data });
const err = (user_message: string) =>
  Promise.resolve({
    status: 'error' as const,
    error: { code: 'E_X', user_message, buttons: [], retryable: true, detail: null },
  });

function fakeApi(over: Partial<WizardApi> = {}): WizardApi {
  return {
    getPlatformCaps: () => ok({ platform: 'macos' } as never),
    speakModeGet: () => ok({ mode: 'hold', auto_confirm_s: 0 }),
    speakModeSet: () => ok(null),
    permsCheck: () => ok('granted'),
    permsRequest: () => ok('granted'),
    permsOpenSettings: () => ok(null),
    virtualMicStatus: () => ok({ installed: true, display_name: '同传箱麦克风' } as never),
    virtualMicOpenInstaller: () => ok(null),
    appRestart: () => Promise.resolve(),
    onboardingSet: () => ok(null),
    cloudStatus: () =>
      Promise.resolve({
        gemini: { available: true, reason: null },
        doubao: { available: false, reason: 'key_missing' },
      }),
    closeWindow: () => ok(null),
    benchRun: () => ok({ outcome: 'passed', tier: 'B', os_version: '15.1', measured: false }),
    translateTest: () => ok({ ok: true, ms: 300, sample: '你好', error: null }),
    driverStatus: () => ok(drv('explain')),
    driverInstall: () => ok(drv('waiting_device', ['先装 BlackHole'])),
    driverRepair: () => ok(drv('reboot_required')),
    driverLoopbackTest: () => ok({ result: 'level', peak_dbfs: -12, phase: 'ready' }),
    modelsDiskCheck: () => ok({ verdict: 'ok', need_bytes: 3, free_bytes: 10, short_by: null }),
    packStatus: () =>
      ok({ pack: 'minimal', plan: 'recommended', core_ready: false, pack_change: null, pack_downgraded: false, disk_free_bytes: null }),
    rehearsalSet: () => ok(null),
    quickOpenMain: () => ok(null),
    wizardOpenPending: () => ok(null),
    onOpenRoute: () => () => {},
    onPermChanged: () => () => {},
    uiStateGet: () => ok({ wizard_close_hint_seen: false }),
    uiStateSet: (patch) => ok({ wizard_close_hint_seen: Boolean((patch as { wizard_close_hint_seen?: boolean }).wizard_close_hint_seen) }),
    ...over,
  };
}

const drv = (phase: string, steps: string[] = []) => ({ phase, steps, needs_admin: true, display_name: 'BlackHole 2ch' });

function fakeAi(over: Partial<AiServices> = {}): AiServices {
  return {
    getConfig: async () => ({}),
    patchConfig: async () => ({}),
    testBackend: async () => ({ ok: true, ms: 800, error: null }),
    listModels: async () => ({ state: 'empty', models: [], hint: '' }),
    probeLocal: async () => ({ reachable: true, state: 'ready', models: [{ name: 'qwen2.5:7b', size_b: 7, load: 'loaded' }], hint: '' }),
    translateResponse: async () => ({ grade: null, firstTokenMs: null }),
    systemMtStatus: async () => ({
      state: 'installed',
      pair: { src: 'zh-Hans', dst: 'en' },
      forward_state: 'installed',
      reverse_state: 'installed',
      reverse_pair: { src: 'en', dst: 'zh-Hans' },
    }),
    systemMtPrepare: async () => ({
      outcome: 'installed',
      state: {
        state: 'installed',
        pair: { src: 'zh-Hans', dst: 'en' },
        forward_state: 'installed',
        reverse_state: 'installed',
        reverse_pair: { src: 'en', dst: 'zh-Hans' },
      },
    }),
    ...over,
  };
}

describe('向导真实服务：演练与声音出路', () => {
  it('getSpeakMode 走 speak_mode_get；未知值按 off（让「试一试」仍会切到 hold）', async () => {
    const speakModeGet = vi.fn<WizardApi['speakModeGet']>(() => ok({ mode: 'hold', auto_confirm_s: 0 }));
    const s = createWizardServices(fakeApi({ speakModeGet }), fakeAi());
    expect(await s.getSpeakMode()).toBe('hold');
    expect(speakModeGet).toHaveBeenCalledTimes(1);
    const weird = createWizardServices(fakeApi({ speakModeGet: () => ok({ mode: '???', auto_confirm_s: null }) }), fakeAi());
    expect(await weird.getSpeakMode()).toBe('off');
  });

  it('rehearsalSet 把开关交给 rehearsal_set；失败抛错（界面给白话）', async () => {
    const rehearsalSet = vi.fn<WizardApi['rehearsalSet']>(() => ok(null));
    const s = createWizardServices(fakeApi({ rehearsalSet }), fakeAi());
    await s.rehearsalSet?.(true);
    await s.rehearsalSet?.(false);
    expect(rehearsalSet.mock.calls).toEqual([[true], [false]]);
    const bad = createWizardServices(fakeApi({ rehearsalSet: () => err('不行') }), fakeAi());
    await expect(bad.rehearsalSet?.(true)).rejects.toBeTruthy();
  });

});

describe('向导真实服务', () => {
  it('runCheck：用 bench_run 的真实结果（档位、系统版本过低）；读失败抛错（界面给“重试/用保守设置继续”）', async () => {
    const s = createWizardServices(fakeApi(), fakeAi());
    await expect(s.runCheck()).resolves.toEqual({ outcome: 'passed', tier: 'B' });
    const old = createWizardServices(
      fakeApi({ benchRun: () => ok({ outcome: 'os_unsupported', tier: null, os_version: '13.6', measured: false }) }),
      fakeAi(),
    );
    await expect(old.runCheck()).resolves.toEqual({ outcome: 'os_unsupported', tier: null });
    const weird = createWizardServices(
      fakeApi({ benchRun: () => ok({ outcome: 'passed', tier: 'Z', os_version: null, measured: false }) }),
      fakeAi(),
    );
    await expect(weird.runCheck()).resolves.toEqual({ outcome: 'passed', tier: null });
    const bad = createWizardServices(fakeApi({ benchRun: () => err('读取失败') }), fakeAi());
    await expect(bad.runCheck()).rejects.toBeTruthy();
  });

  it('getPerms：固定查系统声音、麦克风两项（输入监控不需要），状态原样映射', async () => {
    const permsCheck = vi.fn((k: string) => ok(k === 'microphone' ? 'denied' : 'granted'));
    const s = createWizardServices(fakeApi({ permsCheck }), fakeAi());
    expect(await s.getPerms()).toEqual([
      { kind: 'microphone', state: 'denied' },
      { kind: 'system_audio', state: 'granted' },
    ]);
    expect(permsCheck.mock.calls).toEqual([['microphone'], ['system_audio']]);
  });

  it('authorize 走 perms_request（先触发一次系统授权请求），不是打开系统设置', async () => {
    const permsRequest = vi.fn(() => ok('denied'));
    const permsOpenSettings = vi.fn(() => ok(null));
    const s = createWizardServices(fakeApi({ permsRequest, permsOpenSettings }), fakeAi());
    await expect(s.authorize('microphone')).resolves.toBe('denied');
    expect(permsRequest).toHaveBeenCalledWith('microphone');
    expect(permsOpenSettings).not.toHaveBeenCalled();
  });

  it('openSystemSettings 打开系统设置里对应那一页', async () => {
    const permsOpenSettings = vi.fn(() => ok(null));
    const s = createWizardServices(fakeApi({ permsOpenSettings }), fakeAi());
    await s.openSystemSettings('system_audio');
    expect(permsOpenSettings.mock.calls).toEqual([['system_audio']]);
  });

  it('同传箱麦克风：状态读 virtual_mic_status，安装走系统安装器（不是静默安装）', async () => {
    const virtualMicStatus = vi.fn(() => ok({ installed: false, display_name: '同传箱麦克风' } as never));
    const virtualMicOpenInstaller = vi.fn(() => ok(null));
    const s = createWizardServices(fakeApi({ virtualMicStatus, virtualMicOpenInstaller }), fakeAi());
    await expect(s.virtualMicStatus?.()).resolves.toEqual({ installed: false, display_name: '同传箱麦克风' });
    await s.openVmicInstaller?.();
    expect(virtualMicOpenInstaller).toHaveBeenCalledOnce();
  });

  it('重启同传箱走 app_restart；打开声音设置走 perms_open_settings(sound_input)', async () => {
    const appRestart = vi.fn(() => Promise.resolve());
    const permsOpenSettings = vi.fn(() => ok(null));
    const s = createWizardServices(fakeApi({ appRestart, permsOpenSettings }), fakeAi());
    await s.restartApp?.();
    await s.openSoundSettings?.();
    expect(appRestart).toHaveBeenCalledOnce();
    // 已安装卡的按钮：先让用户在系统「声音 → 输入」页确认 BlackHole 2ch 存在（2026-12-03）。
    expect(permsOpenSettings).toHaveBeenCalledWith('sound_input');
  });

  it('onPermChanged 只转发麦克风 / 系统声音，忽略其它权限；返回退订函数', async () => {
    const off = vi.fn();
    let emit: ((kind: string, state: string) => void) | undefined;
    const onPermChanged = vi.fn((cb: (kind: string, state: string) => void) => {
      emit = cb;
      return off;
    });
    const s = createWizardServices(fakeApi({ onPermChanged }), fakeAi());
    const seen: [string, string][] = [];
    const unsub = s.onPermChanged?.((kind, state) => seen.push([kind, state]));
    emit?.('input_monitoring', 'granted');
    emit?.('accessibility', 'denied');
    emit?.('system_audio', 'granted');
    expect(seen).toEqual([['system_audio', 'granted']]);
    unsub?.();
    expect(off).toHaveBeenCalledOnce();
  });

  it('testAi（云）：新 Key 只写草稿后端测试，绝不改已保存后端或默认翻译；通过 = translate 阶段且译文非空', async () => {
    const patchConfig = vi.fn<AiServices['patchConfig']>(async () => ({}));
    const testBackend = vi.fn<AiServices['testBackend']>(async () => ({ ok: true, ms: 900, error: null }));
    const s = createWizardServices(fakeApi(), fakeAi({ patchConfig, testBackend }));
    const r = await s.testAi({ choice: 'cloud', provider: 'deepseek', apiKey: 'sk-test' });
    expect(r).toEqual({ stage: 'translate', ok: true, translated_nonempty: true });
    const draft = patchConfig.mock.calls[0]?.[0] as { llm: { backends: Record<string, { api_key?: string }>; tasks?: unknown } };
    expect(draft.llm.backends.__wizard_draft?.api_key).toBe('sk-test');
    expect(draft.llm.backends.deepseek).toBeUndefined();
    expect(draft.llm.tasks).toBeUndefined();
    expect(testBackend).toHaveBeenCalledWith('__wizard_draft');
    // 测完清空草稿里的 Key（配置里不留明文）。
    const cleanup = patchConfig.mock.calls[1]?.[0] as { llm: { backends: Record<string, { api_key?: string }> } };
    expect(cleanup.llm.backends.__wizard_draft?.api_key).toBe('');
  });

  it('testAi（云）测不通：草稿也清空，不写 tasks，不碰已保存后端', async () => {
    const patchConfig = vi.fn<AiServices['patchConfig']>(async () => ({}));
    const testBackend = vi.fn(async () => ({ ok: false, ms: 1, error: { code: 'E_X', user_message: 'Key 不对', buttons: [], retryable: true, detail: null } }));
    const s = createWizardServices(fakeApi(), fakeAi({ patchConfig, testBackend }));
    const r = await s.testAi({ choice: 'cloud', provider: 'deepseek', apiKey: 'sk-bad' });
    expect(r.ok).toBe(false);
    expect(patchConfig).toHaveBeenCalledTimes(2);
    for (const [patch] of patchConfig.mock.calls) {
      expect((patch as { llm: { tasks?: unknown } }).llm.tasks).toBeUndefined();
      expect((patch as { llm: { backends: Record<string, unknown> } }).llm.backends.deepseek).toBeUndefined();
    }
  });

  it('testAi（云）Key 留空：直接用已保存后端测试，一个字都不写', async () => {
    const patchConfig = vi.fn<AiServices['patchConfig']>(async () => ({}));
    const testBackend = vi.fn<AiServices['testBackend']>(async () => ({ ok: true, ms: 5, error: null }));
    const s = createWizardServices(fakeApi(), fakeAi({ patchConfig, testBackend }));
    await s.testAi({ choice: 'cloud', provider: 'deepseek', apiKey: '' });
    expect(patchConfig).not.toHaveBeenCalled();
    expect(testBackend).toHaveBeenCalledWith('deepseek');
  });

  it('testAi 失败但后端没给原因：兜底一句白话，不留空白', async () => {
    const testBackend = vi.fn(async () => ({ ok: false, ms: 1, error: null }));
    const s = createWizardServices(fakeApi(), fakeAi({ testBackend }));
    const r = await s.testAi({ choice: 'cloud', provider: 'deepseek', apiKey: 'sk-bad' });
    expect(r.ok).toBe(false);
    expect((r.message ?? '').length).toBeGreaterThan(0);
  });

  it('testAi（云）：向导里的“openai_compat”对应 AI 服务页的 openai（草稿沿用它的 kind/地址）', async () => {
    const patchConfig = vi.fn<AiServices['patchConfig']>(async () => ({}));
    const testBackend = vi.fn<AiServices['testBackend']>(async () => ({ ok: true, ms: 1, error: null }));
    const s = createWizardServices(fakeApi(), fakeAi({ patchConfig, testBackend }));
    await s.testAi({ choice: 'cloud', provider: 'openai_compat', apiKey: 'sk-x' });
    const draft = patchConfig.mock.calls[0]?.[0] as { llm: { backends: Record<string, { kind?: string }> } };
    expect(draft.llm.backends.__wizard_draft?.kind).toBe('openai_compat');
    expect(testBackend).toHaveBeenCalledWith('__wizard_draft');
  });

  it('testAi（云）失败：给一句白话原因，不通过', async () => {
    const testBackend = vi.fn(async () => ({
      ok: false,
      ms: 300,
      error: { code: 'E_X', user_message: 'Key 不对，请检查后重填。', buttons: [], retryable: true, detail: null },
    }));
    const s = createWizardServices(fakeApi(), fakeAi({ testBackend }));
    const r = await s.testAi({ choice: 'cloud', provider: 'deepseek', apiKey: 'sk-bad' });
    expect(r.ok).toBe(false);
    expect(r.message).toBe('Key 不对，请检查后重填。');
  });

  it('commitTranslation（本机）：写 backend + llm.local.primary + 两方向 scheme=local，不写 llm.tasks.translate（P1-1 / 票 14）', async () => {
    const patchConfig = vi.fn<AiServices['patchConfig']>(async () => ({}));
    const testBackend = vi.fn<AiServices['testBackend']>(async () => ({ ok: true, ms: 1, error: null }));
    const probeLocal = vi.fn<AiServices['probeLocal']>(async () => ({
      reachable: true,
      state: 'ready',
      models: [{ name: 'qwen2.5:7b', size_b: 7, load: 'unloaded' }],
      hint: '',
    }));
    const getConfig = vi.fn(async () => ({ llm: { backends: { ollama: { kind: 'ollama', base_url: 'http://127.0.0.1:9999', model: '' } } } }));
    const s = createWizardServices(fakeApi(), fakeAi({ patchConfig, testBackend, probeLocal, getConfig }));
    await s.commitTranslation?.({ choice: 'local', provider: 'ollama', apiKey: '' });
    // 用配置里的本机地址探测，不是固定 null。
    expect(probeLocal).toHaveBeenCalledWith('ollama', 'http://127.0.0.1:9999');
    const patch = patchConfig.mock.calls[0]?.[0] as {
      llm: { backends: Record<string, { model: string }>; local?: { primary?: string }; tasks?: unknown };
      link?: { listen: { scheme: string }; speak: { scheme: string } };
    };
    expect(patch.llm.backends.ollama?.model).toBe('qwen2.5:7b');
    expect(patch.llm.local?.primary).toBe('ollama');
    // 本机 AI 不再写进云端文字路由（两份配置互不覆盖）。
    expect(patch.llm.tasks).toBeUndefined();
    expect(patch.link).toEqual({ listen: { scheme: 'local' }, speak: { scheme: 'local' } });
    expect(testBackend).toHaveBeenCalledWith('ollama');
  });

  it('commitTranslation（系统翻译）：两方向 scheme=local + llm.local.primary=system_mt，不写 llm.tasks.translate', async () => {
    const patchConfig = vi.fn<AiServices['patchConfig']>(async () => ({}));
    const s = createWizardServices(fakeApi(), fakeAi({ patchConfig }));
    await s.commitTranslation?.({ choice: 'system_mt', provider: 'system_mt', apiKey: '' });
    const patch = patchConfig.mock.calls[0]?.[0] as {
      llm: { backends: Record<string, unknown>; local?: { primary?: string }; tasks?: unknown };
      link: { listen: { scheme: string }; speak: { scheme: string } };
    };
    expect(patch.llm.backends.system_mt).toEqual({ kind: 'system_mt' });
    expect(patch.llm.local?.primary).toBe('system_mt');
    expect(patch.llm.tasks).toBeUndefined();
    expect(patch.link).toEqual({ listen: { scheme: 'local' }, speak: { scheme: 'local' } });
  });

  it('commitTranslation（云端文字）：写真实后端 + primary + 两方向 scheme=text 并等测试；失败抛错', async () => {
    const patchConfig = vi.fn<AiServices['patchConfig']>(async () => ({}));
    const testBackend = vi.fn<AiServices['testBackend']>(async () => ({ ok: true, ms: 1, error: null }));
    const s = createWizardServices(fakeApi(), fakeAi({ patchConfig, testBackend }));
    await s.commitTranslation?.({ choice: 'cloud', provider: 'deepseek', apiKey: 'sk-new', baseUrl: 'https://x/v1/', model: 'm' });
    const patch = patchConfig.mock.calls[0]?.[0] as {
      llm: { backends: Record<string, { api_key: string }>; tasks: { translate: { primary: string; fallback?: unknown } } };
      link: { listen: { scheme: string }; speak: { scheme: string } };
    };
    expect(patch.llm.backends.deepseek?.api_key).toBe('sk-new');
    expect(patch.llm.tasks.translate.primary).toBe('deepseek');
    expect('fallback' in patch.llm.tasks.translate).toBe(false);
    expect(patch.link).toEqual({ listen: { scheme: 'text' }, speak: { scheme: 'text' } });
    expect(testBackend).toHaveBeenCalledWith('deepseek');
    const bad = createWizardServices(
      fakeApi(),
      fakeAi({
        testBackend: async () => ({ ok: false, ms: 1, error: { code: 'E_TR_AUTH', user_message: 'Key 不对', buttons: [], retryable: false, detail: null } }),
      }),
    );
    await expect(bad.commitTranslation?.({ choice: 'cloud', provider: 'deepseek', apiKey: 'x' })).rejects.toThrow('Key 不对');
  });

  it('回退改选：先云端同传再改本机 / 云端文字，两方向 scheme 收敛到最新选择（撤销未使用的 cloud）', async () => {
    let cfg: Record<string, unknown> = {
      llm: { backends: {}, tasks: { translate: { mode: 'cloud', primary: 'deepseek', fallback: null } } },
    };
    const merge = (base: Record<string, unknown>, patch: Record<string, unknown>): Record<string, unknown> => {
      const out: Record<string, unknown> = { ...base };
      for (const [k, v] of Object.entries(patch)) {
        const old = out[k];
        out[k] =
          v !== null && typeof v === 'object' && !Array.isArray(v) && old !== null && typeof old === 'object' && !Array.isArray(old)
            ? merge(old as Record<string, unknown>, v as Record<string, unknown>)
            : v;
      }
      return out;
    };
    const patchConfig = vi.fn(async (patch: Record<string, unknown>) => {
      cfg = merge(cfg, patch);
      return {};
    });
    const probeLocal = vi.fn<AiServices['probeLocal']>(async () => ({
      reachable: true,
      state: 'ready',
      models: [{ name: 'qwen3:4b', size_b: 4, load: 'loaded' }],
      hint: '',
    }));
    const s = createWizardServices(
      fakeApi(),
      fakeAi({ patchConfig, getConfig: async () => cfg, probeLocal, testBackend: async () => ({ ok: true, ms: 1, error: null }) }),
    );
    const schemeOf = () => (cfg.link as { listen: { scheme: string }; speak: { scheme: string } });
    const expectSchemes = (scheme: string) =>
      expect(schemeOf()).toMatchObject({ listen: { scheme }, speak: { scheme } });
    await s.saveRealtime?.({
      provider: 'gemini',
      auth: 'adc',
      project: 'p',
      geminiKey: '',
      doubaoApiKey: '',
      doubaoAppKey: '',
      doubaoAccessKey: '',
    });
    expectSchemes('cloud');

    await s.commitTranslation?.({ choice: 'local', provider: 'ollama', apiKey: '' });
    expectSchemes('local');
    expect((cfg.llm as { local: { primary: string } }).local.primary).toBe('ollama');
    // 云端文字配置保留，不被本机选择覆盖。
    expect((cfg.llm as { tasks: { translate: { primary: string } } }).tasks.translate.primary).toBe('deepseek');

    await s.saveRealtime?.({ provider: 'gemini', auth: 'adc', project: 'p', geminiKey: '', doubaoApiKey: '', doubaoAppKey: '', doubaoAccessKey: '' });
    expectSchemes('cloud');

    await s.commitTranslation?.({ choice: 'cloud', provider: 'deepseek', apiKey: 'sk-x' });
    expectSchemes('text');
  });

  it('本机探测未通过时只收敛 scheme（applySchemesOnly）：不写后端 / 路由，也不冒充测试', async () => {
    const patchConfig = vi.fn<AiServices['patchConfig']>(async () => ({}));
    const testBackend = vi.fn<AiServices['testBackend']>(async () => ({ ok: true, ms: 1, error: null }));
    const s = createWizardServices(fakeApi(), fakeAi({ patchConfig, testBackend }));
    await s.commitTranslation?.({ choice: 'local', provider: 'ollama', apiKey: '', applySchemesOnly: true });
    expect(patchConfig).toHaveBeenCalledWith({ link: { listen: { scheme: 'local' }, speak: { scheme: 'local' } } });
    expect(testBackend).not.toHaveBeenCalled();
  });

  it('translateSample：成功返回译文并开启真翻译试听；失败抛后端的白话错误（试听退回演示译文）', async () => {
    const translateTest = vi.fn<WizardApi['translateTest']>(() => ok({ ok: true, ms: 1, sample: '你好', error: null }));
    const s = createWizardServices(fakeApi({ translateTest }), fakeAi());
    expect(s.supportsLivePreview).toBe(true);
    await expect(s.translateSample('hello')).resolves.toBe('你好');
    expect(translateTest).toHaveBeenCalledWith('hello');
    const e = { code: 'E_TR_AUTH', user_message: 'Key 不对', buttons: [], retryable: false, detail: null };
    const bad = createWizardServices(fakeApi({ translateTest: () => ok({ ok: false, ms: 1, sample: null, error: e }) }), fakeAi());
    await expect(bad.translateSample('hello')).rejects.toMatchObject({ user_message: 'Key 不对' });
    const cmdErr = createWizardServices(fakeApi({ translateTest: () => err('出错了') }), fakeAi());
    await expect(cmdErr.translateSample('hello')).rejects.toBeTruthy();
  });

  it('虚拟麦：进入本步重新探测（fresh=true）、轮询不重置；引导步骤随状态带回；回环通过才到 ready', async () => {
    const driverStatus = vi.fn((fresh: boolean) => ok(drv(fresh ? 'explain' : 'ready_to_test', fresh ? ['A', 'B'] : [])));
    const s = createWizardServices(fakeApi({ driverStatus }), fakeAi());
    expect(await s.vmicStart()).toBe('explain');
    expect(s.vmicGuide?.()).toEqual(['A', 'B']);
    expect(await s.vmicPoll()).toBe('ready_to_test');
    expect(s.vmicGuide?.()).toEqual([]);
    expect(driverStatus.mock.calls).toEqual([[true], [false]]);
    expect(await s.vmicInstall()).toBe('waiting_device');
    expect(await s.vmicRepair()).toBe('reboot_required');
    expect(await s.vmicLoopback()).toBe('ready');
    // 回环没信号：阶段是 loopback_failed（不打勾）；阶段不允许测试（skipped）时阶段原样返回。
    const silent = createWizardServices(
      fakeApi({ driverLoopbackTest: () => ok({ result: 'silent', peak_dbfs: null, phase: 'loopback_failed' }) }),
      fakeAi(),
    );
    expect(await silent.vmicLoopback()).toBe('loopback_failed');
    const skipped = createWizardServices(
      fakeApi({ driverLoopbackTest: () => ok({ result: 'skipped', peak_dbfs: null, phase: 'explain' }) }),
      fakeAi(),
    );
    expect(await skipped.vmicLoopback()).toBe('explain');
    // 后端给了不认识的阶段：回到说明页，不卡空白。
    const odd = createWizardServices(fakeApi({ driverInstall: () => ok(drv('???')) }), fakeAi());
    expect(await odd.vmicInstall()).toBe('explain');
    // 命令报错：抛出，界面显示白话错误。
    const bad = createWizardServices(fakeApi({ driverStatus: () => err('没法检测') }), fakeAi());
    await expect(bad.vmicStart()).rejects.toBeTruthy();
  });

  it('diskCheck：把后端结论映射成向导的 DiskVerdict（含空间不足与读不到）', async () => {
    const mk = (r: object) => createWizardServices(fakeApi({ modelsDiskCheck: () => ok(r as never) }), fakeAi());
    expect(await mk({ verdict: 'ok', need_bytes: 3, free_bytes: 10, short_by: null }).diskCheck(['a'])).toEqual({ kind: 'ok', need_bytes: 3, free_bytes: 10 });
    expect(await mk({ verdict: 'insufficient', need_bytes: 10, free_bytes: 4, short_by: 6 }).diskCheck(['a'])).toEqual({
      kind: 'insufficient',
      need_bytes: 10,
      free_bytes: 4,
      short_by: 6,
    });
    expect(await mk({ verdict: 'unknown', need_bytes: 10, free_bytes: null, short_by: null }).diskCheck(['a'])).toEqual({ kind: 'unknown', need_bytes: 10 });
    expect(await mk({ verdict: 'nothing', need_bytes: null, free_bytes: null, short_by: null }).diskCheck([])).toEqual({ kind: 'nothing' });
  });

  it('完成页模型设置出口走 quick_open_main settings/models（N-1175）', async () => {
    const quickOpenMain = vi.fn(() => ok(null));
    const s = createWizardServices(fakeApi({ quickOpenMain }), fakeAi());
    await s.openModelsSettings?.();
    expect(quickOpenMain).toHaveBeenCalledWith('settings/models');
  });

  it('完成页「试一试」带说组定位参数走 quick_open_main（票 29）', async () => {
    const quickOpenMain = vi.fn(() => ok(null));
    const s = createWizardServices(fakeApi({ quickOpenMain }), fakeAi());
    await s.openStatusPage?.('home?focus=speak');
    expect(quickOpenMain).toHaveBeenCalledWith('home?focus=speak');
  });

  it('关窗轻提示与其它一次性提示共用 hints_seen.menu_bar_hint（票 76）', async () => {
    const uiStateGet = vi
      .fn()
      .mockReturnValueOnce(ok({ wizard_close_hint_seen: false, hints_seen: ['menu_bar_hint'] } as never))
      .mockReturnValueOnce(ok({ wizard_close_hint_seen: false, hints_seen: [] } as never))
      .mockReturnValue(ok({ wizard_close_hint_seen: true, hints_seen: ['menu_bar_hint'] } as never));
    const uiStateSet = vi.fn(() => ok({ wizard_close_hint_seen: true, hints_seen: ['menu_bar_hint'] } as never));
    const s = createWizardServices(fakeApi({ uiStateGet, uiStateSet }), fakeAi());
    // 同会话别处已提示过（共享标记）→ 引导关窗提示不再弹（改回独立键本断言即红）。
    expect(await s.closeHintSeen?.()).toBe(true);
    expect(await s.closeHintSeen?.()).toBe(false);
    await s.markCloseHintSeen?.();
    expect(uiStateSet).toHaveBeenCalledWith({ wizard_close_hint_seen: true, hints_seen: ['menu_bar_hint'] });
  });

  it('realtimeState：只读同一份 link.* 与 cloud_status；凭据只判断有没有', async () => {
    const cfg = {
      link: {
        listen: { scheme: 'local' },
        speak: { scheme: 'local' },
        cloud: {
          provider: 'doubao',
          consent: { gemini: true, doubao: false },
          gemini: { auth: 'api_key', project: 'proj-1', api_key: '********' },
          doubao: { api_key: '', app_key: 'app-1', access_key: '', mode: 's2s', voice: '' },
        },
      },
    };
    const s = createWizardServices(fakeApi(), fakeAi({ getConfig: async () => cfg }));
    expect(await s.realtimeState?.()).toEqual({
      provider: 'doubao',
      auth: 'api_key',
      project: 'proj-1',
      saved: { gemini: true, doubaoApi: false, doubaoApp: true, doubaoAccess: false },
      consent: { gemini: true, doubao: false },
      adc: 'logged_in',
      bothCloud: false,
      doubaoClones: true,
    });
  });

  it('saveRealtime：两方向 scheme=cloud + provider + 凭据 + 告知；空凭据不覆盖已保存值', async () => {
    const patchConfig = vi.fn(async () => ({}));
    const s = createWizardServices(fakeApi(), fakeAi({ patchConfig }));
    await s.saveRealtime?.({
      provider: 'gemini',
      auth: 'adc',
      project: ' proj-2 ',
      geminiKey: ' AIza-key ',
      doubaoApiKey: '',
      doubaoAppKey: '',
      doubaoAccessKey: '',
    });
    expect(patchConfig).toHaveBeenCalledWith({
      link: {
        listen: { scheme: 'cloud' },
        speak: { scheme: 'cloud' },
        cloud: {
          provider: 'gemini',
          consent: { gemini: true },
          gemini: { auth: 'adc', project: 'proj-2', api_key: 'AIza-key' },
        },
      },
    });

    patchConfig.mockClear();
    await s.saveRealtime?.({
      provider: 'doubao',
      auth: 'adc',
      project: '',
      geminiKey: '',
      doubaoApiKey: 'doubao-key',
      doubaoAppKey: '',
      doubaoAccessKey: '',
    });
    expect(patchConfig).toHaveBeenCalledWith({
      link: {
        listen: { scheme: 'cloud' },
        speak: { scheme: 'cloud' },
        cloud: { provider: 'doubao', consent: { doubao: true }, doubao: { api_key: 'doubao-key' } },
      },
    });
  });

  it('packStatus 只认已知包型/组合；未知值按坏包处理（不自动下载）', async () => {
    const s = createWizardServices(fakeApi(), fakeAi());
    expect(await s.packStatus?.()).toEqual({ pack: 'minimal', plan: 'recommended', coreReady: false });
    const weird = createWizardServices(
      fakeApi({
        packStatus: () =>
          ok({
            pack: '???',
            plan: '???',
            core_ready: 1 as never,
            pack_change: null,
            pack_downgraded: false,
            disk_free_bytes: null,
          }),
      }),
      fakeAi(),
    );
    expect(await weird.packStatus?.()).toEqual({ pack: 'broken', plan: 'recommended', coreReady: false });
  });

  it('loadPersisted 读回 guided/pending（流程层与地基层分开）', async () => {
    const s = createWizardServices(
      fakeApi(),
      fakeAi({ getConfig: async () => ({ onboarding: { step: 4, done: false, guided: true, pending: ['models'] } }) }),
    );
    expect(await s.loadPersisted?.()).toMatchObject({ guided: true, pending: ['models'] });
  });

  it('saveProgress / closeWindow 走真实命令；命令报错时抛出', async () => {
    const onboardingSet = vi.fn(() => ok(null));
    const closeWindow = vi.fn(() => ok(null));
    const s = createWizardServices(fakeApi({ onboardingSet, closeWindow }), fakeAi());
    await s.saveProgress({ step: 2, done: false, ai_choice: null, done_steps: [], later_steps: [] });
    await s.closeWindow();
    expect(onboardingSet).toHaveBeenCalledOnce();
    expect(closeWindow).toHaveBeenCalledWith('wizard');
    const bad = createWizardServices(fakeApi({ onboardingSet: () => err('写入失败') }), fakeAi());
    await expect(bad.saveProgress({ step: 1, done: false, ai_choice: null, done_steps: [], later_steps: [] })).rejects.toBeTruthy();
  });
});
