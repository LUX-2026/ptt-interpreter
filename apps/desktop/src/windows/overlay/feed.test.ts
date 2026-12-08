import { describe, expect, it, vi } from 'vitest';
import type {
  BacklogLevelEvent,
  LangHintEvt,
  MicReadyEvent,
  PerfWarningEvent,
  PlaybackBacklogEvent,
  SubtitleDraftEvent,
  SubtitleFinalEvent,
  SubtitlePatchEvent,
  TtsSkippedEvent,
  UndoWindowEvent,
} from '$lib/bindings';
import { createSubtitleFeed, type FeedSource } from './feed';
import type { FeedHandlers } from './store.svelte';

type Cb<T> = (e: { payload: T }) => void;

function source() {
  const cbs: { [K in keyof FeedSource]?: Cb<never> } = {};
  const reg =
    <K extends keyof FeedSource>(k: K) =>
    async (cb: Cb<never>) => {
      cbs[k] = cb as Cb<never>;
      return () => {
        cbs[k] = undefined;
      };
    };
  const src = {
    subtitleDraft: reg('subtitleDraft'),
    subtitleFinal: reg('subtitleFinal'),
    subtitlePatch: reg('subtitlePatch'),
    backlogLevel: reg('backlogLevel'),
    langHint: reg('langHint'),
    ttsSkipped: reg('ttsSkipped'),
    playbackBacklog: reg('playbackBacklog'),
    perfWarning: reg('perfWarning'),
    undoWindow: reg('undoWindow'),
    micReady: reg('micReady'),
    pipelineStage: reg('pipelineStage'),
    speakFailed: reg('speakFailed'),
    speakMicState: reg('speakMicState'),
    confirmRequest: reg('confirmRequest'),
    speakOffPrompt: reg('speakOffPrompt'),
    hotkeyBusy: reg('hotkeyBusy'),
    minutesCount: reg('minutesCount'),
  } as unknown as FeedSource;
  const fire = <T>(k: keyof FeedSource, payload: T) => (cbs[k] as unknown as Cb<T>)({ payload });
  return { src, fire, cbs };
}

function handlers() {
  return {
    onDraft: vi.fn(),
    onFinal: vi.fn(),
    onTranslation: vi.fn(),
    onSpeaker: vi.fn(),
    onTranslationFailed: vi.fn(),
    onBacklog: vi.fn(),
    onUnspoken: vi.fn(),
    onLangHint: vi.fn(),
    onCancel: vi.fn(),
    onCatchup: vi.fn(),
    onPerfWarning: vi.fn(),
    onUndoWindow: vi.fn(),
    onMicReady: vi.fn(),
    onRetract: vi.fn(),
    onMinutesCount: vi.fn(),
    onSpeakFailed: vi.fn(),
    onSpeakMicFailed: vi.fn(),
    onConfirmRequest: vi.fn(),
    onSpeakOffPrompt: vi.fn(),
    onConfirmEnd: vi.fn(),
    onBusy: vi.fn(),
  } satisfies FeedHandlers;
}

const env = (gen: number) => ({ seq: 1, chain: 'listen' as const, gen, ts: 0 });

describe('overlay feed：订阅失败不泄漏', () => {
  it('第 4 个订阅失败：前 3 个已成功的监听被取消，错误抛给调用方（Promise.all 做不到）', async () => {
    const undone: string[] = [];
    const ok = (name: string) => async () => () => void undone.push(name);
    const src = {
      subtitleDraft: ok('draft'),
      subtitleFinal: ok('final'),
      subtitlePatch: ok('patch'),
      backlogLevel: async () => {
        throw new Error('listen failed');
      },
      langHint: ok('hint'),
    } as unknown as FeedSource;
    await expect(createSubtitleFeed(src).subscribe(handlers())).rejects.toThrow('listen failed');
    expect(undone.sort()).toEqual(['draft', 'final', 'patch']);
  });
});

