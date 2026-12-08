// 字幕事件接线：把后端 `subtitle_draft/subtitle_final/subtitle_patch/backlog_level/lang_hint`（spec/ipc.md「旁听字幕事件」）
// 映射成 SubtitleModel 的输入。事实来源在 Rust，这里只做字段映射与过期丢弃：
// - 按 chain 维护 gen，丢弃 gen 更小的事件（spec 通用规则；启动时用快照里的 gen 作基线）；
// - 句尾时刻：后端给的是 `ended_ago_ms`（相对“发出事件时已过去多久”），在这里减去 performance.now 还原成本页单调时钟，
//   与 SubtitleModel 的 `now`（performance.now）同源——不用后端墙钟，避免两个时钟域相减。
import {
  commands,
  events,
  type BacklogLevelEvent,
  type ConfirmRequestEvent,
  type DegradedEvent,
  type HotkeyBusyEvent,
  type LangHintEvt,
  type LinkStateEvent,
  type MicReadyEvent,
  type MinutesCountEvent,
  type PerfWarningEvent,
  type PipelineStageEvent,
  type PlaybackBacklogEvent,
  type SpeakFailedEvent,
  type SpeakMicStateEvent,
  type SpeakOffPromptEvent,
  type SubtitleDraftEvent,
  type SubtitleFinalEvent,
  type SubtitlePatchEvent,
  type SubtitleUnreadEvent,
  type TtsSkippedEvent,
  type TtsListenFailedEvent,
  type UndoWindowEvent,
} from '$lib/bindings';
import { subscribeAll } from '$lib/quick/subscribe';
import type { Chain } from './model';
import type { FeedHandlers, SubtitleFeed } from './store.svelte';

type Listen<T> = (cb: (e: { payload: T }) => void) => Promise<() => void>;

/** 事件来源（生产用 bindings 的 `events.*.listen`，测试注入假的）。 */
export interface FeedSource {
  subtitleDraft: Listen<SubtitleDraftEvent>;
  subtitleFinal: Listen<SubtitleFinalEvent>;
  subtitlePatch: Listen<SubtitlePatchEvent>;
  backlogLevel: Listen<BacklogLevelEvent>;
  langHint: Listen<LangHintEvt>;
  /** 以下为可选（U5 新增的后端信号，N-028）：测试的替身可以不给。 */
  ttsSkipped?: Listen<TtsSkippedEvent>;
  /** 行内「听」合成/播放失败（`subtitle_listen`）。 */
  ttsListenFailed?: Listen<TtsListenFailedEvent>;
  /** 未念 N / 最早未念句 / 暂停原因（后端唯一持有 N）。 */
  subtitleUnread?: Listen<SubtitleUnreadEvent>;
  playbackBacklog?: Listen<PlaybackBacklogEvent>;
  perfWarning?: Listen<PerfWarningEvent>;
  undoWindow?: Listen<UndoWindowEvent>;
  /** 发言麦克风就绪（N-038/S1）：false=刚开始采集、准备中；true=第一个采样块已到。 */
  micReady?: Listen<MicReadyEvent>;
  /** 发言链路阶段事件（确认窗丢弃 `speak/confirm/cancelled` 用到，N-743）。 */
  pipelineStage?: Listen<PipelineStageEvent>;
  /** 发言单次路终局失败（`speak_failed`）：固定区停住，红点可重发。 */
  speakFailed?: Listen<SpeakFailedEvent>;
  /** 一直说路的运行事实（`speak_mic_state`）：`failed` 带失败句原文/译文，红点可重发（票 07）。 */
  speakMicState?: Listen<SpeakMicStateEvent>;
  /** 确认请求（`confirm_request`，票 06）：固定区显示「放弃 / 发送」+ 倒计时。 */
  confirmRequest?: Listen<ConfirmRequestEvent>;
  /** 关闭态按发言热键的一次性三选一面板（`speak_off_prompt`，票 11）。 */
  speakOffPrompt?: Listen<SpeakOffPromptEvent>;
  /** 发言键在忽略状态下被按下（`hotkey_busy`，票 06）：固定区就地提示「上一句还在处理」。 */
  hotkeyBusy?: Listen<HotkeyBusyEvent>;
  /** 本次会议纪要条数（H9/N-401）：手柄条纪要徽章 `+N` 的数据源。 */
  minutesCount?: Listen<MinutesCountEvent>;
  /** 方案级链路状态（ADR-0020，票 06 降级提示用）：云端腿降级/恢复的真实相位。 */
  linkState?: Listen<LinkStateEvent>;
  /** 降级事实（ADR-0020，票 06 降级提示用）：`E_LINK_*` 代号，不带文本。 */
  degraded?: Listen<DegradedEvent>;
}

