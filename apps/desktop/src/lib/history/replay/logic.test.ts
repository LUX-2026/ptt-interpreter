// 重跑入口的纯逻辑（#135，界面内容契约 v4.7）：入口三种字、异常码到文案键、时间码、发言人编号。
// 文案本身在 zh-CN.json，逐字判据放在组件测试里；这里钉住“按码取键、不拼后端文本”。
import { describe, expect, it } from 'vitest';
import type { ReplayCurrentDto, ReplayLineDto } from '$lib/bindings';
import {
  abbreviatePath,
  entryState,
  failureKey,
  formatTimecode,
  modeLabelKey,
  replaySourcePath,
  SpeakerNumbering,
  startNoticeKey,
  unavailableKey,
} from './logic';

const current = (over: Partial<ReplayCurrentDto>): ReplayCurrentDto => ({
  run_id: null,
  state: null,
  done: 0,
  ...over,
});

describe('入口三种字（RUI-1）', () => {
  it('没有未完成的运行 → 普通入口', () => {
    expect(entryState(null)).toEqual({ key: 'replay.entry.idle', done: 0 });
    expect(entryState(current({ run_id: 'r1', state: 'complete', done: 9 }))).toEqual({
      key: 'replay.entry.idle',
      done: 0,
    });
  });

  it('运行中 → 重跑中 · N 句；中断 → 继续未完成的重跑；三者互斥', () => {
    expect(entryState(current({ run_id: 'r1', state: 'running', done: 12 }))).toEqual({
      key: 'replay.entry.running',
      done: 12,
    });
    expect(entryState(current({ run_id: 'r1', state: 'interrupted', done: 3 }))).toEqual({
      key: 'replay.entry.interrupted',
      done: 3,
    });
  });
});

describe('按码取写死的句子', () => {
  it('探活三原因各一句；未知原因也落到 missing 那句', () => {
    expect(unavailableKey('missing')).toBe('replay.reason.missing');
    expect(unavailableKey('unsupported_format')).toBe('replay.reason.unsupported_format');
    expect(unavailableKey('transcript_missing')).toBe('replay.reason.transcript_missing');
    expect(unavailableKey('something_else')).toBe('replay.reason.missing');
    expect(unavailableKey(null)).toBe('replay.reason.missing');
  });

  it('运行失败按 detail 取句；invalid:source_changed 与续跑缺失分开', () => {
    expect(failureKey('replay_io')).toBe('replay.failure.replay_io');
    expect(failureKey('replay_decode')).toBe('replay.failure.replay_decode');
    expect(failureKey('replay_asr_failed')).toBe('replay.failure.replay_asr_failed');
    expect(failureKey('replay_translate_failed')).toBe('replay.failure.replay_translate_failed');
    expect(failureKey('replay_source_changed')).toBe('replay.failure.replay_source_changed');
    expect(failureKey('invalid:missing')).toBe('replay.reason.missing');
    expect(failureKey('invalid:unsupported_format')).toBe('replay.reason.unsupported_format');
    expect(failureKey('invalid:transcript_missing')).toBe('replay.reason.transcript_missing');
    expect(failureKey('wat')).toBe('replay.failure.unknown');
  });

  it('开始被拒两句不混用（RUI-18）', () => {
    expect(startNoticeKey('invalid:replay_running')).toBe('replay.notice.replay_running');
    expect(startNoticeKey('invalid:replay_unfinished')).toBe('replay.notice.replay_unfinished');
    expect(startNoticeKey('invalid:missing')).toBe(null);
  });

  it('三档模式各有名字（RUI-5）', () => {
    expect(modeLabelKey('translate_only')).toBe('replay.mode.translate_only');
    expect(modeLabelKey('recognize_translate')).toBe('replay.mode.recognize_translate');
    expect(modeLabelKey('everything')).toBe('replay.mode.everything');
  });
});

describe('时间码与路径', () => {
  it('时间码用 mm:ss，超过一小时分钟继续累加', () => {
    expect(formatTimecode(0)).toBe('00:00');
    expect(formatTimecode(18_650)).toBe('00:18');
    expect(formatTimecode(61_000)).toBe('01:01');
    expect(formatTimecode(3_930_000)).toBe('65:30');
  });

  it('从产物路径反推原录音（只认本运行的 .replay-<id>.jsonl）', () => {
    expect(replaySourcePath('/x/a.wav.replay-r1.jsonl', 'r1')).toBe('/x/a.wav');
    expect(replaySourcePath('/x/a.wav.replay-r2.jsonl', 'r1')).toBe(null);
    expect(replaySourcePath(null, 'r1')).toBe(null);
    expect(replaySourcePath('/x/a.jsonl', 'r1')).toBe(null);
  });

  it('完成态路径超预算时省中间、保留文件名尾部；短路径原样', () => {
    expect(abbreviatePath('/tmp/talk.wav.replay-r1.jsonl')).toBe('/tmp/talk.wav.replay-r1.jsonl');
    const long =
      '/Users/luxxiao/Library/Application Support/ptt/recordings/2026-12-11/meetings/2026-12-11-1134-0000.wav.replay-r1.jsonl';
    const shown = abbreviatePath(long);
    expect(shown.length).toBeLessThanOrEqual(64);
    expect(shown).toContain('…');
    expect(shown.startsWith('/Users/')).toBe(true);
    expect(shown.endsWith('2026-12-11-1134-0000.wav.replay-r1.jsonl')).toBe(true);
    // 文件名本身超预算：也要留住扩展名与 run id。
    const longName = `/x/${'a'.repeat(80)}.replay-r1.jsonl`;
    expect(abbreviatePath(longName).endsWith('.replay-r1.jsonl')).toBe(true);
    expect(abbreviatePath(longName).startsWith('…')).toBe(true);
  });
});

describe('发言人编号（RUI-19）', () => {
  const line = (speaker: string | null): ReplayLineDto => ({
    index: 0,
    start_ms: 0,
    end_ms: 1,
    raw: 'r',
    translated: 't',
    speaker,
  });

  it('只给 spk 前缀按首次出现从 1 连续编号；「我」与非 spk 不显示也不占号', () => {
    const n = new SpeakerNumbering();
    const rows = [
      { ...line('spk5'), index: 0 },
      { ...line('我'), index: 1 },
      { ...line('spk9'), index: 2 },
      { ...line(null), index: 3 },
      { ...line('spk5'), index: 4 },
      { ...line('spk9'), index: 5 },
    ];
    const out = n.map(rows);
    expect(out.map((l) => l.speaker)).toEqual([1, null, 2, null, 1, 2]);
  });
});
