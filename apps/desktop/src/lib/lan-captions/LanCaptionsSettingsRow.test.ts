// 票 09：设置·更多·同网络看字幕（主窗口 §4.13）——三态、就地展开、复制、重试。
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import type { LanCaptionsStateData } from '$lib/bindings';
import LanCaptionsSettingsRow from './LanCaptionsSettingsRow.svelte';
import type { LanCaptionsApi } from './flow.svelte';

const OFF: LanCaptionsStateData = { state: 'off', address: null, error: null };
const ON: LanCaptionsStateData = {
  state: 'on',
  address: 'http://192.168.1.23:8765/?t=' + 'ab'.repeat(32),
  error: null,
};
const FAILED: LanCaptionsStateData = {
  state: 'failed',
  address: null,
  error: { code: 'E_LAN_CAPTIONS_FAIL', reason: 'port_in_use' },
};

function fake(initial: LanCaptionsStateData = OFF, over: Partial<LanCaptionsApi> = {}) {
  let current = initial;
  const api: LanCaptionsApi = {
    status: vi.fn(async () => current),
    set: vi.fn(async (enabled: boolean) => {
      current = enabled ? ON : OFF;
      return current;
    }),
    subscribe: vi.fn(async () => () => {}),
    copy: vi.fn(async () => {}),
    ...over,
  };
  return api;
}

afterEach(cleanup);

describe('LanCaptionsSettingsRow', () => {
  it('关闭态：行名「打开同网络看字幕」、开关关、无地址无二维码', async () => {
    render(LanCaptionsSettingsRow, { props: { api: fake() } });
    const row = screen.getByTestId('set-more-lan');
    expect(row).toHaveTextContent('打开同网络看字幕');
    expect(screen.getByTestId('set-more-lan-switch')).not.toBeChecked();
    expect(screen.queryByTestId('lan-details')).toBeNull();
    expect(screen.queryByTestId('lan-qr')).toBeNull();
    expect(screen.queryByTestId('lan-failed')).toBeNull();
  });

  it('打开：行名变「关闭…」、状态行「已开启」、访问地址原样、二维码与复制链接出现', async () => {
    const api = fake();
    render(LanCaptionsSettingsRow, { props: { api } });
    await fireEvent.click(screen.getByTestId('set-more-lan-switch'));
    await waitFor(() => expect(api.set).toHaveBeenCalledWith(true));
    const row = screen.getByTestId('set-more-lan');
    await waitFor(() => expect(row).toHaveTextContent('关闭同网络看字幕'));
    expect(row).toHaveTextContent('已开启');
    expect(row).toHaveTextContent(`访问地址 ${ON.address}`);
    expect(screen.getByTestId('lan-qr')).toBeInTheDocument();
    expect(screen.getByTestId('lan-qr')).toHaveAttribute('aria-label', '扫码看字幕');
    expect(screen.getByTestId('lan-copy')).toHaveTextContent('复制链接');
    expect(screen.getByTestId('set-more-lan-switch')).toBeChecked();
  });

  it('打不开：开关停在关、原因逐字、重试沿用同一开关', async () => {
    let current = FAILED;
    const api = fake(FAILED, {
      set: vi.fn(async (enabled: boolean) => {
        current = enabled ? ON : OFF;
        return current;
      }),
    });
    render(LanCaptionsSettingsRow, { props: { api } });
    await waitFor(() =>
      expect(screen.getByTestId('lan-failed')).toHaveTextContent(
        '同网络看字幕没能打开：访问地址被别的程序占用了，关掉它再试。',
      ),
    );
    expect(screen.getByTestId('set-more-lan-switch')).not.toBeChecked();
    await fireEvent.click(screen.getByTestId('lan-retry'));
    expect(api.set).toHaveBeenCalledWith(true);
    await waitFor(() => expect(screen.getByTestId('lan-details')).toBeInTheDocument());
    expect(screen.queryByTestId('lan-failed')).toBeNull();
  });

  it('复制成功显示「已复制 ✓」；失败就地写手动复制说明', async () => {
    render(LanCaptionsSettingsRow, { props: { api: fake(ON) } });
    await waitFor(() => expect(screen.getByTestId('lan-copy')).toBeInTheDocument());
    await fireEvent.click(screen.getByTestId('lan-copy'));
    await waitFor(() => expect(screen.getByTestId('lan-copy')).toHaveTextContent('已复制 ✓'));

    cleanup();
    render(
      LanCaptionsSettingsRow,
      {
        props: {
          api: fake(ON, { copy: vi.fn(async () => Promise.reject(new Error('denied'))) }),
        },
      },
    );
    await waitFor(() => expect(screen.getByTestId('lan-copy')).toBeInTheDocument());
    await fireEvent.click(screen.getByTestId('lan-copy'));
    await waitFor(() =>
      expect(screen.getByTestId('lan-copy-failed')).toHaveTextContent(
        '没能复制，请手动选中访问地址复制。',
      ),
    );
  });
});
