// 字幕流的读屏（VoiceOver）播报策略：纯逻辑，时间由调用方传入，便于测试。
// 规则（UI设计 §12）：只播报定稿句，草稿不播报；同一句不重复播报（补识别/补译回填不再念第二遍）；
// 礼貌（aria-live=polite）；连续到达时合并节流，积压过多只念最新几句，避免读屏一直落后；可整体关闭
// （配置 `ui.announce_subtitles`）。

export interface SubtitleEvent {
  uttId: number;
  stage: 'draft' | 'final';
  /** 说话人称呼（已是显示名）。 */
  speaker?: string;
  translated?: string;
  raw?: string;
}

export interface AnnouncerOptions {
  /** 两次播报之间的最短间隔（毫秒）。初值 1500，待用 VoiceOver 实测标定。 */
  minGapMs?: number;
  /** 待播队列上限；超出丢最旧的（字幕本身仍在屏幕上，只是不再念）。 */
  maxQueue?: number;
  /** 去重记忆的句子数上限。 */
  maxRemembered?: number;
  /** 播报文本里译文超过该字数就截断（读屏念长句会长时间占用）。 */
  maxChars?: number;
  enabled?: boolean;
}

export const DEFAULT_MIN_GAP_MS = 1500;
export const DEFAULT_MAX_QUEUE = 3;
export const DEFAULT_MAX_CHARS = 120;

/** 一句话的播报文本：优先译文，没有则原文；带说话人。空文本返回 null（不播报）。 */
export function announcementText(ev: SubtitleEvent, maxChars = DEFAULT_MAX_CHARS): string | null {
  const body = (ev.translated ?? '').trim() || (ev.raw ?? '').trim();
  if (!body) return null;
  const chars = [...body.replace(/\s+/g, ' ')];
  const clipped = chars.length > maxChars ? `${chars.slice(0, maxChars).join('')}…` : chars.join('');
  const who = (ev.speaker ?? '').trim();
  return who ? `${who}：${clipped}` : clipped;
}

export class SubtitleAnnouncer {
  private enabled: boolean;
  private readonly minGapMs: number;
  private readonly maxQueue: number;
  private readonly maxRemembered: number;
  private readonly maxChars: number;
  private queue: { uttId: number; text: string }[] = [];
  private seen: number[] = [];
  private lastAt: number | null = null;
  /** 因积压被丢掉（未播报）的句数，仅供测试/诊断。 */
  dropped = 0;

  constructor(opts: AnnouncerOptions = {}) {
    this.enabled = opts.enabled ?? true;
    this.minGapMs = opts.minGapMs ?? DEFAULT_MIN_GAP_MS;
    this.maxQueue = Math.max(1, opts.maxQueue ?? DEFAULT_MAX_QUEUE);
    this.maxRemembered = Math.max(1, opts.maxRemembered ?? 200);
    this.maxChars = opts.maxChars ?? DEFAULT_MAX_CHARS;
  }

  setEnabled(on: boolean): void {
    this.enabled = on;
    if (!on) this.queue = [];
  }

  isEnabled(): boolean {
    return this.enabled;
  }

  /** 收到一条字幕事件；只有首次出现的定稿句会入队。 */
  push(ev: SubtitleEvent): boolean {
    if (!this.enabled || ev.stage !== 'final') return false;
    if (this.seen.includes(ev.uttId)) return false;
    const text = announcementText(ev, this.maxChars);
    if (text === null) return false;
    this.seen.push(ev.uttId);
    if (this.seen.length > this.maxRemembered) this.seen.shift();
    this.queue.push({ uttId: ev.uttId, text });
    while (this.queue.length > this.maxQueue) {
      this.queue.shift();
      this.dropped += 1;
    }
    return true;
  }

  /** 取下一条要播报的文本；间隔未到或队列空返回 null。 */
  next(nowMs: number): string | null {
    if (!this.enabled || this.queue.length === 0) return null;
    if (this.lastAt !== null && nowMs - this.lastAt < this.minGapMs) return null;
    const item = this.queue.shift();
    if (!item) return null;
    this.lastAt = nowMs;
    return item.text;
  }

  pending(): number {
    return this.queue.length;
  }

  /** 新会话/清空字幕时重置去重与队列。 */
  reset(): void {
    this.queue = [];
    this.seen = [];
    this.lastAt = null;
  }
}
