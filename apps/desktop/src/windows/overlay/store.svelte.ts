// 字幕浮层 store：把纯逻辑模型（model.ts）包成 Svelte 5 响应式。事实来源在 Rust，前端只渲染。
// 事件接线见 feed.ts（subtitle_draft/subtitle_final/subtitle_patch/backlog_level/lang_hint）；
// 组件默认 feed 为空操作（测试直接调用本 store 的方法），生产入口 main.ts 注入 tauriSubtitleFeed。
import { SvelteSet } from 'svelte/reactivity';
import type { SubtitleEvent } from '$lib/a11y/announcer';
import { t } from '$lib/i18n';
import { LinkPhaseLine } from '$lib/link/phase-line.svelte';
import { speakerSpoken } from './speaker';
import { DEFAULT_OVERLAY_CFG, type OverlayCfg } from './config';
import {
  SubtitleModel,
  type Chain,
  type DraftEvent,
  type FinalEvent,
  type ModelView,
} from './model';
import type { NameSource } from '$lib/speakers/naming';
import { MineModel, type MineView } from './mine';

/** 云端降级提示的一条（按方向）。`detail` 只放代号（`reason=…` / `attempt=…`），不展示给用户。 */
export interface CloudDegradeItem {
  code: string;
  direction: Chain;
  detail: string | null;
  expanded: boolean;
}

export interface FeedHandlers {
  onDraft(e: DraftEvent): void;
  onFinal(e: FinalEvent): void;
  onTranslation(id: string, text: string): void;
  /** 说话人标签晚到（`subtitle_patch{field:"speaker"}`）：只更新称呼，文本/译文不变。 */
  onSpeaker?(id: string, label: string, uncertain: boolean): void;
  /** 回填通道的失败终态（逃生口句最终没有译文）：清待补、落「这句没翻成」，不写正文。 */
  onTranslationFailed?(id: string): void;
  onBacklog(level: string, lagSubS: number): void;
  onUnspoken(id: string): void;
  /** `subtitle_unread`：N / 最早未念句 / 暂停原因 / 本次播放成功句（后端唯一持有 N）。 */
  onUnread?(e: { count: number; firstUttId: number | null; pauseReasons: string[]; spokenUttId: number | null }): void;
  /** 取消“识别中”占位（`subtitle_draft.stage="cancel"`）；`chain` 决定旁听留「没听清」行还是发言撤行。 */
  onCancel?(id: string, chain: 'listen' | 'speak'): void;
  /** 朗读追赶倍速（`playback_backlog.rate`，1 = 原速）。 */
  onCatchup?(rate: number): void;
  /** 性能/资源提示（`perf_warning`，`hint` 为后端白话，可为空）。 */
  onPerfWarning?(kind: string, hint: string | null): void;
  /** 麦克风就绪（`mic_ready.ready`）：false = 准备中。 */
  onMicReady?(ready: boolean): void;
  /** 撤回窗口开始（`undo_window.remaining_ms`）。 */
  onUndoWindow?(remainingMs: number): void;
  /** 发言句在确认窗被丢弃：撤掉字幕里那一行（N-743）。 */
  onRetract?(id: string): void;
  /** 本次会议纪要条数（`minutes_count{session_id,count}`，H9/N-401）。 */
  onMinutesCount?(sessionId: number, count: number): void;
  /** 语种不符提示（后端 `lang_hint`，只提示不自动切换）。 */
  onLangHint?(expected: string, detected: string, swap?: boolean): void;
  /** 行内「听」合成/播放失败（`tts_listen_failed`）：就地一行白话，不改这一行文字。 */
  onListenFailed?(id: string): void;
  /** 发言单次路终局失败（`speak_failed`）：固定区停住，红点可重发。 */
  onSpeakFailed?(id: string, retryable: boolean): void;
  /** 一直说失败句（`speak_mic_state{state:"failed"}`）：带原文/译文建失败行（票 07）。 */
  onSpeakMicFailed?(id: string, raw: string, translated: string): void;
  /** 确认请求（`confirm_request`，票 06）：固定区显示「放弃 / 发送」（票 11：无倒计时）。 */
  onConfirmRequest?(e: {
    id: string;
    raw: string;
    translated: string;
    forced: boolean;
  }): void;
  /** 关闭态按发言热键的一次性三选一面板（`speak_off_prompt`，票 11）。 */
  onSpeakOffPrompt?(show: boolean): void;
  /** 确认结束（放弃/被顶替/已发送）：撤掉确认按钮。 */
  onConfirmEnd?(id: string, reason?: 'sent' | 'cancelled' | 'rerecord'): void;
  /** 按键被忽略（`hotkey_busy`）：固定区短暂提示。 */
  onBusy?(reason: string): void;
  /** 云端同传降级（`degraded`，票 06/79）：`code` 为 `E_LINK_*` 代号，`direction` 决定出口（旁听/发言）；`detail` 只含代号。 */
  onDegraded?(e: { code: string; from: string; to: string; detail: string | null; direction: Chain }): void;
  /** 云端腿相位（`link_state`，票 06/79）：`cloud+live` = 重试成功，对应方向的降级提示消失。 */
  onLinkState?(e: { scheme: string; phase: string; direction: Chain }): void;
}

