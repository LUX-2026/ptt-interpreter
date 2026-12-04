import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import type { PreflightItem, PreflightReport } from '$lib/bindings';
import PreflightCard from './PreflightCard.svelte';
import { itemText, loopbackText } from './model';
import type { PreflightServices } from './services';

const it_ = (id: string, level: string, extra: Partial<PreflightItem> = {}): PreflightItem => ({
  id,
  level,
  detail: null,
  fix: null,
  ...extra,
});

function report(items: PreflightItem[], overall = 'bad'): PreflightReport {
  return { overall, items };
}

function svc(r: PreflightReport | null) {
  const s = {
    run: vi.fn(async () => r),
    loopback: vi.fn(async () => ({ result: 'level', peak_dbfs: -10, health: null, stats: null })),
    fix: vi.fn(async () => true),
  } satisfies PreflightServices;
  return s;
}

afterEach(cleanup);

describe('会前自检卡', () => {
  it('进入即自检；红黄绿与形状文字都显示，红项有修复按钮，ok 项没有', async () => {
    const s = svc(
      report([
        it_('mic_perm', 'ok'),
        it_('system_audio_perm', 'bad', { fix: { kind: 'open_settings', arg: 'system_audio' } }),
        it_('network', 'warn'),
        it_('models', 'unknown'),
      ]),
    );
    render(PreflightCard, { services: s });
    await screen.findByTestId('pf-mic_perm');
    expect(s.run).toHaveBeenCalledTimes(1);
    expect(screen.getByTestId('preflight-overall').dataset.overall).toBe('bad');
    expect(screen.getByTestId('pf-system_audio_perm').textContent).toContain('✕');
    expect(screen.getByTestId('pf-network').textContent).toContain('▲');
    expect(screen.getByTestId('pf-models').textContent).toContain('?');
    expect(screen.getByTestId('pf-models').textContent).toContain('暂时检测不到');
    expect(screen.queryByTestId('pf-fix-mic_perm')).toBeNull();
    await fireEvent.click(screen.getByTestId('pf-fix-system_audio_perm'));
    expect(s.fix).toHaveBeenCalledWith({ kind: 'open_settings', arg: 'system_audio' });
  });

  it('授权类修复后自动重新检查；打开设置类不重查', async () => {
    const s = svc(report([it_('mic_perm', 'warn', { fix: { kind: 'request_perm', arg: 'microphone' } })], 'warn'));
    render(PreflightCard, { services: s });
    await fireEvent.click(await screen.findByTestId('pf-fix-mic_perm'));
    await waitFor(() => expect(s.run).toHaveBeenCalledTimes(2));
  });

  it('回环自测：点“测一下”真跑回环、显示结果并重新检查；提示限制说明', async () => {
    const s = svc(report([it_('loopback', 'warn', { fix: { kind: 'run_loopback', arg: null } })], 'warn'));
    render(PreflightCard, { services: s });
    await fireEvent.click(await screen.findByTestId('pf-fix-loopback'));
    await waitFor(() => expect(s.loopback).toHaveBeenCalledWith(true));
    expect(await screen.findByTestId('preflight-loopback-result')).toHaveTextContent('收到了测试音');
    await waitFor(() => expect(s.run).toHaveBeenCalledTimes(2));
    expect(screen.getByText(/蓝牙耳机的麦克风是否稳定/)).toBeInTheDocument();
  });

  it('会议软件选设备项：info，带“复制设备名”', async () => {
    const s = svc(report([it_('meeting_app', 'info', { detail: 'BlackHole 2ch', fix: { kind: 'copy', arg: 'BlackHole 2ch' } })], 'ok'));
    render(PreflightCard, { services: s });
    const row = await screen.findByTestId('pf-meeting_app');
    expect(row.textContent).toContain('BlackHole 2ch');
    await fireEvent.click(screen.getByTestId('pf-fix-meeting_app'));
    expect(s.fix).toHaveBeenCalledWith({ kind: 'copy', arg: 'BlackHole 2ch' });
  });

  it('检查失败显示重试提示，不当通过', async () => {
    render(PreflightCard, { services: svc(null) });
    expect(await screen.findByTestId('preflight-failed')).toBeInTheDocument();
  });
});

describe('文案映射', () => {
  it('未知 id/等级有兜底；回环各结果有一句话', () => {
    expect(itemText(it_('weird', 'warn'))).toBe('需要留意');
    expect(itemText(it_('virtual_mic', 'ok', { detail: 'BlackHole' }))).toBe('已安装（BlackHole）');
    for (const r of ['level', 'silent', 'no_device', 'busy']) expect(loopbackText({ result: r, peak_dbfs: null, health: null, stats: null }).length).toBeGreaterThan(4);
  });
});
