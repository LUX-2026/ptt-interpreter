/**
 * 字幕浮层的纯逻辑模型（T-0041）：不依赖 Svelte/DOM，时间由调用方以毫秒传入，便于确定性测试。
 *
 * 覆盖：草稿→定稿同一条目原地更新、译文占位行高（预留且单调不减）、最短停留与上屏排队、
 * 超长独白分页、回看/回到最新、字幕滞后与“跳到最新”、淡出/清空。
 */
import type { DraftRhythm, OverlayCfg } from './config';
import { lagHint, parseBacklogLevel, type BacklogLevelName, type LagHint } from './lag';
import { paginate, type Page, withTrailingMark } from './paging';
import { wrapLines, wrapSubtitle } from './subtitle';
import { holdMs } from './timing';
import { lockSpeakerNumbers, speakerNumbers } from './speaker';

export type Chain = 'listen' | 'speak';

/** 识别排队：未出原文超过 6 秒显示“识别较慢…”，超过 12 秒显示“（未识别）[重新识别]”（01 §2.5，V1-022）。 */
export const ASR_SLOW_MS = 6000;
export const ASR_FAIL_MS = 12000;

/** 字幕落后超过该秒数时压缩每页停留（内部读速策略；不是提示阈值）。 */
const HOLD_CATCHUP_LAG_S = 6;

/**
 * 新条目一次性淡入的标记窗口（毫秒，字幕窗 §5.8，票 07）。行首次上屏后这段时间内
 * `RowView.fresh` 为真，组件据此加一次淡入动画；之后不再重放（回看不重现）。
 */
export const NEW_ITEM_MS = 400;

export interface Utt {
  id: string;
  chain: Chain;
  speaker: string;
  /** 说话人归属不确定（后端 `speaker_uncertain`），称呼后标 `?`。 */
  uncertain: boolean;
  raw: string;
  translated: string | null;
  stage: 'draft' | 'final';
  edited: boolean;
  /** 朗读被略过（积压降级），显示“未朗读 ▶”。 */
  unspoken: boolean;
  /** 译文晚于定稿到达。 */
  late: boolean;
  /** 逃生口定稿：译文待补（等 `subtitle_patch`），不是失败。 */
  translationPending: boolean;
  /** 落盘补识别后回填的句子（后端 `late:true`）：按 `utt_id` 原位插入并标「补录」。 */
  backfill: boolean;
  /** 预留的译文行数（单调不减）：译文晚到时不改行高。 */
  reserved: number;
  endedAtMs: number | null;
  finalAtMs: number | null;
  updatedAtMs: number;
  /** 被“跳到最新”略过上屏（历史仍保留）。 */
  skipped: boolean;
  /** 识别等待的起点（占位首次出现；点“重新识别”后重置）。 */
  asrSinceMs: number;
  /** WB-3：识别为空/失败，留一行只读事实「没听清」，不静默消失。 */
  unrecognized: boolean;
  /** GC-3：同语言，原文即译文；界面只上原文并说明无需翻译。 */
  sameLang: boolean;
  /** 逐句翻译引擎：`"system_mt"` = 系统翻译；LLM 译文为 null/缺省。 */
  engine: string | null;
  /** 双同传票 07：整段快照的段序号（`origin`）；旧链路/无字段为 null。 */
  origin: number | null;
  /** 双同传票 07：译文稳定前缀长度（草稿位 K 歌边界）；null = 不做 K 歌。 */
  stableLen: number | null;
  /** 双同传票 07：首次上屏时刻，供新条目一次性淡入。 */
  admittedAtMs: number | null;
  /**
   * 票 19：这一句进入时的出字节奏（创建时从配置快照，之后不随全局切换改变）。
   * `sentence` 的草稿只记内容不上屏，定稿到达才整行出现。
   */
  rhythm: DraftRhythm;
}

export interface DraftEvent {
  id: string;
  chain: Chain;
  speaker: string;
  uncertain?: boolean;
  raw?: string;
  /**
   * 译文。双同传契约（Sokuji adapter）下是**整段快照**：每次给出当前完整译文，
   * 不是增量（字幕窗 §5.8）。旧链路 `append:true` 的追加块仍兼容。
   */
  translated?: string;
  append?: boolean;
  /** 整段快照的段序号（`origin`）；用于幂等去重。 */
  origin?: number;
  /** 译文稳定前缀长度（草稿位 K 歌边界）。 */
  stableLen?: number;
}

