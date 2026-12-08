import { describe, expect, it } from 'vitest';
import { DEFAULT_OVERLAY_CFG, type OverlayCfg } from './config';
import { ASR_FAIL_MS, ASR_SLOW_MS, SubtitleModel } from './model';
import { holdMs } from './timing';

const TWO = '字'.repeat(40); // 40 个全角字 → 两行（26 字/行）
const ONE = '你好，今天开会';
const cfg = (o: Partial<OverlayCfg> = {}): OverlayCfg => ({ ...DEFAULT_OVERLAY_CFG, ...o });
const fin = (id: string, translated: string | null, raw = `raw ${id}`, extra: { endedAtMs?: number; engine?: string | null } = {}) => ({
  id,
  chain: 'listen' as const,
  speaker: '对方',
  raw,
  translated,
  ...extra,
});
const ids = (m: SubtitleModel, now: number) => m.view(now).rows.map((r) => r.id);

describe('overlay 草稿→定稿同一条目', () => {
  it('同一 id 的草稿被定稿原地替换，不产生第二条', () => {
    const m = new SubtitleModel(cfg());
    m.draft({ id: 'u1', chain: 'listen', speaker: '对方', raw: 'hello wor' }, 0);
    expect(m.view(0).rows).toHaveLength(1);
    expect(m.view(0).rows[0]).toMatchObject({ stage: 'draft', rawText: 'hello wor', transState: 'pending' });
    m.final(fin('u1', '你好，世界', 'hello world'), 100);
    const rows = m.view(100).rows;
    expect(rows).toHaveLength(1);
    expect(rows[0]).toMatchObject({ id: 'u1', stage: 'final', transText: '你好，世界', rawText: 'hello world' });
  });
  it('稳定前缀译文以追加方式累积；定稿后到达的迟到草稿被忽略', () => {
    const m = new SubtitleModel(cfg());
    m.draft({ id: 'u1', chain: 'listen', speaker: '对方', raw: 'a', translated: '甲', append: true }, 0);
    m.draft({ id: 'u1', chain: 'listen', speaker: '对方', translated: '乙', append: true }, 10);
    expect(m.view(10).rows[0]?.transText).toBe('甲乙');
    m.final(fin('u1', '甲乙丙', 'a b c'), 20);
    m.draft({ id: 'u1', chain: 'listen', speaker: '对方', raw: 'STALE' }, 30);
    expect(m.view(30).rows[0]).toMatchObject({ stage: 'final', rawText: 'a b c', transText: '甲乙丙' });
  });
  it('发言链路（性能包 A）：原文先出 → 译文逐段追加 → 重置清空 → 定稿整句替换', () => {
    const m = new SubtitleModel(cfg());
    m.draft({ id: 's1', chain: 'speak', speaker: '', raw: '你好' }, 0);
    expect(m.view(0).rows[0]).toMatchObject({ chain: 'speak', rawText: '你好', transState: 'pending', transText: '' });
    m.draft({ id: 's1', chain: 'speak', speaker: '', translated: 'Hel', append: true }, 10);
    m.draft({ id: 's1', chain: 'speak', speaker: '', translated: 'lo', append: true }, 20);
    expect(m.view(20).rows[0]?.transText).toBe('Hello');
    // 重试/降级：后端发 translated:"" + append:false，清空译文行（原文不动）
    m.draft({ id: 's1', chain: 'speak', speaker: '', translated: '', append: false }, 30);
    expect(m.view(30).rows[0]).toMatchObject({ rawText: '你好', transText: '' });
    m.final({ id: 's1', chain: 'speak', speaker: '', raw: '你好', translated: 'Hello' }, 40);
    expect(m.view(40).rows).toHaveLength(1);
    expect(m.view(40).rows[0]).toMatchObject({ stage: 'final', transText: 'Hello' });
  });
  it('逐句引擎：定稿 engine=system_mt 随行保留，普通句为 null', () => {
    const m = new SubtitleModel(cfg());
    m.final({ ...fin('u1', 'Hello', '你好'), engine: 'system_mt' }, 0);
    m.final(fin('u2', 'world'), 10);
    const rows = m.view(10).rows;
    expect(rows.find((r) => r.id === 'u1')?.engine).toBe('system_mt');
    expect(rows.find((r) => r.id === 'u2')?.engine).toBeNull();
  });
  it('定稿缺省 same_lang/engine 按 false/null 落库（「缺省=保留旧值」只用于幂等判定）', () => {
    const m = new SubtitleModel(cfg());
    m.final({ ...fin('u1', 'Hello', '你好'), engine: 'system_mt' }, 0);
    // 内容变了 → 不是重复快照 → 按这一条事件落库，不沿用旧 engine
    m.final({ ...fin('u1', 'Hello!', '你好') }, 10);
    expect(m.view(10).rows[0]?.engine).toBeNull();
  });
  it('草稿原文超长时看尾部（最新）', () => {
    const m = new SubtitleModel(cfg());
    m.draft({ id: 'u1', chain: 'listen', speaker: '对方', raw: 'x'.repeat(200) + 'END' }, 0);
    expect(m.view(0).rows[0]?.rawText.endsWith('END')).toBe(true);
  });
});