export interface SubtitleFeed {
  /** 订阅字幕事件，返回取消订阅函数。 */
  subscribe(h: FeedHandlers): Promise<() => void>;
}

/** 性能提示在字幕窗停留多久（毫秒）。 */
export const PERF_TTL_MS = 12_000;
/** 固定区「上一句还在处理」类提示停留多久（毫秒）。 */
export const BUSY_TTL_MS = 2_500;
/** 固定区「上一句已丢弃」类提示停留多久（毫秒）。 */
export const NOTICE_TTL_MS = 2_500;
/** “准备中…”防抖（N-132）：`mic_ready{false}` 持续超过这么久才显示，避免每次 StartCapture 闪一下。 */
export const MIC_READY_DEBOUNCE_MS = 150;
/** 后端没给 `hint` 时的白话兜底（文案进 i18n；这里只放键，渲染时取）。 */
const PERF_TEXT: Record<string, string> = {
  default: t('overlay.perf.default'),
};

export const noopFeed: SubtitleFeed = { subscribe: async () => () => {} };

/**
 * P2-26：渲染快照是否等价（250ms tick 的跳过判据）。
 * 行对象字段全是原始值，键序由 `rowOf` 固定构造，逐行序列化比较即可；发言人编号表单独比 Map。
 */
function sameModelView(a: ModelView, b: ModelView): boolean {
  if (a.reviewing !== b.reviewing || a.reviewNew !== b.reviewNew || a.idle !== b.idle) return false;
  if (a.speakerNums.size !== b.speakerNums.size) return false;
  for (const [label, n] of a.speakerNums) {
    if (b.speakerNums.get(label) !== n) return false;
  }
  return JSON.stringify(a.rows) === JSON.stringify(b.rows);
}

