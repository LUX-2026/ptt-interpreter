import { describe, expect, it } from 'vitest';
import { DEFAULT_OVERLAY_CFG, type OverlayCfg } from './config';
import { NEW_ITEM_MS, SubtitleModel } from './model';
import { holdMs } from './timing';

// 票 07（v2 双同传）：字幕窗草稿顶屏 / 整段快照幂等 / 草稿位 K 歌 / 新条目淡入 / 字号随窗宽。
// 整段快照 = 每次给当前完整译文（Sokuji adapter 契约），不是增量。

const cfg = (o: Partial<OverlayCfg> = {}): OverlayCfg => ({ ...DEFAULT_OVERLAY_CFG, ...o });
const ONE = '字'.repeat(10); // 10 个全角字 → 1 行
const TWO = '字'.repeat(40); // 40 个全角字 → 2 行（26 字/行）
const H = holdMs(TWO, DEFAULT_OVERLAY_CFG);
const fin = (id: string, translated: string | null, raw = `raw ${id}`) => ({
  id,
  chain: 'listen' as const,
  speaker: '对方',
  raw,
  translated,
});
const rows = (m: SubtitleModel, now: number) => m.view(now).rows;

describe('票 07 草稿顶屏（屏满时同样顶到屏上，验收 40）', () => {
  it('40 字定稿占满 2 行后，新草稿 1 秒内出现在屏上（不等旧定稿最短停留）', () => {
    const m = new SubtitleModel(cfg());
    m.final(fin('u1', TWO), 0);
    expect(rows(m, 0).map((r) => r.id)).toEqual(['u1']);
    m.draft({ id: 'u2', chain: 'listen', speaker: '对方', raw: 'hello', translated: '你好', origin: 1, stableLen: 1 }, 100);
    expect(rows(m, 100).map((r) => r.id)).toContain('u2');
    m.tick(1000);
    const at1s = rows(m, 1000);
    expect(at1s.map((r) => r.id)).toContain('u2');
    expect(at1s.find((r) => r.id === 'u2')?.stage).toBe('draft');
  });

  it('只挤掉最旧的一条定稿，其余定稿行数守恒（不整屏清空）', () => {
    const m = new SubtitleModel(cfg());
    m.final(fin('u1', ONE), 0);
    m.final(fin('u2', ONE), 1);
    expect(rows(m, 1).map((r) => r.id)).toEqual(['u1', 'u2']);
    m.draft({ id: 'u3', chain: 'listen', speaker: '对方', raw: 'hi', translated: '嗨', origin: 1 }, 100);
    expect(rows(m, 100).map((r) => r.id)).toEqual(['u2', 'u3']);
  });

  it('屏首是草稿时，新草稿仍能挤掉其后的最旧定稿（验收 P1-1 残留）', () => {
    const m = new SubtitleModel(cfg());
    m.draft({ id: 'A', chain: 'listen', speaker: '对方', raw: 'a', translated: '甲', origin: 1 }, 0);
    m.final(fin('B', ONE), 1);
    expect(rows(m, 1).map((r) => r.id)).toEqual(['A', 'B']);
    // 屏满且 A 是草稿：跳过 A，淘汰其后最旧的定稿 B，C 立刻顶屏（保持句序）
    m.draft({ id: 'C', chain: 'listen', speaker: '对方', raw: 'c', translated: '丙', origin: 1 }, 100);
    expect(rows(m, 100).map((r) => r.id)).toEqual(['A', 'C']);
    m.tick(1000);
    expect(rows(m, 1000).map((r) => r.id)).toContain('C');
  });

  it('新草稿不挤掉屏上的其它草稿：全是草稿时只能排队', () => {
    const m = new SubtitleModel(cfg());
    m.draft({ id: 'A', chain: 'listen', speaker: '对方', raw: 'a', translated: '甲', origin: 1 }, 0);
    m.draft({ id: 'B', chain: 'listen', speaker: '对方', raw: 'b', translated: '乙', origin: 1 }, 1);
    expect(rows(m, 1).map((r) => r.id)).toEqual(['A', 'B']);
    m.draft({ id: 'C', chain: 'listen', speaker: '对方', raw: 'c', translated: '丙', origin: 1 }, 100);
    expect(rows(m, 100).map((r) => r.id)).toEqual(['A', 'B']);
    m.tick(5000);
    expect(rows(m, 5000).map((r) => r.id)).toEqual(['A', 'B']);
  });
});