export interface FinalEvent {
  id: string;
  chain: Chain;
  speaker: string;
  uncertain?: boolean;
  raw: string;
  /** null = 译文暂未到。 */
  translated: string | null;
  /** 该句说完的时间（毫秒单调时钟）；缺省取收到时间。 */
  endedAtMs?: number;
  /** GC-3：同语言、没调翻译（`translated` 即原文）。 */
  sameLang?: boolean;
  /** 逐句翻译引擎；`"system_mt"` = 系统翻译（界面据此标「系统翻译」）。 */
  engine?: string | null;
  /** 整段快照的段序号（`origin`）；用于幂等去重。 */
  origin?: number;
  /** 这一句由哪条腿产出（spec/ipc/19）；缺省 = 本地旧行为。 */
  scheme?: 'local' | 'cloud';
  /** 这一句是在被打断时收尾的（已识别部分照常定稿，不是整句丢弃）。 */
  interrupted?: boolean;
  /**
   * 落盘补识别后回填的句子（后端 `late:true`）：按 `utt_id` 原位插入、标「补录」，
   * 不参与普通定稿「`utt_id` 严格递增」的顺序规则。
   */
  late?: boolean;
  /**
   * 译文待补（01c:21 逃生口）：`translated=null` 且本字段为 `true` = 译文还在路上（等 `subtitle_patch`），
   * 不是失败；缺省且 `translated=null` = 管道明确判定这句没翻成。
   */
  translationPending?: boolean;
}

/** `pending` = 译文还在路上（逃生口定稿或草稿，等 patch/定稿）；`failed` = 管道明确判定这一句没翻成。 */
export type TransState = 'text' | 'pending' | 'failed';
/** 识别排队阶段：`none` = 已有原文/定稿；`wait` 识别中…；`slow` 识别较慢…；`failed` （未识别）[重新识别]。 */
export type AsrState = 'none' | 'wait' | 'slow' | 'failed';

export interface RowView {
  id: string;
  chain: Chain;
  /** 说话人原始标签（`spkN`/`unknown`/显示名/空）；界面称呼由 `speaker.ts` 解析。 */
  speaker: string;
  uncertain: boolean;
  /** 可行内编辑译文：旁听句、已定稿、有译文。 */
  editable: boolean;
  /** 完整译文（不分页、不折行），行内编辑的初值。 */
  fullTrans: string;
  stage: 'draft' | 'final';
  /** 当前页译文（行以 \n 连接，含续行标记）；无译文为空串。 */
  transText: string;
  transState: TransState;
  /** 原文（至多 showRawLines 行，超出加省略号）。 */
  rawText: string;
  /** 完整原文（复制原文/加入热词预填用，不折行不截断）。 */
  fullRaw: string;
  /** 预留译文行数（行高依据）。 */
  slotLines: number;
  pageIndex: number;
  pageTotal: number;
  /** 非最新行（旧句渐淡）。 */
  old: boolean;
  edited: boolean;
  unspoken: boolean;
  late: boolean;
  /** 落盘补识别后回填的句子：行上标「补录」。 */
  backfill: boolean;
  asr: AsrState;
  /** WB-3：这一句没听清（一行只读事实）。 */
  unrecognized: boolean;
  /** GC-3：同语言、没有译文行。 */
  sameLang: boolean;
  /** 逐句翻译引擎：译文可见时据此标「系统翻译」。 */
  engine: string | null;
  /**
   * 草稿位 K 歌：`transText` 里稳定前缀的字符数（亮度边界）；`null` = 不做 K 歌。
   * 只有正在上屏的草稿、单页译文、且拿到 `stable_len` 时才非空（字幕窗 §5.8）。
   */
  karaokeStable: number | null;
  /** 刚上屏（≤ `NEW_ITEM_MS`）：组件据此播放一次淡入；回看与旧行不重现。 */
  fresh: boolean;
}

export type IdleState = 'live' | 'faded' | 'cleared';

export interface ModelView {
  rows: RowView[];
  /** 卡 13：`spkN` → 会话内发言人编号（≥5 句且 ≥2 人；按全部已定稿句统计，不只屏上可见行）。 */
  speakerNums: Map<string, number>;
  reviewing: boolean;
  reviewNew: number;
  idle: IdleState;
}

export class SubtitleModel {
  private utts = new Map<string, Utt>();
  private order: string[] = [];
  private screen: string[] = [];
  private shownAt = new Map<string, number>();
  private waiting: string[] = [];
  private counted = new Set<string>();
  /** 已撤行的发言句 id（确认窗丢弃）：之后才到的 draft/final 不再让它重新出现（N-743）。 */
  private retracted = new Set<string>();
  private lastActivityMs = 0;
  /** 已锁存的发言人编号（spec §5.1：一旦出现不再变动；旧行被清也不回收）。 */
  private speakerLocked = new Map<string, number>();
  private speakerNext = { value: 1 };

  reviewing = false;
  reviewNew = 0;
  private hovering = false;
  private lastTouchMs = 0;

  private backlogLevel: BacklogLevelName = 'L0';
  private backlogLagS = 0;

  constructor(private cfg: OverlayCfg) {}

  setCfg(cfg: OverlayCfg): void {
    this.cfg = cfg;
  }

  // ---------- 事件输入 ----------

