// 票 24：高级设置 · 本机服务。迁入 AiPage 的有效内容（本机探测 / 模型列表 / 三色内存条 / 强制本机）
// 与 CapabilitySection 的有效行（档位、按档开关、旁听输出设备），并补「不允许回落云端」。
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import '@testing-library/jest-dom/vitest';
import LocalServiceSection from './LocalServiceSection.svelte';
import type { AiServices } from '$lib/settings/ai/types';
import type { AutoDevices, AutoServices } from '$lib/settings/perf/types';
import type { ConfigView, PatchFn } from '$lib/settings/types';

afterEach(cleanup);

const cfg = (over: Record<string, unknown> = {}): ConfigView => ({
  llm: {
    backends: { ollama: { kind: 'ollama', base_url: 'http://127.0.0.1:11434/', model: 'qwen3:4b', api_key: '' } },
    tasks: { translate: { mode: 'local', primary: 'ollama', fallback: null } },
  },
  perf: { tier_override: 'auto', diarization: 'mid', denoise: false, draft_asr: true, forced: [] },
  devices: { tts_out: null, tts_out_uid: '' },
  tier_defaults: {
    A: { diarization: 'high', denoise: false, draft_asr: true },
    B: { diarization: 'mid', denoise: false, draft_asr: true },
    C: { diarization: 'low', denoise: false, draft_asr: false },
  },
  ...over,
});

function patchSpy(): { patch: PatchFn; calls: [string, unknown, string | undefined][] } {
  const calls: [string, unknown, string | undefined][] = [];
  const patch: PatchFn = async (path, value, rowId) => {
    calls.push([path, value, rowId]);
  };
  return { patch, calls };
}

function ai(over: Partial<AiServices> = {}): AiServices {
  return {
    getConfig: async () => cfg(),
    patchConfig: async () => cfg(),
    testBackend: vi.fn(),
    listModels: vi.fn(async () => ({ state: 'ok', models: [{ id: 'qwen3:4b', load: 'loaded' }], hint: '' })),
    probeLocal: vi.fn(async () => ({
      reachable: true,
      state: 'ready',
      models: [{ name: 'qwen3:4b', size_b: 4, load: 'loaded' }],
      hint: '本地模型已就绪',
    })),
    translateResponse: vi.fn(),
    memoryInfo: vi.fn(async () => ({ memGb: 16, headroomGb: null })),
    systemMtStatus: vi.fn(),
    systemMtPrepare: vi.fn(),
    ...over,
  };
}

function perf(over: Partial<AutoServices> = {}): AutoServices {
  return {
    getConfig: async () => cfg(),
    patchConfig: async () => cfg(),
    autoTier: async () => ({ tier: 'B', reason: '16GB，自检通过', source: 'auto', measured: false }),
    devices: async (): Promise<AutoDevices> => ({ outputs: [], inputs: [], autoSelected: null, rejected: [] }),
    onRouteSwitch: () => () => {},
    ...over,
  };
}

const renderLocal = (props: {
  view?: ConfigView | null;
  ready?: boolean;
  patch?: PatchFn;
  ai?: AiServices;
  perf?: AutoServices;
} = {}) =>
  render(LocalServiceSection, {
    props: {
      view: cfg(),
      ready: true,
      patch: patchSpy().patch,
      ai: ai(),
      perf: perf(),
      ...props,
    },
  });

