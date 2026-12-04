// 票 09：二维码本机生成（uqr），浅底深码、颜色只用令牌；同一链接码点稳定。
import { afterEach, describe, expect, it } from 'vitest';
import { cleanup, render, screen } from '@testing-library/svelte';
import { encode } from 'uqr';
import QrCode from './QrCode.svelte';

const LINK = 'http://192.168.1.23:8765/?t=' + 'ab'.repeat(32);

afterEach(cleanup);

describe('QrCode', () => {
  it('按后端链接生成同一份码：码点数量与 uqr 编码一致，带读屏名', () => {
    render(QrCode, { props: { value: LINK, label: '扫码看字幕' } });
    const svg = screen.getByTestId('lan-qr');
    expect(svg).toHaveAttribute('role', 'img');
    expect(svg).toHaveAttribute('aria-label', '扫码看字幕');
    const expected = encode(LINK, { ecc: 'M', border: 2 }).data;
    let dark = 0;
    for (const row of expected) for (const on of row) if (on) dark += 1;
    expect(svg.querySelectorAll('rect')).toHaveLength(dark + 1); // +1 浅色底
  });

  it('颜色只走令牌：浅色底 + 深色码点，无裸色值', () => {
    const { container } = render(QrCode, { props: { value: LINK, label: '扫码看字幕' } });
    const rects = Array.from(container.querySelectorAll('rect'));
    expect(rects[0]?.getAttribute('fill')).toBe('var(--accent-primary)');
    for (const r of rects.slice(1)) expect(r.getAttribute('fill')).toBe('var(--canvas)');
    expect(container.innerHTML).not.toMatch(/#[0-9a-fA-F]{3,8}/);
  });

  it('值变化即重算，尺寸参数生效', async () => {
    const { rerender } = render(QrCode, { props: { value: LINK, label: '扫码看字幕', size: 96 } });
    const first = screen.getByTestId('lan-qr');
    expect(first).toHaveAttribute('width', '96');
    const before = first.getAttribute('data-modules');
    await rerender({ value: 'http://10.0.0.2:9/?t=short', label: '扫码看字幕', size: 96 });
    expect(screen.getByTestId('lan-qr').getAttribute('data-modules')).not.toBe(before);
  });
});
