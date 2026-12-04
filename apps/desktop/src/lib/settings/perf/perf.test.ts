// 能力档位与设备选择逻辑（渲染行已迁到高级设置 · 本机服务，见 tabs/adv/local-service-section.test.ts）。
import { describe, expect, it } from 'vitest';
import {
  capOptions,
  deviceOptions,
  isOnPrimary,
  perfOverride,
  perfPatch,
  tierOverride,
  tierRestorePatch,
  tokenCapOverride,
  ttsOutOverride,
  ttsOutPatch,
  ttsOutRestorePatch,
} from './logic';
import type { ConfigView } from '../types';

const cfg = (over: Record<string, unknown> = {}): ConfigView => ({
  perf: { tier_override: 'auto', diarization: 'mid', denoise: false, draft_asr: true },
  devices: { tts_out: null, tts_out_uid: '' },
  minutes: { session_token_cap: 200000 },
  tier_defaults: {
    A: { diarization: 'high', denoise: false, draft_asr: true },
    B: { diarization: 'mid', denoise: false, draft_asr: true },
    C: { diarization: 'low', denoise: false, draft_asr: false },
  },
  ...over,
});

describe('逻辑', () => {
  it('档位覆盖：auto/缺省/null 为自动，恢复写 auto', () => {
    expect(tierOverride(cfg())).toBeNull();
    expect(tierOverride(cfg({ perf: { tier_override: 'C' } }))).toBe('C');
    expect(tierOverride(null)).toBeNull();
    expect(tierRestorePatch()).toEqual({ perf: { tier_override: 'auto' } });
  });
  it('按档项：与该档推荐相同=按档，不同=手动；恢复=写回推荐值', () => {
    expect(perfOverride(cfg(), 'B', 'diarization')).toBeNull();
    expect(perfOverride(cfg({ perf: { diarization: 'off' } }), 'B', 'diarization')).toBe('off');
    expect(perfOverride(cfg(), null, 'diarization')).toBeNull();
    expect(perfPatch(cfg(), 'A', 'diarization', null)).toEqual({ perf: { diarization: 'high' } });
  });
  it('设备与 token 上限覆盖', () => {
    expect(ttsOutOverride(cfg())).toBeNull();
    expect(ttsOutOverride(cfg({ devices: { tts_out: 'AirPods' } }))).toBe('AirPods');
    expect(ttsOutRestorePatch()).toEqual({ devices: { tts_out: null, tts_out_uid: '' } });
    expect(tokenCapOverride(cfg())).toBeNull();
    expect(tokenCapOverride(cfg({ minutes: { session_token_cap: 500000 } }))).toBe(500000);
    expect(capOptions(300000).map((o) => o.value)).toContain(300000);
  });
  it('设备选项补上已拔掉的当前设备；回到主后端的事件不算“被切换”', () => {
    const devs = {
      outputs: [
        { id: '7', uid: 'u7', name: 'MacBook 扬声器' },
        { id: '8', uid: 'u8', name: 'AirPods' },
      ],
      autoSelected: { id: '8', uid: 'u8', name: 'AirPods' },
      rejected: [{ id: '42', name: 'BlackHole 2ch', reason: '名字像虚拟声卡，选它可能让对方听到。' }],
    };
    expect(deviceOptions(devs, 'Gone').map((o) => o.value)).toEqual(['MacBook 扬声器', 'AirPods', 'Gone']);
    expect(ttsOutPatch(null, 'X')).toEqual({ devices: { tts_out: 'X', tts_out_uid: '' } });
    const c = cfg({ llm: { tasks: { translate: { primary: 'deepseek' } } } });
    expect(isOnPrimary(c, 'deepseek')).toBe(true);
    expect(isOnPrimary(c, 'ollama')).toBe(false);
  });
});
