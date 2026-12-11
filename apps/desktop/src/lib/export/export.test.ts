import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup } from '@testing-library/svelte';
import { copyText, saveAsFile } from './download';
import { minutesToMarkdown, minutesToText } from './minutes';
import { highlightParts, isFilterActive, normalizeForSearch, searchLines } from './search';
import {
  MIN_CUE_MS_HARD,
  MIN_GAP_MS,
  SRT_MAX_LINE_WIDTH,
  displayWidth,
  estimateDurationMs,
  formatSrtTime,
  toSrt,
  wrapCueText,
  wrapLine,
} from './srt';
import {
  buildTranscriptExport,
  formatClock,
  sanitizeFilename,
  transcriptToCues,
  transcriptToMarkdown,
  transcriptToSrt,
  transcriptToText,
  type TranscriptLine,
} from './transcript';
import type { MinutesItem } from '$lib/minutes-panel/types';
import { buildHistoryExport, sessionJson, sessionMarkdown, sessionText, type HistorySessionExport } from './history-export';

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe('export SRT 时间格式', () => {
  it('基本与跨小时、≥100 小时不截断', () => {
    expect(formatSrtTime(0)).toBe('00:00:00,000');
    expect(formatSrtTime(999)).toBe('00:00:00,999');
    expect(formatSrtTime(1000)).toBe('00:00:01,000');
    expect(formatSrtTime(59_999)).toBe('00:00:59,999');
    expect(formatSrtTime(60_000)).toBe('00:01:00,000');
    expect(formatSrtTime(3_599_999)).toBe('00:59:59,999');
    expect(formatSrtTime(3_600_000)).toBe('01:00:00,000');
    expect(formatSrtTime(3_661_001)).toBe('01:01:01,001');
    expect(formatSrtTime(360_000_000)).toBe('100:00:00,000');
  });

  it('小数毫秒四舍五入并正确进位（不会出现 ,1000）', () => {
    expect(formatSrtTime(999.4)).toBe('00:00:00,999');
    expect(formatSrtTime(999.5)).toBe('00:00:01,000');
    expect(formatSrtTime(59_999.6)).toBe('00:01:00,000');
    expect(formatSrtTime(3_599_999.5)).toBe('01:00:00,000');
    for (const ms of [0.4, 999.99, 59_999.99, 3_599_999.99, 86_399_999.5]) {
      expect(formatSrtTime(ms)).toMatch(/^\d{2,}:[0-5]\d:[0-5]\d,\d{3}$/);
    }
  });

  it('负数、NaN、Infinity 归零', () => {
    expect(formatSrtTime(-5)).toBe('00:00:00,000');
    expect(formatSrtTime(Number.NaN)).toBe('00:00:00,000');
    expect(formatSrtTime(Number.POSITIVE_INFINITY)).toBe('00:00:00,000');
  });
});

