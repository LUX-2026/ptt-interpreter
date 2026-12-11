// 历史页的真实服务（T-0058）：会话列表、一场的逐句、全文检索、删除。命令来自生成的 bindings。
// 逐句里的说话人显示名在这里按“当前改名/合并结果”解析好，界面只管展示。
import { commands, type AppErrorDto, type InterruptionDto, type MinutesCopyReceipt, type MinutesFormat, type MinutesItemDto, type MinuteTopicDto, type ReplaceReceipt, type SearchHitDto, type SessionDetail, type SessionSummaryDto, type TranslationEditReceipt } from '$lib/bindings';
import { t } from '$lib/i18n';
import { IpcError, unwrap, type IpcResult } from '$lib/ipc';
import type { TranscriptLine } from '$lib/export/transcript';
import { initState } from '$lib/speakers/reducer';
import { historySpeaker } from '$lib/history/logic';
import { capabilitiesFor } from '$lib/link/capabilities';
import { asProvider } from '$lib/link/scheme';
import type { SessionSummary } from './types';

/** 纪要快照的宽松形状（`minutes_get`）：真实命令给全字段，测试 mock 可只给 `items`（缺省按开、非进行中、round 0 解释）。 */
export interface HistoryMinutesDto {
  items: MinutesItemDto[];
  /** 会中话题（SPEC-MT-02）：当前在前；旧数据/测试 mock 可缺省，按“无话题”扁平展示。 */
  topics?: MinuteTopicDto[];
  round?: number;
  enabled?: boolean;
  live?: boolean;
  fail_streak?: number;
}

export interface HistoryApi {
  listSessions(from: number | null, to: number | null): Promise<IpcResult<SessionSummary[]>>;
  getSession(id: number): Promise<IpcResult<SessionDetail>>;
  searchHistory(query: string, limit: number): Promise<IpcResult<SearchHitDto[]>>;
  renameSession(id: number, title: string | null): Promise<IpcResult<SessionSummary>>;
  deleteSession(id: number): Promise<IpcResult<null>>;
  clearHistory(): Promise<IpcResult<null>>;
  /** 历史记录的磁盘占用（字节，票 78；只算会话库家族，不含音频）。 */
  historyDiskUsage(): Promise<IpcResult<number>>;
  /** 删除后物理回收会话库（票 82）：checkpoint + VACUUM，后端在阻塞线程执行。 */
  scrubHistory(): Promise<IpcResult<null>>;
  /** 编辑译文（`utt_edit_translation`，保存后该句标“已编辑”）。 */
  uttEditTranslation?(uttId: number, text: string): Promise<IpcResult<null>>;
  /** 改一句历史译文（`history_edit_translation`，ADR-0021 票 12）：回执带撤销号与当前/原译文。 */
  editHistoryTranslation?(utteranceId: number, text: string): Promise<IpcResult<TranslationEditReceipt>>;
  /** 撤销一次历史译文编辑（`history_undo`，票 12）：`opId` 来自编辑回执；会话内有效、重启失效。 */
  historyUndo?(opId: number): Promise<IpcResult<null>>;
  /** 本场同词替换预览（ADR-0021，票 13）：返回会被改动的句子数，不写库。 */
  replacePreview?(sessionId: number, from: string, to: string): Promise<IpcResult<number>>;
  /** 本场同词替换（ADR-0021，票 13）：整批单事务、共享 ts、每句留痕；回执带撤销号。 */
  replaceTranslations?(sessionId: number, from: string, to: string): Promise<IpcResult<ReplaceReceipt>>;
  /** 生成一整篇会后总结（票 54）。 */
  generateSummary?(sessionId: number, prompt: string | null): Promise<IpcResult<SessionSummaryDto>>;
  /** 会中及时总结条目（没有会后总结时右列先展示它们）。 */
  getMinutes?(sessionId: number): Promise<IpcResult<HistoryMinutesDto>>;
  /** 纪要条目改字 / 置顶 / 删除 / 导出（历史页「纪要」入口与纪要页同一套命令）。 */
  minutesItemEdit?(itemId: number, text: string): Promise<IpcResult<null>>;
  minutesItemPin?(itemId: number, pinned: boolean): Promise<IpcResult<null>>;
  minutesItemDelete?(itemId: number): Promise<IpcResult<null>>;
  /** 话题改名（SPEC-MT-02，trim 后 1–20 字）。 */
  minutesTopicRename?(sessionId: number, topicId: number, title: string): Promise<IpcResult<null>>;
  /** 删除话题；条目保留并变为未归类。 */
  minutesTopicDelete?(sessionId: number, topicId: number): Promise<IpcResult<null>>;
  minutesExport?(sessionId: number, format: MinutesFormat): Promise<IpcResult<string>>;
  /** 复制及时总结（票 15）：一次写入 HTML/RTFD/Markdown，回执按位报告实际写入的表示。 */
  minutesCopy?(sessionId: number): Promise<IpcResult<MinutesCopyReceipt>>;
  /** 中断片段（N-701）：休眠中断 / 发送失败 / 异常区间三类，按发生时刻升序。 */
  listInterruptions?(sessionId: number | null): Promise<IpcResult<InterruptionDto[]>>;
}

