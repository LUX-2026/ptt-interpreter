// 底部固定区的纯逻辑（票 05）：流式上屏、送出后移出、失败停住、被顶替降入滚动区、没听清、放弃/撤行。
import { describe, expect, it } from 'vitest';
import { MineModel } from './mine';

const draft = (id: string, over: Record<string, unknown> = {}) => ({
  id,
  chain: 'speak' as const,
  speaker: '',
  ...over,
});
const final = (id: string, over: Record<string, unknown> = {}) => ({
  id,
  chain: 'speak' as const,
  speaker: '',
  raw: '你好',
  translated: 'Hello',
  ...over,
});

describe('固定区：松手即出、流式更新', () => {
  it('原文先出、译文随增量补；固定区始终是同一句', () => {
    const m = new MineModel();
    m.draft(draft('1', { raw: '你' }));
    expect(m.view()).toMatchObject({ utt: '1', raw: '你', translated: '', final: false });
    m.draft(draft('1', { raw: '你好' }));
    m.draft(draft('1', { translated: 'Hel', append: true }));
    m.draft(draft('1', { translated: 'lo', append: true }));
    expect(m.view()).toMatchObject({ utt: '1', raw: '你好', translated: 'Hello' });
  });

  it('非发言链路事件不影响固定区', () => {
    const m = new MineModel();
    m.draft({ id: '2', chain: 'listen', speaker: 'spk1', raw: '对方' });
    expect(m.view().utt).toBeNull();
  });
});

describe('送出成功：移出固定区，留小对勾', () => {
  it('定稿且未失败 → 固定区清空，该句标已送出', () => {
    const m = new MineModel();
    m.draft(draft('3', { raw: '你好' }));
    m.final(final('3'));
    expect(m.view().utt).toBeNull();
    expect(m.isSent('3')).toBe(true);
  });
});

describe('失败：停在固定区，红点可重发', () => {
  it('speak_failed 停住；随后到达的 subtitle_final 不把它移走', () => {
    const m = new MineModel();
    m.draft(draft('4', { raw: '你好' }));
    m.failed('4', true);
    m.final(final('4', { translated: null }));
    const v = m.view();
    expect(v).toMatchObject({ utt: '4', failed: true, retryable: true, final: true });
    expect(m.isSent('4')).toBe(false);
  });

  it('retryable=false 仍停住（界面只留放弃）', () => {
    const m = new MineModel();
    m.draft(draft('4b', { raw: '你好' }));
    m.failed('4b', false);
    expect(m.view()).toMatchObject({ utt: '4b', failed: true, retryable: false });
  });

  it('点重发后回到固定区（失败标记清掉，带原文本）', () => {
    const m = new MineModel();
    m.draft(draft('5', { raw: '你好', translated: 'Hello' }));
    m.failed('5');
    m.retrying('5');
    expect(m.view()).toMatchObject({ utt: '5', raw: '你好', translated: 'Hello', failed: false, final: false });
    expect(m.view().failedRows).toEqual([]);
  });

  it('放弃：固定区与滚动行都不再留，迟到事件不放回来', () => {
    const m = new MineModel();
    m.draft(draft('6', { raw: '你好' }));
    m.failed('6');
    m.abandon('6');
    expect(m.view().utt).toBeNull();
    m.final(final('6'));
    m.draft(draft('6', { raw: '又来了' }));
    expect(m.view().utt).toBeNull();
    expect(m.isSent('6')).toBe(false);
  });
});

describe('失败句被新句顶替：降入滚动区，计数仍在', () => {
  it('新句到达 → 旧失败句进入 failedRows（带原文/译文），固定区换新句', () => {
    const m = new MineModel();
    m.draft(draft('7', { raw: '第一句' }));
    m.failed('7');
    m.final(final('7', { raw: '第一句', translated: 'first' }));
    m.draft(draft('8', { raw: '第二句' }));
    expect(m.view().utt).toBe('8');
    expect(m.view().failedRows).toEqual([{ id: '7', raw: '第一句', translated: 'first', retryable: true }]);
  });

  it('滚动区的失败句也能重发（重新回到固定区）', () => {
    const m = new MineModel();
    m.draft(draft('7', { raw: '第一句' }));
    m.failed('7');
    m.draft(draft('8', { raw: '第二句' }));
    m.retrying('7');
    expect(m.view()).toMatchObject({ utt: '7', raw: '第一句', failed: false });
    // 第二句未失败、被顶掉 → 不产生失败行
    expect(m.view().failedRows).toEqual([]);
  });
});

describe('没听清', () => {
  it('识别为空 → 固定区显示未识别状态；新句到达后恢复正常', () => {
    const m = new MineModel();
    m.unrecognized('9');
    expect(m.view()).toMatchObject({ utt: '9', unrecognized: true, final: true });
    m.draft(draft('10', { raw: '再说' }));
    expect(m.view()).toMatchObject({ utt: '10', unrecognized: false });
    expect(m.view().failedRows).toEqual([]);
  });
});

describe('撤行', () => {
  it('确认窗丢弃（retract）→ 固定区不留', () => {
    const m = new MineModel();
    m.draft(draft('11', { raw: '你好' }));
    m.retract('11');
    expect(m.view().utt).toBeNull();
  });
});

describe('确认请求（票 06）', () => {
  it('confirm 确保固定区显示这一句（即使草稿事件被漏掉）', () => {
    const m = new MineModel();
    m.confirm('12', '你好', 'Hello');
    expect(m.view()).toMatchObject({ utt: '12', raw: '你好', translated: 'Hello' });
  });

  it('已放弃的句子迟到确认请求不再放回来', () => {
    const m = new MineModel();
    m.abandon('13');
    m.confirm('13', '你好', 'Hello');
    expect(m.view().utt).toBeNull();
  });
});
