// 首页 P3/P4（02 §3.2）：「试一下按键翻译」卡走真实的按下/松开回调；「最近一句」耗时按 pipeline_stage 累计，没数据不出现。
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import zh from '$lib/i18n/zh-CN.json';
import HomeLastTiming from './HomeLastTiming.svelte';
import HomeTryCard from './HomeTryCard.svelte';
import { foldStage, fmtSec, totalOf, type StageEvt } from './timing';

afterEach(cleanup);

const ev = (stage: string, t_start: number, t_end: number | null, utt_id = 1, outcome: string | null = null): StageEvt => ({ utt_id, stage, t_start, t_end, outcome });

describe('timing.ts', () => {
  it('只折进 asr/translate/tts 已结束且未取消的阶段，毫秒→秒', () => {
    let cur = foldStage(null, ev('asr', 0, 400));
    cur = foldStage(cur, ev('translate', 400, 1500));
    cur = foldStage(cur, ev('tts', 1500, 2800));
    cur = foldStage(cur, ev('confirm', 0, 99999));
    expect(cur).toMatchObject({ asr: 0.4, translate: 1.1, tts: 1.3 });
    expect(fmtSec(totalOf(cur!))).toBe('2.8');
    expect(foldStage(cur, ev('tts', 0, null))).toBe(cur);
    expect(foldStage(cur, ev('tts', 0, 10, 1, 'cancelled'))).toBe(cur);
  });
  it('换了一句从头算；缺的段写“—”', () => {
    const a = foldStage(null, ev('asr', 0, 500, 1));
    const b = foldStage(a, ev('translate', 0, 1000, 2));
    expect(b).toMatchObject({ uttId: 2, asr: null, translate: 1 });
    expect(fmtSec(b!.asr)).toBe('—');
    expect(totalOf({ uttId: 3, asr: null, translate: null, tts: null })).toBeNull();
  });
});

describe('HomeLastTiming', () => {
  it('没有阶段事件时整块不出现；收到后显示 05 的文案', async () => {
    let push: (e: StageEvt) => void = () => {};
    render(HomeLastTiming, { listen: async (cb: (e: StageEvt) => void) => ((push = cb), () => {}) });
    await waitFor(() => expect(push).not.toBe(undefined));
    expect(screen.queryByTestId('home-last')).toBeNull();
    push(ev('asr', 0, 400));
    push(ev('translate', 400, 1500));
    push(ev('tts', 1500, 2800));
    const v = await screen.findByTestId('home-last-value');
    expect(v).toHaveTextContent('识别 0.4 秒 · 翻译 1.1 秒 · 合成 1.3 秒 · 合计 2.8 秒');
    expect(screen.getByText(zh['home.last.title'])).toBeTruthy();
  });
});