  draft(e: DraftEvent, now: number): void {
    if (e.chain === 'speak' && this.retracted.has(e.id)) return;
    const existing = this.utts.get(e.id);
    // 整段快照幂等（字幕窗 §5.8）：同一段快照重复到达不新增行、不重置停留/活动时间，
    // 只有内容或 K 歌边界推进时才落库（否则每帧快照都会把最短停留重新计时）。
    if (existing && existing.stage === 'draft' && this.sameDraftSnapshot(existing, e)) return;
    const u = this.upsert(e.id, e.chain, e.speaker, now, true);
    if (u.stage === 'final') return; // 定稿后到达的迟到草稿：忽略
    // 票 19 整句模式：草稿不上屏（不排队），只把内容记在这一句里；定稿时再整行出现。
    // 节奏在句子创建时快照，所以切换只影响下一句，当前句按进入时的节奏走完。
    if (u.rhythm === 'sentence') this.withholdDraft(u);
    u.uncertain = e.uncertain ?? false;
    if (e.raw !== undefined) u.raw = e.raw;
    if (e.translated !== undefined) {
      // 整段快照覆盖（默认）；旧链路 append 追加兼容。
      u.translated = e.append ? (u.translated ?? '') + e.translated : e.translated;
    }
    if (e.origin !== undefined) u.origin = e.origin;
    if (e.stableLen !== undefined) u.stableLen = e.stableLen;
    u.updatedAtMs = now;
    this.touchActivity(now);
    this.settle(now);
  }

  /** 新快照与当前草稿是否完全一致（含段序号与 K 歌边界）——用于整段快照幂等。 */
  private sameDraftSnapshot(u: Utt, e: DraftEvent): boolean {
    const nextRaw = e.raw ?? u.raw;
    const nextTrans =
      e.translated === undefined
        ? u.translated
        : e.append
          ? (u.translated ?? '') + e.translated
          : e.translated;
    const nextStable = e.stableLen === undefined ? u.stableLen : e.stableLen;
    // 幂等键是 `(chain, utt_id, origin)`（字幕窗 §5.8）：同文不同段（origin 变了）不是同一份
    // 快照，必须照常更新生命周期（否则第二段会被当成重复吞掉）。
    const nextOrigin = e.origin === undefined ? u.origin : e.origin;
    return (
      u.raw === nextRaw &&
      u.translated === nextTrans &&
      u.stableLen === nextStable &&
      u.origin === nextOrigin &&
      u.uncertain === (e.uncertain ?? false) &&
      u.speaker === e.speaker
    );
  }

  final(e: FinalEvent, now: number): void {
    if (e.chain === 'speak' && this.retracted.has(e.id)) return;
    const prev = this.utts.get(e.id);
    // 整段快照幂等（字幕窗 §5.8）：同一句定稿快照重复到达，不重置最短停留、
    // 不重复计入回看未读，也不重放淡入（否则重复快照会把这句一直按在屏上）。
    if (prev && prev.stage === 'final' && this.sameFinalSnapshot(prev, e)) return;
    const u = this.upsert(e.id, e.chain, e.speaker, now, e.translated === null);
    u.stage = 'final';
    u.unrecognized = false;
    u.uncertain = e.uncertain ?? false;
    u.raw = e.raw;
    if (e.translated !== null) u.translated = e.translated;
    // 逃生口定稿：无译文但“还在路上”（等 patch），与明确失败区分。
    u.translationPending = e.translationPending === true;
    // 这里维持原语义：定稿事件缺省 `same_lang`/`engine` 就按 false/null 落库；
    // 「缺省 = 保留旧值」只属于幂等判定（`sameFinalSnapshot`），不扩散到状态更新。
    u.sameLang = e.sameLang === true;
    u.engine = e.engine ?? null;
    if (e.origin !== undefined) u.origin = e.origin;
    // 定稿不再做 K 歌（K 歌只作用草稿位）。
    u.stableLen = null;
    u.finalAtMs = now;
    u.endedAtMs = e.endedAtMs ?? now;
    u.updatedAtMs = now;
    // 整句模式：草稿从没上过屏，定稿到达时才入队整行出现（同一 `id`）。
    this.ensureQueued(u);
    if (e.late === true) {
      // 补录：按 utt_id 原位插入，后面的行下移（不参与普通定稿的严格递增规则）。
      u.backfill = true;
      this.repositionLate(u);
    }
    if (this.reviewing && !this.counted.has(u.id)) this.reviewNew += 1;
    this.counted.add(u.id);
    this.touchActivity(now);
    this.settle(now);
  }

  /** 新定稿快照与当前定稿是否完全一致——用于整段快照幂等。 */
  private sameFinalSnapshot(u: Utt, e: FinalEvent): boolean {
    const nextTrans = e.translated === null ? u.translated : e.translated;
    const nextSameLang = e.sameLang === undefined ? u.sameLang : e.sameLang === true;
    const nextEngine = e.engine === undefined ? u.engine : (e.engine ?? null);
    const nextOrigin = e.origin === undefined ? u.origin : e.origin;
    return (
      u.raw === e.raw &&
      u.translated === nextTrans &&
      u.sameLang === nextSameLang &&
      u.engine === nextEngine &&
      u.origin === nextOrigin &&
      u.translationPending === (e.translationPending === true) &&
      u.uncertain === (e.uncertain ?? false) &&
      u.speaker === e.speaker
    );
  }