export class OverlayStore {
  private model: SubtitleModel;
  /** 底部固定区：当前「我说的」这一句 + 已送出/失败标记（纯逻辑，见 mine.ts）。 */
  private mineModel = new MineModel();
  private rev = $state(0);
  private mineRev = $state(0);
  private nowMs = $state(0);
  private clock: () => number;
  private unsub: (() => void) | null = null;
  /** attach/detach 代数：异步订阅返回时据此判断是否已被取消。 */
  private gen = 0;
  /** “跳到最新”被自动触发的次数（供提示/测试）。 */
  autoJumps = $state(0);
  /** 点击“未朗读 ▶”时的补读回调（对接 T-0031 的 tts_replay）。 */
  onReplay: (id: string) => void = () => {};
  /** 读屏播报出口（OverlayWindow 挂载 LiveRegion 后注入，卸载时清空）。 */
  announce: ((ev: SubtitleEvent) => void) | null = null;
  private announceSeq = 0;
  /** 朗读追赶倍速（>1 才有值）；回到原速清空。 */
  catchupRate = $state<number | null>(null);
  /** 最近一条性能/资源提示（白话），用户点“知道了”或 12 秒后清掉。 */
  perf = $state<{ kind: string; text: string; at: number } | null>(null);
  /** 发言麦克风是否已出第一个采样块（N-038/S1）；默认 true（= 没收到信号时从按键起算，旧行为）。 */
  micReady = $state(true);
  /** `mic_ready{false}` 的防抖定时器（N-132）：false 持续不足 150ms 时不算“准备中”。 */
  private micReadyTimer: ReturnType<typeof setTimeout> | null = null;
  /** 撤回窗口：开始时刻（本页单调时钟）与总时长（毫秒）；窗口结束/撤回/发言状态离开 holding 后清掉。 */
  undoWindow = $state<{ at: number; ms: number } | null>(null);
  /** 纪要条数（`minutes_count`）；null = 本次会议还没有信号（纪要没开）。`seen` = 用户上次点开纪要时的条数。 */
  minutes = $state<{ session: number; count: number; seen: number } | null>(null);
  /** 手柄条纪要徽章：null = 不显示按钮；数字 = 自上次点开后的新增条数。 */
  minutesBadge = $derived(this.minutes ? Math.max(0, this.minutes.count - this.minutes.seen) : null);
  /** 后端 `lang_hint`：对方语种与所选不符的提示（用户点“忽略”后清掉；后端自带 30s 冷却）。 */
  langHint = $state<{ expected: string; detected: string; swap?: boolean } | null>(null);
  /** 行内「听」失败（后端 `tts_listen_failed`）：OverlayWindow 取走即清并给一行白话。 */
  listenFailedUtt = $state<string | null>(null);
  /** 未念快照（`subtitle_unread`；N 由后端唯一持有，前端不累计、不裁剪）。 */
  unread = $state<{
    count: number;
    firstUttId: number | null;
    pauseReasons: string[];
  }>({ count: 0, firstUttId: null, pauseReasons: [] });
  /** 待确认（票 06）：后端 `confirm_request` 的唯一当前句；null = 没有待确认。 */
  confirm = $state<{
    id: string;
    raw: string;
    translated: string;
    forced: boolean;
  } | null>(null);
  /** 关闭态一次性三选一面板（票 11）：`true` = 字幕窗固定区显示。 */
  offPrompt = $state(false);
  /** 固定区短暂提示（`hotkey_busy`）：`processing` = 上一句还在处理（票 06）。 */
  busy = $state<{ reason: string; at: number } | null>(null);
  /** 固定区短暂提示（「上一句已丢弃」）：新句顶掉待确认句时出现，不占消息行。 */
  notice = $state<{ text: string; at: number } | null>(null);
  /**
   * 云端同传降级提示（票 06，`degraded`/`link_state`）：**按方向分槽**，旁听/发言各最多一条。
   * 同一方向同一失败连续发生只刷新同一条（不堆叠）；`expanded` 是用户展开的原因/出路。
   */
  cloudDegrades = $state<Partial<Record<Chain, CloudDegradeItem>>>({});
  /** 渲染顺序固定：旁听在前、发言在后；两方向同时降级时并存、互不覆盖。 */
  readonly cloudDegradeList = $derived(
    (['listen', 'speak'] as const)
      .map((d) => this.cloudDegrades[d])
      .filter((x): x is CloudDegradeItem => x !== undefined),
  );
  /** 链路阶段只读行（票 76）：≥5 秒才显示，恢复即消失；与面板同一套纯判据。 */
  readonly phaseLine = new LinkPhaseLine();
  /**
   * 票 26：已确认的说话人名字（`spkN` → 名字/来源）。来自本次运行账本 + 当前会话 speakers；
   * 用于字幕行显示名字、并把它们作为「已知声纹」参与编号（第一句即编号）。
   */
  known = $state<Record<string, { name: string; source: NameSource }>>({});
  /** 每句定稿后提示外层刷新已确认名字（节流由外层做）。 */
  onNamesStale: (() => void) | null = null;