describe('overlay 译文晚到预留占位行不改行高', () => {
  // 预留行数按原文长度估算（≥1 行、≤maxLines）：原文是两行长度时预留 2 行，译文晚到不改行高。
  // 旧版无条件预留 pageLines(=2) 行，短句也占两行；以下用例的原文改为“长原文（两行）”，断言本身不变。
  const LONG_RAW = 'x'.repeat(60); // 半角 60 > 每行 52 → 估算 2 行
  it('草稿→定稿无译文→译文晚到：slotLines 全程不变', () => {
    const m = new SubtitleModel(cfg());
    m.draft({ id: 'u1', chain: 'listen', speaker: '对方', raw: LONG_RAW }, 0);
    const h0 = m.view(0).rows[0]?.slotLines;
    m.final(fin('u1', null, LONG_RAW), 100);
    const h1 = m.view(100).rows[0]?.slotLines;
    m.translation('u1', TWO, 900);
    const row = m.view(900).rows[0];
    expect(row?.transState).toBe('text');
    expect(row?.late).toBe(true);
    expect([h0, h1, row?.slotLines]).toEqual([2, 2, 2]);
  });
  it('晚到译文只有一行时行高也不缩（仍为预留值）', () => {
    const m = new SubtitleModel(cfg());
    m.final(fin('u1', null, LONG_RAW), 0);
    const before = m.view(10).rows[0]?.slotLines;
    expect(before).toBe(2);
    m.translation('u1', ONE, 500);
    expect(m.view(500).rows[0]?.slotLines).toBe(before);
  });
  it('短原文只预留 1 行：默认 maxLines=2 时旧句（1 行）与新句可同屏', () => {
    const m = new SubtitleModel(cfg());
    m.final(fin('u1', ONE), 0);
    m.draft({ id: 'u2', chain: 'listen', speaker: '对方', raw: 'ok' }, 100);
    expect(m.view(100).rows.find((r) => r.id === 'u2')?.slotLines).toBe(1);
    expect(ids(m, 100)).toEqual(['u1', 'u2']);
  });
  it('预留行数随原文变长而增加、不超过 maxLines，且单调不减', () => {
    const m = new SubtitleModel(cfg({ maxLines: 2 }));
    const slot = (now: number) => m.view(now).rows[0]?.slotLines;
    m.draft({ id: 'u1', chain: 'listen', speaker: '对方', raw: 'short' }, 0);
    expect(slot(0)).toBe(1);
    m.draft({ id: 'u1', chain: 'listen', speaker: '对方', raw: 'x'.repeat(300) }, 10);
    expect(slot(10)).toBe(2); // 上限 maxLines
    m.draft({ id: 'u1', chain: 'listen', speaker: '对方', raw: 'short again' }, 20);
    expect(slot(20)).toBe(2); // 不回缩
  });
  it('仅含空白的译文按“这句没翻成”处理，不一直显示占位', () => {
    const m = new SubtitleModel(cfg());
    m.final(fin('u1', '  \n '), 0);
    expect(m.view(10).rows[0]?.transState).toBe('failed');
    m.translation('u1', ONE, 4000);
    expect(m.view(4000).rows[0]?.transState).toBe('text');
  });
  it('等待译文不设超时；定稿仍是 null 才是真实失败，补译到达后替换', () => {
    const m = new SubtitleModel(cfg());
    m.draft({ id: 'u1', chain: 'listen', speaker: '对方', raw: 'hello' }, 0);
    expect(m.view(60_000).rows[0]?.transState).toBe('pending'); // 60 秒仍在等，不转失败
    m.final(fin('u1', null), 61_000);
    expect(m.view(61_000).rows[0]?.transState).toBe('failed');
    m.translation('u1', ONE, 62_000);
    expect(m.view(62_000).rows[0]?.transState).toBe('text');
  });
  it('随定稿一起到的译文按实际行数排版；未知 id 的晚到译文忽略', () => {
    const m = new SubtitleModel(cfg());
    m.final(fin('u1', ONE), 0);
    expect(m.view(0).rows[0]?.slotLines).toBe(1);
    m.translation('nope', 'x', 10);
    expect(ids(m, 10)).toEqual(['u1']);
  });
});

