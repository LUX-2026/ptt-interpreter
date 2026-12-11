import { describe, expect, it } from 'vitest';
import type { CloudStatusDto } from '$lib/bindings';
import { ADC_LOGIN_COMMAND, AUTH_LABEL_KEY, adcState, apiKeyState } from './cloud.logic';

const s = (over: Partial<CloudStatusDto> = {}): CloudStatusDto => ({
  gemini: { available: false, reason: null },
  doubao: { available: false, reason: null },
  ...over,
});

describe('云端认证状态', () => {
  it('ADC 已登录 / 未登录 / 失效 / 未知', () => {
    expect(adcState(s({ gemini: { available: true, reason: null } }))).toBe('logged_in');
    expect(adcState(s({ gemini: { available: false, reason: 'adc_missing' } }))).toBe('logged_out');
    expect(adcState(s({ gemini: { available: false, reason: 'adc_expired' } }))).toBe('expired');
    expect(adcState(s({ gemini: { available: false, reason: 'project_missing' } }))).toBe('logged_in');
    expect(adcState(null)).toBe('unknown');
  });

  it('API Key 有值=已登录、无值=未登录、后端报失效=失效', () => {
    expect(apiKeyState('abc', null, 'doubao')).toBe('logged_in');
    expect(apiKeyState('', null, 'gemini')).toBe('logged_out');
    expect(apiKeyState('abc', s({ gemini: { available: false, reason: 'api_key_invalid' } }), 'gemini')).toBe('expired');
  });

  it('每个状态都有文案 key 与可直接复制的重新登录命令', () => {
    for (const k of Object.values(AUTH_LABEL_KEY)) expect(k).toMatch(/^settings\.cloud\.auth\./);
    expect(ADC_LOGIN_COMMAND).toContain('gcloud auth application-default login');
  });
});