const realApi: HistoryApi = {
  listSessions: (f, to) => commands.listSessions(f, to),
  getSession: (id) => commands.getSession(id),
  searchHistory: (q, n) => commands.searchHistory(q, n),
  renameSession: (id, title) => commands.renameSession(id, title),
  deleteSession: (id) => commands.deleteSession(id),
  clearHistory: () => commands.clearHistory(),
  historyDiskUsage: () => commands.historyDiskUsage(),
  scrubHistory: () => commands.historyScrub(),
  uttEditTranslation: (id, text) => commands.uttEditTranslation(id, text),
  editHistoryTranslation: (id, text) => commands.historyEditTranslation(id, text),
  historyUndo: (opId) => commands.historyUndo(opId),
  replacePreview: (id, from, to) => commands.historyReplacePreview(id, from, to),
  replaceTranslations: (id, from, to) => commands.historyReplace(id, from, to),
  generateSummary: (id, prompt) => commands.sessionSummaryGenerate(id, prompt),
  getMinutes: (id) => commands.minutesGet(id),
  minutesItemEdit: (i, t) => commands.minutesItemEdit(i, t),
  minutesItemPin: (i, p) => commands.minutesItemPin(i, p),
  minutesItemDelete: (i) => commands.minutesItemDelete(i),
  minutesTopicRename: (s, t, title) => commands.minutesTopicRename(s, t, title),
  minutesTopicDelete: (s, t) => commands.minutesTopicDelete(s, t),
  minutesExport: (s, f) => commands.minutesExport(s, f),
  minutesCopy: (id) => commands.minutesCopy(id),
  listInterruptions: (id) => commands.listInterruptions(id),
};

/** 一次检索最多取多少句（与后端上限一致；命中数等于它时界面提示“只显示最新的 N 句”）。 */
export const SEARCH_LIMIT = 200;

