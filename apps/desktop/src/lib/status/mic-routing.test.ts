// 票 05：设备状态页「谁在用麦克风」只读事实——逐应用三态、整块读不到与空态的文案与边界。
import { describe, expect, it } from 'vitest';
import type { MicRoutingFactsDto } from '$lib/bindings';
import { deriveMicRoutes } from './micRouting';

const facts = (apps: MicRoutingFactsDto['apps'], readable = true): MicRoutingFactsDto => ({
  readable,
  apps,
});

describe('应用麦克风事实', () => {
  it('虚拟麦 / 其它设备 / 空闲逐字显示，且不出现「已接通」', () => {
    const v = deriveMicRoutes(
      facts([
        { name: 'Zoom', state: 'virtual', device: null },
        { name: 'Microsoft Teams', state: 'other', device: '北京麦克风' },
        { name: '飞书', state: 'idle', device: null },
      ]),
    );
    expect(v.kind).toBe('rows');
    expect(v.rows.map((r) => r.text)).toEqual([
      'Zoom 正在用同传箱麦克风',
      'Microsoft Teams 正在用 北京麦克风',
      '飞书 没在用麦克风',
    ]);
    expect(v.rows.map((r) => r.text).join('')).not.toContain('已接通');
    expect(v.rows.map((r) => r.text).join('')).not.toContain('对方');
  });

  it('单个应用设备名读不到写「{应用}：读不到」，不猜设备', () => {
    const v = deriveMicRoutes(facts([{ name: 'Zoom', state: 'unknown', device: null }]));
    expect(v.rows[0]!.text).toBe('Zoom：读不到');
    expect(v.rows[0]!.text).not.toContain('麦克风 正在');
  });

  it('other 缺设备名按读不到处理，不显示 undefined', () => {
    const v = deriveMicRoutes(facts([{ name: 'Zoom', state: 'other', device: null }]));
    expect(v.rows[0]!.text).toBe('Zoom：读不到');
    expect(v.rows[0]!.text).not.toContain('undefined');
  });

  it('未知状态不猜、不显示', () => {
    const v = deriveMicRoutes(
      facts([
        { name: 'Zoom', state: 'teleport', device: null },
        { name: '飞书', state: 'idle', device: null },
      ]),
    );
    expect(v.rows.map((r) => r.name)).toEqual(['飞书']);
  });

  it('readable=false → 整块「读不到」，不是「没有应用」', () => {
    const v = deriveMicRoutes(facts([], false));
    expect(v.kind).toBe('unreadable');
    if (v.kind === 'unreadable') expect(v.note).toBe('读不到应用正在用哪个麦克风');
  });

  it('readable=true 且空列表 → 「没有应用在用麦克风」', () => {
    const v = deriveMicRoutes(facts([]));
    expect(v.kind).toBe('empty');
    if (v.kind === 'empty') expect(v.note).toBe('没有应用在用麦克风');
  });

  it('还没读到 → 正在读', () => {
    expect(deriveMicRoutes(null).kind).toBe('loading');
  });
});