const asChain = (c: string): Chain => (c === 'speak' ? 'speak' : 'listen');

/**
 * 双同传契约（spec/ipc/19-link-schemes.md）在字幕事件 data 上新增的可选字段。
 * `bindings.ts` 由 tauri-specta 生成、本票不手改；生产端（票 02/04）接线前这些字段缺省，
 * 这里按可选透传，缺省即旧链路行为。
 */
type SnapshotExtras = {
  origin?: number;
  stable_len?: number;
  scheme?: 'local' | 'cloud';
  interrupted?: boolean;
  /** 落盘补识别后回填的定稿：原位插入并标「补录」（后端 `late:true`）。 */
  late?: boolean;
};

const snapshotExtras = (d: unknown): SnapshotExtras => d as SnapshotExtras;
export interface FeedOptions {
  /** 单调时钟（毫秒），默认 performance.now。 */
  now?: () => number;
  /** 快照里 listen 链路当前 gen（基线）；失败/缺省按 0。 */
  baseGen?: () => Promise<number>;
  /** 快照里 speak 链路当前 gen（基线，票 79 起按链分别判断）；失败/缺省按 0。 */
  baseGenSpeak?: () => Promise<number>;
}

export function createSubtitleFeed(src: FeedSource, opts: FeedOptions = {}): SubtitleFeed {
  const now = opts.now ?? (() => performance.now());
  return {
    async subscribe(h: FeedHandlers): Promise<() => void> {
      // 按链分别维护 gen（票 79）：发言链的降级/字幕事件不再被旁听链的代际误丢。
      const gens: Record<Chain, number> = { listen: 0, speak: 0 };
      const fresh = (e: { gen: number; chain?: string }, chain?: Chain): boolean => {
        const c = chain ?? asChain(e.chain ?? 'listen');
        if (e.gen < gens[c]) return false;
        gens[c] = e.gen;
        return true;
      };
      // subscribeAll：其中一个订阅失败时，已成功的会被取消再抛出（Promise.all 会把它们留成泄漏的监听）
      const unsubAll = await subscribeAll([
        () => src.subtitleDraft(({ payload: e }) => {
          if (!fresh(e)) return;
          const d = e.data;
          const ext = snapshotExtras(d);
          // 取消“识别中”占位（识别为空/失败）：撤掉那一行未定稿的占位，不等超时（N-028）
          if (d.stage === 'cancel') {
            h.onCancel?.(String(d.utt_id), asChain(d.chain));
            return;
          }
          h.onDraft({
            id: String(d.utt_id),
            chain: asChain(d.chain),
            speaker: d.speaker,
            uncertain: d.speaker_uncertain,
            raw: d.raw ?? undefined,
            translated: d.translated ?? undefined,
            append: d.append,
            origin: ext.origin,
            stableLen: ext.stable_len,
          });
        }),
        () => src.subtitleFinal(({ payload: e }) => {
          if (!fresh(e)) return;
          const d = e.data;
          const ext = snapshotExtras(d);
          h.onFinal({
            id: String(d.utt_id),
            chain: asChain(d.chain),
            speaker: d.speaker,
            uncertain: d.speaker_uncertain,
            raw: d.raw,
            translated: d.translated,
            sameLang: d.same_lang,
            engine: d.engine ?? null,
            endedAtMs: now() - d.ended_ago_ms,
            origin: ext.origin,
            // spec/ipc/19：方案与「被打断收尾」是逐句字段，原样透传（缺省 = 本地旧行为）。
            scheme: ext.scheme,
            interrupted: ext.interrupted,
            late: ext.late,
            // 01c:21 逃生口：无译文但还在路上（等 patch），不是失败。
            // 与线上口径一致：只有逃生口为 true；非逃逸路径不带这个键（缺省 = 明确失败）。
            ...(d.translation_pending === true ? { translationPending: true } : {}),
          });
        }),
        () => src.subtitlePatch(({ payload: e }) => {
          if (!fresh(e)) return;
          // 补译回填：译文晚到（SubtitleModel.translation）。补识别（field=raw）暂无对应的模型输入，忽略。
          // 说话人晚到（AC-03）：只单独更新称呼与不确定标记，原文/译文不动。
          if (e.data.field === 'speaker') {
            h.onSpeaker?.(String(e.data.utt_id), e.data.text, e.data.speaker_uncertain === true);
            return;
          }
          // status=failed = 逃生口句最终没有译文（回填通道的失败终态）：走失败收尾，不写正文。
          if (e.data.field === 'translated') {
            if (e.data.status === 'failed') h.onTranslationFailed?.(String(e.data.utt_id));
            else h.onTranslation(String(e.data.utt_id), e.data.text);
          }
        }),
        () => src.backlogLevel(({ payload: e }) => {
          if (!fresh(e)) return;
          // f32 在 bindings 里是 number | null（NaN/Inf 序列化为 null）：按 0 处理。
          h.onBacklog(e.data.level, e.data.lag_sub_s ?? 0);
        }),
        () => src.langHint(({ payload: e }) => {
          if (!fresh(e)) return;
          h.onLangHint?.(e.data.expected, e.data.detected, e.data.swap);
        }),
        // 旁听朗读被略过（字幕还在）：该行显示灰色“未朗读 ▶”，点了走 tts_replay（W-05）
        ...(src.ttsSkipped
          ? [() => src.ttsSkipped!(({ payload: e }) => {
              if (!fresh(e)) return;
              h.onUnspoken(String(e.data.utt_id));
            })]
          : []),
        // 行内「听」失败（发言链路事件，gen 属于 speak 链：不参与旁听 gen 判断）
        ...(src.ttsListenFailed
          ? [() => src.ttsListenFailed!(({ payload: e }) => {
              h.onListenFailed?.(String(e.data.utt_id));
            })]
          : []),
        // 未念 N / 暂停原因（字幕窗与面板同源）；只有 `spoken_utt_id` 才清行内「未念 ▶」。
        ...(src.subtitleUnread
          ? [() => src.subtitleUnread!(({ payload: e }) => {
              if (!fresh(e)) return;
              h.onUnread?.({
                count: e.data.count,
                firstUttId: e.data.first_utt_id ?? null,
                pauseReasons: e.data.pause_reasons,
                spokenUttId: e.data.spoken_utt_id ?? null,
              });
            })]
          : []),
        // 朗读追赶倍速：>1 时提示“朗读正在加速追赶”，回到 1 撤掉
        ...(src.playbackBacklog
          ? [() => src.playbackBacklog!(({ payload: e }) => {
              if (!fresh(e)) return;
              h.onCatchup?.(e.data.rate ?? 1);
            })]
          : []),
        // 性能/资源提示（全局事件，gen 恒 0：不参与按 chain 的过期判断）
        ...(src.perfWarning
          ? [() => src.perfWarning!(({ payload: e }) => {
              h.onPerfWarning?.(e.data.kind, e.data.hint);
            })]
          : []),
        // 麦克风“准备中”→就绪（发言链路事件，同样不用旁听的 gen 判断）：就绪前录音计时不走
        ...(src.micReady
          ? [() => src.micReady!(({ payload: e }) => {
              h.onMicReady?.(e.data.ready);
            })]
          : []),
        // 纪要条数（global 链，gen 恒 0，不参与按 chain 的过期判断）
        ...(src.minutesCount
          ? [() => src.minutesCount!(({ payload: e }) => {
              h.onMinutesCount?.(e.data.session_id, e.data.count);
            })]
          : []),
        // 发言链路阶段事件：确认窗丢弃（outcome=cancelled、stage=confirm）→ 字幕行撤掉（N-743）。
        // LA-2（票 48）：录音无时长上限，不再有 record/max_record 终态。
        ...(src.pipelineStage
          ? [() => src.pipelineStage!(({ payload: e }) => {
              const d = e.data;
              if (d.chain !== 'speak' || d.stage !== 'confirm') return;
              // cancelled = 放弃/超时；rerecord = 被新句顶掉。
              if (d.outcome === 'cancelled' || d.outcome === 'rerecord') {
                h.onRetract?.(String(d.utt_id));
                h.onConfirmEnd?.(String(d.utt_id), d.outcome);
              }
            })]
          : []),
        // 撤回窗口（发言链路事件，gen 属于 speak 链：同样不用旁听的 gen 判断）
        ...(src.undoWindow
          ? [() => src.undoWindow!(({ payload: e }) => {
              h.onUndoWindow?.(e.data.remaining_ms);
            })]
          : []),
        // 发言终局失败（`speak_failed`，chain="speak"）：固定区红点 + 整句重发。
        ...(src.speakFailed
          ? [() => src.speakFailed!(({ payload: e }) => {
              h.onSpeakFailed?.(String(e.data.utt_id), e.data.retryable);
            })]
          : []),
        // 一直说失败句（`speak_mic_state{state:"failed"}`）：带原文/译文建失败行，红点可重发（票 07）。
        ...(src.speakMicState
          ? [() => src.speakMicState!(({ payload: e }) => {
              const d = e.data;
              if (d.state !== 'failed' || d.utt_id === null || d.utt_id === undefined) return;
              h.onSpeakMicFailed?.(String(d.utt_id), d.raw ?? '', d.translated ?? '');
            })]
          : []),
        // 确认请求（票 06）：固定区「放弃 / 发送」；票 11 起无倒计时（句子保留到发送/放弃/说下一句）。
        ...(src.confirmRequest
          ? [() => src.confirmRequest!(({ payload: e }) => {
              const d = e.data;
              h.onConfirmRequest?.({
                id: String(d.utt_id),
                raw: d.raw,
                translated: d.translated,
                forced: d.forced !== null,
              });
            })]
          : []),
        ...(src.speakOffPrompt
          ? [() => src.speakOffPrompt!(({ payload: e }) => {
              h.onSpeakOffPrompt?.(e.data.show);
            })]
          : []),
        // 处理中/待确认时按键被忽略（票 06）：固定区就地提示。
        ...(src.hotkeyBusy
          ? [() => src.hotkeyBusy!(({ payload: e }) => {
              h.onBusy?.(e.data.reason);
            })]
          : []),
        // 云端同传降级（票 06）：`degraded` 是句边界降级事实，`link_state` 给真实相位。
        // 票 79：旁听与发言两条云腿都要上屏——按事件自带的 `direction` 放行，出口按方向选。
        ...(src.degraded
          ? [() => src.degraded!(({ payload: e }) => {
              const direction = asChain(e.data.direction);
              if (!fresh(e, direction)) return;
              h.onDegraded?.({
                code: e.data.code,
                from: e.data.from,
                to: e.data.to,
                detail: e.data.detail ?? null,
                direction,
              });
            })]
          : []),
        ...(src.linkState
          ? [() => src.linkState!(({ payload: e }) => {
              const direction = asChain(e.data.direction);
              if (!fresh(e, direction)) return;
              h.onLinkState?.({ scheme: e.data.scheme, phase: e.data.phase, direction });
            })]
          : []),
      ]);
      try {
        gens.listen = Math.max(gens.listen, (await opts.baseGen?.()) ?? 0);
        gens.speak = Math.max(gens.speak, (await opts.baseGenSpeak?.()) ?? 0);
      } catch {
        // 取不到快照：基线保持 0，只靠事件里的 gen 单调推进
      }
      return unsubAll;
    },
  };
}

