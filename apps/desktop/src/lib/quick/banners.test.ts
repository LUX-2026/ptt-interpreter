// 会议页横幅仲裁：同时最多显示 1 条（权限 > 模型 > 虚拟麦 > 没声音 > 去设置 AI），其余收成状态卡下一行小字。
import { describe, expect, it } from 'vitest';
import { BANNER_ORDER, pickBanner, restLine } from './banners';

describe('pickBanner', () => {
  it('什么都没有：不显示', () => {
    expect(pickBanner({ guide: null, health: false, ai: false })).toEqual({ show: null, rest: [] });
  });

  it('只有一条：显示它，没有“其余”', () => {
    expect(pickBanner({ guide: null, health: true, ai: false })).toEqual({ show: 'health', rest: [] });
  });

  it('优先级：权限 > 模型 > 虚拟麦 > 没声音 > AI；落选的按优先级进“其余”', () => {
    expect(pickBanner({ guide: 'perm', health: true, ai: true })).toEqual({ show: 'perm', rest: ['health', 'ai'] });
    expect(pickBanner({ guide: 'model', health: true, ai: true })).toEqual({ show: 'model', rest: ['health', 'ai'] });
    expect(pickBanner({ guide: 'vmic', health: true, ai: false })).toEqual({ show: 'vmic', rest: ['health'] });
    expect(pickBanner({ guide: null, health: true, ai: true })).toEqual({ show: 'health', rest: ['ai'] });
    expect(pickBanner({ guide: null, health: false, ai: true })).toEqual({ show: 'ai', rest: [] });
  });
});

describe('pickBanner：storage（本次不保存历史）', () => {
  it('优先级 权限 > 模型 > storage > 虚拟麦 > 没声音 > AI', () => {
    expect(pickBanner({ guide: 'storage', health: true, ai: true })).toEqual({ show: 'storage', rest: ['health', 'ai'] });
    expect(pickBanner({ guide: 'storage', health: false, ai: false })).toEqual({ show: 'storage', rest: [] });
    // 同一时刻 guide 只有一个值：storage 排在 vmic 之前、model 之后由 BANNER_ORDER 体现
    expect(BANNER_ORDER.indexOf('model')).toBeLessThan(BANNER_ORDER.indexOf('storage'));
    expect(BANNER_ORDER.indexOf('storage')).toBeLessThan(BANNER_ORDER.indexOf('vmic'));
    expect(BANNER_ORDER).toEqual(['perm', 'model', 'storage', 'vmic', 'health', 'ai']);
  });
  it('落选时的小字：本次不保存历史', () => {
    expect(restLine(['storage'])).toBe('另有 1 条提示：本次不保存历史');
    expect(restLine(['storage', 'health'])).toBe('另有 2 条提示：本次不保存历史、没有收到声音');
  });
});

describe('restLine', () => {
  it('没有其余：不显示这一行', () => {
    expect(restLine([])).toBeNull();
  });
  it('有其余：一行小字，说明还有几条与是什么', () => {
    expect(restLine(['health', 'ai'])).toBe('另有 2 条提示：没有收到声音、AI 服务还没设置');
    expect(restLine(['model'])).toBe('另有 1 条提示：语音模型');
  });
});