describe('export SRT 组装', () => {
  it('标准输出：序号、时间轴、文本、空行分隔，末尾单个换行', () => {
    const out = toSrt([
      { startMs: 0, endMs: 1500, text: '你好' },
      { startMs: 1500, endMs: 3_661_001, text: 'Second line' },
    ]);
    expect(out).toBe(
      // 第 1 条原本贴着下一条结束（间隔 0）；功能设计 §18 要求相邻间隔 ≥80ms，故 1500 → 1420。
      '1\n00:00:00,000 --> 00:00:01,420\n你好\n\n2\n00:00:01,500 --> 01:01:01,001\nSecond line\n',
    );
  });

  it('空文本整条丢弃并重新连续编号；全部为空返回空串', () => {
    const out = toSrt([
      { startMs: 0, endMs: 1000, text: 'a' },
      { startMs: 1000, endMs: 2000, text: '   \n \n' },
      { startMs: 2000, endMs: 3000, text: '' },
      { startMs: 3000, endMs: 4000, text: 'b' },
    ]);
    expect(out.split('\n\n').map((b) => b.split('\n')[0])).toEqual(['1', '2']);
    expect(out).toContain('00:00:03,000 --> 00:00:04,000\nb');
    expect(toSrt([{ startMs: 0, endMs: 1, text: ' ' }])).toBe('');
    expect(toSrt([])).toBe('');
  });

  it('乱序输入按开始时间排序；结束不晚于开始用估算时长兜底；重叠截到下一条开始', () => {
    const out = toSrt([
      { startMs: 2000, endMs: 4000, text: 'b' },
      { startMs: 0, endMs: 5000, text: 'a' },
      { startMs: 6000, endMs: 6000, text: '短' },
    ]);
    const blocks = out.trimEnd().split('\n\n');
    expect(blocks[0]).toBe('1\n00:00:00,000 --> 00:00:01,920\na'); // 截到下一条开始 − 80ms 间隔
    expect(blocks[1]).toBe('2\n00:00:02,000 --> 00:00:04,000\nb');
    expect(blocks[2]).toBe(`3\n00:00:06,000 --> ${formatSrtTime(6000 + estimateDurationMs('短'))}\n短`);
    expect(toSrt([{ startMs: 1000, endMs: 0, text: 'x' }], { fallbackDurationMs: 1500 })).toContain('00:00:01,000 --> 00:00:02,500');
    // 兜底时长 <1 秒时仍被抬到最短 1 秒（功能设计 §18）
    expect(toSrt([{ startMs: 1000, endMs: 0, text: 'x' }], { fallbackDurationMs: 500 })).toContain('00:00:01,000 --> 00:00:02,000');
  });

  it('两条同刻开始时不产生零长度条目', () => {
    const out = toSrt([
      { startMs: 1000, endMs: 3000, text: 'a' },
      { startMs: 1000, endMs: 2000, text: 'b' },
    ]);
    for (const m of out.matchAll(/(\d+:\d+:\d+),(\d+) --> (\d+:\d+:\d+),(\d+)/g)) {
      expect(`${m[3]}${m[4]}` > `${m[1]}${m[2]}`).toBe(true);
    }
  });

  it('文本里的空行与 --> 被清理，不会提前结束条目', () => {
    const out = toSrt([{ startMs: 0, endMs: 1000, text: 'a\n\n\nb --> c' }]);
    expect(out).toBe('1\n00:00:00,000 --> 00:00:01,000\na\nb → c\n');
  });

  it('超长中文：按显示宽度折行，超过 2 行拆成相邻多条，时间连续且总长不变', () => {
    const text = '一二三四五六七八九十'.repeat(6);
    const out = toSrt([{ startMs: 0, endMs: 12_000, text }]);
    const blocks = out.trimEnd().split('\n\n');
    expect(blocks).toHaveLength(2);
    expect(blocks[0]).toContain('00:00:00,000 --> 00:00:10,400');
    expect(blocks[1]).toContain('00:00:10,400 --> 00:00:12,000');
    for (const l of out.split('\n')) if (!/^\d|^$|-->/.test(l)) expect(displayWidth(l)).toBeLessThanOrEqual(SRT_MAX_LINE_WIDTH);
    expect(blocks.flatMap((b) => b.split('\n').slice(2)).join('')).toBe(text);
  });

  it('超长英文：优先在空格处折行；maxLines 放宽时同一条内多行', () => {
    const s = 'The quick brown fox jumps over the lazy dog again and again';
    expect(wrapLine(s, 20)).toEqual(['The quick brown fox', 'jumps over the lazy', 'dog again and again']);
    const out = toSrt([{ startMs: 0, endMs: 3000, text: s }], { maxLineWidth: 20, maxLines: 3 });
    expect(out).toBe('1\n00:00:00,000 --> 00:00:03,000\nThe quick brown fox\njumps over the lazy\ndog again and again\n');
  });

  it('没有空格的超长词硬切；中英混排宽度按 2/1 计', () => {
    expect(wrapLine('a'.repeat(50), 20).map((l) => l.length)).toEqual([20, 20, 10]);
    expect(displayWidth('Hi 世界')).toBe(7);
    expect(wrapCueText('你好\n\n  世界  ', 52)).toEqual(['你好', '世界']);
  });

  it('生成的每个条目都能被 SRT 解析：序号连续、开始<结束、时间不倒退', () => {
    const cues = Array.from({ length: 30 }, (_, i) => ({
      startMs: i * 2500 + 3_598_000,
      endMs: i * 2500 + 3_598_000 + 2000,
      text: i % 3 === 0 ? '这是一句相当长的中文字幕内容需要折行处理这是一句相当长的中文字幕内容需要折行处理' : `line ${i}`,
    }));
    const blocks = toSrt(cues).trimEnd().split('\n\n');
    let prevStart = -1;
    blocks.forEach((b, i) => {
      const [idx, time, ...text] = b.split('\n');
      expect(Number(idx)).toBe(i + 1);
      const m = /^(\d{2,}):(\d{2}):(\d{2}),(\d{3}) --> (\d{2,}):(\d{2}):(\d{2}),(\d{3})$/.exec(time ?? '');
      expect(m, time).not.toBeNull();
      const ms = (h: string, mi: string, s: string, x: string) => ((Number(h) * 60 + Number(mi)) * 60 + Number(s)) * 1000 + Number(x);
      const a = ms(m![1]!, m![2]!, m![3]!, m![4]!);
      const z = ms(m![5]!, m![6]!, m![7]!, m![8]!);
      expect(z).toBeGreaterThan(a);
      expect(a).toBeGreaterThanOrEqual(prevStart);
      prevStart = a;
      expect(text.length).toBeGreaterThan(0);
      expect(text.length).toBeLessThanOrEqual(2);
    });
  });
});