/** 逐句 → 导出/表格用的行：说话人名按改名与合并解析；我方发言固定“我”。 */
export function toLines(d: SessionDetail): TranscriptLine[] {
  const st = initState(
    d.speakers.map((s) => ({
      id: s.id,
      label: s.label,
      displayName: s.display_name,
      nameSource: s.name_source === 'profile' ? 'profile' : s.display_name ? 'user' : null,
      mergedInto: s.merged_into,
    })),
  );
  return d.lines.map((l) => {
    const cloud = l.scheme === 'cloud';
    // 云端方案没有 diarization（Gemini 等）：只有自动称呼时如实显示「对方」，不伪造「发言人 1」。
    // 用户手工命名的名字仍然优先（`resolveName` 的统一优先级）。
    const resolved = historySpeaker(st, l.speaker_id);
    const noDiar =
      cloud &&
      typeof l.provider === 'string' &&
      typeof l.mode === 'string' &&
      capabilitiesFor(asProvider(l.provider), l.mode).caps.speaker.state === 'no';
    const speaker =
      l.chain === 'speak'
        ? { name: t('speakers.me'), source: 'guess' as const }
        : noDiar && resolved.source === 'guess'
          ? { name: t('overlay.speaker.peer_unshown'), source: 'guess' as const }
          : resolved;
    return {
      id: l.id,
      ts: l.ts,
      chain: l.chain === 'speak' ? 'speak' : 'listen',
      speaker: speaker.name,
      speakerSource: speaker.source,
      raw: l.raw,
      translated: l.translated,
      edited: l.edited,
      originalTranslated: l.original_translated ?? null,
      editedAt: l.edited_at ?? null,
      cancelled: l.cancelled,
      undone: l.undone === true,
      speakerId: l.speaker_id,
      speakerLabel: l.chain === 'speak' ? 'me' : (d.speakers.find((s) => s.id === l.speaker_id)?.label ?? 'unknown'),
      scheme: cloud ? 'cloud' : 'local',
      via: l.via === 'cloud' ? 'cloud' : 'local',
      provider: l.provider ?? null,
      mode: l.mode ?? null,
      send_failed: l.send_failed === true,
    };
  });
}