  view: ModelView = $derived.by(() => {
    void this.rev;
    void this.known;
    return this.model.view(this.nowMs, new SvelteSet(Object.keys(this.known)));
  });

  /** 固定区（字幕窗 §4）：同一时刻只显示「我说的」当前这一句。 */
  mine: MineView = $derived.by(() => {
    void this.mineRev;
    return this.mineModel.view();
  });

  constructor(opts: { clock?: () => number; cfg?: OverlayCfg } = {}) {
    this.clock = opts.clock ?? (() => performance.now());
    this.model = new SubtitleModel(opts.cfg ?? DEFAULT_OVERLAY_CFG);
    this.nowMs = this.clock();
  }

  private bump(): void {
    this.nowMs = this.clock();
    this.rev += 1;
  }

  setCfg(cfg: OverlayCfg): void {
    this.model.setCfg(cfg);
    this.bump();
  }

  /** 替换已确认名字（票 26）。键必须是稳定 `spkN`；空名字/未知标签由调用方过滤。 */
  setKnown(names: ReadonlyMap<string, { name: string; source: NameSource }>): void {
    this.known = Object.fromEntries(names);
  }

  /** 某行的已确认名字；没有 = null（界面按默认称呼）。 */
  knownName(label: string): { name: string; source: NameSource } | null {
    return this.known[label] ?? null;
  }

  async attach(feed: SubtitleFeed): Promise<void> {
    this.detach();
    const gen = this.gen;
    const unsub = await feed.subscribe({
      onDraft: (e) => this.draft(e),
      onFinal: (e) => this.final(e),
      onTranslation: (id, t) => this.translation(id, t),
      onSpeaker: (id, label, uncertain) => this.speaker(id, label, uncertain),
      onTranslationFailed: (id) => this.translationFailed(id),
      onBacklog: (l, s) => this.backlog(l, s),
      onUnspoken: (id) => this.unspoken(id),
      onUnread: (e) => this.setUnread(e),
      onCancel: (id, chain) => this.cancelDraft(id, chain),
      onCatchup: (rate) => this.setCatchup(rate),
      onPerfWarning: (kind, hint) => this.setPerf(kind, hint),
      onMicReady: (ready) => {
        // 票 76：阶段行自己等 5 秒，不依赖这里的 150ms 防抖；先吃原始事实。
        this.phaseLine.onMicReady(ready);
        // N-132：ready:false 随每次 StartCapture 发出、紧随其后就是 true（同一帧），
        // 直接照做会让“准备中…”闪一下（直通常开麦/模式 B 会话开始）。只在 false 持续 150ms 后才显示。
        if (this.micReadyTimer !== null) {
          clearTimeout(this.micReadyTimer);
          this.micReadyTimer = null;
        }
        if (ready) {
          this.micReady = true;
          return;
        }
        if (!this.micReady) return;
        this.micReadyTimer = setTimeout(() => {
          this.micReadyTimer = null;
          this.micReady = false;
        }, MIC_READY_DEBOUNCE_MS);
      },
      onRetract: (id) => this.retract(id),
      onMinutesCount: (session, count) => {
        // 换了会议：基线清零（新会议从 count=0 起算）
        const seen = this.minutes && this.minutes.session === session ? Math.min(this.minutes.seen, count) : 0;
        this.minutes = { session, count, seen };
      },
      onUndoWindow: (ms) => {
        this.undoWindow = { at: this.clock(), ms };
      },
      onLangHint: (expected, detected, swap) => {
        this.langHint = { expected, detected, swap: swap === true };
      },
      onListenFailed: (id) => {
        this.listenFailedUtt = id;
      },
      onSpeakFailed: (id, retryable) => this.speakFailed(id, retryable),
      onSpeakMicFailed: (id, raw, translated) => this.speakMicFailed(id, raw, translated),
      onConfirmRequest: (e) => this.confirmRequest(e),
      onSpeakOffPrompt: (show) => this.speakOffPrompt(show),
      onConfirmEnd: (id, reason) => this.confirmEnd(id, reason),
      onBusy: (reason) => this.setBusy(reason),
      onDegraded: (e) => this.setCloudDegraded(e.code, e.direction, e.detail),
      onLinkState: (e) => {
        this.phaseLine.onLinkState(e.direction, e.phase);
        this.cloudLinkState(e.scheme, e.phase, e.direction);
      },
    });
    // 订阅完成前已被 detach（或再次 attach）：立即取消，避免事件监听泄漏
    if (gen !== this.gen) {
      unsub();
      return;
    }
    this.unsub = unsub;
  }