describe('overlay 最短停留与上屏排队', () => {
  it('旧句未满最短停留，新句排队；满足后让位', () => {
    const m = new SubtitleModel(cfg());
    m.final(fin('u1', TWO), 0);
    m.final(fin('u2', TWO), 1000);
    const hold = holdMs(TWO, cfg()) - 0;
    expect(ids(m, 1000)).toEqual(['u1']);
    m.tick(hold - 1);
    expect(ids(m, hold - 1)).toEqual(['u1']);
    m.tick(hold);
    expect(ids(m, hold)).toEqual(['u2']);
  });
  it('一行的短句可同屏两条（只数译文行）', () => {
    const m = new SubtitleModel(cfg());
    m.final(fin('u1', ONE), 0);
    m.final(fin('u2', ONE), 100);
    expect(ids(m, 100)).toEqual(['u1', 'u2']);
    expect(m.view(100).rows.map((r) => r.old)).toEqual([true, false]);
  });
  it('落后时停留压缩一半：同一时刻不落后仍排队、落后则已让位', () => {
    const t = 3000;
    const a = new SubtitleModel(cfg());
    a.final(fin('u1', TWO), 0);
    a.final(fin('u2', TWO), 1000);
    a.tick(t);
    expect(ids(a, t)).toEqual(['u1']);
    const b = new SubtitleModel(cfg());
    b.final(fin('u1', TWO), 0);
    b.final(fin('u2', TWO, 'r', { endedAtMs: -6000 }), 1000);
    b.tick(t);
    expect(ids(b, t)).toEqual(['u2']);
  });
  it('未定稿的草稿不被顶掉，直到久无更新', () => {
    const m = new SubtitleModel(cfg());
    m.draft({ id: 'u1', chain: 'listen', speaker: '对方', raw: 'x', translated: TWO }, 0);
    m.final(fin('u2', TWO), 100);
    m.tick(6000);
    expect(ids(m, 6000)).toEqual(['u1']);
    m.tick(7000);
    expect(ids(m, 7000)).toEqual(['u2']);
  });
  it('按说话顺序上屏，不乱序', () => {
    const m = new SubtitleModel(cfg());
    for (let i = 1; i <= 4; i++) m.final(fin(`u${i}`, TWO), i * 10);
    const seen: string[] = [];
    for (let t = 0; t < 60000; t += 500) {
      m.tick(t);
      const r = ids(m, t)[0];
      if (r && seen[seen.length - 1] !== r) seen.push(r);
    }
    expect(seen).toEqual(['u1', 'u2', 'u3', 'u4']);
  });
});