describe('本机探测与模型列表', () => {
  it('默认按翻译主后端（本机）探测；显示状态、提示与既有引导事实', async () => {
    const services = ai({
      probeLocal: vi.fn(async () => ({
        reachable: false,
        state: 'not_running',
        models: [],
        hint: 'Ollama 已安装但没有运行',
      })),
    });
    renderLocal({ ai: services });
    await waitFor(() => expect(screen.getByTestId('set-adv-local-hint')).toHaveTextContent('Ollama 已安装但没有运行'));
    expect(services.probeLocal).toHaveBeenCalledWith('ollama', null);
    expect(screen.getByTestId('set-adv-local-status-badge')).toHaveTextContent('已装但没启动');
    expect(screen.getByTestId('set-adv-local-guide')).toBeInTheDocument();
    expect(screen.queryByText('就绪')).toBeNull();
  });

  it('切到 LM Studio 立即按 LM Studio 探测；保存过的地址原样传入', async () => {
    const services = ai();
    renderLocal({ ai: services });
    await screen.findByTestId('set-adv-local-hint');
    await fireEvent.change(screen.getByTestId('set-adv-local-backend-select'), { target: { value: 'lmstudio' } });
    await waitFor(() => expect(services.probeLocal).toHaveBeenLastCalledWith('lmstudio', null));

    cleanup();
    const saved = ai();
    const savedCfg = cfg({
      llm: {
        backends: {
          ollama: { kind: 'ollama', base_url: 'http://127.0.0.1:9999/', model: 'qwen3:4b', api_key: '' },
        },
        tasks: { translate: { mode: 'local', primary: 'ollama', fallback: null } },
      },
    });
    renderLocal({ view: savedCfg, ai: saved });
    await screen.findByTestId('set-adv-local-hint');
    expect(saved.probeLocal).toHaveBeenCalledWith('ollama', 'http://127.0.0.1:9999/');
  });

  it('票 14：默认本机后端优先 llm.local.primary，空时才回退旧文字路由主后端', async () => {
    const local = cfg({
      llm: {
        backends: {
          ollama: { kind: 'ollama', base_url: 'http://127.0.0.1:11434/', model: 'qwen3:4b', api_key: '' },
          lmstudio: { kind: 'lmstudio', base_url: 'http://127.0.0.1:1234/', model: '', api_key: '' },
        },
        local: { primary: 'lmstudio', system_mt_fallback: true },
        tasks: { translate: { mode: 'cloud', primary: 'ollama', fallback: null } },
      },
    });
    renderLocal({ view: local, ai: ai() });
    await screen.findByTestId('set-adv-local-hint');
    expect((screen.getByTestId('set-adv-local-backend-select') as HTMLSelectElement).value).toBe('lmstudio');

    cleanup();
    const legacy = cfg({
      llm: {
        backends: {
          ollama: { kind: 'ollama', base_url: 'http://127.0.0.1:11434/', model: 'qwen3:4b', api_key: '' },
          lmstudio: { kind: 'lmstudio', base_url: 'http://127.0.0.1:1234/', model: '', api_key: '' },
        },
        local: { primary: '', system_mt_fallback: true },
        tasks: { translate: { mode: 'local', primary: 'lmstudio', fallback: null } },
      },
    });
    renderLocal({ view: legacy, ai: ai() });
    await screen.findByTestId('set-adv-local-hint');
    expect((screen.getByTestId('set-adv-local-backend-select') as HTMLSelectElement).value).toBe('lmstudio');
  });

  it('模型列表走 llm_list_models（只按已保存后端）；重新获取会再取一次', async () => {
    const services = ai();
    renderLocal({ ai: services });
    await waitFor(() => expect(services.listModels).toHaveBeenCalledWith('ollama'));
    expect(await screen.findByTestId('set-adv-local-models-list')).toHaveTextContent('qwen3:4b');
    await fireEvent.click(screen.getByTestId('set-adv-local-models-refresh'));
    await waitFor(() => expect(services.listModels).toHaveBeenCalledTimes(2));
  });

  it('本机后端还没保存：不调模型列表，如实说明先保存', async () => {
    const services = ai();
    const bare = cfg({ llm: { backends: {}, tasks: { translate: { mode: 'cloud', primary: 'deepseek', fallback: null } } } });
    renderLocal({ view: bare, ai: services });
    await screen.findByTestId('set-adv-local-hint');
    expect(services.listModels).not.toHaveBeenCalled();
    expect(screen.getByTestId('set-adv-local-models-message')).toHaveTextContent('先');
  });
});

