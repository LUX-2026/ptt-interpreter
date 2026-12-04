// 底部固定区「我说的这一句」的纯逻辑（字幕窗 §4、§5.5、§6）。
//
// 事实仍来自后端字幕事件（`subtitle_draft/final{chain:"speak"}`、`speak_failed`、`subtitle_draft{stage:"cancel"}`
// 与 `pipeline_stage{stage:"confirm",outcome:"cancelled"}`）；这里只回答三个问题：
// - 现在固定区显示哪一句（同一时刻只有一句，不随消息滚动）；
// - 它已经送出（定稿且没失败）还是停在失败态（可重发/可放弃）；
// - 失败句被新句顶替后降入滚动区（仍保留重发入口），以及哪些发言句已送出（「我」旁的小对勾）。
//
// 阶段文字（录音中/待确认/发送中）由组件结合 `chains.speak` 相位渲染：本模块不依赖 Svelte 与时钟，便于确定性测试。

import type { DraftEvent, FinalEvent } from './model';

/** 固定区里一句的失败快照（降入滚动区后仍可整句重发）。 */
export interface MineFailed {
  id: string;
  raw: string;
  translated: string;
  /** 后端 `speak_failed.retryable=false`：只留放弃，不出重发。 */
  retryable: boolean;
}

/** 固定区 + 已送出标记的只读视图。 */
export interface MineView {
  /** 正在固定区显示的句子 id；null = 没有固定句（录音中还没识别出内容时也为 null）。 */
  utt: string | null;
  raw: string;
  translated: string;
  /** 已定稿（译文位不再流式）。 */
  final: boolean;
  /** 这句没送出去（停在固定区，红点可重发）。 */
  failed: boolean;
  retryable: boolean;
  /** 识别为空：固定区显示「没听清、重说」。 */
  unrecognized: boolean;
  /** 已送出（「我」旁小对勾）的发言句 id。 */
  sentIds: ReadonlySet<string>;
  /** 被新句顶替、降入滚动区的失败句（保留重发）。 */
  failedRows: readonly MineFailed[];
}

interface Current extends MineFailed {
  final: boolean;
  /** 这句没送出去（停在固定区，红点可重发）；与 `MineView.failed` 同义。 */
  failed: boolean;
  unrecognized: boolean;
}

/** 已送出标记最多记多少句（只服务小对勾，不承载历史）。 */
const SENT_KEEP = 200;
/** 降入滚动区的失败句最多记多少条（顶栏计数与重发入口）。 */
const FAILED_KEEP = 50;

export class MineModel {
  private cur: Current | null = null;
  private sent: string[] = [];
  private failedRows: MineFailed[] = [];
  /** 已放弃 / 已撤行的句子：迟到事件不得再把它放回来。 */
  private gone = new Set<string>();

  draft(e: DraftEvent): void {
    if (e.chain !== 'speak' || this.gone.has(e.id)) return;
    if (this.cur !== null && this.cur.id !== e.id) this.demote();
    if (this.cur === null) {
      this.cur = { id: e.id, raw: '', translated: '', retryable: true, final: false, failed: false, unrecognized: false };
    }
    if (e.raw !== undefined) this.cur.raw = e.raw;
    if (e.translated !== undefined) {
      this.cur.translated = e.append ? this.cur.translated + e.translated : e.translated;
    }
  }

  final(e: FinalEvent): void {
    if (e.chain !== 'speak' || this.gone.has(e.id)) return;
    if (this.cur !== null && this.cur.id === e.id) {
      this.cur.raw = e.raw;
      if (e.translated !== null) this.cur.translated = e.translated;
      this.cur.final = true;
      // 定稿且没失败 = 已送出：移出固定区（进入上方滚动区），留小对勾。
      if (!this.cur.failed) {
        this.markSent(e.id);
        this.cur = null;
      }
      return;
    }
    const f = this.failedRows.find((x) => x.id === e.id);
    if (f !== undefined) {
      // 降级失败句的定稿数据补齐（重发时带上原文/译文）。
      f.raw = e.raw;
      if (e.translated !== null) f.translated = e.translated;
      return;
    }
    this.markSent(e.id);
  }

