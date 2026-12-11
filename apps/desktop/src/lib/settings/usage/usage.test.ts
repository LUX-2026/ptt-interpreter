// 用量与预算页（W-08）：逻辑 + 组件（读表、预算进度、清除二次确认、写配置）+ 会议页状态行。
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { UsageLine, UsageUpdateData } from '$lib/bindings';
import MeetingUsageLine from './MeetingUsageLine.svelte';
import UsagePage from './UsagePage.svelte';
import {
  budgetRows,
  budgetText,
  formatCost,
  formatTokens,
  levelNotice,
  onCapValue,
  parseCap,
  showUsage,
  taskLabel,
  totals,
  type UsageServices,
} from './logic';

afterEach(cleanup);

const LINES: UsageLine[] = [
  { task: 'translate', backend: 'deepseek', in_tokens: 1200, out_tokens: 800, cost_est: 0.012 },
  { task: 'minutes', backend: 'ollama', in_tokens: 30_000, out_tokens: 2000, cost_est: null },
];
const SNAP: UsageUpdateData = { session_cost_est: 0.012, day_cost_est: 4, month_cost_est: 10, ratio: 0.8, level: 'warn' };

function svc(over: Partial<UsageServices> = {}, cfg: Record<string, unknown> = {}): UsageServices {
  let config: Record<string, unknown> = {
    cost: { show_usage: true },
    llm: { budget: { daily_cap: 5, monthly_cap: null, on_cap: 'continue' } },
    ...cfg,
  };
  return {
    loadConfig: vi.fn(async () => config),
    patch: vi.fn(async (path: string, value: unknown) => {
      const keys = path.split('.');
      const next = structuredClone(config) as Record<string, unknown>;
      let cur = next;
      for (const k of keys.slice(0, -1)) cur = (cur[k] ??= {}) as Record<string, unknown>;
      cur[keys[keys.length - 1]!] = value;
      config = next;
      return next;
    }),
    usage: vi.fn(async () => LINES),
    clear: vi.fn(async () => {}),
    onUpdate: vi.fn(() => () => {}),
    ...over,
  };
}

describe('usage 逻辑', () => {
  it('金额/令牌格式化：null 显示 —，小额保留三位', () => {
    expect(formatCost(null)).toBe('—');
    expect(formatCost(0.012)).toBe('¥0.012');
    expect(formatCost(12.345)).toBe('¥12.35');
    expect(formatTokens(950)).toBe('950');
    expect(formatTokens(30_000)).toBe('30.0k');
  });

  it('合计：只累加有估算的行；全无估算为 null', () => {
    expect(totals(LINES)).toEqual({ inTokens: 31_200, outTokens: 2800, cost: 0.012 });
    expect(totals([LINES[1]!]).cost).toBeNull();
    expect(totals([]).cost).toBeNull();
  });

  it('预算进度与超限提示', () => {
    const rows = budgetRows({ llm: { budget: { daily_cap: 5, monthly_cap: null } } }, SNAP);
    expect(rows[0]).toMatchObject({ id: 'day', used: 4, cap: 5, ratio: 0.8 });
    expect(rows[1]).toMatchObject({ id: 'month', cap: null, ratio: null });
    expect(budgetText(rows[0]!)).toContain('80%');
    expect(budgetText(rows[1]!)).toContain('没设上限');
    expect(levelNotice('ok')).toBeNull();
    expect(levelNotice('warn')).toContain('接近');
    expect(levelNotice('cap')).toContain('已到');
  });

  it('上限输入：空=不限，非正数/非数字拒绝', () => {
    expect(parseCap('')).toBeNull();
    expect(parseCap(' 3.456 ')).toBe(3.46);
    expect(parseCap('0')).toBeUndefined();
    expect(parseCap('-1')).toBeUndefined();
    expect(parseCap('abc')).toBeUndefined();
  });

  it('配置读取的默认值与未知任务名', () => {
    expect(onCapValue(null)).toBe('continue');
    expect(onCapValue({ llm: { budget: { on_cap: 'stop' } } })).toBe('stop');
    expect(showUsage(null)).toBe(true);
    expect(showUsage({ cost: { show_usage: false } })).toBe(false);
    expect(taskLabel('translate')).toBe('翻译');
    expect(taskLabel('weird')).toBe('其他');
  });
});