describe('overlay 超长独白分页', () => {
  it('长译文逐页显示，页间按阅读速度推进，末页停留；非末页带续行标记', () => {
    const m = new SubtitleModel(cfg({ autoFade: false }));
    const long = '大家好今天讨论销售情况。'.repeat(18);
    m.final(fin('u1', long), 0);
    const r0 = m.view(0).rows[0];
    expect(r0?.pageTotal).toBeGreaterThan(2);
    expect(r0?.pageIndex).toBe(0);
    expect(r0?.transText.split('\n').length).toBeLessThanOrEqual(2);
    expect(r0?.transText.endsWith('…')).toBe(true);
    const firstPageHold = holdMs(
      (r0?.transText ?? '').replace(/…/g, '').replace(/\n/g, ''),
      cfg(),
    );
    expect(m.view(firstPageHold - 1).rows[0]?.pageIndex).toBe(0);
    const r1 = m.view(firstPageHold).rows[0];
    expect(r1?.pageIndex).toBe(1);
    expect(r1?.transText.startsWith('…')).toBe(true);
    const last = m.view(10 * 60 * 1000).rows[0];
    expect(last?.pageIndex).toBe((last?.pageTotal ?? 1) - 1);
    expect(last?.transText.endsWith('…')).toBe(false);
  });
});

describe('overlay 回看与“回到最新”', () => {
  function filled(extra: Partial<OverlayCfg> = {}) {
    const m = new SubtitleModel(cfg(extra));
    let t = 0;
    for (let i = 1; i <= 4; i++) {
      m.final(fin(`u${i}`, TWO), t);
      t += 6000;
      m.tick(t);
    }
    return { m, t };
  }
  it('悬停进入回看，列出历史全部定稿句（含屏外旧句）', () => {
    const { m, t } = filled();
    expect(ids(m, t)).toEqual(['u4']);
    m.pointer(true, t);
    const v = m.view(t);
    expect(v.reviewing).toBe(true);
    expect(v.rows.map((r) => r.id)).toEqual(['u1', 'u2', 'u3', 'u4']);
  });
  it('回看中来了新字幕：计数 +1；回到最新清零并恢复实时', () => {
    const { m, t } = filled();
    m.wheel(t);
    m.final(fin('u5', TWO), t + 100);
    m.final(fin('u6', TWO), t + 200);
    expect(m.view(t + 200).reviewNew).toBe(2);
    expect(m.view(t + 200).rows.map((r) => r.id)).toContain('u6');
    m.backToLatest();
    const v = m.view(t + 200);
    expect(v.reviewing).toBe(false);
    expect(v.reviewNew).toBe(0);
    expect(v.rows.length).toBeLessThanOrEqual(2);
  });
  it('鼠标离开后 review_exit_s（10 秒）无操作自动退出；悬停期间不退', () => {
    const { m, t } = filled();
    m.pointer(true, t);
    m.tick(t + 60000);
    expect(m.reviewing).toBe(true);
    m.pointer(false, t + 60000);
    m.tick(t + 60000 + 9999);
    expect(m.reviewing).toBe(true);
    m.tick(t + 60000 + 10000);
    expect(m.reviewing).toBe(false);
  });
  it('没有更早内容时悬停/滚轮不进入回看', () => {
    const m = new SubtitleModel(cfg());
    m.final(fin('u1', ONE), 0);
    m.pointer(true, 10);
    m.wheel(20);
    expect(m.reviewing).toBe(false);
  });
  it('回看缓冲只保留最近 review_buffer 条', () => {
    const m = new SubtitleModel(cfg({ reviewBuffer: 10 }));
    let t = 0;
    for (let i = 1; i <= 15; i++) {
      m.final(fin(`u${i}`, TWO), t);
      t += 6000;
      m.tick(t);
    }
    m.wheel(t);
    const rows = m.view(t).rows;
    expect(rows).toHaveLength(10);
    expect(rows[rows.length - 1]?.id).toBe('u15');
  });
  it('回看行显示完整译文，不分页', () => {
    const m = new SubtitleModel(cfg());
    const long = '字'.repeat(26 * 6);
    m.final(fin('u1', long), 0);
    m.final(fin('u2', ONE), 10);
    m.tick(60000);
    m.wheel(60000);
    const r = m.view(60000).rows[0];
    expect(r?.transText.replace(/\n/g, '')).toBe(long);
  });
});