  /** 译文晚到（定稿之后）。未知 id 忽略。 */
  translation(id: string, text: string, now: number): void {
    const u = this.utts.get(id);
    if (!u) return;
    u.translated = text;
    // patch 到达即不再待补：行切正文（逃生口定稿的收尾）。
    u.translationPending = false;
    if (u.stage === 'final') u.late = true;
    u.updatedAtMs = now;
    this.touchActivity(now);
    this.settle(now);
  }

  /** 说话人标签晚到（AC-03）：按 `utt_id` 原位插入，只改称呼与不确定标记，原文/译文/阶段不变。 */
  speaker(id: string, label: string, uncertain: boolean, now: number): void {
    const u = this.utts.get(id);
    if (!u) return;
    u.speaker = label;
    u.uncertain = uncertain;
    if (u.stage === 'final') u.late = true;
    u.updatedAtMs = now;
    this.touchActivity(now);
    this.settle(now);
  }

  /**
   * 回填通道的失败终态（`subtitle_patch.status="failed"`）：逃生口先行定稿的句子最终没有译文。
   * 清掉「待补」并落成「这句没翻成」，**不写正文**；未知 id 忽略。
   */
  translationFailed(id: string, now: number): void {
    const u = this.utts.get(id);
    if (!u) return;
    u.translated = null;
    u.translationPending = false;
    u.updatedAtMs = now;
    this.touchActivity(now);
    this.settle(now);
  }

  markUnspoken(id: string, unspoken = true): void {
    const u = this.utts.get(id);
    if (u) u.unspoken = unspoken;
  }

  /**
   * 取消“识别中”占位（后端 `subtitle_draft.stage="cancel"`：识别为空/失败，N-028）。
   * 发言链路：这句没送出去，我方不出现在字幕里 → 撤掉（既有行为）。
   * 旁听链路（WB-3）：不静默消失；留成一行已定稿的只读事实「没听清」，等下一句正常到达即恢复。
   */
  cancelDraft(id: string, chain: Chain, now: number): void {
    const u = this.utts.get(id);
    if (u && u.stage !== 'draft') return;
    if (!u) {
      // 流式草稿（draft_asr）下识别为空可能从没出过草稿行：旁听照样补一行事实（WB-3），发言不补。
      if (chain === 'speak') return;
      this.markUnrecognized(this.upsert(id, chain, '', now, false), now);
      this.settle(now);
      return;
    }
    if (chain === 'speak') {
      this.remove(id);
      return;
    }
    this.markUnrecognized(u, now);
    this.settle(now);
  }

  private markUnrecognized(u: Utt, now: number): void {
    u.unrecognized = true;
    u.stage = 'final';
    u.translated = null;
    u.sameLang = false;
    u.endedAtMs = now;
    u.finalAtMs = now;
    u.updatedAtMs = now;
    // 整句模式下这句从未上过屏；「没听清」同样是定稿事实，需要入队出现。
    this.ensureQueued(u);
    if (this.reviewing && !this.counted.has(u.id)) this.reviewNew += 1;
    this.counted.add(u.id);
  }

  private remove(id: string): void {
    this.utts.delete(id);
    this.order = this.order.filter((x) => x !== id);
    this.waiting = this.waiting.filter((x) => x !== id);
    this.screen = this.screen.filter((x) => x !== id);
    this.shownAt.delete(id);
    this.counted.delete(id);
  }

  /**
   * 撤行（发言句在确认窗被丢弃，`pipeline_stage{chain:speak,stage:confirm,outcome:cancelled}`，N-743）：
   * 这句从没送出，字幕里不该留着。任何阶段都撤；只认发言链路的行，旁听同 id 的行不动。记下 id，防止事件顺序反过来时 final 又把它放回来。
   */
  retract(id: string): void {
    this.retracted.add(id);
    const u = this.utts.get(id);
    if (!u || u.chain !== 'speak') return;
    this.utts.delete(id);
    this.order = this.order.filter((x) => x !== id);
    this.waiting = this.waiting.filter((x) => x !== id);
    this.screen = this.screen.filter((x) => x !== id);
    this.shownAt.delete(id);
    this.counted.delete(id);
  }

  /** 点了“重新识别”：识别等待重新计时（回到“识别中…”）。 */
  asrRestart(id: string, now: number): void {
    const u = this.utts.get(id);
    if (u && u.stage === 'draft') u.asrSinceMs = now;
  }