describe('三色内存条与强制本机', () => {
  it('16GB + 4B：显示绿色（读 MEMORY_BAND 与 capability_report）', async () => {
    renderLocal();
    const band = await screen.findByTestId('set-adv-local-memory-band');
    expect(band).toHaveAttribute('data-band', 'green');
    expect(band).toHaveTextContent('内存够用');
  });

  it('红色组合：确认后把 local_llm 并入 perf.forced 并显示已强制使用', async () => {
    const { patch, calls } = patchSpy();
    const services = ai({
      probeLocal: vi.fn(async () => ({
        reachable: true,
        state: 'ready',
        models: [{ name: 'qwen3:14b', size_b: 14, load: 'loaded' }],
        hint: '',
      })),
    });
    const red = cfg({
      llm: {
        backends: { ollama: { kind: 'ollama', base_url: 'http://127.0.0.1:11434/', model: 'qwen3:14b', api_key: '' } },
        tasks: { translate: { mode: 'local', primary: 'ollama', fallback: null } },
      },
    });
    renderLocal({ view: red, patch, ai: services });
    expect(await screen.findByTestId('set-adv-local-memory-band')).toHaveAttribute('data-band', 'red');
    await fireEvent.click(screen.getByTestId('set-adv-local-memory-force'));
    expect(screen.getByTestId('set-adv-local-memory-risk')).toHaveTextContent('很慢');
    await fireEvent.click(screen.getByTestId('set-adv-local-memory-force-ok'));
    await waitFor(() => expect(calls[0]).toEqual(['perf', { forced: ['local_llm'] }, 'set-adv-local-memory']));
  });

  it('取消强制：不写配置', async () => {
    const { patch, calls } = patchSpy();
    const red = cfg({
      llm: {
        backends: { ollama: { kind: 'ollama', base_url: 'http://127.0.0.1:11434/', model: 'qwen3:14b', api_key: '' } },
        tasks: { translate: { mode: 'local', primary: 'ollama', fallback: null } },
      },
    });
    const services = ai({
      probeLocal: vi.fn(async () => ({ reachable: true, state: 'ready', models: [{ name: 'qwen3:14b', size_b: 14, load: 'loaded' }], hint: '' })),
    });
    renderLocal({ view: red, patch, ai: services });
    await fireEvent.click(await screen.findByTestId('set-adv-local-memory-force'));
    await fireEvent.click(screen.getByTestId('set-adv-local-memory-force-cancel'));
    expect(calls).toEqual([]);
  });

  it('读不到能力报告：不显示假档位，只说明读不到', async () => {
    const services = ai({ memoryInfo: vi.fn(async () => ({ memGb: null, headroomGb: null })) });
    renderLocal({ ai: services });
    expect(await screen.findByTestId('set-adv-local-memory-unknown')).toHaveTextContent('读不到内存信息');
    expect(screen.queryByTestId('set-adv-local-memory-band')).toBeNull();
  });
});

