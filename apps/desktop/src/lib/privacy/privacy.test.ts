import zh from '$lib/i18n/zh-CN.json';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import PrivacyPanel from './PrivacyPanel.svelte';
import { IpcError } from '$lib/ipc';
import { audioStatusText, canErase, destinationLabel, friendlyMessage, summaryText } from './logic';
import type { DataFlowReport, Destination } from './types';

afterEach(cleanup);

const cloudDest: Destination = {
  backend: 'deepseek',
  kind: 'deepseek',
  host: 'api.deepseek.com',
  locality: 'cloud',
  remote_local_warning: false,
};
const localDest: Destination = {
  backend: 'ollama',
  kind: 'ollama',
  host: '127.0.0.1',
  locality: 'local',
  remote_local_warning: false,
};

const localRealtime = {
  audio_leaves_device: false,
  listen: { scheme: 'local' as const, active: false, provider: null, host: null, consent: false },
  speak: { scheme: 'local' as const, active: false, provider: null, host: null, consent: false },
};

function report(over: Partial<DataFlowReport> = {}): DataFlowReport {
  return {
    audio_leaves_device: false,
    summary: 'text_to_cloud',
    cloud_hosts: ['api.deepseek.com'],
    has_remote_local_warning: false,
    realtime: localRealtime,
    tasks: [
      { task: 'translate', content: 'translate_text', destinations: [cloudDest], text_leaves_device: true, unresolved: false },
      { task: 'minutes', content: 'minutes_text', destinations: [localDest], text_leaves_device: false, unresolved: false },
      { task: 'background', content: 'background_text', destinations: [], text_leaves_device: false, unresolved: false },
    ],
    ...over,
  };
}

describe('privacy 数据去向', () => {
  it('顶部固定说明音频不出本机，云场景只说文字发往所选地址', () => {
    render(PrivacyPanel, { report: report() });
    expect(screen.getByTestId('privacy-audio')).toHaveTextContent('会议音频不会离开这台电脑');
    expect(screen.getByTestId('privacy-summary')).toHaveTextContent('只有识别后的文字会发往：api.deepseek.com');
    expect(screen.getByTestId('privacy-row-translate')).toHaveTextContent('DeepSeek · api.deepseek.com');
    expect(screen.getByTestId('privacy-row-minutes')).toHaveTextContent('这台电脑');
    expect(screen.getByTestId('privacy-row-background')).toHaveTextContent('没有内容发出');
  });
  it('全本地时说明没有任何内容发出', () => {
    const r = report({ summary: 'all_on_device', cloud_hosts: [] });
    expect(summaryText(r)).toBe(zh['privacy.summary.all_on_device']);
  });
  it('配置缺项时不谎称没有内容发出，按云端处理并白话提示', () => {
    const r = report({
      summary: 'unknown',
      cloud_hosts: [],
      tasks: [{ task: 'minutes', content: 'minutes_text', destinations: [], text_leaves_device: true, unresolved: true }],
    });
    render(PrivacyPanel, { report: r });
    expect(summaryText(r)).toBe(zh['privacy.summary.unknown']);
    expect(screen.getByTestId('privacy-summary')).toHaveTextContent('无法确认');
    expect(screen.getByTestId('privacy-summary')).not.toHaveTextContent('没有任何内容发出');
    expect(screen.getByTestId('privacy-row-minutes')).toHaveTextContent('无法确认去向');
    expect(screen.getByTestId('privacy-row-minutes')).not.toHaveTextContent('没有内容发出');
  });
  it('本地来源指向远程时警告，表外域名标红列出', () => {
    render(PrivacyPanel, { report: report({ has_remote_local_warning: true }), unlisted: ['evil.example.net'] });
    expect(screen.getByTestId('privacy-remote-warning')).toHaveTextContent('另一台机器');
    expect(screen.getByTestId('privacy-unlisted')).toHaveTextContent('evil.example.net');
    expect(destinationLabel({ ...localDest, host: '192.168.1.2', remote_local_warning: true })).toContain('192.168.1.2');
  });
  it('开启云端实时同传且已授权时明确告知音频出境与目标域名', () => {
    const r = report({
      audio_leaves_device: true,
      summary: 'audio_and_text_to_cloud',
      cloud_hosts: ['us-central1-aiplatform.googleapis.com'],
      realtime: {
        audio_leaves_device: true,
        listen: {
          scheme: 'cloud',
          active: true,
          provider: 'gemini',
          host: 'us-central1-aiplatform.googleapis.com',
          consent: true,
        },
        speak: { scheme: 'local', active: false, provider: null, host: null, consent: false },
      },
    });
    expect(audioStatusText(r)).toContain('us-central1-aiplatform.googleapis.com');
    expect(summaryText(r)).toContain('会议音频与文字会发往：us-central1-aiplatform.googleapis.com');
    render(PrivacyPanel, { report: r });
    expect(screen.getByTestId('privacy-audio')).toHaveTextContent('已开启云端实时同传，会议音频将发往：us-central1-aiplatform.googleapis.com');
    expect(screen.getByTestId('privacy-realtime-listen')).toHaveTextContent('云端（已授权）· us-central1-aiplatform.googleapis.com');
    expect(screen.getByTestId('privacy-realtime-speak')).toHaveTextContent('本机处理');
  });
  it('选了云端实时但未确认授权时提示暂不上传，不报已出境', () => {
    const r = report({
      audio_leaves_device: false,
      realtime: {
        audio_leaves_device: false,
        listen: {
          scheme: 'cloud',
          active: false,
          provider: 'doubao',
          host: 'openspeech.bytedance.com',
          consent: false,
        },
        speak: { scheme: 'local', active: false, provider: null, host: null, consent: false },
      },
    });
    render(PrivacyPanel, { report: r });
    expect(screen.getByTestId('privacy-audio')).toHaveTextContent('尚未确认授权，音频暂不上传');
    expect(screen.getByTestId('privacy-realtime-listen')).toHaveTextContent('未确认授权，暂不上传');
  });
});