describe('overlay feed：后端事件 → SubtitleModel 输入', () => {
  it('草稿与定稿字段映射；句尾时刻用 ended_ago_ms 还原到本页 performance.now 时钟', async () => {
    const { src, fire } = source();
    const h = handlers();
    await createSubtitleFeed(src, { now: () => 10_000 }).subscribe(h);
    fire<SubtitleDraftEvent>('subtitleDraft', {
      ...env(1),
      type: 'subtitle_draft',
      data: { utt_id: 7, chain: 'listen', speaker: 'spk1', speaker_uncertain: false, raw: 'hello', translated: null, stage: 'draft', append: false },
    });
    expect(h.onDraft).toHaveBeenCalledWith({
      id: '7',
      chain: 'listen',
      speaker: 'spk1',
      uncertain: false,
      raw: 'hello',
      translated: undefined,
      append: false,
    });
    fire<SubtitleFinalEvent>('subtitleFinal', {
      ...env(1),
      type: 'subtitle_final',
      data: { utt_id: 7, chain: 'listen', speaker: 'spk1', speaker_uncertain: false, raw: 'hello', translated: '你好', same_lang: false, ts: 123456789, ended_ago_ms: 400 },
    });
    expect(h.onFinal).toHaveBeenCalledWith({
      id: '7',
      chain: 'listen',
      speaker: 'spk1',
      uncertain: false,
      raw: 'hello',
      translated: '你好',
      sameLang: false,
      engine: null,
      endedAtMs: 9_600,
    });
  });

  it('逃生口定稿：translation_pending=true 透传为 translationPending，translated 保持 null', async () => {
    const { src, fire } = source();
    const h = handlers();
    await createSubtitleFeed(src, { now: () => 0 }).subscribe(h);
    fire<SubtitleFinalEvent>('subtitleFinal', {
      ...env(1),
      type: 'subtitle_final',
      data: { utt_id: 11, chain: 'listen', speaker: 'spk1', speaker_uncertain: false, raw: 'hi', translated: null, same_lang: false, ts: 0, ended_ago_ms: 0, translation_pending: true },
    });
    expect(h.onFinal.mock.calls[0]?.[0].translationPending).toBe(true);
    expect(h.onFinal.mock.calls[0]?.[0].translated).toBe(null);
  });

  it('逐句引擎：定稿带 engine=system_mt 时原样交给字幕模型（发言链也适用）', async () => {
    const { src, fire } = source();
    const h = handlers();
    await createSubtitleFeed(src, { now: () => 0 }).subscribe(h);
    fire<SubtitleFinalEvent>('subtitleFinal', {
      ...env(1),
      type: 'subtitle_final',
      data: { utt_id: 9, chain: 'speak', speaker: '', speaker_uncertain: false, raw: '你好', translated: 'Hello', same_lang: false, engine: 'system_mt', ts: 0, ended_ago_ms: 0 },
    });
    expect(h.onFinal.mock.calls[0]?.[0].engine).toBe('system_mt');
    expect(h.onFinal.mock.calls[0]?.[0].chain).toBe('speak');
  });

  it('同语言定稿带出 same_lang（GC-3）：界面据此只上原文', async () => {
    const { src, fire } = source();
    const h = handlers();
    await createSubtitleFeed(src, { now: () => 0 }).subscribe(h);
    fire<SubtitleFinalEvent>('subtitleFinal', {
      ...env(1),
      type: 'subtitle_final',
      data: { utt_id: 6, chain: 'listen', speaker: 'spk1', speaker_uncertain: false, raw: '好的', translated: '好的', same_lang: true, ts: 0, ended_ago_ms: 0 },
    });
    expect(h.onFinal.mock.calls[0]?.[0].sameLang).toBe(true);
  });

  it('patch status=failed 走失败收尾通道（不写正文）；done 仍走 onTranslation', async () => {
    const { src, fire } = source();
    const h = handlers();
    await createSubtitleFeed(src, { now: () => 0 }).subscribe(h);
    fire<SubtitlePatchEvent>('subtitlePatch', {
      ...env(1),
      type: 'subtitle_patch',
      data: { utt_id: 9, field: 'translated', text: '', status: 'failed' },
    });
    expect(h.onTranslationFailed).toHaveBeenCalledWith('9');
    expect(h.onTranslation).not.toHaveBeenCalled();
    fire<SubtitlePatchEvent>('subtitlePatch', {
      ...env(1),
      type: 'subtitle_patch',
      data: { utt_id: 10, field: 'translated', text: '补上的译文', status: 'done' },
    });
    expect(h.onTranslation).toHaveBeenCalledWith('10', '补上的译文');
    expect(h.onTranslationFailed).toHaveBeenCalledTimes(1);
  });

  it('译文待补的定稿 translated=null；补译回填走 onTranslation，补识别忽略', async () => {
    const { src, fire } = source();
    const h = handlers();
    await createSubtitleFeed(src, { now: () => 0 }).subscribe(h);
    fire<SubtitleFinalEvent>('subtitleFinal', {
      ...env(1),
      type: 'subtitle_final',
      data: { utt_id: 8, chain: 'listen', speaker: '', speaker_uncertain: false, raw: 'x', translated: null, same_lang: false, ts: 0, ended_ago_ms: 0 },
    });
    expect(h.onFinal.mock.calls[0]?.[0].translated).toBeNull();
    fire<SubtitlePatchEvent>('subtitlePatch', {
      ...env(1),
      type: 'subtitle_patch',
      data: { utt_id: 8, field: 'translated', text: '补上的译文', status: 'done' },
    });
    expect(h.onTranslation).toHaveBeenCalledWith('8', '补上的译文');
    fire<SubtitlePatchEvent>('subtitlePatch', {
      ...env(1),
      type: 'subtitle_patch',
      data: { utt_id: 8, field: 'raw', text: '补识别', status: 'done' },
    });
    expect(h.onTranslation).toHaveBeenCalledTimes(1);
  });

  it('说话人晚到（AC-03）：speaker patch 只更新称呼与不确定标记，不碰译文', async () => {
    const { src, fire } = source();
    const h = handlers();
    await createSubtitleFeed(src, { now: () => 0 }).subscribe(h);
    fire<SubtitlePatchEvent>('subtitlePatch', {
      ...env(1),
      type: 'subtitle_patch',
      data: { utt_id: 9, field: 'speaker', text: 'spk2', status: 'done', speaker_uncertain: true },
    });
    expect(h.onSpeaker).toHaveBeenCalledWith('9', 'spk2', true);
    expect(h.onTranslation).not.toHaveBeenCalled();
  });

  it('积压与语种提示', async () => {
    const { src, fire } = source();
    const h = handlers();
    await createSubtitleFeed(src).subscribe(h);
    fire<BacklogLevelEvent>('backlogLevel', {
      ...env(1),
      type: 'backlog_level',
      data: { level: 'L3', prev: 'L0', reason: 'q_t', q_t: 3, q_s: 0, lag_sub_s: 6.5, lag_tts_s: 0 },
    });
    expect(h.onBacklog).toHaveBeenCalledWith('L3', 6.5);
    fire<LangHintEvt>('langHint', {
      ...env(1),
      type: 'lang_hint',
      data: { chain: 'listen', expected: 'en', detected: 'zh', swap: false },
    });
    expect(h.onLangHint).toHaveBeenCalledWith('en', 'zh', false);
    fire<LangHintEvt>('langHint', {
      ...env(1),
      type: 'lang_hint',
      data: { chain: 'speak', expected: 'en', detected: 'zh', swap: true },
    });
    expect(h.onLangHint).toHaveBeenLastCalledWith('en', 'zh', true);
  });

  it('按 gen 丢弃过期事件：先收到新 gen，再来旧 gen 被忽略；快照基线生效', async () => {
    const { src, fire } = source();
    const h = handlers();
    await createSubtitleFeed(src, { baseGen: async () => 5 }).subscribe(h);
    const draft = (gen: number, id: number): SubtitleDraftEvent => ({
      ...env(gen),
      type: 'subtitle_draft',
      data: { utt_id: id, chain: 'listen', speaker: '', speaker_uncertain: false, raw: 'a', translated: null, stage: 'draft', append: false },
    });
    fire('subtitleDraft', draft(4, 1)); // 低于快照基线 5：丢弃
    expect(h.onDraft).not.toHaveBeenCalled();
    fire('subtitleDraft', draft(6, 2));
    fire('subtitleDraft', draft(5, 3)); // 已见 gen 6：丢弃
    expect(h.onDraft).toHaveBeenCalledTimes(1);
    expect(h.onDraft.mock.calls[0]?.[0].id).toBe('2');
  });

  it('取不到快照基线不影响订阅；返回的取消函数会注销全部监听', async () => {
    const { src, cbs } = source();
    const unsub = await createSubtitleFeed(src, {
      baseGen: async () => {
        throw new Error('no snapshot');
      },
    }).subscribe(handlers());
    expect(Object.values(cbs).every(Boolean)).toBe(true);
    unsub();
    expect(Object.values(cbs).some(Boolean)).toBe(false);
  });
});