const START = 1_000_000;
const L = (over: Partial<TranscriptLine>): TranscriptLine => ({
  id: 1,
  ts: START,
  chain: 'listen',
  speaker: '对方 A',
  raw: 'hi',
  translated: '你好',
  ...over,
});
const LINES: TranscriptLine[] = [
  L({ id: 2, ts: START + 3_700_000, speaker: '我', chain: 'speak', raw: '好的', translated: 'OK', edited: true }),
  L({ id: 1, ts: START + 65_000 }),
];

describe('export 逐句记录：文本 / Markdown / SRT', () => {
  it('formatClock：相对会话开始，跨小时，负数归零', () => {
    expect(formatClock(65_000)).toBe('00:01:05');
    expect(formatClock(3_700_000)).toBe('01:01:40');
    expect(formatClock(-1)).toBe('00:00:00');
  });

  it('纯文本：按时间排序、含/不含原文、标记', () => {
    expect(transcriptToText(LINES, { includeRaw: true, sessionStartMs: START })).toBe(
      '[00:01:05] 对方 A：你好\n    hi\n[01:01:40] 我：OK（已编辑）\n    好的\n',
    );
    expect(transcriptToText(LINES, { includeRaw: false, sessionStartMs: START })).toBe(
      '[00:01:05] 对方 A：你好\n[01:01:40] 我：OK（已编辑）\n',
    );
  });

  it('Markdown：标题、说话人加粗、原文做引用；空内容有占位', () => {
    expect(transcriptToMarkdown(LINES, { includeRaw: true, sessionStartMs: START, title: '周会' })).toBe(
      '# 周会\n\n- **[00:01:05] 对方 A**：你好\n  > hi\n- **[01:01:40] 我**：OK（已编辑）\n  > 好的\n',
    );
    expect(transcriptToMarkdown([], { includeRaw: true, sessionStartMs: START })).toBe('# 会议记录\n\n（暂无内容）\n');
    expect(transcriptToText([], { includeRaw: true, sessionStartMs: START })).toBe('（暂无内容）\n');
  });

  it('Markdown 转义：说话人名、译文、原文、标题里的 * # _ ` [ ] > 不会变成格式；纯文本导出不转义', () => {
    const l = L({ speaker: 'A*B_C', translated: '# 标题 `code` [x](y) > 引用 **粗**', raw: '> raw_1 #2' });
    const md = transcriptToMarkdown([l], { includeRaw: true, sessionStartMs: START, title: '周会 #1 *重要*' });
    expect(md).toBe(
      '# 周会 \\#1 \\*重要\\*\n\n' +
        '- **[00:00:00] A\\*B\\_C**：\\# 标题 \\`code\\` \\[x\\](y) \\> 引用 \\*\\*粗\\*\\*\n' +
        '  > \\> raw\\_1 \\#2\n',
    );
    expect(transcriptToText([l], { includeRaw: false, sessionStartMs: START })).toContain('A*B_C：# 标题 `code`');
  });

  it('译文还没补上时用原文；原文里的换行折成一行', () => {
    const out = transcriptToText([L({ translated: null, raw: 'a\nb' })], { includeRaw: true, sessionStartMs: START });
    expect(out).toBe('[00:00:00] 对方 A：a b\n');
  });

  it('SRT：相对时间、跨小时、取消的发言不进字幕、结束取下一句开始', () => {
    const lines = [...LINES, L({ id: 3, ts: START + 70_000, cancelled: true, translated: '取消的' })];
    const cues = transcriptToCues(lines, { includeRaw: false, sessionStartMs: START });
    expect(cues).toHaveLength(2);
    expect(cues[0]).toMatchObject({ startMs: 65_000, text: '对方 A：你好' });
    expect(cues[0]?.endMs).toBeLessThanOrEqual(3_700_000);
    const srt = transcriptToSrt(lines, { includeRaw: false, sessionStartMs: START });
    expect(srt.startsWith('1\n00:01:05,000 --> ')).toBe(true);
    expect(srt).toContain('2\n01:01:40,000 --> ');
    expect(srt).not.toContain('取消的');
  });

  it('SRT：含原文时译文在上、原文在下；空文本句不产生条目', () => {
    const srt = transcriptToSrt(
      [L({ id: 1, ts: START }), L({ id: 2, ts: START + 5000, raw: ' ', translated: ' ' })],
      { includeRaw: true, sessionStartMs: START },
    );
    expect(srt).toContain('对方 A：你好\nhi');
    expect(srt.trimEnd().split('\n\n')).toHaveLength(1);
    expect(srt.startsWith('1\n')).toBe(true);
    // 译文与原文都为空的句子（如空识别）不出条目
    expect(transcriptToSrt([L({ raw: '', translated: '' })], { includeRaw: false, sessionStartMs: START })).toBe('');
    expect(toSrt([{ startMs: 0, endMs: 1000, text: '' }])).toBe('');
  });

  it('文件名：清理非法字符与路径分隔，限长，空则用默认名；格式与类型对应', () => {
    expect(sanitizeFilename('a/b\\c:d*e?"f<g>h|i')).toBe('a b c d e f g h i');
    expect(sanitizeFilename('  ..  ')).toBe('会议记录');
    expect(sanitizeFilename('长'.repeat(100))).toHaveLength(60);
    const o = { includeRaw: false, sessionStartMs: Date.UTC(2026, 9, 27, 3), title: '周会/二季度' };
    expect(buildTranscriptExport('srt', LINES, o)).toMatchObject({ filename: '周会 二季度-2026-10-27.srt', mime: expect.stringContaining('subrip') });
    expect(buildTranscriptExport('md', LINES, o).filename.endsWith('.md')).toBe(true);
    expect(buildTranscriptExport('txt', LINES, o).mime).toContain('text/plain');
  });
});