describe('CapabilitySection 迁入的有效行', () => {
  it('不允许回落云端：读写 llm.never_cloud_fallback', async () => {
    const { patch, calls } = patchSpy();
    renderLocal({ patch });
    await fireEvent.click(screen.getByTestId('set-adv-local-never-cloud-switch'));
    await waitFor(() => expect(calls[0]).toEqual(['llm.never_cloud_fallback', true, 'set-adv-local-never-cloud']));
  });

  it('自动档位与原因可见；选 A 写 perf.tier_override', async () => {
    const { patch, calls } = patchSpy();
    renderLocal({ patch });
    await waitFor(() => expect(screen.getByTestId('auto-tier-note')).toHaveTextContent('够用'));
    expect(screen.getByTestId('auto-tier-note')).toHaveTextContent('16GB');
    await fireEvent.change(screen.getByTestId('auto-tier-select'), { target: { value: '0' } });
    await waitFor(() => expect(calls[0]).toEqual(['perf', { tier_override: 'A' }, 'set-adv-cap-tier']));
  });

  it('档位已覆盖：显示徽标，恢复自动只清覆盖', async () => {
    const { patch, calls } = patchSpy();
    renderLocal({ view: cfg({ perf: { tier_override: 'C', diarization: 'low', denoise: false, draft_asr: false } }), patch });
    await waitFor(() => expect(screen.getByTestId('auto-tier-badge')).toBeInTheDocument());
    await fireEvent.click(screen.getByTestId('auto-tier-restore'));
    await waitFor(() => expect(calls[0]).toEqual(['perf', { tier_override: 'auto' }, 'set-adv-cap-tier']));
  });

  it('按档项被改：显示“已手动设置”，恢复按档写回推荐值', async () => {
    const { patch, calls } = patchSpy();
    renderLocal({ view: cfg({ perf: { tier_override: 'auto', diarization: 'mid', denoise: true, draft_asr: true } }), patch });
    await waitFor(() => expect(screen.getByTestId('auto-perf-denoise-badge')).toBeInTheDocument());
    await fireEvent.click(screen.getByTestId('auto-perf-denoise-restore'));
    await waitFor(() => expect(calls[0]).toEqual(['perf', { denoise: false }, 'set-adv-cap-perf-denoise']));
    expect(screen.queryByTestId('auto-perf-diarization-badge')).toBeNull();
  });

  it('降噪 / 草稿识别保持“暂未提供”且不可改；说话人区分仍可改', async () => {
    renderLocal();
    await waitFor(() => expect(screen.getByTestId('auto-perf-diarization-select')).not.toBeDisabled());
    expect(screen.getByTestId('set-adv-cap-perf-denoise')).toHaveTextContent('暂未提供');
    expect(screen.getByTestId('auto-perf-denoise-select')).toBeDisabled();
    expect(screen.getByTestId('auto-perf-draft_asr-select')).toBeDisabled();
  });

  it('启动时才读的项统一给“重启生效”说明', async () => {
    renderLocal();
    expect(screen.getByTestId('auto-next-start')).toHaveTextContent('重启');
  });

  it('档位未知（无自动档位、无覆盖）：按档项不可改', async () => {
    renderLocal({ perf: perf({ autoTier: async () => null }) });
    await waitFor(() => expect(screen.getByTestId('auto-perf-diarization-select')).toBeDisabled());
  });

  it('档位读不到（命令失败）：页面照常，按档项不可改', async () => {
    renderLocal({
      perf: perf({
        autoTier: async () => {
          throw new Error('x');
        },
      }),
    });
    await waitFor(() => expect(screen.getByTestId('auto-perf-diarization-select')).toBeDisabled());
    expect(screen.queryByTestId('auto-error')).toBeNull();
  });

  it('档位是手动指定的（source=override）：自动值未知，不把覆盖当自动', async () => {
    renderLocal({
      view: cfg({ perf: { tier_override: 'C', diarization: 'low', denoise: false, draft_asr: false } }),
      perf: perf({ autoTier: async () => ({ tier: 'C', reason: '你手动指定了 C 档。', source: 'override', measured: false }) }),
    });
    await waitFor(() => expect(screen.getByTestId('auto-tier-badge')).toBeInTheDocument());
    expect(screen.getByTestId('auto-tier-note')).not.toHaveTextContent('手动指定');
  });

  it('旁听设备已手动：恢复自动同时清名称与 UID', async () => {
    const { patch, calls } = patchSpy();
    const devices = perf({
      devices: async () => ({
        outputs: [{ id: '1', uid: 'u1', name: 'AirPods' }],
        inputs: [],
        autoSelected: null,
        rejected: [],
      }),
    });
    renderLocal({ view: cfg({ devices: { tts_out: 'AirPods', tts_out_uid: 'u1' } }), patch, perf: devices });
    await waitFor(() => expect(screen.getByTestId('auto-dev-tts-out-badge')).toBeInTheDocument());
    await fireEvent.click(screen.getByTestId('auto-dev-tts-out-restore'));
    await waitFor(() => expect(calls[0]).toEqual(['devices', { tts_out: null, tts_out_uid: '' }, 'set-adv-cap-device']));
  });

  it('旁听输出：显示实际自动设备与被拒原因；选设备写名称+UID', async () => {
    const { patch, calls } = patchSpy();
    const devices: AutoDevices = {
      outputs: [
        { id: '7', uid: 'u7', name: 'MacBook 扬声器' },
        { id: '8', uid: 'u8', name: 'AirPods' },
      ],
      autoSelected: { id: '8', uid: 'u8', name: 'AirPods' },
      rejected: [{ id: '42', name: 'BlackHole 2ch', reason: '名字像虚拟声卡，选它可能让对方听到。' }],
    };
    renderLocal({ patch, perf: perf({ devices: async () => devices }) });
    await waitFor(() => expect(screen.getByTestId('auto-dev-tts-out-note')).toHaveTextContent('AirPods'));
    expect(screen.getByTestId('auto-dev-rejected')).toHaveTextContent('BlackHole 2ch：名字像虚拟声卡');
    await fireEvent.change(screen.getByTestId('auto-dev-tts-out-select'), { target: { value: '0' } });
    await waitFor(() => expect(calls[0]).toEqual(['devices', { tts_out: 'MacBook 扬声器', tts_out_uid: 'u7' }, 'set-adv-cap-device']));
  });

  it('旁听输出：设备列表读不到时退回只能恢复自动', async () => {
    renderLocal({
      view: cfg({ devices: { tts_out: 'AirPods', tts_out_uid: 'u8' } }),
      perf: perf({
        devices: async () => {
          throw new Error('x');
        },
      }),
    });
    await waitFor(() => expect(screen.getByTestId('auto-dev-tts-out-note')).toHaveTextContent('读不到设备列表'));
    expect(screen.queryByTestId('auto-dev-rejected')).toBeNull();
  });

  it('保存失败：显示白话错误，不吞掉', async () => {
    const patch: PatchFn = async () => {
      throw new Error('boom');
    };
    renderLocal({ patch });
    await fireEvent.change(await screen.findByTestId('auto-tier-select'), { target: { value: '0' } });
    await waitFor(() => expect(screen.getByTestId('auto-error')).toBeInTheDocument());
  });

  it('每个会保存的项都有 SettingRow：行内保存状态有处渲染', () => {
    renderLocal();
    for (const id of [
      'set-adv-cap-tier',
      'set-adv-cap-perf-denoise',
      'set-adv-cap-perf-draft-asr',
      'set-adv-cap-perf-diarization',
      'set-adv-cap-device',
      'set-adv-local-never-cloud',
      'set-adv-local-memory',
    ]) {
      expect(screen.getByTestId(`save-state-${id}`), `${id} 缺行内保存状态区`).toBeInTheDocument();
    }
  });

  it('显示启动时实际探测到的档位；手动覆盖时探测值与覆盖值同时可见', async () => {
    renderLocal({
      view: cfg({
        device: { detected_tier: 'A' },
        perf: { tier_override: 'C', diarization: 'low', denoise: false, draft_asr: false },
      }),
      perf: perf({ autoTier: async () => ({ tier: 'C', reason: '你手动指定了 C 档。', source: 'override', measured: false }) }),
    });
    await waitFor(() => expect(screen.getByTestId('auto-detected-tier')).toHaveTextContent('充裕'));
    expect(screen.getByTestId('auto-detected-tier')).toHaveTextContent('吃力');
  });

  it('未就绪：本机后端与回落开关灰显', () => {
    renderLocal({ view: null, ready: false });
    expect(screen.getByTestId('set-adv-local-backend-select')).toBeDisabled();
    expect(screen.getByTestId('set-adv-local-never-cloud-switch')).toBeDisabled();
  });
});