describe('overlay feed：U5 新接的后端信号（N-028）', () => {
  it('subtitle_draft.stage=cancel → onCancel（不当成草稿）；说话人不确定标志随草稿/定稿带出', async () => {
    const { src, fire } = source();
    const h = handlers();
    await createSubtitleFeed(src).subscribe(h);
    fire<SubtitleDraftEvent>('subtitleDraft', {
      ...env(1),
      type: 'subtitle_draft',
      data: { utt_id: 9, chain: 'listen', speaker: '', speaker_uncertain: false, raw: null, translated: null, stage: 'cancel', append: false },
    });
    expect(h.onCancel).toHaveBeenCalledWith('9', 'listen');
    expect(h.onDraft).not.toHaveBeenCalled();
    fire<SubtitleDraftEvent>('subtitleDraft', {
      ...env(1),
      type: 'subtitle_draft',
      data: { utt_id: 10, chain: 'listen', speaker: 'spk0', speaker_uncertain: true, raw: 'hi', translated: null, stage: 'draft', append: false },
    });
    expect(h.onDraft.mock.calls[0]?.[0].uncertain).toBe(true);
  });

  it('tts_skipped（任何 reason）→ onUnspoken；playback_backlog.rate → onCatchup（null 按原速 1）', async () => {
    const { src, fire } = source();
    const h = handlers();
    await createSubtitleFeed(src).subscribe(h);
    for (const [i, reason] of ['skip_latest', 'expired', 'paused', 'failed', 'crosstalk', 'synth_failed'].entries()) {
      fire<TtsSkippedEvent>('ttsSkipped', { ...env(1), type: 'tts_skipped', data: { utt_id: 20 + i, reason } });
    }
    expect(h.onUnspoken.mock.calls.map((c) => c[0])).toEqual(['20', '21', '22', '23', '24', '25']);
    fire<PlaybackBacklogEvent>('playbackBacklog', { ...env(1), type: 'playback_backlog', data: { depth: 3, rate: 1.3, skipped_utt_ids: [] } });
    fire<PlaybackBacklogEvent>('playbackBacklog', { ...env(1), type: 'playback_backlog', data: { depth: 0, rate: null, skipped_utt_ids: [] } });
    expect(h.onCatchup.mock.calls.map((c) => c[0])).toEqual([1.3, 1]);
  });

  it('perf_warning 与 undo_window 是全局/发言链事件：gen 不参与旁听的过期判断', async () => {
    const { src, fire } = source();
    const h = handlers();
    await createSubtitleFeed(src, { baseGen: async () => 7 }).subscribe(h);
    fire<PerfWarningEvent>('perfWarning', {
      seq: 1,
      chain: 'global',
      gen: 0,
      ts: 0,
      type: 'perf_warning',
      data: { kind: 'diar_degraded', value: 900, threshold: 800, hint: '内存偏高' },
    });
    expect(h.onPerfWarning).toHaveBeenCalledWith('diar_degraded', '内存偏高');
    fire<UndoWindowEvent>('undoWindow', { seq: 2, chain: 'speak', gen: 1, ts: 0, type: 'undo_window', data: { remaining_ms: 1200 } });
    expect(h.onUndoWindow).toHaveBeenCalledWith(1200);
    // 旁听 gen 基线 7：低 gen 的 tts_skipped 仍按旁听规则丢弃
    fire<TtsSkippedEvent>('ttsSkipped', { ...env(3), type: 'tts_skipped', data: { utt_id: 1, reason: 'expired' } });
    expect(h.onUnspoken).not.toHaveBeenCalled();
  });
});

