// 票 09：快捷面板出口组·同网络看字幕——行名展开/收起、打不开重试；与设置行共用同一份后端状态。
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import type { LanCaptionsStateData } from '$lib/bindings';
import LanCaptionsSettingsRow from '$lib/lan-captions/LanCaptionsSettingsRow.svelte';
import type { LanCaptionsApi } from '$lib/lan-captions/flow.svelte';
import LanCaptionsRow from './LanCaptionsRow.svelte';

const OFF: LanCaptionsStateData = { state: 'off', address: null, error: null };
const ON: LanCaptionsStateData = {
  state: 'on',
  address: 'http://192.168.1.23:8765/?t=' + 'ab'.repeat(32),
  error: null,
};
const FAILED: LanCaptionsStateData = {
  state: 'failed',
  address: null,
  error: { code: 'E_LAN_CAPTIONS_FAIL', reason: 'no_lan_address' },
};

function sharedApi(initial: LanCaptionsStateData = OFF) {
  let current = initial;
  const subs = new Set<(s: LanCaptionsStateData) => void>();
  const api: LanCaptionsApi = {
    status: vi.fn(async () => current),
    set: vi.fn(async (enabled: boolean) => {
      current = enabled ? ON : OFF;
      return current;
    }),
    subscribe: vi.fn(async (cb: (s: LanCaptionsStateData) => void) => {
      subs.add(cb);
      return () => {
        subs.delete(cb);
      };
    }),
    copy: vi.fn(async () => {}),
  };
  const emit = (s: LanCaptionsStateData) => {
    current = s;
    for (const cb of [...subs]) cb(s);
  };
  return { api, emit };
}

afterEach(cleanup);

describe('LanCaptionsRow（快捷面板出口组）', () => {
  it('关闭态：行名「打开同网络看字幕」+ 开关关；点行名即打开（不另存本地开态）', async () => {
    const { api } = sharedApi();
    render(LanCaptionsRow, { props: { api } });
    await waitFor(() => expect(screen.getByTestId('panel-lan-name')).toHaveTextContent('打开同网络看字幕'));
    expect(screen.getByTestId('panel-lan-switch')).not.toBeChecked();
    expect(screen.queryByTestId('panel-lan-address')).toBeNull();
    await fireEvent.click(screen.getByTestId('panel-lan-name'));
    expect(api.set).toHaveBeenCalledWith(true);
    await waitFor(() => expect(screen.getByTestId('panel-lan-address')).toHaveTextContent(`访问地址 ${ON.address}`));
  });

  it('已开启：地址常显；点行名展开二维码与复制链接，再点收起', async () => {
    const { api } = sharedApi(ON);
    render(LanCaptionsRow, { props: { api } });
    await waitFor(() => expect(screen.getByTestId('panel-lan-name')).toHaveTextContent('关闭同网络看字幕'));
    expect(screen.getByTestId('panel-lan-address')).toHaveTextContent(`访问地址 ${ON.address}`);
    expect(screen.queryByTestId('lan-details')).toBeNull();
    await fireEvent.click(screen.getByTestId('panel-lan-name'));
    expect(screen.getByTestId('lan-qr')).toBeInTheDocument();
    expect(screen.getByTestId('lan-copy')).toHaveTextContent('复制链接');
    await fireEvent.click(screen.getByTestId('panel-lan-name'));
    expect(screen.queryByTestId('lan-details')).toBeNull();
  });

  it('打不开：原因逐字 + 重试；点行名或重试都重新尝试', async () => {
    const { api } = sharedApi(FAILED);
    render(LanCaptionsRow, { props: { api } });
    await waitFor(() =>
      expect(screen.getByTestId('panel-lan-failed')).toHaveTextContent(
        '同网络看字幕没能打开：还没连上同一个网络，连上 Wi‑Fi 或网线再试。',
      ),
    );
    expect(screen.getByTestId('panel-lan-switch')).not.toBeChecked();
    await fireEvent.click(screen.getByTestId('panel-lan-retry'));
    expect(api.set).toHaveBeenCalledWith(true);

    cleanup();
    const again = sharedApi(FAILED);
    render(LanCaptionsRow, { props: { api: again.api } });
    await waitFor(() => expect(screen.getByTestId('panel-lan-name')).toHaveTextContent('打开同网络看字幕'));
    await fireEvent.click(screen.getByTestId('panel-lan-name'));
    expect(again.api.set).toHaveBeenCalledWith(true);
  });

  it('同一份状态源：主窗口设置行与面板行同时跟随后端事件，不出现两个真相', async () => {
    const { api, emit } = sharedApi();
    render(LanCaptionsRow, { props: { api } });
    render(LanCaptionsSettingsRow, { props: { api } });
    await waitFor(() => expect(screen.getByTestId('panel-lan-name')).toHaveTextContent('打开同网络看字幕'));
    expect(screen.getByTestId('set-more-lan')).toHaveTextContent('打开同网络看字幕');
    // 两处宿主都完成初值读取与事件订阅后再发状态事件。
    await waitFor(() => expect(api.subscribe).toHaveBeenCalledTimes(2));

    emit(ON);
    await waitFor(() => expect(screen.getByTestId('panel-lan-name')).toHaveTextContent('关闭同网络看字幕'));
    expect(screen.getByTestId('panel-lan-address')).toHaveTextContent(String(ON.address));
    expect(screen.getByTestId('set-more-lan')).toHaveTextContent('关闭同网络看字幕');
    expect(screen.getByTestId('set-more-lan')).toHaveTextContent(String(ON.address));

    emit(OFF);
    await waitFor(() => expect(screen.getByTestId('panel-lan-name')).toHaveTextContent('打开同网络看字幕'));
    expect(screen.getByTestId('set-more-lan')).toHaveTextContent('打开同网络看字幕');
    expect(screen.queryByTestId('lan-details')).toBeNull();
  });
});