describe('overlay 字幕滞后（Q65：不提示；仅 auto_jump_s 自动跳）', () => {
  function laggy() {
    const m = new SubtitleModel(cfg());
    m.final(fin('u1', TWO), 0);
    m.final(fin('u2', TWO, 'r2', { endedAtMs: 0 }), 100);
    m.final(fin('u3', TWO, 'r3', { endedAtMs: 0 }), 200);
    return m;
  }
  it('落后时不出现任何落后提示；超过 auto_jump_s（15 秒）tick 自动跳', () => {
    const m = laggy();
    expect('lag' in m.view(7500)).toBe(false);
    expect(m.tick(14000).autoJumped).toBe(false);
    expect(m.tick(16000).autoJumped).toBe(true);
    expect(ids(m, 16000)).toEqual(['u3']);
  });
  it('跳到最新：清屏上队列只留最新，被略过的仍在历史里', () => {
    const m = laggy();
    m.jumpToLatest(1000);
    expect(ids(m, 1000)).toEqual(['u3']);
    m.wheel(1000);
    expect(m.view(1000).rows.map((r) => r.id)).toEqual(['u1', 'u2', 'u3']);
  });
  it('后端积压滞后参与 auto_jump_s 判定，但不产生任何档位说明', () => {
    const m = laggy();
    m.setBacklog('L3', 8.2);
    expect('lag' in m.view(10)).toBe(false);
    expect(m.tick(10).autoJumped).toBe(false);
    m.setBacklog('L3', 16);
    expect(m.tick(10).autoJumped).toBe(true);
  });
  it('没有排队时即使后端报很大滞后也不自动跳（不误清屏）', () => {
    const m = new SubtitleModel(cfg());
    m.final(fin('u1', ONE), 0);
    m.setBacklog('L4', 99);
    expect(m.tick(10).autoJumped).toBe(false);
    expect(ids(m, 10)).toEqual(['u1']);
  });
});

describe('overlay 未朗读与淡出/清空', () => {
  it('被略过朗读的句子带“未朗读”标记（计数由后端唯一持有）', () => {
    const m = new SubtitleModel(cfg());
    m.final(fin('u1', ONE), 0);
    m.markUnspoken('u1');
    expect(m.view(1).rows[0]?.unspoken).toBe(true);
    m.markUnspoken('u1', false);
    expect(m.view(1).rows[0]?.unspoken).toBe(false);
  });
  it('开启自动淡出后 8 秒淡出、20 秒清屏，新字幕立即恢复；默认不淡出', () => {
    const m = new SubtitleModel(cfg({ autoFade: true }));
    m.final(fin('u1', ONE), 0);
    expect(m.view(7999).idle).toBe('live');
    expect(m.view(8000).idle).toBe('faded');
    expect(m.view(20000).idle).toBe('cleared');
    expect(m.view(20000).rows).toEqual([]);
    m.final(fin('u2', ONE), 21000);
    expect(m.view(21000).idle).toBe('live');
    const off = new SubtitleModel(cfg({ autoFade: false }));
    off.final(fin('u1', ONE), 0);
    expect(off.view(99999).idle).toBe('live');
  });
  it('编辑译文后带已编辑标记', () => {
    const m = new SubtitleModel(cfg());
    m.final(fin('u1', ONE), 0);
    m.edit('u1', '新的译文');
    expect(m.view(1).rows[0]).toMatchObject({ edited: true, transText: '新的译文' });
  });
});

