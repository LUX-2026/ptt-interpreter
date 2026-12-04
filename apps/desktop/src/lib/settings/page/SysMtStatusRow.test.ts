// 票 16：系统翻译 · 语言包状态行（主窗口 §4.3 / 文案 319–334）。从旧翻译标签移入默认语言组后仍保持三态、
// 方向说明与四个下载结果；本文件只测这一块，不重复默认组的其它行。
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import '@testing-library/jest-dom/vitest';
import zh from '$lib/i18n/zh-CN.json';
import SysMtStatusRow from './SysMtStatusRow.svelte';
import type { AiServices, SystemMtStatusDto } from '../ai/types';

afterEach(cleanup);

const dto = (state: SystemMtStatusDto['state'], forward = state, reverse = state): SystemMtStatusDto => ({
  state,
  pair: { src: 'zh-Hans', dst: 'en' },
  forward_state: forward,
  reverse_state: reverse,
  reverse_pair: { src: 'en', dst: 'zh-Hans' },
});

function svc(over: Partial<AiServices> = {}): AiServices {
  return {
    systemMtStatus: vi.fn(async () => dto('installed')),
    systemMtPrepare: vi.fn(async () => ({ outcome: 'installed', state: dto('installed') })),
    ...over,
  } as unknown as AiServices;
}

const mount = (services: AiServices, langPair = 'zh>en') => render(SysMtStatusRow, { props: { services, langPair } });

describe('语言包状态三态', () => {
  it('已装好：显示「语言包已装好」，没有下载动作', async () => {
    mount(svc());
    const state = await screen.findByTestId('set-lang-sysmt-state');
    expect(state).toHaveAttribute('data-state', 'installed');
    expect(state).toHaveTextContent(zh['settings.ai.sysmt.status.installed']);
    expect(screen.queryByTestId('set-lang-sysmt-download')).toBeNull();
    expect(screen.queryByTestId('set-lang-sysmt-note')).toBeNull();
  });

  it('还没下载：状态标题写体积，给「下载语言包」与一行系统窗口说明', async () => {
    mount(svc({ systemMtStatus: vi.fn(async () => dto('supported')) }));
    const state = await screen.findByTestId('set-lang-sysmt-state');
    expect(state).toHaveAttribute('data-state', 'supported');
    expect(state).toHaveTextContent(zh['settings.ai.sysmt.status.supported']);
    expect(screen.getByTestId('set-lang-sysmt-download')).toHaveTextContent(zh['settings.ai.sysmt.download']);
    expect(screen.getByTestId('set-lang-sysmt-note')).toHaveTextContent(zh['settings.ai.sysmt.download_note']);
  });

  it('不支持：不给下载，只给「换翻译方式」', async () => {
    mount(svc({ systemMtStatus: vi.fn(async () => dto('unsupported')) }));
    expect(await screen.findByTestId('set-lang-sysmt-state')).toHaveAttribute('data-state', 'unsupported');
    expect(screen.queryByTestId('set-lang-sysmt-download')).toBeNull();
    expect(screen.getByTestId('set-lang-sysmt-switch-provider')).toHaveTextContent(zh['settings.ai.sysmt.switch_provider']);
  });

  it('两个方向状态不同：状态行下常驻一行发言 / 旁听方向说明', async () => {
    mount(svc({ systemMtStatus: vi.fn(async () => dto('supported', 'installed', 'supported')) }));
    const detail = await screen.findByTestId('set-lang-sysmt-directions');
    expect(detail).toHaveTextContent(zh['settings.ai.sysmt.short.installed']);
    expect(detail).toHaveTextContent(zh['settings.ai.sysmt.short.supported']);
    expect(detail).toHaveTextContent('发言方向');
    expect(detail).toHaveTextContent('旁听方向');
  });

  it('读取失败：如实写失败并提供重试，不显示假状态', async () => {
    const systemMtStatus = vi.fn(async () => {
      throw new Error('no backend');
    });
    mount(svc({ systemMtStatus }));
    expect(await screen.findByTestId('set-lang-sysmt-status-failed')).toHaveTextContent(zh['settings.ai.sysmt.status_failed']);
    expect(screen.getByTestId('set-lang-sysmt-retry')).toBeInTheDocument();
    expect(screen.queryByTestId('set-lang-sysmt-state')).toBeNull();
  });
});