  detach(): void {
    this.gen += 1;
    this.unsub?.();
    this.unsub = null;
    this.phaseLine.dispose();
    if (this.micReadyTimer !== null) {
      clearTimeout(this.micReadyTimer);
      this.micReadyTimer = null;
    }
  }

  draft(e: DraftEvent): void {
    // 确认窗里被新句顶替：旧句按放弃处理，固定区只留最新一句，给一句短提示（票 06）。
    if (e.chain === 'speak' && this.confirm !== null && this.confirm.id !== e.id) {
      this.confirm = null;
      this.setNotice(t('overlay.mine.superseded'));
    }
    this.model.draft(e, this.clock());
    this.mineModel.draft(e);
    this.mineRev += 1;
    this.bump();
  }
  final(e: FinalEvent): void {
    this.model.final(e, this.clock());
    this.mineModel.final(e);
    if (e.chain === 'listen') this.onNamesStale?.();
    // 定稿说明这一句已经离开确认窗（发送成功或失败）；倒计时与按钮不能留在新状态上。
    if (this.confirm !== null && this.confirm.id === e.id) this.confirm = null;
    this.mineRev += 1;
    this.bump();
    // 读屏：只播旁听句（自己说的话不用念给自己听）；是否开启、节流、去重都在 LiveRegion/announcer 里
    if (this.announce && e.chain === 'listen') {
      const n = Number(e.id);
      this.announce({
        uttId: Number.isFinite(n) ? n : ++this.announceSeq * -1,
        stage: 'final',
        speaker: speakerSpoken(e.speaker, e.uncertain ?? false),
        translated: e.translated ?? undefined,
        raw: e.raw,
      });
    }
  }
  translation(id: string, text: string): void {
    this.model.translation(id, text, this.clock());
    this.bump();
  }
  speaker(id: string, label: string, uncertain: boolean): void {
    this.model.speaker(id, label, uncertain, this.clock());
    this.bump();
  }
  translationFailed(id: string): void {
    this.model.translationFailed(id, this.clock());
    this.bump();
  }
  backlog(level: string, lagSubS: number): void {
    this.model.setBacklog(level, lagSubS);
    this.bump();
  }
  unspoken(id: string): void {
    this.model.markUnspoken(id);
    this.bump();
  }
  /**
   * `subtitle_unread`：字幕窗与面板读同一个 N（前端不累计）。
   * 只有本次播放成功（`spokenUttId`）才清该行「未念 ▶」；回放/入队不清。
   */
  setUnread(e: {
    count: number;
    firstUttId: number | null;
    pauseReasons: string[];
    spokenUttId: number | null;
  }): void {
    this.unread = {
      count: e.count,
      firstUttId: e.firstUttId,
      pauseReasons: e.pauseReasons,
    };
    if (e.spokenUttId !== null) this.model.markUnspoken(String(e.spokenUttId), false);
    this.bump();
  }
  /** 补读成功（或该句已不再需要提示）：撤掉“未朗读 ▶”。 */
  spoken(id: string): void {
    this.model.markUnspoken(id, false);
    this.bump();
  }
  /** 行内「听」失败已由窗口取走并提示：清掉待提示标记。 */
  clearListenFailed(): void {
    this.listenFailedUtt = null;
  }
  /** 点了“重新识别”：占位回到“识别中…”重新计时。 */
  asrRestart(id: string): void {
    this.model.asrRestart(id, this.clock());
    this.bump();
  }
  retract(id: string): void {
    this.model.retract(id);
    this.mineModel.retract(id);
    this.mineRev += 1;
    this.bump();
  }
  cancelDraft(id: string, chain: 'listen' | 'speak' = 'listen'): void {
    this.model.cancelDraft(id, chain, this.clock());
    if (chain === 'speak') {
      this.mineModel.unrecognized(id);
      this.mineRev += 1;
    }
    this.bump();
  }
  /** `speak_failed`：当前句停住（红点可重发）；后台句直接降入滚动区。 */
  speakFailed(id: string, retryable = true): void {
    if (this.confirm !== null && this.confirm.id === id) this.confirm = null;
    this.mineModel.failed(id, retryable);
    this.mineRev += 1;
    this.bump();
  }
  /** 一直说失败句（票 07）：带原文/译文建失败行，红点可重发。 */
  speakMicFailed(id: string, raw: string, translated: string): void {
    this.mineModel.failed(id, true, raw, translated);
    this.mineRev += 1;
    this.bump();
  }
  /** 待确认（票 06）：固定区显示这一句 + 倒计时；强制确认不倒计时。 */
  confirmRequest(e: {
    id: string;
    raw: string;
    translated: string;
    forced: boolean;
  }): void {
    this.mineModel.confirm(e.id, e.raw, e.translated);
    this.confirm = { ...e };
    this.busy = null;
    this.notice = null;
    this.mineRev += 1;
    this.bump();
  }
  /** 关闭态一次性三选一面板（票 11）：显示/收起。 */
  speakOffPrompt(show: boolean): void {
    this.offPrompt = show;
    this.bump();
  }
  /** 确认结束（发送/放弃/被顶替）：撤掉确认按钮。 */
  confirmEnd(id: string, reason?: 'sent' | 'cancelled' | 'rerecord'): void {
    if (this.confirm !== null && this.confirm.id !== id) return;
    this.confirm = null;
    if (reason === 'rerecord') this.setNotice(t('overlay.mine.superseded'));
    this.bump();
  }
  /** 按键被忽略：固定区短暂提示「上一句还在处理」。 */
  setBusy(reason: string): void {
    this.busy = { reason, at: this.clock() };
    this.bump();
  }
  /** 固定区短提示（「上一句已丢弃」）。 */
  setNotice(text: string): void {
    this.notice = { text, at: this.clock() };
    this.bump();
  }
  /**
   * 云端同传降级（票 06）：只刷新**该方向**那一条。同一 `code` 再次到来保留展开状态，
   * 换一个失败原因则替换该方向的这一条；另一方向的状态不受影响。
   */
  setCloudDegraded(code: string, direction: Chain = 'listen', detail: string | null = null): void {
    const prev = this.cloudDegrades[direction];
    const same = prev?.code === code;
    this.cloudDegrades = {
      ...this.cloudDegrades,
      [direction]: { code, direction, detail, expanded: same ? prev.expanded : false },
    };
    this.bump();
  }
  /** 云端腿恢复 `live`（重试成功）或本场结束（`stopped`）才收起提示；回本地不算恢复。只收对应方向。 */
  cloudLinkState(scheme: string, phase: string, direction: Chain = 'listen'): void {
    if (this.cloudDegrades[direction] === undefined) return;
    if ((scheme === 'cloud' && phase === 'live') || phase === 'stopped') {
      const next = { ...this.cloudDegrades };
      delete next[direction];
      this.cloudDegrades = next;
      this.bump();
    }
  }
  /** 点开/收起该方向的降级提示原因与出路。 */
  toggleCloudDegrade(direction: Chain): void {
    const cur = this.cloudDegrades[direction];
    if (cur === undefined) return;
    this.cloudDegrades = {
      ...this.cloudDegrades,
      [direction]: { ...cur, expanded: !cur.expanded },
    };
    this.bump();
  }
  /** 点红点重发：失败句回到固定区（发送状态由相位渲染）。 */
  mineRetrying(id: string): void {
    this.mineModel.retrying(id);
    this.mineRev += 1;
    this.bump();
  }
  /** 放弃这一句：固定区/滚动区都不再留（后端失败已回 Idle，前端撤行即可）。 */
  mineAbandon(id: string): void {
    this.mineModel.abandon(id);
    this.model.retract(id);
    this.mineRev += 1;
    this.bump();
  }
  /** 这一句已送出（「我」旁的小对勾）。 */
  mineSent(id: string): boolean {
    return this.mineModel.isSent(id);
  }
  /** 追赶倍速：≤1.05 视为原速（不提示），避免 1.0x 上下抖动时闪提示。 */
  setCatchup(rate: number): void {
    this.catchupRate = Number.isFinite(rate) && rate > 1.05 ? Math.round(rate * 10) / 10 : null;
  }
  setPerf(kind: string, hint: string | null): void {
    const text = hint && hint.trim() !== '' ? hint.trim() : (PERF_TEXT[kind] ?? PERF_TEXT.default ?? '');
    this.perf = { kind, text, at: this.clock() };
  }
  dismissPerf(): void {
    this.perf = null;
  }
  /** 点了纪要徽章：把当前条数记为“已看过”。 */
  markMinutesSeen(): void {
    if (this.minutes) this.minutes = { ...this.minutes, seen: this.minutes.count };
  }
  clearMinutes(): void {
    this.minutes = null;
  }
  clearUndoWindow(): void {
    this.undoWindow = null;
  }
  /** 行内编辑：开始/结束（编辑期间该行不让位、不淡出）。 */
  beginEdit(id: string): void {
    this.model.beginEdit(id, this.clock());
    this.bump();
  }
  endEdit(): void {
    this.model.endEdit(this.clock());
    this.bump();
  }
  /** 编辑保存成功后在本地同步显示（后端已落库）。 */
  applyEdit(id: string, text: string): void {
    this.model.edit(id, text, this.clock());
    this.bump();
  }

