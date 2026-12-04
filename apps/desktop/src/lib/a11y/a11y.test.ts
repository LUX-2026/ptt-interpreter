import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, render, screen } from '@testing-library/svelte';
import LiveRegion from './LiveRegion.svelte';
import { DEFAULT_MAX_QUEUE, DEFAULT_MIN_GAP_MS, SubtitleAnnouncer, announcementText, type SubtitleEvent } from './announcer';

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

const fin = (uttId: number, translated: string, speaker = '对方 A', raw?: string): SubtitleEvent => ({
  uttId,
  stage: 'final',
  speaker,
  translated,
  raw,
});

describe('a11y 播报策略', () => {
  it('只播报定稿句，草稿不播报', () => {
    const a = new SubtitleAnnouncer();
    expect(a.push({ uttId: 1, stage: 'draft', translated: '草稿' })).toBe(false);
    expect(a.next(0)).toBeNull();
    expect(a.push(fin(1, '定稿'))).toBe(true);
    expect(a.next(0)).toBe('对方 A：定稿');
  });

  it('同一句不重复：补译/修改后的第二次定稿、重复事件都不再播', () => {
    const a = new SubtitleAnnouncer();
    expect(a.push(fin(1, '你好'))).toBe(true);
    expect(a.push(fin(1, '你好'))).toBe(false);
    expect(a.push(fin(1, '您好（补译后）'))).toBe(false);
    expect(a.pending()).toBe(1);
    a.next(0);
    expect(a.push(fin(1, '再来一次'))).toBe(false);
    expect(a.next(10_000)).toBeNull();
  });

  it('礼貌节流：两次播报之间至少间隔 minGapMs，间隔未到不取出', () => {
    const a = new SubtitleAnnouncer();
    a.push(fin(1, '一'));
    a.push(fin(2, '二'));
    expect(a.next(1000)).toBe('对方 A：一');
    expect(a.next(1000 + DEFAULT_MIN_GAP_MS - 1)).toBeNull();
    expect(a.next(1000 + DEFAULT_MIN_GAP_MS)).toBe('对方 A：二');
    expect(a.next(1000 + DEFAULT_MIN_GAP_MS * 5)).toBeNull();
  });

  it('积压只保留最新几句，丢掉的计数；读屏不会一直落后', () => {
    const a = new SubtitleAnnouncer();
    for (let i = 1; i <= 8; i++) a.push(fin(i, `句${i}`));
    expect(a.pending()).toBe(DEFAULT_MAX_QUEUE);
    expect(a.dropped).toBe(8 - DEFAULT_MAX_QUEUE);
    expect(a.next(0)).toBe('对方 A：句6');
  });

  it('可关闭：关闭后新句子不入队、已排队的清空；再开启恢复，且关闭期间的句子不补播', () => {
    const a = new SubtitleAnnouncer();
    a.push(fin(1, '一'));
    a.setEnabled(false);
    expect(a.isEnabled()).toBe(false);
    expect(a.pending()).toBe(0);
    expect(a.push(fin(2, '二'))).toBe(false);
    expect(a.next(0)).toBeNull();
    a.setEnabled(true);
    expect(a.next(0)).toBeNull();
    expect(a.push(fin(3, '三'))).toBe(true);
    expect(a.next(0)).toBe('对方 A：三');
  });

  it('文本：优先译文，无译文用原文；带说话人；超长截断；空文本不播', () => {
    expect(announcementText({ uttId: 1, stage: 'final', speaker: '我', raw: 'hello' })).toBe('我：hello');
    expect(announcementText({ uttId: 1, stage: 'final', translated: ' 你好\n世界 ' })).toBe('你好 世界');
    const long = announcementText(fin(1, '长'.repeat(200)), 120);
    expect(long).toBe(`对方 A：${'长'.repeat(120)}…`);
    expect(announcementText({ uttId: 1, stage: 'final', translated: '  ', raw: '' })).toBeNull();
    const a = new SubtitleAnnouncer();
    expect(a.push({ uttId: 5, stage: 'final', translated: '' })).toBe(false);
    expect(a.push(fin(5, '空后补上'))).toBe(true); // 空句没占用去重名额
  });

  it('reset 后（新会话）句子 id 可重新播报', () => {
    const a = new SubtitleAnnouncer();
    a.push(fin(1, '一'));
    a.next(0);
    a.reset();
    expect(a.push(fin(1, '新会话的一'))).toBe(true);
    expect(a.next(0)).toBe('对方 A：新会话的一');
  });

  it('去重记忆有上限，不会无限增长（最旧的被忘记）', () => {
    const a = new SubtitleAnnouncer({ maxRemembered: 3 });
    for (let i = 1; i <= 4; i++) a.push(fin(i, `句${i}`));
    expect(a.push(fin(4, '句4'))).toBe(false);
    expect(a.push(fin(1, '句1'))).toBe(true);
  });
});

describe('a11y 播报区组件', () => {
  it('礼貌 aria-live、整体读取、视觉隐藏的 log 区域', () => {
    render(LiveRegion, { props: { enabled: true } });
    const el = screen.getByTestId('subtitle-live');
    expect(el).toHaveAttribute('aria-live', 'polite');
    expect(el).toHaveAttribute('aria-atomic', 'true');
    expect(el).toHaveAttribute('role', 'log');
    expect(el.className).toContain('sr-only');
  });

  it('定稿句出现在播报区，草稿与重复不出现；关闭后 aria-live 变 off 且内容清空', async () => {
    vi.useFakeTimers();
    const { component, rerender } = render(LiveRegion, { props: { enabled: true, tickMs: 100 } });
    const el = screen.getByTestId('subtitle-live');
    component.push({ uttId: 1, stage: 'draft', translated: '草稿' });
    await vi.advanceTimersByTimeAsync(300);
    expect(el.textContent?.trim()).toBe('');
    component.push(fin(1, '第一句'));
    component.push(fin(1, '第一句'));
    await vi.advanceTimersByTimeAsync(300);
    expect(el.textContent?.replace('​', '').trim()).toBe('对方 A：第一句');
    component.push(fin(2, '第二句'));
    await vi.advanceTimersByTimeAsync(300);
    expect(el.textContent?.trim()).toContain('第一句'); // 间隔未到，仍是上一句
    await vi.advanceTimersByTimeAsync(DEFAULT_MIN_GAP_MS);
    expect(el.textContent).toContain('第二句');

    await rerender({ enabled: false, tickMs: 100 });
    expect(el).toHaveAttribute('aria-live', 'off');
    expect(el.textContent?.trim()).toBe('');
    component.push(fin(3, '关闭期间'));
    await vi.advanceTimersByTimeAsync(DEFAULT_MIN_GAP_MS * 2);
    expect(el.textContent?.trim()).toBe('');
  });
});
