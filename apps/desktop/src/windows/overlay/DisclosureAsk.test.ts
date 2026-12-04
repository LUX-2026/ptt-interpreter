// 开场说明询问（01 §3.4〔V1-068〕）：disclosure_ask → 非模态一行；回答走 disclosure_answer{play}；绝不自动播放。
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import zh from '$lib/i18n/zh-CN.json';

type Cb = (e: { payload: unknown }) => void;
const h = vi.hoisted(() => ({ cb: null as null | ((e: { payload: unknown }) => void), invoke: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: h.invoke }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: vi.fn(async (_name: string, cb: Cb) => {
    h.cb = cb;
    return () => {};
  }),
  emit: vi.fn(),
  once: vi.fn(),
  emitTo: vi.fn(),
}));

import DisclosureAsk from './DisclosureAsk.svelte';

afterEach(() => {
  cleanup();
  h.cb = null;
  h.invoke.mockReset();
});

const ask = () => h.cb?.({ payload: { seq: 1, chain: 'speak', gen: 0, ts: 0, type: 'disclosure_ask', data: {} } });

describe('DisclosureAsk', () => {
  it('没收到询问时不显示任何东西（绝不自动播放、不占位）', async () => {
    render(DisclosureAsk);
    await waitFor(() => expect(h.cb).not.toBeNull());
    expect(screen.queryByTestId('disclosure-ask')).toBeNull();
    expect(h.invoke).not.toHaveBeenCalled();
  });

  it('收到询问后显示两个按钮；[播放说明] → disclosure_answer(play=true) 并收起', async () => {
    h.invoke.mockResolvedValue(null);
    render(DisclosureAsk);
    await waitFor(() => expect(h.cb).not.toBeNull());
    ask();
    expect(await screen.findByTestId('disclosure-ask')).toHaveTextContent(zh['dock.disclosure.ask']);
    await fireEvent.click(screen.getByTestId('disclosure-play'));
    await waitFor(() => expect(h.invoke).toHaveBeenCalledWith('disclosure_answer', { play: true }));
    await waitFor(() => expect(screen.queryByTestId('disclosure-ask')).toBeNull());
  });

  it('[这次不用] → disclosure_answer(play=false)', async () => {
    h.invoke.mockResolvedValue(null);
    render(DisclosureAsk);
    await waitFor(() => expect(h.cb).not.toBeNull());
    ask();
    await fireEvent.click(await screen.findByTestId('disclosure-skip'));
    await waitFor(() => expect(h.invoke).toHaveBeenCalledWith('disclosure_answer', { play: false }));
  });

  it('提交失败：保留询问并提示，可再点一次', async () => {
    h.invoke.mockRejectedValue(new Error('x'));
    render(DisclosureAsk);
    await waitFor(() => expect(h.cb).not.toBeNull());
    ask();
    await fireEvent.click(await screen.findByTestId('disclosure-play'));
    expect(await screen.findByText(zh['dock.disclosure.failed'])).toBeTruthy();
    expect(screen.getByTestId('disclosure-ask')).toBeTruthy();
  });
});