/** 生产用：bindings 事件 + 快照 gen 基线。 */
export const tauriSubtitleFeed: SubtitleFeed = createSubtitleFeed(
  {
    subtitleDraft: (cb) => events.subtitleDraft.listen(cb),
    subtitleFinal: (cb) => events.subtitleFinal.listen(cb),
    subtitlePatch: (cb) => events.subtitlePatch.listen(cb),
    backlogLevel: (cb) => events.backlogLevel.listen(cb),
    langHint: (cb) => events.langHint.listen(cb),
    ttsSkipped: (cb) => events.ttsSkipped.listen(cb),
    ttsListenFailed: (cb) => events.ttsListenFailed.listen(cb),
    subtitleUnread: (cb) => events.subtitleUnread.listen(cb),
    playbackBacklog: (cb) => events.playbackBacklog.listen(cb),
    perfWarning: (cb) => events.perfWarning.listen(cb),
    undoWindow: (cb) => events.undoWindow.listen(cb),
    micReady: (cb) => events.micReady.listen(cb),
    pipelineStage: (cb) => events.pipelineStage.listen(cb),
    speakFailed: (cb) => events.speakFailed.listen(cb),
    speakMicState: (cb) => events.speakMicState.listen(cb),
    confirmRequest: (cb) => events.confirmRequest.listen(cb),
    speakOffPrompt: (cb) => events.speakOffPrompt.listen(cb),
    hotkeyBusy: (cb) => events.hotkeyBusy.listen(cb),
    minutesCount: (cb) => events.minutesCount.listen(cb),
    linkState: (cb) => events.linkState.listen(cb),
    degraded: (cb) => events.degraded.listen(cb),
  },
  {
    baseGen: async () => {
      const r = await commands.getSnapshot();
      return r.status === 'ok' ? r.data.gen.listen : 0;
    },
    baseGenSpeak: async () => {
      const r = await commands.getSnapshot();
      return r.status === 'ok' ? r.data.gen.speak : 0;
    },
  },
);
