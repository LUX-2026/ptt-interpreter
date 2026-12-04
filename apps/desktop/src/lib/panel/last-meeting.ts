// 快捷面板出口「上次会议」行（WB-13，快捷面板 §4.7）：存在上次会议时多一行，点它直接进入该场。
// 数据来自历史场次（与历史页同一份库）；只取最近一场正常结束的显式记录（`source=record`），
// 不把及时总结自动建的「总结」记录或进行中的场次当成上次会议。首页不聚合（UX-12）。
import { whenText } from '$lib/home/logic';

export interface LastMeetingLike {
  id: number;
  started_at: number;
  ended_at: number | null;
  utt_count: number;
  source?: string;
}

export interface LastMeetingRow {
  id: number;
  when: string;
  minutes: number;
  count: number;
}

export function lastMeetingRow(sessions: LastMeetingLike[] | null | undefined, now = new Date()): LastMeetingRow | null {
  const rows = (sessions ?? [])
    .filter((s) => s.ended_at !== null && (s.source === undefined || s.source === 'record'))
    .sort((a, b) => (b.ended_at ?? 0) - (a.ended_at ?? 0));
  const s = rows[0];
  if (!s || s.ended_at === null) return null;
  return {
    id: s.id,
    when: whenText(s.ended_at, now),
    minutes: Math.max(1, Math.round((s.ended_at - s.started_at) / 60000)),
    count: s.utt_count,
  };
}