describe('privacy 音频状态三态（不假承诺）', () => {
  it('报告未到时写读取中，不断言音频不出本机', () => {
    render(PrivacyPanel);
    const audio = screen.getByTestId('privacy-audio');
    expect(audio).toHaveTextContent(zh['privacy.audio_loading']);
    expect(audio).not.toHaveTextContent('会议音频不会离开这台电脑');
  });

  it('读取失败写状态未读到并可重试', async () => {
    const onRetry = vi.fn();
    render(PrivacyPanel, { report: null, reportFailed: true, onRetry });
    const audio = screen.getByTestId('privacy-audio');
    expect(audio).toHaveTextContent(zh['privacy.audio_unread']);
    expect(audio).not.toHaveTextContent('会议音频不会离开这台电脑');
    await fireEvent.click(screen.getByTestId('privacy-audio-retry'));
    expect(onRetry).toHaveBeenCalledOnce();
  });

  it('logic: report=null 不再回落成「不会离开这台电脑」', () => {
    expect(audioStatusText(null)).toBe(zh['privacy.audio_loading']);
    expect(audioStatusText(null, true)).toBe(zh['privacy.audio_unread']);
  });
});

describe('privacy 勾选式清除', () => {
  it('不勾选或确认词不对时按钮禁用；可再生项无需确认词', async () => {
    expect(canErase(new Set(), '')).toBe(false);
    expect(canErase(new Set(['history_and_minutes']), '')).toBe(false);
    expect(canErase(new Set(['history_and_minutes']), '清除')).toBe(true);
    expect(canErase(new Set(['audio_cache', 'usage_stats']), '')).toBe(true);

    const onErase = vi.fn(async () => ({ cleared: ['audio_cache' as const], failed: [] }));
    render(PrivacyPanel, { report: report(), onErase });
    const run = screen.getByTestId('erase-run');
    expect(run).toBeDisabled();
    await fireEvent.click(screen.getByTestId('erase-history_and_minutes'));
    expect(run).toBeDisabled();
    await fireEvent.input(screen.getByTestId('erase-confirm'), { target: { value: '清除' } });
    expect(run).toBeEnabled();
  });
  it('失败项列出残留并可重试，成功项取消勾选', async () => {
    const onErase = vi
      .fn()
      .mockResolvedValueOnce({
        cleared: ['audio_cache'],
        failed: [{ item: 'settings', residual: ['a.bin'] }],
      })
      .mockResolvedValueOnce({ cleared: ['settings'], failed: [] });
    render(PrivacyPanel, { report: report(), onErase });
    await fireEvent.click(screen.getByTestId('erase-audio_cache'));
    await fireEvent.click(screen.getByTestId('erase-settings'));
    await fireEvent.input(screen.getByTestId('erase-confirm'), { target: { value: '清除' } });
    await fireEvent.click(screen.getByTestId('erase-run'));
    await waitFor(() => expect(screen.getByTestId('erase-residual')).toHaveTextContent('a.bin'));
    expect(onErase).toHaveBeenLastCalledWith(['audio_cache', 'settings'], '清除');
    expect((screen.getByTestId('erase-audio_cache') as HTMLInputElement).checked).toBe(false);
    await fireEvent.click(screen.getByTestId('erase-retry'));
    await waitFor(() => expect(screen.getByTestId('erase-done')).toHaveTextContent('设置'));
    expect(onErase).toHaveBeenLastCalledWith(['settings'], '清除');
    expect(screen.queryByTestId('erase-residual')).toBeNull();
  });
  it('后端未接线或抛错时给一句白话 + 不超过 2 个按钮，且无错误码', async () => {
    const onErase = vi.fn().mockRejectedValue({ user_message: 'E_DB 写入失败 sqlite constraint', detail: 'x' });
    render(PrivacyPanel, { report: report(), onErase });
    await fireEvent.click(screen.getByTestId('erase-audio_cache'));
    await fireEvent.click(screen.getByTestId('erase-run'));
    const box = await screen.findByTestId('privacy-error');
    expect(box).toHaveTextContent('出了点问题，请重试。');
    expect(box.textContent).not.toMatch(/E_/);
    expect(box.querySelectorAll('button').length).toBeLessThanOrEqual(2);
  });
});