describe('HomeTryCard', () => {
  it('按下 = press，松开/移出 = release（只结束一次）；右键不算', async () => {
    const press = vi.fn(async () => {});
    const release = vi.fn(async () => {});
    render(HomeTryCard, { holdKey: '⌃⌥Return', press, release });
    expect(screen.getByTestId('home-try')).toHaveTextContent('真实使用按住 ⌃⌥Return');
    const b = screen.getByTestId('home-try-hold');
    await fireEvent.pointerDown(b, { button: 2 });
    expect(press).not.toHaveBeenCalled();
    await fireEvent.pointerDown(b, { button: 0 });
    expect(press).toHaveBeenCalledTimes(1);
    expect(b).toHaveAttribute('aria-pressed', 'true');
    await fireEvent.pointerUp(b);
    await fireEvent.pointerLeave(b);
    expect(release).toHaveBeenCalledTimes(1);
    expect(b).toHaveAttribute('aria-pressed', 'false');
  });
  it('按住时失焦也结束录音（不让麦一直开着）', async () => {
    const release = vi.fn(async () => {});
    render(HomeTryCard, { press: async () => {}, release });
    const b = screen.getByTestId('home-try-hold');
    await fireEvent.pointerDown(b, { button: 0 });
    await fireEvent.blur(b);
    expect(release).toHaveBeenCalledTimes(1);
  });
  // 票 05：按下后首页可能因会话状态行插入而布局位移，按钮被推走时不能提前结束。
  it('按住期间捕获指针：布局位移后的 pointerleave 不结束，pointerup 才结束并释放捕获', async () => {
    const press = vi.fn(async () => {});
    const release = vi.fn(async () => {});
    render(HomeTryCard, { press, release });
    const b = screen.getByTestId('home-try-hold');
    const setPointerCapture = vi.fn();
    const releasePointerCapture = vi.fn();
    Object.defineProperty(b, 'setPointerCapture', { value: setPointerCapture, configurable: true });
    Object.defineProperty(b, 'releasePointerCapture', { value: releasePointerCapture, configurable: true });

    await fireEvent.pointerDown(b, { button: 0, pointerId: 7 });
    expect(setPointerCapture).toHaveBeenCalledWith(7);
    expect(press).toHaveBeenCalledTimes(1);
    expect(b).toHaveAttribute('aria-pressed', 'true');

    // 布局位移后指针离开按钮（真实浏览器的 pointerleave）：capture 期间不结束。
    await fireEvent.pointerLeave(b, { pointerId: 7 });
    expect(release).not.toHaveBeenCalled();
    expect(b).toHaveAttribute('aria-pressed', 'true');

    await fireEvent.pointerUp(b, { pointerId: 7 });
    expect(release).toHaveBeenCalledTimes(1);
    expect(releasePointerCapture).toHaveBeenCalledWith(7);
    expect(b).toHaveAttribute('aria-pressed', 'false');
    await fireEvent.pointerLeave(b, { pointerId: 7 });
    expect(release).toHaveBeenCalledTimes(1);
  });
  it('pointercancel / 捕获意外丢失都结束录音（麦不能常开）', async () => {
    const release = vi.fn(async () => {});
    render(HomeTryCard, { press: async () => {}, release });
    const b = screen.getByTestId('home-try-hold');
    Object.defineProperty(b, 'setPointerCapture', { value: vi.fn(), configurable: true });
    Object.defineProperty(b, 'releasePointerCapture', { value: vi.fn(), configurable: true });

    await fireEvent.pointerDown(b, { button: 0, pointerId: 9 });
    await fireEvent.pointerCancel(b, { pointerId: 9 });
    expect(release).toHaveBeenCalledTimes(1);

    await fireEvent.pointerDown(b, { button: 0, pointerId: 10 });
    expect(b).toHaveAttribute('aria-pressed', 'true');
    // 元素被移除等导致捕获丢失：必须结束，不能等 pointerup。
    await fireEvent(b, new Event('lostpointercapture'));
    expect(release).toHaveBeenCalledTimes(2);
    expect(b).toHaveAttribute('aria-pressed', 'false');
  });
  it('不支持指针捕获时退回 pointerleave 结束（老浏览器兜底）', async () => {
    const release = vi.fn(async () => {});
    render(HomeTryCard, { press: async () => {}, release });
    const b = screen.getByTestId('home-try-hold');
    await fireEvent.pointerDown(b, { button: 0, pointerId: 3 });
    await fireEvent.pointerLeave(b, { pointerId: 3 });
    expect(release).toHaveBeenCalledTimes(1);
  });
  it('键盘空格按住/松开仍走 press / release（键盘路径不变）', async () => {
    const press = vi.fn(async () => {});
    const release = vi.fn(async () => {});
    render(HomeTryCard, { press, release });
    const b = screen.getByTestId('home-try-hold');
    await fireEvent.keyDown(b, { key: ' ' });
    expect(press).toHaveBeenCalledTimes(1);
    expect(b).toHaveAttribute('aria-pressed', 'true');
    await fireEvent.keyUp(b, { key: ' ' });
    expect(release).toHaveBeenCalledTimes(1);
    expect(b).toHaveAttribute('aria-pressed', 'false');
  });
});