describe('overlay 行数与行长（统一口径）', () => {
  it('默认 2 行、约 26 字/行', () => {
    expect(DEFAULT_OVERLAY_CFG.maxLines).toBe(2);
    expect(DEFAULT_OVERLAY_CFG.pageLines).toBe(2);
    expect(DEFAULT_OVERLAY_CFG.maxCpl).toBe(26);
  });
  it('原文最多 1 行，超出加省略号', () => {
    const m = new SubtitleModel(cfg());
    m.final(fin('u1', ONE, 'word '.repeat(40)), 0);
    const raw = m.view(0).rows[0]?.rawText ?? '';
    expect(raw.split('\n')).toHaveLength(1);
    expect(raw.endsWith('…')).toBe(true);
  });
  it('show_raw_lines=0 时不出原文', () => {
    const m = new SubtitleModel(cfg({ showRawLines: 0 }));
    m.final(fin('u1', ONE, 'hello'), 0);
    expect(m.view(0).rows[0]?.rawText).toBe('');
  });
});

describe('识别排队（01 §2.5，V1-022）：识别中… → 识别较慢… → （未识别）[重新识别]', () => {
  const placeholder = (m: SubtitleModel, id = 'u1', chain: 'listen' | 'speak' = 'listen') =>
    m.draft({ id, chain, speaker: 'spk0' }, 0);
  const asr = (m: SubtitleModel, now: number) => m.view(now).rows[0]?.asr;

  it('占位（无原文）按等待时长分三段：<6 秒 wait，≥6 秒 slow，≥12 秒 failed', () => {
    const m = new SubtitleModel(cfg());
    placeholder(m);
    expect(asr(m, 0)).toBe('wait');
    expect(asr(m, ASR_SLOW_MS - 1)).toBe('wait');
    expect(asr(m, ASR_SLOW_MS)).toBe('slow');
    expect(asr(m, ASR_FAIL_MS - 1)).toBe('slow');
    expect(asr(m, ASR_FAIL_MS)).toBe('failed');
  });

  it('一旦有原文（草稿流式出字）或定稿，就不再是识别排队；说话链（speak）不适用', () => {
    const m = new SubtitleModel(cfg());
    placeholder(m);
    m.draft({ id: 'u1', chain: 'listen', speaker: 'spk0', raw: 'hel' }, ASR_FAIL_MS);
    expect(asr(m, ASR_FAIL_MS)).toBe('none');
    const m2 = new SubtitleModel(cfg());
    placeholder(m2);
    m2.final(fin('u1', '你好', 'hello'), ASR_FAIL_MS);
    expect(asr(m2, ASR_FAIL_MS)).toBe('none');
    const m3 = new SubtitleModel(cfg());
    placeholder(m3, 'u1', 'speak');
    expect(asr(m3, ASR_FAIL_MS)).toBe('none');
  });

  it('点 [重新识别] 后重新计时（回到 wait）；识别回来后原地定稿', () => {
    const m = new SubtitleModel(cfg({ autoFade: false }));
    placeholder(m);
    expect(asr(m, ASR_FAIL_MS)).toBe('failed');
    m.asrRestart('u1', ASR_FAIL_MS);
    expect(asr(m, ASR_FAIL_MS)).toBe('wait');
    expect(asr(m, ASR_FAIL_MS + ASR_FAIL_MS)).toBe('failed');
    m.final(fin('u1', '你好', 'hello'), ASR_FAIL_MS + 1000);
    expect(m.view(ASR_FAIL_MS + 1000).rows).toHaveLength(1);
  });
});

describe('确认窗丢弃的发言句撤行（N-743）', () => {
  const spk = (id: string, translated: string | null) => ({ ...fin(id, translated), chain: 'speak' as const, speaker: '我' });
  it('已定稿的发言行被撤掉；旁听同 id 的行不动', () => {
    const m = new SubtitleModel(cfg());
    m.final(spk('7', 'Hello'), 0);
    m.final(fin('8', '你好'), 0);
    m.retract('7');
    expect(ids(m, 10)).toEqual(['8']);
    m.retract('8'); // 旁听行：不撤
    expect(ids(m, 10)).toEqual(['8']);
  });
  it('撤行事件先于 final 到达时，final 不再把它放回来', () => {
    const m = new SubtitleModel(cfg());
    m.retract('9');
    m.draft({ id: '9', chain: 'speak', speaker: '我', raw: 'x' }, 0);
    m.final(spk('9', 'Hi'), 1);
    expect(ids(m, 10)).toEqual([]);
  });
});