  /** 周期调用（组件 250ms 一次）：推进排队、滞后检测、回看超时。 */
  tick(): void {
    const now = this.clock();
    if (this.perf && now - this.perf.at >= PERF_TTL_MS) this.perf = null;
    if (this.busy && now - this.busy.at >= BUSY_TTL_MS) this.busy = null;
    if (this.notice && now - this.notice.at >= NOTICE_TTL_MS) this.notice = null;
    if (this.undoWindow && now - this.undoWindow.at >= this.undoWindow.ms + 500) this.undoWindow = null;
    // P2-26：先留当前渲染快照（derived 缓存，不重算），模型推进后再比一次——
    // 没有可见变化（时间边界未跨过、队列无推进）就不动 `rev/nowMs`，避免每 250ms 让全部行重渲染。
    const prev = this.view;
    const r = this.model.tick(now);
    if (r.autoJumped) this.autoJumps += 1;
    const next = this.model.view(now, new SvelteSet(Object.keys(this.known)));
    if (sameModelView(prev, next)) return;
    this.nowMs = now;
    this.rev += 1;
  }

  pointer(inside: boolean): void {
    this.model.pointer(inside, this.clock());
    this.bump();
  }
  /** 划词浮条打开期间钉住被选行（path-review-1201/10）；空集合 = 释放，恢复普通滚动淘汰。 */
  holdRows(ids: Iterable<string>): void {
    if (this.model.holdRows(ids)) this.bump();
  }
  wheel(): void {
    this.model.wheel(this.clock());
    this.bump();
  }
  backToLatest(): void {
    this.model.backToLatest();
    this.bump();
  }
  jumpToLatest(): void {
    this.model.jumpToLatest(this.clock());
    this.bump();
  }
  replay(id: string): void {
    this.onReplay(id);
  }
  dismissLangHint(): void {
    this.langHint = null;
  }
}

export const overlayStore = new OverlayStore();