function parseSrt(out: string): { s: number; e: number; text: string }[] {
  const ms = (h: string, m: string, s: string, f: string) => ((Number(h) * 60 + Number(m)) * 60 + Number(s)) * 1000 + Number(f);
  return out
    .trimEnd()
    .split('\n\n')
    .filter(Boolean)
    .map((b) => {
      const [, time = '', ...rest] = b.split('\n');
      const m = /(\d+):(\d+):(\d+),(\d+) --> (\d+):(\d+):(\d+),(\d+)/.exec(time);
      if (!m) throw new Error(`bad time line: ${time}`);
      return { s: ms(m[1]!, m[2]!, m[3]!, m[4]!), e: ms(m[5]!, m[6]!, m[7]!, m[8]!), text: rest.join('\n') };
    });
}

describe('export SRT：间隔与最短时长（功能设计 §18）', () => {
  it('相邻 cue 间隔 ≥ MIN_GAP_MS，且放得下时每条 ≥ 1 秒', () => {
    const cues = [
      { startMs: 0, endMs: 9000, text: 'a' },
      { startMs: 3000, endMs: 3100, text: 'b' }, // 太短：应延长到 1 秒
      { startMs: 5000, endMs: 8000, text: 'c' },
    ];
    const r = parseSrt(toSrt(cues));
    expect(r).toHaveLength(3);
    for (let i = 0; i < r.length - 1; i++) expect(r[i + 1]!.s - r[i]!.e).toBeGreaterThanOrEqual(MIN_GAP_MS);
    expect(r[0]).toMatchObject({ s: 0, e: 3000 - MIN_GAP_MS });
    expect(r[1]).toMatchObject({ s: 3000, e: 4000 });
    for (const c of r) expect(c.e - c.s).toBeGreaterThanOrEqual(MIN_CUE_MS_HARD);
  });

  it('最后一条没有下一条时，过短也延长到 1 秒', () => {
    expect(parseSrt(toSrt([{ startMs: 500, endMs: 600, text: 'x' }]))[0]).toMatchObject({ s: 500, e: 1500 });
  });

  it('放不下 1 秒时间隔优先：截到 下一条开始−间隔，时长可 <1 秒', () => {
    const r = parseSrt(
      toSrt([
        { startMs: 0, endMs: 5000, text: 'a' },
        { startMs: 500, endMs: 3000, text: 'b' },
      ]),
    );
    expect(r[0]).toMatchObject({ s: 0, e: 500 - MIN_GAP_MS });
    expect(r[1]!.s - r[0]!.e).toBe(MIN_GAP_MS);
  });

  it('连间隔都放不下（下一条紧跟）：时长为正且不越过下一条开始', () => {
    const r = parseSrt(
      toSrt([
        { startMs: 0, endMs: 5000, text: 'a' },
        { startMs: 50, endMs: 3000, text: 'b' },
      ]),
    );
    expect(r[0]!.e).toBeGreaterThan(0);
    expect(r[0]!.e).toBeLessThanOrEqual(50);
  });

  it('空文本 cue 不参与“下一条开始”截断', () => {
    const r = parseSrt(
      toSrt([
        { startMs: 0, endMs: 6000, text: 'a' },
        { startMs: 2000, endMs: 3000, text: '  ' },
        { startMs: 4000, endMs: 6000, text: 'b' },
      ]),
    );
    expect(r).toHaveLength(2);
    expect(r[0]).toMatchObject({ s: 0, e: 4000 - MIN_GAP_MS });
  });

  it('重叠的超长文本拆成多块：块间连续（同一句内部不留间隔），整体仍遵守与下一条的间隔', () => {
    const text = '一二三四五六七八九十'.repeat(6);
    const r = parseSrt(
      toSrt([
        { startMs: 0, endMs: 20_000, text },
        { startMs: 6000, endMs: 9000, text: 'next' },
      ]),
    );
    expect(r).toHaveLength(3);
    expect(r[1]!.s).toBe(r[0]!.e);
    expect(r[1]!.e).toBeLessThanOrEqual(6000 - MIN_GAP_MS);
    expect(r[2]).toMatchObject({ s: 6000, e: 9000 });
  });

  it('分块 t0+1 兜底：时长极短也每块为正，且不越过 end（除非连每块 1ms 都分不到）', () => {
    const text = '一二三四五六七八九十'.repeat(6); // 默认 2 行/块 → 2 块
    const r = parseSrt(
      toSrt([
        { startMs: 0, endMs: 1, text },
        { startMs: 2, endMs: 3000, text: 'n' },
      ]),
    );
    expect(r.slice(0, 2).every((c) => c.e > c.s)).toBe(true);
    expect(r[1]!.e).toBeLessThanOrEqual(r[2]!.s);
    for (let i = 0; i < r.length - 1; i++) expect(r[i + 1]!.s).toBeGreaterThanOrEqual(r[i]!.e);
  });
});