  /** 行内编辑译文（X-13）：保存成功后调用；写 `edited` 标记（译文末尾的铅笔）。 */
  edit(id: string, text: string, now = 0): void {
    const u = this.utts.get(id);
    if (u) {
      u.translated = text;
      u.edited = true;
      u.updatedAtMs = now;
    }
  }

  /** 正在编辑的那一行：编辑期间不让位、不淡出、不清屏，免得改到一半字幕没了。 */
  private editingId: string | null = null;
  /**
   * 划词浮条打开期间钉住的行（path-review-1201/10）：新草稿/定稿/自动跳不得淘汰被选行，
   * 否则选区随行移出 DOM 被清空、浮条跟着销毁。未划词时自然为空，滚动淘汰行为不变。
   */
  private held = new Set<string>();

  /** 钉住/释放划词所在行。返回是否真的变了（避免选区拖动时每帧触发重渲染）。 */
  holdRows(ids: Iterable<string>): boolean {
    const next = new Set(ids);
    const same =
      next.size === this.held.size && [...next].every((id) => this.held.has(id));
    if (same) return false;
    this.held = next;
    return true;
  }

  beginEdit(id: string, now: number): void {
    this.editingId = id;
    this.lastActivityMs = now;
  }
  endEdit(now: number): void {
    this.editingId = null;
    this.lastActivityMs = now;
  }
  editing(): string | null {
    return this.editingId;
  }

  /** 后端 `backlog_level` 事件。 */
  setBacklog(level: unknown, lagSubS: number): void {
    this.backlogLevel = parseBacklogLevel(level);
    this.backlogLagS = Number.isFinite(lagSubS) ? Math.max(0, lagSubS) : 0;
  }

  // ---------- 回看 ----------

  private hasOlder(): boolean {
    return this.historyIds().length > this.screen.filter((id) => this.utts.get(id)?.stage === 'final').length;
  }

  private enterReview(now: number): void {
    if (!this.reviewing && this.hasOlder()) {
      this.reviewing = true;
      this.reviewNew = 0;
    }
    this.lastTouchMs = now;
  }

  /** 鼠标进出字幕区。悬停且有更早内容时进入回看。 */
  pointer(inside: boolean, now: number): void {
    this.hovering = inside;
    if (inside) this.enterReview(now);
    else this.lastTouchMs = now;
  }

  wheel(now: number): void {
    this.enterReview(now);
  }

  backToLatest(): void {
    this.reviewing = false;
    this.hovering = false;
    this.reviewNew = 0;
  }

  // ---------- 积压/滞后 ----------

  private tsOf(u: Utt): number {
    return u.endedAtMs ?? u.updatedAtMs;
  }

  /** 本地字幕滞后（秒）：现在 − 最老一条待上屏句说完的时间。 */
  localLagS(now: number): number {
    const first = this.waiting[0] === undefined ? undefined : this.utts.get(this.waiting[0]);
    return first ? Math.max(0, (now - this.tsOf(first)) / 1000) : 0;
  }

  lag(now: number): LagHint {
    return lagHint(
      { localLagS: this.localLagS(now), backlogLagS: this.backlogLagS, level: this.backlogLevel },
      this.cfg.autoJumpS,
    );
  }

  /** “跳到最新”：清掉待上屏队列，只留最新一句；被略过的句子仍在历史里。划词钉住的行不随清屏消失。 */
  jumpToLatest(now: number): void {
    const last =
      this.waiting.length > 0
        ? this.waiting[this.waiting.length - 1]
        : this.screen[this.screen.length - 1];
    const heldOnScreen = this.screen.filter((id) => this.held.has(id));
    for (const id of this.waiting) {
      if (id !== last) {
        const u = this.utts.get(id);
        if (u) u.skipped = true;
      }
    }
    this.waiting = [];
    this.screen = [];
    this.shownAt.clear();
    for (const id of heldOnScreen) {
      this.screen.push(id);
      this.shownAt.set(id, now);
    }
    if (last !== undefined && !this.screen.includes(last)) {
      this.screen.push(last);
      this.shownAt.set(last, now);
      const u = this.utts.get(last);
      if (u && u.admittedAtMs === null) u.admittedAtMs = now;
    }
    this.backlogLagS = 0;
    this.backlogLevel = 'L0';
  }

  /** 周期调用：推进上屏队列、滞后超过 auto_jump_s 自动跳、回看超时退出。返回是否发生了自动跳。 */
  tick(now: number): { autoJumped: boolean } {
    this.settle(now);
    let autoJumped = false;
    if (this.waiting.length > 0 && this.lag(now).autoJump) {
      this.jumpToLatest(now);
      autoJumped = true;
    }
    if (this.reviewing && !this.hovering && now - this.lastTouchMs >= this.cfg.reviewExitS * 1000) {
      this.backToLatest();
    }
    return { autoJumped };
  }

  // ---------- 内部：排版与上屏 ----------

  private pageLinesCfg(): number {
    return Math.max(1, Math.min(this.cfg.pageLines, this.cfg.maxLines));
  }

