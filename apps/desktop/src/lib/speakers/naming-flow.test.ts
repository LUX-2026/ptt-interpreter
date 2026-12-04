// 票 26：记录（历史逐句）/ 导出 / 界面三处取名同源；名字来源可区分；云端无 diarization 不伪造编号。
import { describe, expect, it } from 'vitest';
import type { SessionDetail } from '$lib/bindings';
import { historySpeaker } from '$lib/history/logic';
import { sessionJson, type HistorySessionExport } from '$lib/export/history-export';
import { toLines } from '$lib/settings/history/services';
import { initState } from '$lib/speakers/reducer';

function detail(): SessionDetail {
  return {
    session: {
      id: 1,
      started_at: 1_000,
      ended_at: 9_000,
      title: '三人会议',
      utt_count: 4,
      source: 'record',
      status: 'ended',
      ended_reason: null,
      last_alive_at: 9_000,
      local_count: 4,
      cloud_count: 0,
      has_summary: false,
    },
    speakers: [
      { id: 10, label: 'spk0', display_name: '王经理', name_source: 'user', merged_into: null },
      { id: 11, label: 'spk1', display_name: '李总', name_source: 'profile', merged_into: null },
      { id: 12, label: 'spk2', display_name: null, name_source: null, merged_into: null },
    ],
    lines: [
      { id: 1, ts: 1_100, chain: 'listen', speaker_id: 10, raw: '第一句', translated: 'one', edited: false, cancelled: false, undone: false, scheme: 'local', provider: null, mode: null },
      { id: 2, ts: 1_200, chain: 'listen', speaker_id: 11, raw: '第二句', translated: 'two', edited: false, cancelled: false, undone: false, scheme: 'local', provider: null, mode: null },
      { id: 3, ts: 1_300, chain: 'listen', speaker_id: 12, raw: '第三句', translated: 'three', edited: false, cancelled: false, undone: false, scheme: 'local', provider: null, mode: null },
      { id: 4, ts: 1_400, chain: 'listen', speaker_id: null, raw: '云端句', translated: 'cloud', edited: false, cancelled: false, undone: false, scheme: 'cloud', provider: 'gemini', mode: 'translate' },
    ],
    summary: null,
  } as unknown as SessionDetail;
}

describe('票 26：记录/导出同源取名与来源', () => {
  it('用户改名、声纹名、本场自动称呼、云端无 diarization 各按同一套规则', () => {
    const lines = toLines(detail());
    expect(lines.slice(0, 3).map((l) => l.speaker)).toEqual(['王经理', '李总', '发言人 3']);
    expect(lines.slice(0, 3).map((l) => l.speakerSource)).toEqual(['user', 'profile', 'guess']);
    // Gemini 没有说话人分离：只有自动称呼时如实写「对方」，不生成「发言人 1」。
    expect(lines[3]?.speaker).toBe('对方');
    expect(lines[3]?.speakerSource).toBe('guess');
  });

  it('导出 JSON 的逐句名字与来源与记录完全相同', () => {
    const d = detail();
    const lines = toLines(d);
    const out: HistorySessionExport = {
      startedAt: d.session.started_at,
      endedAt: d.session.ended_at,
      title: d.session.title ?? '',
      status: 'ended',
      lines,
      summary: null,
    };
    const json = JSON.parse(sessionJson(out)) as { lines: { speaker: string; speaker_source: string }[] };
    expect(json.lines.map((l) => l.speaker)).toEqual(lines.map((l) => l.speaker));
    expect(json.lines.map((l) => l.speaker_source)).toEqual(['user', 'profile', 'guess', 'guess']);
  });

  it('界面（historySpeaker）与记录用的是同一个实现', () => {
    const d = detail();
    const st = initState(
      d.speakers.map((s) => ({
        id: s.id,
        label: s.label,
        displayName: s.display_name,
        nameSource: s.name_source === 'profile' ? 'profile' : s.display_name ? 'user' : null,
        mergedInto: s.merged_into,
      })),
    );
    const lines = toLines(d);
    for (const [i, line] of lines.entries()) {
      const expected = i === 3 ? '对方' : historySpeaker(st, line.speakerId ?? null).name;
      expect(line.speaker).toBe(expected);
    }
  });
});