describe('export 纪要：与 Rust 导出逐字一致', () => {
  const item = (id: number, kind: MinutesItem['kind'], text: string, state: MinutesItem['state']): MinutesItem => ({
    id,
    kind,
    text,
    state,
    src_seg_ids: [],
  });
  const base = [
    item(1, 'todo', '写文档', 'open'),
    item(2, 'todo', '发版\n本周', 'closed'),
    item(3, 'decision', '采用方案 B', 'open'),
  ];
  it('Markdown（同 crates/minutes export.rs 的 groups_and_checkboxes / empty）', () => {
    const all = [...base, item(4, 'question', '预算够吗', 'frozen')];
    expect(minutesToMarkdown(all)).toBe(
      '# 会议纪要\n\n## 决定\n\n- 采用方案 B\n\n## 待办\n\n- [ ] 写文档\n- [x] 发版 本周\n\n## 问题\n\n- 预算够吗\n',
    );
    expect(minutesToMarkdown([])).toBe('# 会议纪要\n\n（暂无条目）\n');
  });
  it('纯文本（同 plain_text_groups_and_empty）', () => {
    expect(minutesToText(base)).toBe('会议纪要\n\n【决定】\n- 采用方案 B\n\n【待办】\n- [ ] 写文档\n- [x] 发版 本周\n');
    expect(minutesToText([])).toBe('会议纪要\n\n（暂无条目）\n');
  });
});