  private touchActivity(now: number): void {
    this.lastActivityMs = now;
  }

  /** 这一句进入时的出字节奏（票 19）：创建时从配置取一次，不随全局切换改变。 */
  private rhythmFor(chain: Chain): DraftRhythm {
    return chain === 'speak' ? this.cfg.rhythmSpeak : this.cfg.rhythmListen;
  }

  /** 整句模式：把还没定稿的草稿从待上屏队列里撤下（内容仍在 `utts` 里等定稿）。 */
  private withholdDraft(u: Utt): void {
    this.waiting = this.waiting.filter((id) => id !== u.id);
  }

  /** 确保这一行在待上屏队列里（整句模式的定稿/「没听清」首次出现时）。已在屏上的行不动。 */
  private ensureQueued(u: Utt): void {
    if (!this.screen.includes(u.id) && !this.waiting.includes(u.id)) this.waiting.push(u.id);
  }

  private seqOf(id: string): number {
    const n = Number(id);
    return Number.isFinite(n) ? n : 0;
  }

  /**
   * 补录（后端 `late:true`）：按 `utt_id` 放到同一 chain 的正确位置。
   * `order` 决定历史/回看，`waiting` 决定上屏顺序，`screen` 是当前屏；后面的行自然下移。
   */
  private repositionLate(u: Utt): void {
    const seq = this.seqOf(u.id);
    const isLater = (id: string): boolean => {
      const o = this.utts.get(id);
      return o !== undefined && o.chain === u.chain && this.seqOf(o.id) > seq;
    };
    for (const list of [this.order, this.waiting, this.screen]) {
      const i = list.indexOf(u.id);
      if (i < 0) continue;
      list.splice(i, 1);
      const at = list.findIndex(isLater);
      if (at < 0) list.push(u.id);
      else list.splice(at, 0, u.id);
    }
  }

  /** 补录行首次上屏：按 `utt_id` 插入（普通定稿仍追加到末尾）。 */
  private insertScreenInOrder(u: Utt): void {
    const seq = this.seqOf(u.id);
    const at = this.screen.findIndex((id) => {
      const o = this.utts.get(id);
      return o !== undefined && o.chain === u.chain && this.seqOf(o.id) > seq;
    });
    if (at < 0) this.screen.push(u.id);
    else this.screen.splice(at, 0, u.id);
  }

  private upsert(id: string, chain: Chain, speaker: string, now: number, reserve: boolean): Utt {
    let u = this.utts.get(id);
    if (!u) {
      u = {
        id,
        chain,
        speaker,
        uncertain: false,
        raw: '',
        translated: null,
        stage: 'draft',
        edited: false,
        unspoken: false,
        late: false,
        translationPending: false,
        backfill: false,
        // 译文尚未到：先预留 1 行，之后按原文长度估算（见 slotLines）；译文到达时行高尽量不变
        reserved: reserve ? 1 : 0,
        endedAtMs: null,
        finalAtMs: null,
        updatedAtMs: now,
        skipped: false,
        asrSinceMs: now,
        unrecognized: false,
        sameLang: false,
        engine: null,
        origin: null,
        stableLen: null,
        admittedAtMs: null,
        rhythm: this.rhythmFor(chain),
      };
      this.utts.set(id, u);
      this.order.push(id);
      this.waiting.push(id);
      this.prune();
    }
    u.speaker = speaker;
    return u;
  }

  private prune(): void {
    const keep = this.cfg.reviewBuffer + 20;
    while (this.order.length > keep) {
      const id = this.order[0] as string;
      if (this.screen.includes(id) || this.waiting.includes(id) || this.held.has(id)) break;
      this.order.shift();
      this.utts.delete(id);
      this.counted.delete(id);
    }
  }

  private actualLines(u: Utt): number {
    if (!u.translated) return 0;
    return Math.min(this.pageLinesCfg(), wrapLines(u.translated, this.cfg.maxCpl).length);
  }

  /** 译文未到时按原文折行数估算要预留几行：至少 1，不超过 min(pageLines, maxLines)。 */
  private estimateLines(raw: string): number {
    return Math.max(1, Math.min(this.pageLinesCfg(), wrapLines(raw, this.cfg.maxCpl).length));
  }

  /** 译文区行数（行高依据）：预留（按原文估算）与实际取大且单调不减。 */
  slotLines(u: Utt): number {
    if (u.reserved > 0 && !u.translated) u.reserved = Math.max(u.reserved, this.estimateLines(u.raw));
    u.reserved = Math.max(u.reserved, this.actualLines(u));
    return Math.max(1, Math.min(u.reserved, this.cfg.maxLines));
  }

  private pagesOf(u: Utt): Page[] {
    return u.translated ? paginate(u.translated, this.cfg.maxCpl, this.pageLinesCfg()) : [];
  }

  // 字幕自己追上：落后 6 秒起压缩每页停留（内部读速策略，不产生任何提示；Q65 后 lag_hint_s 不再参与）。
  private lagging(now: number): boolean {
    return this.localLagS(now) > HOLD_CATCHUP_LAG_S;
  }

