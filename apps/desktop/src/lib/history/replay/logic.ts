// 重跑入口的纯逻辑（#135，界面内容契约 v4.7）：文案只按码取写死的键，不拼接后端文本。
import type { ReplayCurrentDto, ReplayLineDto } from '$lib/bindings';
import type { MessageKey } from '$lib/i18n';
import type { ReplayModeId } from './services';

export type ReplayEntryKey =
  | 'replay.entry.idle'
  | 'replay.entry.running'
  | 'replay.entry.interrupted';

/** 入口三种字（RUI-1）：没有未完成的运行 / 运行中 / 有中断，三者互斥。 */
export function entryState(current: ReplayCurrentDto | null): { key: ReplayEntryKey; done: number } {
  if (current?.run_id && current.state === 'running') {
    return { key: 'replay.entry.running', done: current.done };
  }
  if (current?.run_id && current.state === 'interrupted') {
    return { key: 'replay.entry.interrupted', done: current.done };
  }
  return { key: 'replay.entry.idle', done: 0 };
}

/** 探活三原因（逐字三句，RUI-12）；未知原因不把后端文本透出来，落到 missing 那句。 */
export function unavailableKey(reason: string | null | undefined): MessageKey {
  if (reason === 'unsupported_format') return 'replay.reason.unsupported_format';
  if (reason === 'transcript_missing') return 'replay.reason.transcript_missing';
  return 'replay.reason.missing';
}

/** 运行失败按 `detail` 码取句（RUI-10 / #180）；`invalid:missing` 等复用探活那三句。 */
export function failureKey(code: string | null | undefined): MessageKey {
  switch (code) {
    case 'replay_io':
      return 'replay.failure.replay_io';
    case 'replay_decode':
      return 'replay.failure.replay_decode';
    case 'replay_asr_failed':
      return 'replay.failure.replay_asr_failed';
    case 'replay_translate_failed':
      return 'replay.failure.replay_translate_failed';
    case 'replay_source_changed':
      return 'replay.failure.replay_source_changed';
    case 'invalid:missing':
      return 'replay.reason.missing';
    case 'invalid:unsupported_format':
      return 'replay.reason.unsupported_format';
    case 'invalid:transcript_missing':
      return 'replay.reason.transcript_missing';
    default:
      return 'replay.failure.unknown';
  }
}

/** 开始被拒两句（RUI-18）：只有这两个码有专用句，其余交给失败/探活映射。 */
export function startNoticeKey(code: string | null | undefined): MessageKey | null {
  if (code === 'invalid:replay_running') return 'replay.notice.replay_running';
  if (code === 'invalid:replay_unfinished') return 'replay.notice.replay_unfinished';
  return null;
}

export function modeLabelKey(mode: ReplayModeId): MessageKey {
  switch (mode) {
    case 'translate_only':
      return 'replay.mode.translate_only';
    case 'everything':
      return 'replay.mode.everything';
    default:
      return 'replay.mode.recognize_translate';
  }
}

/** 时间码统一 `mm:ss`（与字幕一致）；超过一小时分钟继续累加。 */
export function formatTimecode(ms: number): string {
  const total = Math.max(0, Math.floor(ms / 1000));
  const minutes = Math.floor(total / 60);
  const seconds = total % 60;
  return `${String(minutes).padStart(2, '0')}:${String(seconds).padStart(2, '0')}`;
}

/** 从产物路径反推原录音：只认 `<source>.replay-<runId>.jsonl`，不猜别的命名。 */
export function replaySourcePath(outputJsonl: string | null, runId: string | null): string | null {
  if (!outputJsonl || !runId) return null;
  const suffix = `.replay-${runId}.jsonl`;
  return outputJsonl.endsWith(suffix) ? outputJsonl.slice(0, -suffix.length) : null;
}

/**
 * 完成态路径的省略显示（#135）：超预算时省中间，保留开头与文件名尾部
 * （`.replay-<runId>.jsonl` 必须看得到）；完整值仍由 title/复制使用。
 */
export function abbreviatePath(path: string, max = 64): string {
  if (path.length <= max) return path;
  const slash = path.lastIndexOf('/');
  const name = slash >= 0 ? path.slice(slash + 1) : path;
  // 文件名本身放不下时也只能截文件名，但保留它的尾部（扩展名与 run id）。
  if (name.length >= max - 1) return `…${name.slice(-(max - 1))}`;
  const head = path.slice(0, max - name.length - 2);
  const cut = head.lastIndexOf('/');
  const dir = cut > 0 ? head.slice(0, cut + 1) : head;
  return `${dir}…/${name}`;
}

/** 一句回放的显示行：`speaker` 已经换成连续编号。 */
export interface ReplayDisplayLine {
  index: number;
  start_ms: number;
  end_ms: number;
  raw: string;
  translated: string;
  speaker: number | null;
}

/**
 * 发言人编号（RUI-19）：只给 `spk` 前缀的标签按本运行内首次出现从 1 连续编号；
 * 非 `spk`（含「我」）与 `null` 不显示、也不占号。编号表跨轮询保留，同一标签全程同号。
 */
export class SpeakerNumbering {
  private numbers = new Map<string, number>();
  private next = 1;

  reset(): void {
    this.numbers.clear();
    this.next = 1;
  }

  private numberFor(speaker: string): number {
    const known = this.numbers.get(speaker);
    if (known !== undefined) return known;
    const n = this.next++;
    this.numbers.set(speaker, n);
    return n;
  }

  map(lines: readonly ReplayLineDto[]): ReplayDisplayLine[] {
    return lines.map((line) => {
      const label = line.speaker;
      const spk = typeof label === 'string' && label.startsWith('spk') ? this.numberFor(label) : null;
      return {
        index: line.index,
        start_ms: line.start_ms,
        end_ms: line.end_ms,
        raw: line.raw,
        translated: line.translated,
        speaker: spk,
      };
    });
  }
}