describe('export 纪要（按话题分组，MT-11 共享 fixture）', () => {
  type Fixture = {
    title: string;
    topics: Array<{ id: number; title: string; status: 'current' | 'closed'; summary: string; item_ids: number[]; started_at: number; user_edited: boolean }>;
    items: MinutesItem[];
    expected_md: string;
    expected_txt: string;
  };
  const fixture = JSON.parse(
    readFileSync(resolve(process.cwd(), '../../crates/minutes/tests/fixtures/minutes_export_topics.json'), 'utf8'),
  ) as Fixture;
  it('Markdown / 纯文本与 Rust 后端逐字一致，未归类最后', () => {
    expect(minutesToMarkdown(fixture.items, { title: fixture.title, topics: fixture.topics })).toBe(fixture.expected_md);
    expect(minutesToText(fixture.items, { title: fixture.title, topics: fixture.topics })).toBe(fixture.expected_txt);
  });
});

describe('export 历史搜索', () => {
  const rows: TranscriptLine[] = [
    L({ id: 1, ts: 1000, speaker: '对方 A', raw: 'The budget is fine', translated: '预算没问题' }),
    L({ id: 2, ts: 2000, speaker: '对方 B', raw: 'Ship on Friday', translated: '周五发版' }),
    L({ id: 3, ts: 3000, speaker: '我', chain: 'speak', raw: '好的', translated: 'OK, Friday works' }),
  ];

  it('空条件返回全部；关键词忽略大小写与全角半角；多个词需全部命中', () => {
    expect(searchLines(rows, {})).toHaveLength(3);
    expect(searchLines(rows, { query: 'BUDGET' }).map((r) => r.id)).toEqual([1]);
    expect(searchLines(rows, { query: '预算' }).map((r) => r.id)).toEqual([1]);
    expect(searchLines(rows, { query: 'ｆｒｉｄａｙ' }).map((r) => r.id)).toEqual([2, 3]);
    expect(searchLines(rows, { query: 'friday ship' }).map((r) => r.id)).toEqual([2]);
    expect(searchLines(rows, { query: 'zzz' })).toEqual([]);
    expect(normalizeForSearch('  ＡＢ  c ')).toBe('ab c');
  });

  it('说话人与日期范围筛选，可与关键词叠加；可不搜原文', () => {
    expect(searchLines(rows, { speakers: ['对方 B', '我'] }).map((r) => r.id)).toEqual([2, 3]);
    expect(searchLines(rows, { fromMs: 2000, toMs: 2000 }).map((r) => r.id)).toEqual([2]);
    expect(searchLines(rows, { query: 'friday', speakers: ['我'] }).map((r) => r.id)).toEqual([3]);
    expect(searchLines(rows, { query: 'ship', includeRaw: false })).toEqual([]);
    expect(isFilterActive({})).toBe(false);
    expect(isFilterActive({ query: ' ' })).toBe(false);
    expect(isFilterActive({ speakers: ['x'] })).toBe(true);
  });

  it('高亮切片：命中与未命中交替，拼回原文', () => {
    const parts = highlightParts('Ship on Friday', 'ship fri');
    expect(parts.map((p) => p.text).join('')).toBe('Ship on Friday');
    expect(parts.filter((p) => p.hit).map((p) => p.text)).toEqual(['Ship', 'Fri']);
    expect(highlightParts('abc', '')).toEqual([{ text: 'abc', hit: false }]);
    expect(highlightParts('', 'a')).toEqual([{ text: '', hit: false }]);
  });
});

describe('export 复制与保存', () => {
  it('copyText 走剪贴板；失败时返回 false 不抛错', async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true });
    expect(await copyText('x')).toBe(true);
    expect(writeText).toHaveBeenCalledWith('x');
    Object.defineProperty(navigator, 'clipboard', { value: { writeText: vi.fn().mockRejectedValue(new Error('no')) }, configurable: true });
    Object.defineProperty(document, 'execCommand', { value: vi.fn(() => false), configurable: true });
    expect(await copyText('x')).toBe(false);
  });

  it('saveAsFile 生成带文件名的下载链接', () => {
    const create = vi.fn(() => 'blob:x');
    const revoke = vi.fn();
    Object.defineProperty(URL, 'createObjectURL', { value: create, configurable: true });
    Object.defineProperty(URL, 'revokeObjectURL', { value: revoke, configurable: true });
    let name = '';
    vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(function (this: HTMLAnchorElement) {
      name = this.download;
    });
    expect(saveAsFile('a.srt', 'x', 'text/plain')).toBe(true);
    expect(name).toBe('a.srt');
    expect(create).toHaveBeenCalled();
  });
});