  /** 该句整体最短停留（所有页之和）；无译文时按原文。 */
  private holdOf(u: Utt, now: number): number {
    const lag = this.lagging(now);
    const pages = this.pagesOf(u);
    if (pages.length === 0) return holdMs(u.raw, this.cfg, lag);
    return pages.reduce((a, p) => a + holdMs(p.plain, this.cfg, lag), 0);
  }

  private shownSince(u: Utt): number {
    return Math.max(this.shownAt.get(u.id) ?? 0, u.finalAtMs ?? 0);
  }

  private canEvict(id: string, now: number): boolean {
    if (id === this.editingId || this.held.has(id)) return false;
    const u = this.utts.get(id);
    if (!u) return true;
    // 未定稿：除非已久无更新（取消/丢失），否则不让位
    if (u.stage === 'draft') return now - u.updatedAtMs >= this.cfg.maxHoldS * 1000;
    return now - this.shownSince(u) >= this.holdOf(u, now);
  }

  /**
   * 让位判定（字幕窗 §5.8 草稿位）：新草稿到达时**无条件**挤掉最旧定稿——
   * 草稿顶屏优先于旧句最短停留，否则屏满时草稿会一直排队（验收 40：≤1 秒可见）。
   * 其它情形（新句是定稿、屏上是草稿等）维持最短停留规则。
   */
  private canEvictFor(id: string, now: number, incomingDraft: boolean): boolean {
    if (incomingDraft && id !== this.editingId && !this.held.has(id)) {
      const u = this.utts.get(id);
      if (u?.stage === 'final') return true;
    }
    return this.canEvict(id, now);
  }

  private used(): number {
    return this.screen.reduce((a, id) => {
      const u = this.utts.get(id);
      return a + (u ? this.slotLines(u) : 0);
    }, 0);
  }

  /** 把待上屏句依次放上屏；旧句须满足最短停留才让位，否则新句继续排队。草稿例外见 `canEvictFor`。 */
  private settle(now: number): void {
    while (this.waiting.length > 0) {
      const id = this.waiting[0] as string;
      const u = this.utts.get(id);
      if (!u) {
        this.waiting.shift();
        continue;
      }
      const need = Math.min(this.slotLines(u), this.cfg.maxLines);
      const incomingDraft = u.stage === 'draft';
      while (this.screen.length > 0 && this.used() + need > this.cfg.maxLines) {
        if (incomingDraft) {
          // 草稿顶屏：跳过屏首受保护的草稿，淘汰**最旧的可让位定稿**（保持其余句序不变）。
          // 屏首是草稿就 `return` 会让其后的定稿永远不淘汰，新草稿一直排队（验收 P1-1 残留）。
          const idx = this.screen.findIndex((sid) => {
            const su = this.utts.get(sid);
            return su?.stage === 'final' && this.canEvictFor(sid, now, true);
          });
          if (idx < 0) return; // 屏上全是不可动的草稿：只能排队
          const victim = this.screen[idx] as string;
          this.screen.splice(idx, 1);
          this.shownAt.delete(victim);
        } else {
          const oldest = this.screen[0] as string;
          if (!this.canEvictFor(oldest, now, false)) return;
          this.screen.shift();
          this.shownAt.delete(oldest);
        }
      }
      this.waiting.shift();
      if (u.backfill) this.insertScreenInOrder(u);
      else this.screen.push(id);
      this.shownAt.set(id, now);
      // 首次上屏记时刻（新条目一次性淡入的起点；回看不重现）。
      if (u.admittedAtMs === null) u.admittedAtMs = now;
    }
  }

  // ---------- 视图 ----------

  private historyIds(): string[] {
    const ids = this.order.filter((id) => this.utts.get(id)?.stage === 'final');
    return ids.slice(-this.cfg.reviewBuffer);
  }

  private pageIndexAt(u: Utt, pages: Page[], now: number): number {
    if (pages.length <= 1 || u.stage === 'draft') return Math.max(0, pages.length - 1);
    const lag = this.lagging(now);
    let t = now - this.shownSince(u);
    for (let i = 0; i < pages.length; i++) {
      t -= holdMs((pages[i] as Page).plain, this.cfg, lag);
      if (t < 0) return i;
    }
    return pages.length - 1;
  }

  private rawPreview(raw: string, stage: 'draft' | 'final'): string {
    // 草稿是边说边出的原文，看最新的尾部；定稿看开头
    if (stage === 'draft') return wrapSubtitle(raw, Math.max(1, this.cfg.showRawLines), this.cfg.maxCpl).join('\n');
    const n = this.cfg.showRawLines;
    if (n <= 0) return '';
    const lines = wrapLines(raw, this.cfg.maxCpl);
    if (lines.length <= n) return lines.join('\n');
    const head = lines.slice(0, n);
    head[n - 1] = withTrailingMark(head[n - 1] as string, this.cfg.maxCpl * 2);
    return head.join('\n');
  }