describe('下载语言包：四个结果都有可见反馈', () => {
  it('成功：提示可以用系统翻译，状态改为已装好', async () => {
    const api = svc({
      systemMtStatus: vi.fn(async () => dto('supported')),
      systemMtPrepare: vi.fn(async () => ({ outcome: 'installed', state: dto('installed') })),
    });
    mount(api);
    await fireEvent.click(await screen.findByTestId('set-lang-sysmt-download'));
    const out = await screen.findByTestId('set-lang-sysmt-outcome');
    expect(out).toHaveAttribute('data-outcome', 'installed');
    expect(out).toHaveTextContent(zh['settings.ai.sysmt.outcome.installed']);
    expect(screen.getByTestId('set-lang-sysmt-state')).toHaveAttribute('data-state', 'installed');
  });

  it('点下载前重查已是 installed：不再走 prepare，直接显示已装好（票 04）', async () => {
    const prepare = vi.fn(async () => ({ outcome: 'installed', state: dto('installed') }));
    const status = vi.fn().mockResolvedValueOnce(dto('supported')).mockResolvedValueOnce(dto('installed'));
    mount(svc({ systemMtStatus: status, systemMtPrepare: prepare }));
    await fireEvent.click(await screen.findByTestId('set-lang-sysmt-download'));
    expect(await screen.findByTestId('set-lang-sysmt-state')).toHaveAttribute('data-state', 'installed');
    expect(prepare).not.toHaveBeenCalled();
    expect(screen.getByTestId('set-lang-sysmt-outcome')).toHaveAttribute('data-outcome', 'installed');
  });

  it('取消：回原状态，明确写「已取消」而不是报错', async () => {
    const api = svc({
      systemMtStatus: vi.fn(async () => dto('supported')),
      systemMtPrepare: vi.fn(async () => ({ outcome: 'cancelled', state: dto('supported') })),
    });
    mount(api);
    await fireEvent.click(await screen.findByTestId('set-lang-sysmt-download'));
    expect(await screen.findByTestId('set-lang-sysmt-outcome')).toHaveTextContent(zh['settings.ai.sysmt.outcome.cancelled']);
  });

  it('不支持：说明换服务商', async () => {
    const api = svc({
      systemMtStatus: vi.fn(async () => dto('supported')),
      systemMtPrepare: vi.fn(async () => ({ outcome: 'unsupported', state: dto('unsupported') })),
    });
    mount(api);
    await fireEvent.click(await screen.findByTestId('set-lang-sysmt-download'));
    expect(await screen.findByTestId('set-lang-sysmt-outcome')).toHaveTextContent(zh['settings.ai.sysmt.outcome.unsupported']);
  });

  it('失败：写「没下载成功」并允许再试', async () => {
    const api = svc({
      systemMtStatus: vi.fn(async () => dto('supported')),
      systemMtPrepare: vi.fn(async () => ({ outcome: 'failed', state: dto('supported') })),
    });
    mount(api);
    await fireEvent.click(await screen.findByTestId('set-lang-sysmt-download'));
    expect(await screen.findByTestId('set-lang-sysmt-outcome')).toHaveAttribute('data-outcome', 'failed');
    expect(screen.getByTestId('set-lang-sysmt-outcome')).toHaveTextContent(zh['settings.ai.sysmt.outcome.failed']);
    await waitFor(() => expect(screen.getByTestId('set-lang-sysmt-download')).not.toBeDisabled());
  });

  it('后端忙：给一句「正在准备」，不当作失败', async () => {
    const api = svc({
      systemMtStatus: vi.fn(async () => dto('supported')),
      systemMtPrepare: vi.fn(async () => {
        throw { dto: { detail: 'rejected:system_mt_busy' } };
      }),
    });
    mount(api);
    await fireEvent.click(await screen.findByTestId('set-lang-sysmt-download'));
    expect(await screen.findByTestId('set-lang-sysmt-busy')).toHaveTextContent(zh['settings.ai.sysmt.busy']);
    expect(screen.queryByTestId('set-lang-sysmt-outcome')).toBeNull();
    expect(screen.getByTestId('set-lang-sysmt-download')).not.toBeDisabled();
  });

  it('语言对变化：重新读语言包状态', async () => {
    const systemMtStatus = vi.fn(async () => dto('installed'));
    const { rerender } = render(SysMtStatusRow, { props: { services: svc({ systemMtStatus }), langPair: 'zh>en' } });
    await waitFor(() => expect(systemMtStatus).toHaveBeenCalledTimes(1));
    await rerender({ services: svc({ systemMtStatus }), langPair: 'zh>ja' });
    await waitFor(() => expect(systemMtStatus).toHaveBeenCalledTimes(2));
  });
});

// 票 20：系统翻译行的行尾动作与语言组同一语言——描边次级按钮，命中区 ≥28。
describe('票 20：行尾动作恢复描边次级按钮', () => {
  const expectOutline = (el: HTMLElement) => {
    expect(el.className).toContain('border-[var(--line-strong)]');
    expect(el.className).toContain('h-7');
  };

  it('不支持时的「换翻译方式」是描边次级按钮', async () => {
    mount(svc({ systemMtStatus: vi.fn(async () => dto('unsupported')) }));
    expectOutline(await screen.findByTestId('set-lang-sysmt-switch-provider'));
  });

  it('读取失败时的「重试」是描边次级按钮', async () => {
    mount(
      svc({
        systemMtStatus: vi.fn(async () => {
          throw new Error('no backend');
        }),
      }),
    );
    expectOutline(await screen.findByTestId('set-lang-sysmt-retry'));
  });
});