describe('export JSON（票 17：逐句方案标注）', () => {
  const line = (id: number, over: Partial<TranscriptLine> = {}): TranscriptLine => ({
    id,
    ts: 1000 * id,
    chain: 'listen',
    speaker: '发言人 1',
    raw: `原文 ${id}`,
    translated: `译文 ${id}`,
    ...over,
  });
  const session = (lines: TranscriptLine[]): HistorySessionExport => ({
    startedAt: 0,
    endedAt: 60_000,
    title: '周会',
    status: 'ended',
    lines,
    summary: null,
  });

  it('混源按句各标各的（先云后回本地不合并），供应商/模式随句写出', () => {
    const doc = JSON.parse(sessionJson(session([
      line(1),
      line(2, { scheme: 'cloud', provider: 'gemini', mode: 'translate' }),
      line(3, { scheme: 'local' }),
      line(4, { scheme: 'cloud', provider: 'doubao', mode: 's2s' }),
    ])));
    expect(doc.lines.map((l: { scheme: string }) => l.scheme)).toEqual(['local', 'cloud', 'local', 'cloud']);
    expect(doc.lines[1]).toMatchObject({ provider: 'gemini', mode: 'translate' });
    expect(doc.lines[2]).toMatchObject({ scheme: 'local', provider: null, mode: null });
    expect(doc.lines[3]).toMatchObject({ provider: 'doubao', mode: 's2s' });
  });

  it('旧记录没有 scheme/provider/mode：照常导出并补 local，不报错', () => {
    const old = [line(1), line(2)]; // 旧形状：无 scheme 字段
    const doc = JSON.parse(sessionJson(session(old)));
    expect(doc.lines).toHaveLength(2);
    expect(doc.lines.every((l: { scheme: string }) => l.scheme === 'local')).toBe(true);
    expect(doc.lines.every((l: { provider: unknown; mode: unknown }) => l.provider === null && l.mode === null)).toBe(true);
    const f = buildHistoryExport('json', session(old));
    expect(f.filename.endsWith('.json')).toBe(true);
    expect(f.mime).toContain('application/json');
    expect(() => JSON.parse(f.content)).not.toThrow();
  });
});

describe('导出的中断事实（票 72：与界面同一套 sessionFacts）', () => {
  const base = (over: Partial<HistorySessionExport>): HistorySessionExport => ({
    startedAt: 0,
    endedAt: 60_000,
    title: '周会',
    status: 'ended',
    lines: [{ id: 1, ts: 1000, chain: 'listen', speaker: '发言人 1', raw: '原文', translated: '译文' }],
    summary: null,
    ...over,
  });

  it('休眠自动停：Markdown / TXT 写状态行，JSON 写 status、ended_reason 与 facts', () => {
    const s = base({ endedReason: 'sleep' });
    expect(sessionMarkdown(s)).toContain('- 状态：休眠中断');
    expect(sessionText(s)).toContain('状态：休眠中断');
    const doc = JSON.parse(sessionJson(s));
    expect(doc).toMatchObject({ status: 'ended', ended_reason: 'sleep', last_alive_at: null, facts: [{ kind: 'sleep' }] });
  });

  it('异常中断：写最后记录时刻，不编造恢复时刻；JSON 事实带 last_alive_at', () => {
    const alive = new Date(2026, 10, 6, 10, 40).getTime();
    const s = base({ endedAt: null, status: 'interrupted', lastAliveAt: alive });
    expect(sessionMarkdown(s)).toContain('- 状态：异常中断 · 最后记录 10:40');
    expect(sessionText(s)).toContain('状态：异常中断 · 最后记录 10:40');
    const doc = JSON.parse(sessionJson(s));
    expect(doc).toMatchObject({
      status: 'interrupted',
      ended_reason: null,
      last_alive_at: alive,
      facts: [{ kind: 'abnormal', last_alive_at: alive }],
    });
  });

  it('正常结束：不写状态行，JSON facts 为空数组', () => {
    const s = base({});
    expect(sessionMarkdown(s)).not.toContain('状态：');
    expect(sessionText(s)).not.toContain('状态：');
    const doc = JSON.parse(sessionJson(s));
    expect(doc).toMatchObject({ status: 'ended', ended_reason: null, facts: [] });
  });
});