describe('overlay feed：mic_ready（N-038/S1）', () => {
  it('发言链路事件：ready=false/true 原样交给 onMicReady，gen 不参与旁听的过期判断', async () => {
    const { src, fire } = source();
    const h = handlers();
    await createSubtitleFeed(src, { baseGen: async () => 9 }).subscribe(h);
    fire<MicReadyEvent>('micReady', { seq: 1, chain: 'speak', gen: 1, ts: 0, type: 'mic_ready', data: { ready: false } });
    fire<MicReadyEvent>('micReady', { seq: 2, chain: 'speak', gen: 1, ts: 0, type: 'mic_ready', data: { ready: true } });
    expect(h.onMicReady.mock.calls.map((c) => c[0])).toEqual([false, true]);
  });
});

describe('纪要条数信号（N-401）', () => {
  const stage = (chain: string, st: string, outcome?: string) => ({
    seq: 1, chain, gen: 0, ts: 0, type: 'pipeline_stage',
    data: { chain, utt_id: 0, stage: st, t_start: 1, t_end: null, outcome },
  });
  it('确认窗丢弃（speak/confirm/cancelled）→ onRetract(utt_id)；其他终态与旁听不撤', async () => {
    const { src, fire } = source();
    const h = handlers();
    await createSubtitleFeed(src, { baseGen: async () => 0 }).subscribe(h);
    const mk = (chain: string, st: string, outcome?: string, id = 5) => ({ ...stage(chain, st, outcome), data: { chain, utt_id: id, stage: st, t_start: 1, t_end: null, outcome } });
    fire('pipelineStage', mk('speak', 'confirm', 'cancelled'));
    expect(h.onRetract).toHaveBeenCalledWith('5');
    fire('pipelineStage', mk('speak', 'tts', 'undone'));
    fire('pipelineStage', mk('listen', 'confirm', 'cancelled'));
    fire('pipelineStage', mk('speak', 'confirm'));
    expect(h.onRetract).toHaveBeenCalledTimes(1);
  });
  it('minutes_count 转成 onMinutesCount(session,count)', async () => {
    const { src, fire } = source();
    const h = handlers();
    await createSubtitleFeed(src, { baseGen: async () => 0 }).subscribe(h);
    fire('minutesCount', { seq: 1, chain: 'global', gen: 0, ts: 0, type: 'minutes_count', data: { session_id: 7, count: 3 } });
    expect(h.onMinutesCount).toHaveBeenCalledWith(7, 3);
  });
});