describe('privacy 友好错误', () => {
  it('友好错误：不泄露错误码，未实现命令变为“还没准备好”', () => {
    expect(friendlyMessage({ user_message: 'E_TR_TIMEOUT 超时' })).toBe(zh['privacy.error.generic']);
    expect(friendlyMessage({ user_message: '翻译接口没有响应，请重试。' })).toBe('翻译接口没有响应，请重试。');
    expect(friendlyMessage({ user_message: 'x', detail: 'not_ready:run_erase' })).toBe(zh['common.not_ready']);
    expect(friendlyMessage(new Error('boom'))).toBe(zh['privacy.error.generic']);
  });
  it('友好错误：命令失败（IpcError）显示后端白话，超长或带错误码仍回落通用句', () => {
    const dto = (user_message: string) => ({ code: 'E_INTERNAL', user_message, buttons: [], retryable: false, detail: 'rejected:x' });
    expect(friendlyMessage(new IpcError(dto('请先结束会议再清理历史。')))).toBe('请先结束会议再清理历史。');
    expect(friendlyMessage(new IpcError(dto('E_DL_FAIL 失败')))).toBe(zh['privacy.error.generic']);
    expect(friendlyMessage(new IpcError(dto('字'.repeat(121))))).toBe(zh['privacy.error.generic']);
  });
});

describe('privacy 文案表检查（ux-principles §7）', () => {
  const entries = Object.entries(zh as Record<string, string>).filter(
    ([k]) => k.startsWith('privacy.') || k.startsWith('diag.'),
  );
  it('有文案且无 E_ 错误码', () => {
    expect(entries.length).toBeGreaterThan(30);
    for (const [k, v] of entries) expect(v, k).not.toMatch(/E_[A-Z]/);
  });
  it('不出现术语表外词（穿透、ON AIR、档位 A/B/C 等）', () => {
    const banned = /穿透|ON AIR|档位|[ABC] ?档|熔断|后端|token/i;
    for (const [k, v] of entries) expect(v, k).not.toMatch(banned);
  });
  it('渲染出的面板文字同样不含禁用词', () => {
    const { container } = render(PrivacyPanel, { report: report(), unlisted: ['x.example.net'] });
    expect(container.textContent).not.toMatch(/E_[A-Z]|穿透|ON AIR|档位|熔断|后端/);
  });
});