describe('划词浮条钉住被选行（path-review-1201/10）', () => {
  const draft = (id: string, translated: string) => ({ id, chain: 'listen' as const, speaker: '对方', raw: `raw ${id}`, translated });

  it('新草稿到达：钉住的行不被淘汰，其它定稿照常让位', () => {
    const m = new SubtitleModel(cfg());
    m.final(fin('u1', ONE), 0);
    m.final(fin('u2', ONE), 100);
    expect(ids(m, 100)).toEqual(['u1', 'u2']);
    m.holdRows(['u1']);
    m.draft(draft('u3', ONE), 200);
    expect(ids(m, 200)).toEqual(['u1', 'u3']);
  });

  it('未钉住时同样的输入照旧淘汰最旧定稿（滚动行为不变）', () => {
    const m = new SubtitleModel(cfg());
    m.final(fin('u1', ONE), 0);
    m.final(fin('u2', ONE), 100);
    m.draft(draft('u3', ONE), 200);
    expect(ids(m, 200)).toEqual(['u2', 'u3']);
  });

  it('释放钉住后恢复普通淘汰', () => {
    const m = new SubtitleModel(cfg());
    m.final(fin('u1', ONE), 0);
    m.final(fin('u2', ONE), 100);
    m.holdRows(['u1']);
    m.holdRows([]);
    m.draft(draft('u3', ONE), 200);
    expect(ids(m, 200)).toEqual(['u2', 'u3']);
  });

  it('自动跳到最新时钉住的行不被清走，最新句照常出现', () => {
    const m = new SubtitleModel(cfg());
    m.final(fin('u1', ONE), 0);
    m.final(fin('u2', ONE), 100);
    m.holdRows(['u1']);
    m.jumpToLatest(200);
    expect(ids(m, 200)).toEqual(['u1', 'u2']);
  });

  it('钉住期间不清屏（autoFade 也不把行清掉）', () => {
    const m = new SubtitleModel(cfg({ autoFade: true, fadeAfterS: 1, clearAfterS: 2 }));
    m.final(fin('u1', ONE), 0);
    m.holdRows(['u1']);
    expect(m.idle(10_000)).toBe('live');
    m.holdRows([]);
    expect(m.idle(10_000)).toBe('cleared');
  });
});

describe('补录（late final）', () => {
  it('按 utt_id 原位插入并标 backfill，后面的行下移', () => {
    const m = new SubtitleModel(cfg({ maxLines: 6 }));
    m.final(fin('1', '一', '第一句'), 0);
    m.final(fin('3', '三', '第三句'), 10);
    // 第 2 句落盘补识别后回填：不是追加到末尾，而是插到第 3 句之前。
    m.final({ ...fin('2', '二', '第二句'), late: true }, 20);
    expect(ids(m, 20)).toEqual(['1', '2', '3']);
    const rows = m.view(20).rows;
    expect(rows.find((r) => r.id === '2')?.backfill).toBe(true);
    expect(rows.find((r) => r.id === '1')?.backfill).toBe(false);
    expect(rows.find((r) => r.id === '3')?.backfill).toBe(false);
  });

  it('补录行离开屏面后重新上屏时也按 utt_id 插回原位', () => {
    const m = new SubtitleModel(cfg({ maxLines: 2 }));
    m.draft({ id: '1', chain: 'listen', speaker: '对方', raw: '第一句' }, 0);
    m.draft({ id: '2', chain: 'listen', speaker: '对方', raw: '第二句' }, 10);
    // 跳到最新：第 1 句离开屏面（历史仍保留）。
    m.jumpToLatest(20);
    expect(ids(m, 20)).not.toContain('1');
    // 第 1 句迟到的补录定稿：重新上屏，并按 utt_id 插到第 2 句之前，而不是追加到末尾。
    m.final({ ...fin('1', '一', '第一句'), late: true }, 30);
    expect(ids(m, 30)).toEqual(['1', '2']);
    expect(m.view(30).rows.find((r) => r.id === '1')?.backfill).toBe(true);
  });
});