describe('票 07 整段快照幂等', () => {
  it('同一草稿快照连发 3 次只产生 1 行，译文不被重复追加', () => {
    const m = new SubtitleModel(cfg());
    const snap = {
      id: 'u1',
      chain: 'listen' as const,
      speaker: '对方',
      raw: 'hello',
      translated: '你好世界',
      origin: 1,
      stableLen: 2,
    };
    m.draft(snap, 0);
    m.draft(snap, 100);
    m.draft(snap, 200);
    expect(rows(m, 200)).toHaveLength(1);
    expect(rows(m, 200)[0]?.transText).toBe('你好世界');
  });

  it('快照内容推进时才更新（不是一律丢弃）', () => {
    const m = new SubtitleModel(cfg());
    m.draft({ id: 'u1', chain: 'listen', speaker: '对方', raw: 'a', translated: '你好', origin: 1 }, 0);
    m.draft({ id: 'u1', chain: 'listen', speaker: '对方', raw: 'a', translated: '你好世界', origin: 1 }, 100);
    expect(rows(m, 100)[0]?.transText).toBe('你好世界');
  });

  it('重复的整段定稿快照不重置最短停留，旧句按原时间让位（幂等）', () => {
    const m = new SubtitleModel(cfg());
    m.final(fin('u1', TWO), 0);
    expect(rows(m, 0).map((r) => r.id)).toEqual(['u1']);
    // 同一句定稿快照再来一次：不得把 u1 的最短停留重新计时
    m.final(fin('u1', TWO), H - 1);
    // 到点后下一句应能把 u1 挤下去；若重复快照重置了计时，u2 会一直排队 → 仍是 ['u1']
    m.final(fin('u2', TWO), H);
    expect(rows(m, H).map((r) => r.id)).toEqual(['u2']);
  });

  it('同文不同段（origin 不同）不是同一份快照：照常更新而不是被吞', () => {
    const m = new SubtitleModel(cfg());
    m.final({ ...fin('u1', TWO), origin: 1 }, 0);
    // 同 id 同文、但 origin 变了 = 新的那一段；应重置该句最短停留（若被当成重复快照会直接吞掉，
    // u1 的计时停在 0，u2 到点就能立刻挤掉它 → 屏上是 ['u2']）。
    m.final({ ...fin('u1', TWO), origin: 2 }, H - 1);
    m.final({ ...fin('u2', TWO), origin: 1 }, H);
    expect(rows(m, H).map((r) => r.id)).toEqual(['u1']);
  });
});

describe('票 07 草稿位 K 歌', () => {
  it('草稿带 stableLen → karaokeStable 落在完整译文上；定稿清掉', () => {
    const m = new SubtitleModel(cfg());
    m.draft(
      { id: 'u1', chain: 'listen', speaker: '对方', raw: 'hello', translated: '你好世界', stableLen: 2, origin: 1 },
      0,
    );
    const draft = rows(m, 0)[0];
    expect(draft).toMatchObject({ stage: 'draft', karaokeStable: 2, fullTrans: '你好世界' });
    m.final(fin('u1', '你好世界', 'hello'), 10);
    expect(rows(m, 10)[0]?.karaokeStable).toBeNull();
  });

  it('stableLen 越界时夹到译文长度；无 stableLen 不做 K 歌', () => {
    const m = new SubtitleModel(cfg());
    m.draft({ id: 'u1', chain: 'listen', speaker: '对方', raw: 'a', translated: '你好', stableLen: 99 }, 0);
    expect(rows(m, 0)[0]?.karaokeStable).toBe(2);
    const m2 = new SubtitleModel(cfg());
    m2.draft({ id: 'u2', chain: 'listen', speaker: '对方', raw: 'a', translated: '你好' }, 0);
    expect(rows(m2, 0)[0]?.karaokeStable).toBeNull();
  });
});

describe('票 07 新条目一次性淡入标记', () => {
  it('刚上屏 fresh=true，超过 NEW_ITEM_MS 后 false', () => {
    const m = new SubtitleModel(cfg());
    m.final(fin('u1', '你好，今天开会'), 0);
    expect(rows(m, 0)[0]?.fresh).toBe(true);
    expect(rows(m, NEW_ITEM_MS)[0]?.fresh).toBe(true);
    expect(rows(m, NEW_ITEM_MS + 1)[0]?.fresh).toBe(false);
  });

  it('回看（非实时）不重放淡入', () => {
    const m = new SubtitleModel(cfg());
    m.final(fin('u1', TWO), 0);
    m.final(fin('u2', TWO), H); // 两句各占 2 行，u1 让位 → 屏上只留 u2，可回看
    m.pointer(true, H);
    expect(m.view(H).reviewing).toBe(true);
    expect(m.view(H).rows.every((r) => !r.fresh)).toBe(true);
  });
});