export function createHistoryServices(api: HistoryApi = realApi) {
  return {
    listSessions: async (): Promise<SessionSummary[]> => {
      const r: unknown = unwrap(await api.listSessions(null, null));
      return Array.isArray(r) ? (r as SessionSummary[]) : [];
    },
    loadSession: async (id: number): Promise<{ lines: TranscriptLine[]; session: SessionSummary; summary: SessionSummaryDto | null }> => {
      const d = unwrap(await api.getSession(id));
      return { lines: toLines(d), session: d.session, summary: d.summary ?? null };
    },
    search: async (query: string): Promise<SearchHitDto[]> => {
      const q = query.trim();
      if (q === '') return [];
      return unwrap(await api.searchHistory(q, SEARCH_LIMIT));
    },
    rename: async (id: number, title: string | null): Promise<SessionSummary> => {
      const r: unknown = unwrap(await api.renameSession(id, title));
      return r as SessionSummary;
    },
    remove: async (id: number): Promise<void> => {
      unwrap(await api.deleteSession(id));
    },
    clearAll: async (): Promise<void> => {
      unwrap(await api.clearHistory());
    },
    diskUsage: async (): Promise<number> => {
      const r: unknown = unwrap(await api.historyDiskUsage());
      return typeof r === 'number' && Number.isFinite(r) && r > 0 ? r : 0;
    },
    /** 删除成功后回收；VACUUM 慢，调用方先呈现「正在回收…」，完成后再刷新占用。 */
    scrub: async (): Promise<void> => {
      unwrap(await api.scrubHistory());
    },
    editTranslation: async (uttId: number, text: string): Promise<void> => {
      if (!api.uttEditTranslation) throw new Error('not_ready');
      unwrap(await api.uttEditTranslation(uttId, text));
    },
    /** 历史逐句改译文（ADR-0021，票 12）：回执含当前译文、原译文与撤销号。 */
    editHistoryLine: async (utteranceId: number, text: string): Promise<TranslationEditReceipt> => {
      if (!api.editHistoryTranslation) throw new Error('not_ready');
      return unwrap(await api.editHistoryTranslation(utteranceId, text));
    },
    /** 撤销一次历史译文编辑（票 12）：日志在内存、重启即失效，失败原因由调用方按错误码透出。 */
    undoHistoryLine: async (opId: number): Promise<void> => {
      if (!api.historyUndo) throw new Error('not_ready');
      unwrap(await api.historyUndo(opId));
    },
    /** 本场同词替换预览（票 13）：命中 = 会被改动的句子数；失败原因由调用方按错误码透出。 */
    previewReplace: async (sessionId: number, from: string, to: string): Promise<number> => {
      if (!api.replacePreview) throw new Error('not_ready');
      const n: unknown = unwrap(await api.replacePreview(sessionId, from, to));
      return typeof n === 'number' && Number.isFinite(n) && n > 0 ? n : 0;
    },
    /** 本场同词替换（票 13）：回执含撤销号与命中数；撤销与逐句编辑共用 `historyUndo`。 */
    replaceInSession: async (sessionId: number, from: string, to: string): Promise<ReplaceReceipt> => {
      if (!api.replaceTranslations) throw new Error('not_ready');
      return unwrap(await api.replaceTranslations(sessionId, from, to));
    },
    generateSummary: async (sessionId: number, prompt: string | null): Promise<SessionSummaryDto> => {
      if (!api.generateSummary) throw new Error('not_ready');
      return unwrap(await api.generateSummary(sessionId, prompt));
    },
    timelyItems: async (sessionId: number): Promise<MinutesItemDto[]> => {
      if (!api.getMinutes) return [];
      const r = unwrap(await api.getMinutes(sessionId));
      return r.items;
    },
    /** 这一场的纪要快照（历史页「纪要」入口）：记录源未接线时返回 null（不显示入口）。 */
    minutesSnapshot: async (sessionId: number): Promise<HistoryMinutesDto | null> => {
      if (!api.getMinutes) return null;
      return unwrap(await api.getMinutes(sessionId));
    },
    editMinutesItem: async (itemId: number, text: string): Promise<void> => {
      if (!api.minutesItemEdit) throw new Error('not_ready');
      unwrap(await api.minutesItemEdit(itemId, text));
    },
    pinMinutesItem: async (itemId: number, pinned: boolean): Promise<void> => {
      if (!api.minutesItemPin) throw new Error('not_ready');
      unwrap(await api.minutesItemPin(itemId, pinned));
    },
    deleteMinutesItem: async (itemId: number): Promise<void> => {
      if (!api.minutesItemDelete) throw new Error('not_ready');
      unwrap(await api.minutesItemDelete(itemId));
    },
    renameMinutesTopic: async (sessionId: number, topicId: number, title: string): Promise<void> => {
      if (!api.minutesTopicRename) throw new Error('not_ready');
      unwrap(await api.minutesTopicRename(sessionId, topicId, title));
    },
    deleteMinutesTopic: async (sessionId: number, topicId: number): Promise<void> => {
      if (!api.minutesTopicDelete) throw new Error('not_ready');
      unwrap(await api.minutesTopicDelete(sessionId, topicId));
    },
    exportMinutes: async (sessionId: number, format: MinutesFormat): Promise<string> => {
      if (!api.minutesExport) throw new Error('not_ready');
      return unwrap(await api.minutesExport(sessionId, format));
    },
    /** 复制及时总结（票 15）：回执只含三个布尔位；调用方按实际写入的表示给文案。 */
    copyMinutes: async (sessionId: number): Promise<MinutesCopyReceipt> => {
      if (!api.minutesCopy) throw new Error('not_ready');
      return unwrap(await api.minutesCopy(sessionId));
    },
    /** 中断片段（N-701）：休眠中断 / 发送失败 / 异常区间；失败按错误码透出。 */
    listInterruptions: async (sessionId: number | null): Promise<InterruptionDto[]> => {
      if (!api.listInterruptions) return [];
      return unwrap(await api.listInterruptions(sessionId));
    },
  };
}

/** 后端以「还在记录」拒绝删除/清空（按钮态已过期）：界面就地提示并刷新列表。 */
export function isSessionRunning(e: unknown): boolean {
  const dto = e instanceof IpcError ? e.dto : (e as { detail?: unknown } | null);
  return typeof dto === 'object' && dto !== null && 'detail' in dto && dto.detail === 'session_running';
}

export const realHistoryServices = createHistoryServices();

export type { AppErrorDto };
