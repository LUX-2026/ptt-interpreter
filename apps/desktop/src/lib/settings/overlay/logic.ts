// 设置→字幕浮层：键与缺省值读自 spec/config.schema.json（subtitle.hide_when_sharing / speaker_style、
// ui.announce_subtitles）；这里只做“读出当前值 + 校验”，写入由页面经 set_config（JSON merge patch）完成。
// 2026-11-25：`subtitle.click_through` 已随点击穿透整体移除。
import { getPath } from '../logic';
import type { ConfigView } from '../types';

export const SPEAKER_STYLES = ['color', 'letter', 'color+letter'] as const;
export type SpeakerStyleId = (typeof SPEAKER_STYLES)[number];

export type OverlayKey =
  | 'hide_when_sharing'
  | 'speaker_style'
  | 'announce_subtitles'
  | 'meeting_detect';

/** 配置路径（点分）。 */
export const PATH: Record<OverlayKey, string> = {
  hide_when_sharing: 'subtitle.hide_when_sharing',
  speaker_style: 'subtitle.speaker_style',
  announce_subtitles: 'ui.announce_subtitles',
  meeting_detect: 'meeting_detect.enabled',
};

export function hideWhenSharing(c: ConfigView | null): boolean {
  const v = getPath(c, PATH.hide_when_sharing);
  return typeof v === 'boolean' ? v : false;
}
export function announceSubtitles(c: ConfigView | null): boolean {
  const v = getPath(c, PATH.announce_subtitles);
  return typeof v === 'boolean' ? v : true;
}
/** 会议检测（15c）是否开启：缺省关（同 schema）。 */
export function meetingDetect(c: ConfigView | null): boolean {
  const v = getPath(c, PATH.meeting_detect);
  return typeof v === 'boolean' ? v : false;
}
export function speakerStyle(c: ConfigView | null): SpeakerStyleId {
  const v = getPath(c, PATH.speaker_style);
  return (SPEAKER_STYLES as readonly unknown[]).includes(v) ? (v as SpeakerStyleId) : 'color+letter';
}

export interface OverlayServices {
  loadConfig(): Promise<ConfigView>;
  /** 写单个配置键（set_config），返回新的完整配置。 */
  patch(path: string, value: unknown): Promise<ConfigView>;
}
