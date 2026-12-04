// 本场延迟卡（v2 卡 16，主窗口 §2.12）：只显示真实链路日志汇聚出的本场值；
// 样本不足显示「—」与提示，不补 0、不借用历史会话；重连/降级计数同源。
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, render, screen, waitFor } from '@testing-library/svelte';
import '@testing-library/jest-dom/vitest';
import { invoke } from '@tauri-apps/api/core';
import zh from '$lib/i18n/zh-CN.json';
import LatencyCard from './LatencyCard.svelte';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));

afterEach(() => {
  cleanup();
  vi.mocked(invoke).mockReset();
});

const emptyStat = { p50_ms: null, p95_ms: null, n: 0, last_ms: null };
const stat = (p50: number, p95: number, n: number) => ({ p50_ms: p50, p95_ms: p95, n, last_ms: p50 });

const metrics = (over: Record<string, unknown> = {}) => ({
  scheme: 'local',
  direction: 'speak',
  first_text: emptyStat,
  first_translated: emptyStat,
  first_audio: emptyStat,
  reconnects: 0,
  degrades: 0,
  session_lines: 0,
  ...over,
});

const answer = (dto: unknown) => {
  vi.mocked(invoke).mockResolvedValue(dto);
};

describe('LatencyCard', () => {
  it('样本不足时三点都是「—」并提示，不显示 0', async () => {
    answer(metrics());
    render(LatencyCard);
    const card = await screen.findByTestId('latency-card');
    expect(card).toHaveTextContent(zh['home.latency.title']);
    for (const key of ['first_text', 'first_translated', 'first_audio']) {
      const tile = await screen.findByTestId(`latency-${key}`);
      expect(tile.querySelector('.value')?.textContent?.trim()).toBe('—');
      expect(tile).toHaveTextContent(zh['home.latency.few']);
    }
    expect(screen.getByTestId('latency-card')).toHaveTextContent('0');
    expect(invoke).toHaveBeenCalledWith('diag_metrics');
  });

  it('有数时显示 P50、P95·次数与本场重连/降级计数', async () => {
    answer(
      metrics({
        first_text: stat(420, 900, 5),
        first_translated: stat(1500, 2100, 4),
        first_audio: stat(2600, 3400, 3),
        reconnects: 2,
        degrades: 1,
      }),
    );
    render(LatencyCard);
    await waitFor(() =>
      expect(screen.getByTestId('latency-first_text').querySelector('.value')?.textContent?.trim()).toBe('420 ms'),
    );
    const text = screen.getByTestId('latency-first_text');
    expect(text).toHaveTextContent('P95 900 ms · 5 次');
    const tr = screen.getByTestId('latency-first_translated');
    expect(tr.querySelector('.value')?.textContent?.trim()).toBe('1.50 s');
    expect(tr).toHaveTextContent('P95 2.10 s · 4 次');
    const audio = screen.getByTestId('latency-first_audio');
    expect(audio.querySelector('.value')?.textContent?.trim()).toBe('2.60 s');
    const counters = screen.getByTestId('latency-card').querySelector('.counters');
    expect(counters?.textContent).toContain('重连2');
    expect(counters?.textContent).toContain('降级1');
  });
});