describe('确认流程与一直说失败（票 06 / 07）', () => {
  const confirm = (over: Record<string, unknown> = {}) => ({
    seq: 1,
    chain: 'speak',
    gen: 0,
    ts: 0,
    type: 'confirm_request',
    data: {
      utt_id: 31,
      raw: '你好',
      translated: 'Hello',
      engine: null,
      dir: 'mine_to_peer',
      forced: null,
      highlights: [],
      ...over,
    },
  });

  it('confirm_request：票 11 起没有倒计时字段；forced 非空 → forced=true', async () => {
    const { src, fire } = source();
    const h = handlers();
    await createSubtitleFeed(src).subscribe(h);
    fire('confirmRequest', confirm());
    expect(h.onConfirmRequest).toHaveBeenLastCalledWith({
      id: '31',
      raw: '你好',
      translated: 'Hello',
      forced: false,
    });
    const firstConfirm = h.onConfirmRequest.mock.calls[0]?.[0];
    expect(firstConfirm).not.toHaveProperty('timeoutMs');
    fire('confirmRequest', confirm({ utt_id: 32, forced: 'number' }));
    expect(h.onConfirmRequest).toHaveBeenLastCalledWith(expect.objectContaining({ id: '32', forced: true }));
  });

  it('speak_off_prompt：show 原样传给 onSpeakOffPrompt（票 11）', async () => {
    const { src, fire } = source();
    const h = handlers();
    await createSubtitleFeed(src).subscribe(h);
    fire('speakOffPrompt', { seq: 1, chain: 'speak', gen: 0, ts: 0, type: 'speak_off_prompt', data: { show: true } });
    expect(h.onSpeakOffPrompt).toHaveBeenLastCalledWith(true);
    fire('speakOffPrompt', { seq: 2, chain: 'speak', gen: 0, ts: 0, type: 'speak_off_prompt', data: { show: false } });
    expect(h.onSpeakOffPrompt).toHaveBeenLastCalledWith(false);
  });

  it('被新句顶替：pipeline_stage{rerecord} → 撤行并带 reason；hotkey_busy → onBusy', async () => {
    const { src, fire } = source();
    const h = handlers();
    await createSubtitleFeed(src).subscribe(h);
    fire('pipelineStage', {
      seq: 1,
      chain: 'speak',
      gen: 0,
      ts: 0,
      type: 'pipeline_stage',
      data: { chain: 'speak', utt_id: 33, stage: 'confirm', t_start: 1, t_end: 2, outcome: 'rerecord' },
    });
    expect(h.onRetract).toHaveBeenCalledWith('33');
    expect(h.onConfirmEnd).toHaveBeenCalledWith('33', 'rerecord');
    fire('hotkeyBusy', { seq: 2, chain: 'speak', gen: 1, ts: 0, type: 'hotkey_busy', data: { reason: 'processing' } });
    expect(h.onBusy).toHaveBeenCalledWith('processing');
  });

  it('speak_mic_state failed 带原文/译文 → onSpeakMicFailed；其他 state 不建失败行', async () => {
    const { src, fire } = source();
    const h = handlers();
    await createSubtitleFeed(src).subscribe(h);
    fire('speakMicState', { seq: 1, chain: 'speak', gen: 1, ts: 0, type: 'speak_mic_state', data: { state: 'live' } });
    fire('speakMicState', {
      seq: 2,
      chain: 'speak',
      gen: 1,
      ts: 0,
      type: 'speak_mic_state',
      data: { state: 'failed', utt_id: 42, raw: '你好', translated: 'Hello' },
    });
    expect(h.onSpeakMicFailed).toHaveBeenCalledTimes(1);
    expect(h.onSpeakMicFailed).toHaveBeenCalledWith('42', '你好', 'Hello');
  });
});