describe('UsagePage', () => {
  it('读本场用量并列表；切换范围重读', async () => {
    const s = svc();
    render(UsagePage, { services: s });
    await waitFor(() => expect(screen.getAllByTestId('usage-row')).toHaveLength(2));
    expect(s.usage).toHaveBeenCalledWith('session');
    expect(screen.getByTestId('usage-total')).toHaveTextContent('¥0.012');
    await fireEvent.click(screen.getByTestId('usage-range-month'));
    await waitFor(() => expect(s.usage).toHaveBeenLastCalledWith('month'));
  });

  it('usage_update 到达：显示超限提示与预算进度', async () => {
    let push: (u: UsageUpdateData) => void = () => {};
    const s = svc({ onUpdate: vi.fn((cb) => ((push = cb), () => {})) });
    render(UsagePage, { services: s });
    await waitFor(() => expect(screen.getAllByTestId('usage-row').length).toBeGreaterThan(0));
    push(SNAP);
    await waitFor(() => expect(screen.getByTestId('usage-level')).toBeInTheDocument());
    expect(screen.getByTestId('usage-budget-day')).toHaveTextContent('80%');
  });

  it('清除统计要二次确认；取消不清', async () => {
    const s = svc();
    render(UsagePage, { services: s });
    await waitFor(() => expect(screen.getAllByTestId('usage-row')).toHaveLength(2));
    await fireEvent.click(screen.getByTestId('usage-clear'));
    await fireEvent.click(screen.getByTestId('usage-clear-no'));
    expect(s.clear).not.toHaveBeenCalled();
    await fireEvent.click(screen.getByTestId('usage-clear'));
    await fireEvent.click(screen.getByTestId('usage-clear-yes'));
    await waitFor(() => expect(s.clear).toHaveBeenCalledTimes(1));
    expect(await screen.findByTestId('usage-notice')).toBeInTheDocument();
  });

  it('改上限/到上限策略/显示开关都经 set_config 写对应键；非法上限不写', async () => {
    const s = svc();
    render(UsagePage, { services: s });
    await waitFor(() => expect(screen.getByTestId('usage-cap-day')).not.toBeDisabled());
    const day = screen.getByTestId('usage-cap-day') as HTMLInputElement;
    await fireEvent.change(day, { target: { value: '8' } });
    await waitFor(() => expect(s.patch).toHaveBeenCalledWith('llm.budget.daily_cap', 8));
    await fireEvent.change(screen.getByTestId('usage-cap-month'), { target: { value: '' } });
    await waitFor(() => expect(s.patch).toHaveBeenCalledWith('llm.budget.monthly_cap', null));
    await fireEvent.change(screen.getByTestId('usage-on-cap'), { target: { value: 'stop' } });
    await waitFor(() => expect(s.patch).toHaveBeenCalledWith('llm.budget.on_cap', 'stop'));
    await fireEvent.click(screen.getByTestId('usage-show-switch'));
    await waitFor(() => expect(s.patch).toHaveBeenCalledWith('cost.show_usage', false));
    const calls = (s.patch as ReturnType<typeof vi.fn>).mock.calls.length;
    await fireEvent.change(day, { target: { value: '-3' } });
    expect((s.patch as ReturnType<typeof vi.fn>).mock.calls.length).toBe(calls);
    expect(await screen.findByTestId('usage-error')).toBeInTheDocument();
  });

  it('读取失败给一句白话', async () => {
    const s = svc({ usage: vi.fn(async () => Promise.reject(new Error('x'))) });
    render(UsagePage, { services: s });
    expect(await screen.findByTestId('usage-error')).toBeInTheDocument();
  });

  it('N-1180 读取真失败后不再停在「正在读取」，给重试按钮；重试成功恢复表格', async () => {
    const usage = vi
      .fn<UsageServices['usage']>()
      .mockRejectedValueOnce(new Error('boom'))
      .mockResolvedValueOnce(LINES);
    const s = svc({ usage });
    render(UsagePage, { services: s });
    // 失败落定：错误可读、加载态已清、出现重试入口
    expect(await screen.findByTestId('usage-error')).toHaveTextContent('读取用量失败');
    expect(screen.queryByTestId('usage-loading')).toBeNull();
    expect(screen.queryByTestId('usage-table')).toBeNull();
    await fireEvent.click(screen.getByTestId('usage-retry'));
    // 重试成功：错误消失、表格恢复
    await waitFor(() => expect(screen.getAllByTestId('usage-row')).toHaveLength(2));
    expect(screen.queryByTestId('usage-error')).toBeNull();
    expect(screen.queryByTestId('usage-retry')).toBeNull();
    expect(usage).toHaveBeenCalledTimes(2);
  });
});

describe('MeetingUsageLine（cost.show_usage 的读者）', () => {
  it('会议中且开关开着、有估算金额才显示', async () => {
    render(MeetingUsageLine, { active: true, services: svc() });
    expect(await screen.findByTestId('meeting-usage')).toHaveTextContent('¥0.012');
  });

  it('开关关了 / 不在会议中 / 没有估算 都不显示', async () => {
    const off = render(MeetingUsageLine, { active: true, services: svc({}, { cost: { show_usage: false } }) });
    await waitFor(() => expect(off.queryByTestId('meeting-usage')).toBeNull());
    off.unmount();
    const idle = render(MeetingUsageLine, { active: false, services: svc() });
    await Promise.resolve();
    expect(idle.queryByTestId('meeting-usage')).toBeNull();
    idle.unmount();
    const free = render(MeetingUsageLine, { active: true, services: svc({ usage: vi.fn(async () => [LINES[1]!]) }) });
    await waitFor(() => expect(free.queryByTestId('meeting-usage')).toBeNull());
  });
});