  transState(u: Utt): TransState {
    // 仅含空白的译文视为“还没有译文”（否则会一直显示“···”）
    if (u.translated?.trim()) return 'text';
    if (u.stage === 'final') {
      // 旁听定稿但无译文：逃生口定稿（`translationPending`）= 译文待补，等 patch；
      // 否则 = 管道明确失败（重试耗尽）→「这句没翻成」。发言侧定稿无译文只可能是“不翻译”模式。
      if (u.chain !== 'listen') return 'pending';
      return u.translationPending ? 'pending' : 'failed';
    }
    return 'pending';
  }

  /** 仅旁听、仍是草稿且还没有任何原文的占位才有识别排队阶段。 */
  asrState(u: Utt, now: number): AsrState {
    if (u.chain !== 'listen' || u.stage !== 'draft' || u.raw.trim() !== '') return 'none';
    const el = now - u.asrSinceMs;
    return el >= ASR_FAIL_MS ? 'failed' : el >= ASR_SLOW_MS ? 'slow' : 'wait';
  }

  private rowOf(u: Utt, now: number, live: boolean, newest: boolean): RowView {
    const pages = this.pagesOf(u);
    const pageIndex = live ? this.pageIndexAt(u, pages, now) : 0;
    // 回看：完整译文，不分页
    const transText = live
      ? (pages[pageIndex]?.lines ?? []).join('\n')
      : u.translated
        ? wrapLines(u.translated, this.cfg.maxCpl).join('\n')
        : '';
    // K 歌只作用正在上屏的草稿位、且译文未分页（分页时整段按草稿色显示，不做高亮）；
    // 边界按完整译文（u.translated）计，组件用 fullTrans 切片，避免分页换行符错位。
    const karaokeStable =
      live && u.stage === 'draft' && pages.length <= 1 && u.stableLen !== null && u.translated
        ? Math.max(0, Math.min(u.stableLen, u.translated.length))
        : null;
    const fresh = live && u.admittedAtMs !== null && now - u.admittedAtMs <= NEW_ITEM_MS;
    return {
      id: u.id,
      chain: u.chain,
      speaker: u.speaker,
      uncertain: u.uncertain,
      editable: !u.unrecognized && !u.sameLang && u.chain === 'listen' && u.stage === 'final' && !!u.translated?.trim(),
      fullTrans: u.translated ?? '',
      stage: u.stage,
      transText,
      transState: this.transState(u),
      rawText: this.rawPreview(u.raw, u.stage),
      fullRaw: u.raw,
      slotLines: live ? this.slotLines(u) : Math.max(1, transText.split('\n').filter(Boolean).length),
      pageIndex,
      pageTotal: Math.max(1, pages.length),
      old: !newest,
      edited: u.edited,
      unspoken: u.unspoken,
      late: u.late,
      backfill: u.backfill,
      asr: u.unrecognized ? 'none' : this.asrState(u, now),
      unrecognized: u.unrecognized,
      sameLang: u.sameLang,
      engine: u.engine,
      karaokeStable,
      fresh,
    };
  }

  idle(now: number): IdleState {
    if (!this.cfg.autoFade || this.screen.length === 0 || this.editingId !== null) return 'live';
    // 划词浮条打开期间不清屏：行被清掉会连选区与浮条一起销毁。
    if (this.held.size > 0) return 'live';
    // 还在等译文的句子不清屏：等待没有超时，清掉会让用户以为这句丢了。
    const waiting = this.screen.some((id) => this.utts.get(id)?.stage === 'draft');
    if (waiting) return 'live';
    const el = now - this.lastActivityMs;
    if (el >= this.cfg.clearAfterS * 1000) return 'cleared';
    if (el >= this.cfg.fadeAfterS * 1000) return 'faded';
    return 'live';
  }

  view(now: number, known: ReadonlySet<string> = new Set()): ModelView {
    const idle = this.idle(now);
    let rows: RowView[];
    if (this.reviewing) {
      const ids = this.historyIds();
      rows = ids.map((id, i) => this.rowOf(this.utts.get(id) as Utt, now, false, i === ids.length - 1));
    } else if (idle === 'cleared') {
      rows = [];
    } else {
      rows = this.screen.map((id, i) =>
        this.rowOf(this.utts.get(id) as Utt, now, true, i === this.screen.length - 1),
      );
    }
    return {
      rows,
      speakerNums: lockSpeakerNumbers(
        speakerNumbers(
          [...this.utts.values()].map((u) => ({
            chain: u.chain,
            speaker: u.speaker,
            rawText: u.raw,
            stage: u.stage,
          })),
          known,
        ),
        this.speakerLocked,
        this.speakerNext,
      ),
      reviewing: this.reviewing,
      reviewNew: this.reviewNew,
      idle,
    };
  }
}