describe('overlay feed：双同传快照字段透传（票 07）', () => {
  it('`origin` / `stable_len` 透传成 origin / stableLen', async () => {
    const { src, fire } = source();
    const h = handlers();
    await createSubtitleFeed(src, { now: () => 1000 }).subscribe(h);
    fire('subtitleDraft', {
      seq: 1,
      chain: 'listen',
      gen: 1,
      ts: 0,
      type: 'subtitle_draft',
      data: {
        utt_id: 7,
        chain: 'listen',
        speaker: 'spk0',
        speaker_uncertain: false,
        raw: 'hello',
        translated: '你好',
        origin: 3,
        stable_len: 2,
      },
    } as unknown as SubtitleDraftEvent);
    expect(h.onDraft).toHaveBeenCalledWith(
      expect.objectContaining({ id: '7', translated: '你好', origin: 3, stableLen: 2 }),
    );
  });

  it('没有新字段时 origin/stableLen 为 undefined（旧链路行为不变）', async () => {
    const { src, fire } = source();
    const h = handlers();
    await createSubtitleFeed(src, { now: () => 1000 }).subscribe(h);
    fire('subtitleDraft', {
      seq: 1,
      chain: 'listen',
      gen: 1,
      ts: 0,
      type: 'subtitle_draft',
      data: { utt_id: 8, chain: 'listen', speaker: 'spk0', speaker_uncertain: false, raw: 'hi', translated: '嗨' },
    } as unknown as SubtitleDraftEvent);
    expect(h.onDraft).toHaveBeenCalledWith(
      expect.objectContaining({ id: '8', translated: '嗨', origin: undefined, stableLen: undefined }),
    );
  });
});
