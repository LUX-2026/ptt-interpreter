// 票 08：词表投影。破坏性自检见文件末：把 project 改成全量投递时，截断/上限断言必红。
import { describe, expect, it } from 'vitest';
import {
  LIVE_GLOSSARY_MAX,
  backgroundFromConfig,
  capsFor,
  combinedGlossary,
  glossaryFromConfig,
  project,
  type Glossary,
  type GlossaryEntry,
} from './glossary';

const e = (w: string, t: string, m: string[] = ['x']): GlossaryEntry => ({
  written: w,
  translation: t,
  misheard: m,
});

describe('词表能力投影', () => {
  it('caps 与 Rust 同值：translate=0，live/豆包=200，translate 不支持常被听成与背景', () => {
    expect(capsFor('gemini', 'translate')).toEqual({
      maxEntries: 0,
      supportsMisheard: false,
      supportsBackground: false,
    });
    for (const [p, m] of [
      ['gemini', 'live'],
      ['doubao', 's2s'],
      ['doubao', 's2t'],
    ] as const) {
      expect(capsFor(p, m).maxEntries).toBe(LIVE_GLOSSARY_MAX);
      expect(LIVE_GLOSSARY_MAX).toBe(200);
      expect(capsFor(p, m).supportsMisheard).toBe(true);
    }
    expect(capsFor('gemini', 'live').supportsBackground).toBe(true);
    expect(capsFor('doubao', 's2s').supportsBackground).toBe(false);
    expect(capsFor('doubao', 's2t').supportsBackground).toBe(false);
  });

  it('豆包不支持会话背景：投影丢弃，不冒充已投递（与能力矩阵一致）', () => {
    const input: Glossary = { entries: [e('理赔', 'claim')], background: '保险会议' };
    const p = project(input, capsFor('doubao', 's2s'));
    expect(p.entries).toHaveLength(1);
    expect(p.background).toBeNull();
  });

  it('translate：整表忽略并上报条数，背景也丢弃', () => {
    const input: Glossary = { entries: [e('理赔', 'claim'), e('保单', 'policy')], background: '保险会议' };
    const p = project(input, capsFor('gemini', 'translate'));
    expect(p.entries).toHaveLength(0);
    expect(p.background).toBeNull();
    expect(p.ignored).toBe(2);
    expect(p.ignoredEntries.map((x) => x.written)).toEqual(['理赔', '保单']);
  });

  it('超 200 条：按用户顺序确定性截断，并指出被忽略的行', () => {
    const input: Glossary = {
      entries: Array.from({ length: LIVE_GLOSSARY_MAX + 3 }, (_, i) => e(`w${i}`, `t${i}`)),
      background: null,
    };
    const a = project(input, capsFor('gemini', 'live'));
    expect(a.entries).toHaveLength(LIVE_GLOSSARY_MAX);
    expect(a.entries[0]!.written).toBe('w0');
    expect(a.ignored).toBe(3);
    expect(a.ignoredEntries.map((x) => x.written)).toEqual(['w200', 'w201', 'w202']);
    // 确定性：再投一次结果一致。
    expect(project(input, capsFor('gemini', 'live'))).toEqual(a);
  });

  it('不支持常被听成时清空该列，但保留术语', () => {
    const caps = { maxEntries: 10, supportsMisheard: false, supportsBackground: false };
    const p = project({ entries: [e('甲', 'A')], background: 'bg' }, caps);
    expect(p.entries[0]!.misheard).toEqual([]);
    expect(p.background).toBeNull();
  });

  it('空 written/translation 的无效条目不计入投递但计入忽略，并标注缺译名', () => {
    const p = project({ entries: [e('', 'x'), e('y', ' '), e('ok', 'OK')], background: null }, capsFor('doubao', 's2s'));
    expect(p.entries.map((x) => x.written)).toEqual(['ok']);
    expect(p.ignored).toBe(2);
    expect(p.ignoredWithReason.map((x) => x.reason)).toEqual(['missing_translation', 'missing_translation']);
  });

  it('两方向合计 200 条：对方 150 + 我说 100 → 投 200、忽略 50（先对方后我说）', () => {
    const raw = {
      hotwords: {
        peer: Array.from({ length: 150 }, (_, i) => ({ term: `p${i}`, target: `P${i}` })),
        mine: Array.from({ length: 100 }, (_, i) => ({ term: `m${i}`, target: `M${i}` })),
      },
    };
    const p = project(combinedGlossary(raw), capsFor('doubao', 's2s'));
    expect(p.entries).toHaveLength(LIVE_GLOSSARY_MAX);
    expect(p.ignored).toBe(50);
    expect(p.ignoredWithReason.every((x) => x.reason === 'over_limit')).toBe(true);
    expect(p.entries[149]!.written).toBe('p149');
    expect(p.entries[150]!.written).toBe('m0');
    expect(p.ignoredEntries[0]!.written).toBe('m50');
  });

  it('从配置读取：跳过 on=false，合并两方向，读会话背景', () => {
    const raw = {
      hotwords: {
        peer: [
          { term: 'Zephyr', target: 'Zephyr', misheard: ['zefir'], on: true },
          { term: '旧词', target: 'old', on: false },
        ],
        mine: [{ term: '甲', target: 'A' }],
      },
      background: { fixed: '保险理赔会议' },
    };
    expect(glossaryFromConfig(raw, 'peer').map((x) => x.written)).toEqual(['Zephyr']);
    const g = combinedGlossary(raw);
    expect(g.entries.map((x) => x.written)).toEqual(['Zephyr', '甲']);
    expect(backgroundFromConfig(raw)).toBe('保险理赔会议');
    expect(g.entries[0]!.misheard).toEqual(['zefir']);
  });
});

// 破坏性自检（手工执行记录）：
// 把 project() 改成「始终返回全部 entries、ignored=0」→ 上面「超 200 条」「translate 整表忽略」两例红。