  /** `speak_failed`：当前句停住；非当前句（后台/一直说）直接记为可重发的滚动行。 */
  failed(id: string, retryable = true, raw?: string, translated?: string): void {
    if (this.gone.has(id)) return;
    if (this.cur !== null && this.cur.id === id) {
      this.cur.failed = true;
      this.cur.retryable = retryable;
      if (raw !== undefined && raw !== '') this.cur.raw = raw;
      if (translated !== undefined && translated !== '') this.cur.translated = translated;
      return;
    }
    this.removeSent(id);
    this.upsertFailed({ id, raw: raw ?? '', translated: translated ?? '', retryable });
  }

  /** 确认请求到达：固定区确保显示这一句（即使草稿事件早到/被漏掉）。 */
  confirm(id: string, raw: string, translated: string): void {
    if (this.gone.has(id)) return;
    if (this.cur !== null && this.cur.id !== id) this.demote();
    if (this.cur === null) {
      this.cur = { id, raw: '', translated: '', retryable: true, final: false, failed: false, unrecognized: false };
    }
    if (raw !== '') this.cur.raw = raw;
    if (translated !== '') this.cur.translated = translated;
  }

  /** 点红点重发：失败句回到固定区（状态由相位显示为发送中）。 */
  retrying(id: string): void {
    const f =
      this.failedRows.find((x) => x.id === id) ??
      (this.cur !== null && this.cur.id === id
        ? { id, raw: this.cur.raw, translated: this.cur.translated, retryable: this.cur.retryable }
        : undefined);
    if (f === undefined) return;
    this.failedRows = this.failedRows.filter((x) => x.id !== id);
    if (this.cur !== null && this.cur.id !== id) this.demote();
    this.cur = {
      id,
      raw: f.raw,
      translated: f.translated,
      retryable: f.retryable,
      final: false,
      failed: false,
      unrecognized: false,
    };
  }

  /** 放弃：这句从界面消失，迟到事件不再放回来。 */
  abandon(id: string): void {
    this.gone.add(id);
    if (this.cur !== null && this.cur.id === id) this.cur = null;
    this.failedRows = this.failedRows.filter((x) => x.id !== id);
    this.removeSent(id);
  }

  /** 识别为空（`subtitle_draft{chain:"speak",stage:"cancel"}`）：固定区显示「没听清、重说」。 */
  unrecognized(id: string): void {
    if (this.gone.has(id)) return;
    if (this.cur !== null && this.cur.id !== id) this.demote();
    if (this.cur === null) {
      this.cur = { id, raw: '', translated: '', retryable: true, final: true, failed: false, unrecognized: true };
    } else {
      this.cur.unrecognized = true;
      this.cur.final = true;
    }
  }

  /** 撤行（确认窗丢弃等）：固定区不留，滚动行的撤行由 SubtitleModel 自己处理。 */
  retract(id: string): void {
    if (this.cur !== null && this.cur.id === id) this.cur = null;
    this.failedRows = this.failedRows.filter((x) => x.id !== id);
    this.removeSent(id);
  }

  isSent(id: string): boolean {
    return this.sent.includes(id);
  }

  view(): MineView {
    const c = this.cur;
    return {
      utt: c?.id ?? null,
      raw: c?.raw ?? '',
      translated: c?.translated ?? '',
      final: c?.final ?? false,
      failed: c?.failed ?? false,
      retryable: c?.retryable ?? true,
      unrecognized: c?.unrecognized ?? false,
      sentIds: new Set(this.sent),
      failedRows: this.failedRows,
    };
  }

  /** 新句顶替（或重发别的句）：失败句降入滚动区；没听清/未定稿的旧句直接消失。 */
  private demote(): void {
    const c = this.cur;
    if (c === null) return;
    if (c.failed && !c.unrecognized) {
      this.upsertFailed({ id: c.id, raw: c.raw, translated: c.translated, retryable: c.retryable });
    }
    this.cur = null;
  }

  private upsertFailed(f: MineFailed): void {
    const i = this.failedRows.findIndex((x) => x.id === f.id);
    if (i >= 0) this.failedRows[i] = { ...this.failedRows[i], ...f };
    else this.failedRows = [...this.failedRows, f].slice(-FAILED_KEEP);
  }

  private markSent(id: string): void {
    if (this.sent.includes(id)) return;
    this.sent = [...this.sent, id].slice(-SENT_KEEP);
  }

  private removeSent(id: string): void {
    this.sent = this.sent.filter((x) => x !== id);
  }
}
