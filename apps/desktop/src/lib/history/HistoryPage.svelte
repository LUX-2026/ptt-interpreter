<script lang="ts">
  import { onDestroy, onMount, untrack } from 'svelte';
  import { SvelteMap, SvelteSet } from 'svelte/reactivity';
  import ChevronDown from '@lucide/svelte/icons/chevron-down';
  import ChevronRight from '@lucide/svelte/icons/chevron-right';
  import FileClock from '@lucide/svelte/icons/file-clock';
  import Search from '@lucide/svelte/icons/search';
  import SearchX from '@lucide/svelte/icons/search-x';
  import Alert from '$lib/components/Alert.svelte';
  import Button from '$lib/components/Button.svelte';
  import EmptyState from '$lib/components/EmptyState.svelte';
  import SelectField from '$lib/components/SelectField.svelte';
  import { commands, type InterruptionDto, type MinutesItemDto, type SearchHitDto, type SessionSummaryDto } from '$lib/bindings';
  import { saveAsFile } from '$lib/export/download';
  import type { TranscriptLine } from '$lib/export/transcript';
  import { t, tf } from '$lib/i18n';
  import { IpcError, unwrap } from '$lib/ipc';
  import { friendlyMessage } from '$lib/privacy/logic';
  import { getReadOnlyInfo } from '$lib/read-only';
  import { DEFAULT_PROVIDER_ID, providerById } from '$lib/settings/ai/providers';
  import { createHistoryServices, isSessionRunning, type HistoryApi } from '$lib/settings/history/services';
  import { createSpeakerOps, type SpeakersApi, type SpeakersData } from '$lib/speakers/ops';
  import SpeakersSection from '$lib/speakers/SpeakersSection.svelte';
  import { realSettingsServices } from '$lib/settings/services';
  import type { SessionSummary } from '$lib/settings/history/types';
  import ExportMenu from './ExportMenu.svelte';
  import HistoryRecordList from './HistoryRecordList.svelte';
  import HistoryTranscript from './HistoryTranscript.svelte';
  import SummaryCard from './SummaryCard.svelte';
  import MinutesPanel from '$lib/minutes-panel/MinutesPanel.svelte';
  import { toSnapshot, type MinutesSnapshot } from '$lib/minutes-panel/services';
  import type { SourceLine } from '$lib/minutes-panel/types';
  import {
    clock,
    copySuccessText,
    displayTitle,
    editFailureText,
    formatBytes,
    groupSessions,
    interruptionKindLabel,
    isLiveRecord,
    monthKey,
    replaceFailureText,
    sameDaySessions,
    sessionFacts,
    sessionFactDetail,
    sessionScheme,
    undoFailureText,
    type EditSaveResult,
    type EditUndoResult,
    type MonthGroup,
    type ReplacePreviewResult,
    type ReplaceSaveResult,
  } from './logic';
  import { sessionMarkdown, type HistorySessionExport } from '$lib/export/history-export';
  import ReplayPanel from './replay/ReplayPanel.svelte';
  import { ReplayController } from './replay/controller.svelte';
  import { realReplayApi, type ReplayApi } from './replay/services';

  // 历史记录页（主窗口 §3.2–§3.5、§3.7、§3.10–§3.12）：
  // 页顶搜索 + 「清空全部记录」；左列按 今天 / 昨天 / 更早（按月）分组；右列是选中场次的内容（总结与导出归票 54）。
  let {
    recording,
    recBusy = false,
    onToggleRecord,
    notify,
    api,
    now = () => Date.now(),
    focus = null,
    speakersApi,
    readOnly: readOnlyProp,
    replayApi,
  }: {
    recording: boolean;
    recBusy?: boolean;
    onToggleRecord: (next: boolean) => void;
    notify?: (text: string, opts?: { warn?: boolean; action?: { label: string; run: () => void } }) => void;
    onGoSettings?: () => void;
    api?: HistoryApi;
    now?: () => number;
    /** 从纪要「在对话中查看」带来的定位（记录 id + 句 id）。 */
    focus?: { session: number; utt: number } | null;
    /** 说话人回填命令（§3.6a）；缺省走真实 bindings，测试可注入。 */
    speakersApi?: SpeakersApi;
    /** 只读（tray_state 到达后由主窗传入；迟到的 tray_state 也要能更新，spec/testing.md §177）。 */
    readOnly?: boolean;
    /** 重跑入口命令（票 135）；缺省走真实 bindings，测试可注入。 */
    replayApi?: ReplayApi;
  } = $props();

  // 重跑入口（票 135，界面内容契约 v4.7）：入口字与关闭—重开都靠 `replay_current`。
  const replay = new ReplayController(untrack(() => replayApi) ?? realReplayApi);
  onMount(() => {
    void replay.init();
  });
  onDestroy(() => replay.dispose());

  const svc = $derived(createHistoryServices(api));
  // 截图/视觉对照（?mock=1 演示数据模式，仅 dev）：右列状态由 URL 预置；生产构建里 DEV 判定把这段剪掉。
  const mockQ = import.meta.env.DEV && '__PTT_MOCK__' in window ? new URLSearchParams(location.search) : null;
  let inline = $state('');
  const say: NonNullable<typeof notify> = (text, opts) => {
    if (notify) notify(text, opts);
    else inline = text;
  };

  // ───────── 列表与选中
  let sessions = $state<SessionSummary[]>([]);
  let loaded = $state(false);
  let loadFailed = $state(false);
  let selectedId = $state<number | null>(null);
  let lines = $state<TranscriptLine[]>([]);
  let summary = $state<SessionSummaryDto | null>(null);
  let timely = $state<MinutesItemDto[]>([]);
  // bl-10：右列「纪要（N）」入口——这一场有纪要条目时直接打开，不必先开总开关；旧纪要关闭总开关后仍可看。
  let minutesSnap = $state<MinutesSnapshot | null>(null);
  let minutesOpen = $state(false);
  let minutesFailed = $state(false);
  /** 启动期只读：纪要页的改名 / 话题维护入口一并隐藏（SPEC-MT-02）。主窗传入的 prop 优先，
   * 迟到的 tray_state 靠它刷新；直接挂载本组件（测试）时退回挂载时的快照。 */
  const readOnly = $derived(readOnlyProp ?? getReadOnlyInfo() !== null);
  // 票 15 / C5：复制及时总结（整份条目 → 富文本 + Markdown 一次进剪贴板）。
  let copyBusy = $state(false);
  let copyNotice = $state<string | null>(null);
  let copyFailed = $state(false);
  let copyTimer: ReturnType<typeof setTimeout> | null = null;
  let detailLoading = $state(false);
  let detailFailed = $state(false);
  let detailSeq = 0;

  // 说话人管理（§3.6a）：本场说话人与撤销栈，默认收起；展开时 SpeakersSection 自行读回最近操作重建栈。
  let spkOpen = $state(false);
  let diarOn = $state(true);
  let spkStyle = $state<'color' | 'letter' | 'color+letter'>('color+letter');
  let spkData = $state<SpeakersData>({ speakers: [], utterances: [] });
  let ops = $state(createSpeakerOps());
  let spkSeq = 0;
  // 说话人数据到位前不挂折叠区：展开早于加载会让重建出的撤销栈对着空列表初始化。
  let spkReady = $state(false);

  // 票 78：占用空间与批量删除。占用按会话库家族实测；没有任何场次时按 0 显示（空库文件本身是固定开销）。
  // N-1284：查询失败不把占用置 0——保留上一次真值；从没读到过（null）时只说「暂时读不到」。
  let usage = $state<number | null>(null);
  let usageFailed = $state(false);
  let picked = new SvelteSet<number>();
  let batchOpen = $state(false);
  let batchBusy = $state(false);
  let batchNotice = $state('');
  // 票 82：删除后的物理回收（checkpoint + VACUUM）期间如实写「正在回收…」，旧数字和 0 都会骗人。
  let reclaiming = $state(false);
  let reclaimFailed = $state(false);
  let reclaimSeq = 0;
  const usageNote = $derived.by(() => {
    // 首次就失败（无旧值）：说读不到，不冒充 0 B。
    if (usageFailed && usage === null) return t('history.usage.unavailable');
    // 空库按 0 显示是既定口径（空库文件本身是固定开销），与查询成败无关。
    if (sessions.length === 0) return `${tf('history.usage.line', { size: formatBytes(0) })} · ${t('history.usage.scope')}`;
    if (reclaiming) return t('history.usage.reclaiming');
    if (usage === null) return t('history.usage.unavailable');
    // 失败时保留上一次真值，但明说不是最新读数。
    if (usageFailed) return tf('history.usage.stale', { size: formatBytes(usage) });
    return `${tf('history.usage.line', { size: formatBytes(usage) })} · ${t('history.usage.scope')}`;
  });

  // 生成总结（就地展开；失败保留旧总结）
  let genPanel = $state(false);
  let exportOpen = $state(mockQ?.get('export') === '1');
  let genPrompt = $state('');
  let genBusy = $state(false);
  let genFailed = $state(false);
  let provider = $state(providerById(DEFAULT_PROVIDER_ID)?.display ?? DEFAULT_PROVIDER_ID);

  const newestId = $derived(sessions.reduce<SessionSummary | null>((m, s) => (m === null || s.started_at > m.started_at ? s : m), null)?.id ?? null);
  const selected = $derived(sessions.find((s) => s.id === selectedId) ?? null);
  const selectedLive = $derived(selected !== null && isLiveRecord(selected, newestId, recording));
  // 记录中的场次（后端按 `SessionStatus::Running` 拒绝改说话人）；界面同口径置灰并说明。
  const selectedRunning = $derived(selected?.status === 'running');
  const liveAny = $derived(sessions.some((s) => isLiveRecord(s, newestId, recording)));

  // ───────── 搜索
  let query = $state('');
  let hits = $state<SearchHitDto[] | null>(null);
  let searching = $state(false);
  let searchSeq = 0;
  let searchEl = $state<HTMLInputElement | null>(null);
  const q = $derived(query.trim());
  const searchActive = $derived(q !== '');
  const hitSessionIds = $derived((hits ?? []).map((h) => h.session_id));
  const visibleSessions = $derived(searchActive && hits !== null ? sessions.filter((s) => hitSessionIds.includes(s.id)) : sessions);
  // 票 17：按方案过滤场次（本/云/混源）；「全部」不筛。混源按两个计数各自存在判定，不取众数。
  let schemeFilter = $state<'all' | 'local' | 'cloud' | 'mixed'>('all');
  const schemeSessions = $derived(
    schemeFilter === 'all' ? visibleSessions : visibleSessions.filter((s) => sessionScheme(s) === schemeFilter),
  );
  const groups = $derived(groupSessions(schemeSessions, now()));
  const sessionHits = $derived(
    (hits ?? [])
      .filter((h) => h.session_id === selectedId)
      .sort((a, b) => a.ts - b.ts || (a.utterance_id ?? 0) - (b.utterance_id ?? 0)),
  );

  $effect(() => {
    const text = q;
    const my = ++searchSeq;
    if (text === '') {
      hits = null;
      searching = false;
      return;
    }
    hits = null;
    searching = true;
    const timer = setTimeout(async () => {
      try {
        const r = await svc.search(text);
        if (my === searchSeq) {
          hits = r;
        }
      } catch {
        if (my === searchSeq) {
          hits = [];
        }
      } finally {
        if (my === searchSeq) searching = false;
      }
    }, 200);
    return () => clearTimeout(timer);
  });

  // 「更早」按月：默认只展开最近一月，其余折叠；搜索命中跨月时自动展开。
  let collapsedMonths = new SvelteSet<string>();
  const seenMonths = new SvelteSet<string>();
  $effect(() => {
    const months = groups.months;
    const latest = months[0]?.key;
    for (const m of months) {
      if (!seenMonths.has(m.key)) {
        seenMonths.add(m.key);
        if (m.key !== latest) collapsedMonths.add(m.key);
      }
    }
    if (searchActive) {
      for (const m of months) collapsedMonths.delete(m.key);
    }
  });
  const monthOpen = (m: MonthGroup) => !collapsedMonths.has(m.key);
  function toggleMonth(key: string) {
    if (collapsedMonths.has(key)) collapsedMonths.delete(key);
    else collapsedMonths.add(key);
  }

  // ───────── 载入
  function firstSession(): SessionSummary | null {
    const g = groupSessions(sessions, now());
    return g.today[0] ?? g.yesterday[0] ?? g.months[0]?.sessions[0] ?? null;
  }

  function clearCopyTimer() {
    if (copyTimer !== null) {
      clearTimeout(copyTimer);
      copyTimer = null;
    }
  }

  /** 切场/重载时收起复制回执（成功与空提示 10 秒自动消失；失败保留到重试或切场）。 */
  function clearCopyNotice() {
    clearCopyTimer();
    copyBusy = false;
    copyNotice = null;
    copyFailed = false;
  }

  function armCopyNotice() {
    clearCopyTimer();
    copyTimer = setTimeout(() => {
      copyTimer = null;
      copyNotice = null;
      copyFailed = false;
    }, 10_000);
  }

  onDestroy(clearCopyTimer);

  /** 复制当前场的及时总结；回执按实际写入的表示选成功文案（票 15）。 */
  async function copyTimely() {
    const id = selectedId;
    if (id === null || copyBusy) return;
    copyBusy = true;
    copyFailed = false;
    copyNotice = null;
    clearCopyTimer();
    try {
      const r = await svc.copyMinutes(id);
      if (selectedId !== id) return;
      copyNotice = copySuccessText(r);
      armCopyNotice();
    } catch (e) {
      if (selectedId !== id) return;
      const detail = e instanceof IpcError ? e.dto.detail : null;
      if (detail === 'invalid:no_minutes') {
        copyNotice = t('history.copy.empty');
        armCopyNotice();
      } else {
        copyFailed = true;
        copyNotice = t('history.copy.failed');
      }
    } finally {
      if (selectedId === id) copyBusy = false;
    }
  }

  async function pick(id: number, focusUtt: number | null = null, openGenerate = false) {
    selectedId = id;
    // 说话人 ops 必须同步换好：折叠区可能在数据加载完前就被展开，晚换会错过 backfill_recent 的重建时机。
    ops = createSpeakerOps(speakersApi);
    spkData = { speakers: [], utterances: [] };
    spkReady = false;
    clearCopyNotice();
    editBefores.clear();
    interruptionsOpen = false;
    interruptions = [];
    focusId = focusUtt;
    matchIndex = 0;
    genPanel = false;
    genPrompt = '';
    genFailed = false;
    const my = ++detailSeq;
    detailLoading = true;
    detailFailed = false;
    lines = [];
    summary = null;
    timely = [];
    minutesSnap = null;
    minutesOpen = false;
    minutesFailed = false;
    try {
      const r = await svc.loadSession(id);
      if (my === detailSeq) {
        lines = r.lines;
        summary = r.summary;
      }
      try {
        const mins = await svc.minutesSnapshot(id);
        if (my === detailSeq && mins !== null) {
          timely = r.summary === null ? mins.items : [];
          minutesSnap = toSnapshot({
            session_id: id,
            round: mins.round ?? 0,
            items: mins.items,
            topics: mins.topics,
            enabled: mins.enabled ?? true,
            live: mins.live ?? false,
            fail_streak: mins.fail_streak ?? 0,
          });
        }
      } catch {
        if (my === detailSeq) minutesFailed = true;
      }
      if (my === detailSeq && (openGenerate || mockQ?.get('gen') === '1')) genPanel = true;
    } catch {
      if (my === detailSeq) detailFailed = true;
    } finally {
      if (my === detailSeq) detailLoading = false;
    }
    ensureMonthOpen(id);
    await loadSpeakers(id);
    if (my === detailSeq) spkReady = true;
  }

  /** 纪要入口展开后用「重试」重新读一次（只影响纪要，不影响已载入的逐句与总结）。 */
  async function reloadMinutes() {
    const id = selectedId;
    if (id === null) return;
    minutesFailed = false;
    try {
      const mins = await svc.minutesSnapshot(id);
      if (selectedId !== id || mins === null) return;
      timely = summary === null ? mins.items : [];
      minutesSnap = toSnapshot({
        session_id: id,
        round: mins.round ?? 0,
        items: mins.items,
        topics: mins.topics,
        enabled: mins.enabled ?? true,
        live: mins.live ?? false,
        fail_streak: mins.fail_streak ?? 0,
      });
    } catch {
      if (selectedId === id) minutesFailed = true;
    }
  }

  // 纪要条目的「出处」用这一场的逐句；与纪要页同一个映射（id / 说话人 / 原文 / 译文 / 时间）。
  const sourceLines = $derived(lines.map((l): SourceLine => ({ id: l.id, speaker: l.speaker, raw: l.raw, translated: l.translated, ts: l.ts })));

  function ensureMonthOpen(id: number) {
    const s = sessions.find((x) => x.id === id);
    if (!s) return;
    const key = monthKey(s.started_at);
    collapsedMonths.delete(key);
  }

  // ───────── 逐句改译文与撤销（ADR-0021，票 12）；一份真值：列表、纪要输入与导出都读这里的 lines。
  /** 每句编辑前的译文，按后端撤销号索引（前端只用来在本会话里即时还原显示）。 */
  const editBefores = new SvelteMap<number, { id: number; translated: string | null }>();

  function errorDetail(e: unknown): string | null {
    const dto = e instanceof IpcError ? e.dto : (e as { detail?: unknown } | null);
    return dto !== null && typeof dto.detail === 'string' ? dto.detail : null;
  }

  /** 保存一句历史译文：回执是数据库真值（当前译文/原译文/编辑时间/撤销号），失败原因逐条透出。 */
  async function saveLine(id: number, text: string): Promise<EditSaveResult> {
    const before = lines.find((l) => l.id === id) ?? null;
    try {
      const r = await svc.editHistoryLine(id, text);
      lines = lines.map((l) =>
        l.id === id
          ? {
              ...l,
              translated: r.translated,
              edited: true,
              originalTranslated: r.original_translated ?? l.originalTranslated ?? null,
              editedAt: r.edited_at ?? l.editedAt ?? null,
            }
          : l,
      );
      if (r.op_id > 0 && before) editBefores.set(r.op_id, { id, translated: before.translated });
      return { ok: true, opId: r.op_id };
    } catch (e) {
      return { ok: false, message: editFailureText(errorDetail(e)) };
    }
  }

  /** 撤销一次编辑：恢复操作前译文（后端同样留痕、`edited` 保持 1），本行按保存时记下的旧值即时还原。 */
  async function undoLine(opId: number): Promise<EditUndoResult> {
    const before = editBefores.get(opId);
    try {
      await svc.undoHistoryLine(opId);
      editBefores.delete(opId);
      if (before) {
        lines = lines.map((l) => (l.id === before.id ? { ...l, translated: before.translated ?? '', edited: true } : l));
      }
      return { ok: true };
    } catch (e) {
      return { ok: false, message: undoFailureText(errorDetail(e)) };
    }
  }

  // ───────── 同词全篇替换（ADR-0021，票 13）：预览命中数 → 确认整批写 → 与逐句编辑共用撤销。
  /** 替换预览：只读；命中 = 会被改动的句子数（后端与执行同一份计划）。 */
  async function previewReplace(id: number, from: string, to: string): Promise<ReplacePreviewResult> {
    try {
      const hits = await svc.previewReplace(id, from, to);
      return { ok: true, hits };
    } catch (e) {
      return { ok: false, message: replaceFailureText(errorDetail(e), from) };
    }
  }

  /** 替换本场词语：写库后重读该场逐句（数据库真值），行内拿撤销号给 10 秒撤销。 */
  async function replaceWords(id: number, from: string, to: string): Promise<ReplaceSaveResult> {
    try {
      const r = await svc.replaceInSession(id, from, to);
      if (id === selectedId) await reloadLines(id);
      return { ok: true, opId: r.op_id, hits: r.hits };
    } catch (e) {
      return { ok: false, message: replaceFailureText(errorDetail(e), from) };
    }
  }

  /** 撤销一次替换：恢复整批操作前译文（后端同样留痕）；成功后在右列重读该场。 */
  async function undoReplace(opId: number, id: number): Promise<EditUndoResult> {
    try {
      await svc.undoHistoryLine(opId);
      if (id === selectedId) await reloadLines(id);
      return { ok: true };
    } catch (e) {
      return { ok: false, message: undoFailureText(errorDetail(e)) };
    }
  }

  /** 只重读逐句，不打断右列其它状态；写已成功，重读失败保留当前显示（下次切场会再读）。 */
  async function reloadLines(id: number) {
    try {
      const r = await svc.loadSession(id);
      if (selectedId === id) lines = r.lines;
    } catch {
      // 保留当前显示。
    }
  }

  /** 加载本场说话人与逐句归属（ops 在 `pick` 里同步换好，避免切场前展开错过重建时机）。 */
  async function loadSpeakers(id: number) {
    const my = ++spkSeq;
    const o = ops;
    try {
      const d = await o.load(id);
      if (my === spkSeq) spkData = d;
    } catch {
      if (my === spkSeq) spkData = { speakers: [], utterances: [] };
    }
  }

  /** 说话人改动落地后：逐句与说话人数据同批重读（折叠区收起再展开也按最新真值重建撤销栈）。 */
  function speakersChanged() {
    const id = selectedId;
    if (id === null) return;
    void reloadLines(id);
    void loadSpeakers(id);
  }

  async function refreshUsage() {
    try {
      usage = await svc.diskUsage();
      usageFailed = false;
    } catch {
      // 保留上一次真值；只标记这次没读到，下一次刷新成功即恢复（N-1284）。
      usageFailed = true;
    }
  }

  /** 票 82：单场与批量删除共用的回收出口；期间显示「正在回收…」，完成刷新占用与列表，失败如实提示并回到真实值。 */
  async function reclaimNow() {
    const my = ++reclaimSeq;
    let failed = false;
    reclaimFailed = false;
    reclaiming = true;
    try {
      await svc.scrub();
    } catch {
      failed = true;
    }
    if (my !== reclaimSeq) return;
    await refresh(true);
    // 先让占用回到真实值，再给失败提示：两态不同时出现，用户不会看到「正在回收…」旁边还挂着失败。
    reclaimFailed = failed;
    reclaiming = false;
  }

  async function refresh(keepSelection = true) {
    try {
      sessions = await svc.listSessions();
      loadFailed = false;
    } catch {
      loadFailed = true;
    }
    await refreshUsage();
    loaded = true;
    const alive = selectedId !== null && sessions.some((s) => s.id === selectedId);
    if (!keepSelection || !alive) {
      const f = focus;
      if (f && sessions.some((s) => s.id === f.session)) void pick(f.session, f.utt);
      else {
        const first = firstSession();
        if (first) void pick(first.id);
        else {
          selectedId = null;
          lines = [];
        }
      }
    }
  }

  // 说话人色块受 `subtitle.speaker_colors` 约束：off 时只留字母，不显示彩色（读 get_config 快照，不建镜像）。
  // 同一份配置里取 `perf.diarization`（区分不同的人）与 `subtitle.speaker_style`（名字样式），以及当前翻译服务商。
  let speakerColors = $state<'auto' | 'off'>('auto');
  async function loadSpeakerColors() {
    try {
      const cfg = unwrap(await commands.getConfig()) as
        | {
            subtitle?: { speaker_colors?: unknown; speaker_style?: unknown };
            perf?: { diarization?: unknown };
            llm?: { tasks?: { translate?: { primary?: unknown } } };
          }
        | null;
      speakerColors = cfg?.subtitle?.speaker_colors === 'off' ? 'off' : 'auto';
      diarOn = cfg?.perf?.diarization !== 'off';
      const style = cfg?.subtitle?.speaker_style;
      if (style === 'color' || style === 'letter' || style === 'color+letter') spkStyle = style;
      const primary = cfg?.llm?.tasks?.translate?.primary;
      if (typeof primary === 'string' && primary !== '') {
        provider = providerById(primary)?.display ?? primary;
      }
    } catch {
      speakerColors = 'auto';
    }
  }

  // 「区分不同的人」与设置、字幕共用 `perf.diarization`；关闭时折叠区只显示说明，打开恢复列表。
  async function toggleDiar(on: boolean) {
    try {
      await realSettingsServices.patch('perf.diarization', on ? 'mid' : 'off');
      diarOn = on;
    } catch (e) {
      say(friendlyMessage(e), { warn: true });
    }
  }

  onMount(() => {
    void refresh(false);
    void loadSpeakerColors();
    const timer = setInterval(() => (clockTick += 1), 30_000);
    return () => clearInterval(timer);
  });

  // 记录中那场：标题的分钟数每 30 秒刷新（上）；逐句列表另每 5 秒重读，新句子接在底部，
  // 不强制把正在上翻的用户拉回底部（只有 focusId 变化时才滚动定位）。
  $effect(() => {
    if (!selectedLive || selectedId === null) return;
    const id = selectedId;
    const my = detailSeq;
    const timer = setInterval(async () => {
      try {
        const r = await svc.loadSession(id);
        if (my === detailSeq && selectedId === id) lines = r.lines;
      } catch {
        /* 下一次再试 */
      }
    }, 5_000);
    return () => clearInterval(timer);
  });

  // 记录开关变化（开始/停止）→ 重读列表
  let lastRec: boolean | null = null;
  $effect(() => {
    const r = recording;
    const first = lastRec === null;
    const same = r === lastRec;
    lastRec = r;
    if (first || same) return;
    untrack(() => void refresh(true));
  });

  // 外部定位（纪要 → 对话）
  $effect(() => {
    const f = focus;
    if (!f) return;
    untrack(() => void pick(f.session, f.utt));
  });

  // ───────── 右列搜索定位
  let matchIndex = $state(0);
  let focusId = $state<number | null>(null);
  let transcriptOpen = $state(mockQ?.get('transcript') === '1');
  let clockTick = $state(0);
  // 中断片段（N-701）：按需向 `list_interruptions` 取本场三类记录。
  let interruptionsOpen = $state(false);
  let interruptionsBusy = $state(false);
  let interruptions = $state<InterruptionDto[]>([]);
  let elapsedMin = $derived.by(() => {
    void clockTick;
    return selected ? Math.max(0, Math.floor((now() - selected.started_at) / 60_000)) : 0;
  });

  // ───────── 生成总结 / 导出
  async function generate(prompt: string) {
    const target = selected;
    if (target === null || selectedLive) return;
    genBusy = true;
    genFailed = false;
    const text = prompt.trim();
    try {
      const created = await svc.generateSummary(target.id, text === '' ? null : text);
      if (selectedId === target.id) {
        summary = created;
        genPanel = false;
      }
      sessions = sessions.map((s) => (s.id === target.id ? { ...s, has_summary: true } : s));
    } catch {
      // 失败保留旧总结，就地给「总结没生成出来 · 重试」；面板不收，提示词还在。
      if (selectedId === target.id) genFailed = true;
    } finally {
      genBusy = false;
    }
  }

  function generateFor(id: number) {
    if (id === selectedId) genPanel = true;
    else void pick(id, null, true);
  }

  function jumpToLine(uttId: number) {
    transcriptOpen = true;
    focusId = uttId;
  }

  /** 展开/收起本场的中断片段（N-701）：首次展开才向后端取，收起不清缓存；换场时在 `pick` 里重置。 */
  async function toggleInterruptions() {
    if (interruptionsOpen) {
      interruptionsOpen = false;
      return;
    }
    interruptionsOpen = true;
    if (selectedId === null || interruptionsBusy) return;
    const id = selectedId;
    interruptionsBusy = true;
    try {
      const list = await svc.listInterruptions(id);
      if (selectedId === id) interruptions = list;
    } catch {
      if (selectedId === id) interruptions = [];
    } finally {
      if (selectedId === id) interruptionsBusy = false;
    }
  }

  const exportSession = $derived<HistorySessionExport>({
    startedAt: selected?.started_at ?? 0,
    endedAt: selected?.ended_at ?? null,
    title: selected ? displayTitle(selected) : '',
    status: selected?.status ?? '',
    endedReason: selected?.ended_reason ?? null,
    lastAliveAt: selected?.last_alive_at ?? null,
    lines,
    summary: summary?.text ?? null,
  });

  async function loadDayExport(): Promise<HistorySessionExport[]> {
    const current = selected;
    if (current === null) return [];
    const out: HistorySessionExport[] = [];
    for (const s of sameDaySessions(sessions, current.started_at)) {
      const r = await svc.loadSession(s.id);
      out.push({
        startedAt: s.started_at,
        endedAt: s.ended_at,
        title: displayTitle(s),
        status: s.status ?? '',
        endedReason: s.ended_reason ?? null,
        lastAliveAt: s.last_alive_at ?? null,
        lines: r.lines,
        summary: r.summary?.text ?? null,
      });
    }
    return out;
  }

  // 命中只在折叠的原文里时自动展开，避免高亮藏在折叠区。
  $effect(() => {
    if (searchActive && sessionHits.some((h) => h.utterance_id !== null)) transcriptOpen = true;
  });
  $effect(() => {
    if (matchIndex >= sessionHits.length) matchIndex = 0;
  });

  function goMatch(delta: number) {
    const list = sessionHits;
    if (list.length === 0) return;
    matchIndex = (matchIndex + delta + list.length) % list.length;
    const h = list[matchIndex];
    if (!h) return;
    transcriptOpen = true;
    focusId = h.utterance_id ?? null;
  }

  // ⌘F 聚焦搜索
  function onWindowKey(e: KeyboardEvent) {
    if ((e.metaKey || e.ctrlKey) && !e.altKey && !e.shiftKey && e.key.toLowerCase() === 'f') {
      e.preventDefault();
      searchEl?.focus();
      searchEl?.select();
    }
  }

  function clearSearch() {
    query = '';
    searchEl?.focus();
  }

  // ───────── 行内重命名 / 删除 / 批量删除
  function toggleSelect(id: number, next: boolean) {
    if (next) {
      const s = sessions.find((x) => x.id === id);
      if (!s || isLiveRecord(s, newestId, recording)) return;
      picked.add(id);
    } else {
      picked.delete(id);
    }
  }

  function clearSelection() {
    picked.clear();
    batchOpen = false;
    batchNotice = '';
  }

  // 记录中的场次不可勾选；已删除或变成记录中的场次从选择里剔掉（§3.3/§3.10）。
  $effect(() => {
    for (const id of [...picked]) {
      const s = sessions.find((x) => x.id === id);
      if (!s || isLiveRecord(s, newestId, recording)) picked.delete(id);
    }
    if (picked.size === 0 && batchOpen) batchOpen = false;
  });

  async function removeMany() {
    const ids = [...picked];
    if (ids.length === 0) return;
    batchBusy = true;
    batchNotice = '';
    let notice = '';
    let deletedAny = false;
    for (const id of ids) {
      try {
        await svc.remove(id);
        deletedAny = true;
      } catch (e) {
        // 删到一半被后端以「还在记录」拒绝：停止，刷新后如实告知；已删的保持删除、未删的留在列表与选择里。
        notice = isSessionRunning(e) ? t('history.running') : friendlyMessage(e);
        break;
      }
    }
    batchBusy = false;
    batchOpen = false;
    // 与单场删除同一回收出口；一场都没删掉就不必 VACUUM（大库很慢）。
    if (deletedAny) await reclaimNow();
    else await refresh(true);
    batchNotice = notice;
  }
  async function rename(id: number, title: string | null) {
    try {
      const updated = await svc.rename(id, title);
      sessions = sessions.map((s) => (s.id === id ? updated : s));
    } catch (e) {
      say(friendlyMessage(e), { warn: true });
      throw e;
    }
  }

  /** 话题维护（SPEC-MT-02）：库先行，成功后重读该场快照；失败由纪要面板就地提示。 */
  async function renameTopic(sessionId: number, topicId: number, title: string) {
    await svc.renameMinutesTopic(sessionId, topicId, title);
    if (selectedId === sessionId) await reloadMinutes();
  }

  async function deleteTopic(sessionId: number, topicId: number) {
    await svc.deleteMinutesTopic(sessionId, topicId);
    if (selectedId === sessionId) await reloadMinutes();
  }

  async function removeOne(id: number): Promise<'deleted' | 'running' | 'failed'> {
    const order = [...groups.today, ...groups.yesterday, ...groups.months.flatMap((m) => m.sessions)].map((s) => s.id);
    const pos = order.indexOf(id);
    const nextId = order[pos + 1] ?? order[pos - 1] ?? null;
    try {
      await svc.remove(id);
    } catch (e) {
      if (isSessionRunning(e)) {
        await refresh(true);
        return 'running';
      }
      say(friendlyMessage(e), { warn: true });
      return 'failed';
    }
    sessions = sessions.filter((s) => s.id !== id);
    // 删除已生效；回收在后台做，占用行先如实显示「正在回收…」。
    void reclaimNow();
    if (selectedId === id) {
      if (nextId !== null && sessions.some((s) => s.id === nextId)) await pick(nextId);
      else {
        selectedId = null;
        lines = [];
      }
    }
    return 'deleted';
  }

  // ───────── 清空全部
  let clearOpen = $state(false);
  let clearBusy = $state(false);
  let clearNotice = $state('');
  const clearDisabled = $derived(recording || liveAny);

  async function exportAll(): Promise<void> {
    clearBusy = true;
    clearNotice = '';
    try {
      const list = [...sessions].sort((a, b) => b.started_at - a.started_at);
      const parts: string[] = [];
      for (const s of list) {
        const r = await svc.loadSession(s.id);
        // 复用单场 Markdown：总结并入；没有总结的场次不出现空总结段（N-1101）。
        parts.push(
          sessionMarkdown({
            startedAt: s.started_at,
            endedAt: s.ended_at,
            title: displayTitle(s),
            status: s.status ?? '',
            endedReason: s.ended_reason ?? null,
            lastAliveAt: s.last_alive_at ?? null,
            lines: r.lines,
            summary: r.summary?.text ?? null,
          }),
        );
      }
      const day = new Date(now());
      const stamp = `${day.getFullYear()}-${String(day.getMonth() + 1).padStart(2, '0')}-${String(day.getDate()).padStart(2, '0')}`;
      const name = `${t('history.export.all_name')}-${stamp}.md`;
      if (!saveAsFile(name, parts.join('\n\n'), 'text/markdown;charset=utf-8')) clearNotice = t('history.export.all_failed');
    } catch (e) {
      say(friendlyMessage(e), { warn: true });
      clearNotice = t('history.export.all_failed');
    } finally {
      clearBusy = false;
    }
  }

  async function clearAll() {
    clearBusy = true;
    clearNotice = '';
    try {
      await svc.clearAll();
      sessions = [];
      selectedId = null;
      lines = [];
      query = '';
      clearOpen = false;
      picked.clear();
      batchOpen = false;
      await refreshUsage();
    } catch (e) {
      if (isSessionRunning(e)) {
        await refresh(true);
        clearNotice = t('history.running');
      } else {
        say(friendlyMessage(e), { warn: true });
      }
    } finally {
      clearBusy = false;
    }
  }
</script>

<svelte:window onkeydown={onWindowKey} />

{#snippet replayEntry()}
  <Button
    data-testid="hp-replay"
    aria-expanded={replay.showPanel}
    aria-controls="replay-panel"
    onclick={() => void replay.openEntry()}
  >
    {#if replay.entry.key === 'replay.entry.running'}
      {tf('replay.entry.running', { n: String(replay.entry.done) })}
    {:else if replay.entry.key === 'replay.entry.interrupted'}
      {t('replay.entry.interrupted')}
    {:else}
      {t('replay.entry.idle')}
    {/if}
  </Button>
{/snippet}

<section class="flex flex-col" data-testid="history-page">
  {#if loadFailed}
    <Alert tone="warn" class="mb-3" data-testid="history-load-failed">
      {t('history.load_retry')}
      {#snippet actions()}
        <Button size="sm" onclick={() => void refresh(true)}>{t('common.retry')}</Button>
      {/snippet}
    </Alert>
  {/if}

  <ReplayPanel controller={replay} />

  {#if loaded && sessions.length === 0 && !loadFailed}
    <!-- 空库也保留重跑入口：没有历史记录不代表不能回放一个 WAV。 -->
    <div class="mb-3 flex justify-end">{@render replayEntry()}</div>
    <EmptyState compact icon={FileClock} title={t('history.empty.title')} data-testid="hp-empty">
      <!-- 票 20（L4-10）：空库态纵向堆叠——图标 → 标题 → 说明 → 独立按钮，不挤成一行。 -->
      <div class="flex w-full flex-col items-center gap-2" data-testid="hp-empty-stack">
        <p class="m-0 text-small text-[var(--ink-2)]" data-testid="hp-empty-privacy">{t('history.empty.privacy')}</p>
        <p class="m-0 text-small text-[var(--ink-2)]" data-testid="hp-empty-usage">{usageNote}</p>
        {#if reclaimFailed}<p role="status" class="m-0 text-small text-[var(--ink-2)]" data-testid="hp-usage-notice">{t('history.usage.reclaim_failed')}</p>{/if}
        {#if !recording}<Button variant="primary" class="mt-1" data-testid="hp-start" onclick={() => onToggleRecord(true)}>{t('history.empty.start')}</Button>{/if}
      </div>
    </EmptyState>
  {:else if loaded}
    <!-- 页顶：搜索 + 固定可见的清空入口 -->
    <div class="mb-3 flex items-center gap-3" data-testid="hp-head">
      <label class="relative min-w-[140px] flex-1">
        <Search size={14} class="pointer-events-none absolute top-[9px] left-2 text-[var(--ink-2)]" aria-hidden="true" />
        <input
          bind:this={searchEl}
          type="search"
          class="h-8 w-full rounded-[var(--radius-sm)] border border-[var(--line-strong)] bg-[var(--surface)] pr-2 pl-7 text-body text-[var(--ink)] outline-none focus-visible:ring-2 focus-visible:ring-[var(--focus-ring)]"
          aria-label={t('history.search.label')}
          placeholder={t('history.search.placeholder')}
          data-testid="hp-query"
          bind:value={query}
          onkeydown={(e) => {
            if (e.key === 'Escape' && query !== '') {
              e.stopPropagation();
              clearSearch();
            }
          }}
        />
      </label>
      <div class="flex items-center gap-2">
        <span class="whitespace-nowrap text-small text-[var(--ink-2)]" data-testid="hp-usage">{usageNote}</span>
        {@render replayEntry()}
        <Button data-testid="hp-clear-all" disabled={clearDisabled} onclick={() => (clearOpen = !clearOpen)}>{t('history.clear.button')}</Button>
        {#if clearDisabled}<span class="text-small text-[var(--ink-3)]" data-testid="hp-clear-all-live">{t('history.clear.disabled')}</span>{/if}
      </div>
    </div>
    {#if reclaimFailed}<p role="status" class="m-0 mb-3 text-small text-[var(--ink-2)]" data-testid="hp-usage-notice">{t('history.usage.reclaim_failed')}</p>{/if}

    <!-- 票 17：按方案筛场次（列表短标之外的第二层；只看本/云/混源） -->
    <div class="mb-3 flex items-center gap-2" data-testid="hp-scheme-filter">
      <label class="text-small text-[var(--ink-2)]" for="hp-scheme-select">{t('history.scheme.filter')}</label>
      <SelectField
        id="hp-scheme-select"
        aria-label={t('history.scheme.filter')}
        bind:value={schemeFilter}
        data-testid="hp-scheme-select"
      >
        <option value="all">{t('history.scheme.filter.all')}</option>
        <option value="local">{t('history.scheme.filter.local')}</option>
        <option value="cloud">{t('history.scheme.filter.cloud')}</option>
        <option value="mixed">{t('history.scheme.filter.mixed')}</option>
      </SelectField>
      {#if schemeFilter !== 'all' && schemeSessions.length === 0}
        <span class="text-small text-[var(--ink-2)]" data-testid="hp-scheme-empty">{t('history.scheme.filter.empty')}</span>
      {/if}
    </div>

    {#if picked.size > 0}
      <div class="mb-3 flex flex-wrap items-center gap-2 rounded-[var(--radius)] border border-[var(--line)] bg-[var(--surface)] px-3 py-2" data-testid="hp-batch-bar">
        <span class="text-body text-[var(--ink)]" data-testid="hp-batch-count">{tf('history.batch.selected', { n: String(picked.size) })}</span>
        <Button size="sm" variant="danger" disabled={batchBusy} data-testid="hp-batch-delete" onclick={() => { batchOpen = true; batchNotice = ''; }}>{t('history.batch.delete')}</Button>
        <Button size="sm" disabled={batchBusy} data-testid="hp-batch-clear" onclick={clearSelection}>{t('history.batch.cancel')}</Button>
      </div>
    {/if}
    {#if batchOpen && picked.size > 0}
      <div class="mb-3 rounded-[var(--radius-lg)] border border-[var(--accent-danger)] bg-[var(--surface)] px-4 py-3" data-testid="hp-batch-confirm">
        <p class="m-0 text-body text-[var(--ink)]" data-testid="hp-batch-text">{tf('history.batch.confirm', { n: String(picked.size) })}</p>
        <div class="mt-2 flex flex-wrap gap-2">
          <Button size="sm" variant="danger" disabled={batchBusy} data-testid="hp-batch-yes" onclick={() => void removeMany()}>{t('history.batch.yes')}</Button>
          <Button size="sm" disabled={batchBusy} data-testid="hp-batch-cancel" onclick={() => (batchOpen = false)}>{t('history.clear.cancel')}</Button>
        </div>
      </div>
    {/if}
    {#if batchNotice}<p role="status" class="m-0 mb-3 text-small text-[var(--ink-2)]" data-testid="hp-batch-notice">{batchNotice}</p>{/if}

    {#if clearOpen}
      <div class="mb-3 rounded-[var(--radius-lg)] border border-[var(--accent-danger)] bg-[var(--surface)] px-4 py-3" data-testid="hp-clear-confirm">
        <p class="m-0 text-body text-[var(--ink)]" data-testid="hp-clear-text">{tf('history.clear.confirm', { n: String(sessions.length) })}</p>
        <div class="mt-2 flex flex-wrap gap-2">
          <Button size="sm" disabled={clearBusy} data-testid="hp-clear-export" onclick={() => void exportAll()}>{t('history.clear.export_first')}</Button>
          <Button size="sm" variant="danger" disabled={clearBusy} data-testid="hp-clear-yes" onclick={() => void clearAll()}>{t('history.clear.yes')}</Button>
          <Button size="sm" disabled={clearBusy} data-testid="hp-clear-cancel" onclick={() => { clearOpen = false; clearNotice = ''; }}>{t('history.clear.cancel')}</Button>
        </div>
        {#if clearNotice}<p role="status" class="m-0 mt-2 text-small text-[var(--ink-2)]" data-testid="hp-clear-notice">{clearNotice}</p>{/if}
      </div>
    {/if}

    <div class="flex gap-4" data-testid="hp-body">
      <nav aria-label={t('history.list.label')} class="hp-left shrink-0" data-testid="hp-left">
        {#if searchActive && searching && hits === null}
          <p role="status" class="m-0 text-body text-[var(--ink-2)]" data-testid="hp-hits-searching">{t('history.hits.searching')}</p>
        {:else if searchActive && hits !== null && hits.length === 0}
          <div class="flex flex-col items-start gap-2" data-testid="hp-hits-empty">
            <p class="m-0 text-body text-[var(--ink)]">{t('history.search.no_result')}</p>
            <button type="button" class="border-0 bg-transparent p-0 text-small underline" style="color: var(--ink-2)" data-testid="hp-search-clear" onclick={clearSearch}>{t('history.search.clear')}</button>
          </div>
        {:else}
          <div class="hist-list-card" data-testid="hp-list-card">
          {#if groups.today.length > 0}
            <div class="hist-group" data-testid="hp-group-card-today">
              <h3 class="hist-group-title" data-testid="hp-group-today">{t('history.date.today')}</h3>
              <HistoryRecordList sessions={groups.today} selected={selectedId} onSelect={(id) => void pick(id)} {recording} {newestId} onRename={rename} onDelete={removeOne} onStop={() => onToggleRecord(false)} onGenerateSummary={generateFor} onReplacePreview={previewReplace} onReplace={replaceWords} onUndoReplace={undoReplace} {picked} onToggleSelect={toggleSelect} />
            </div>
          {/if}
          {#if groups.yesterday.length > 0}
            <div class="hist-group" data-testid="hp-group-card-yesterday">
              <h3 class="hist-group-title" data-testid="hp-group-yesterday">{t('history.date.yesterday')}</h3>
              <HistoryRecordList sessions={groups.yesterday} selected={selectedId} onSelect={(id) => void pick(id)} {recording} {newestId} onRename={rename} onDelete={removeOne} onStop={() => onToggleRecord(false)} onGenerateSummary={generateFor} onReplacePreview={previewReplace} onReplace={replaceWords} onUndoReplace={undoReplace} {picked} onToggleSelect={toggleSelect} />
            </div>
          {/if}
          {#if groups.months.length > 0}
            <div class="hist-group" data-testid="hp-group-card-earlier">
              <h3 class="hist-group-title" data-testid="hp-group-earlier">{t('history.date.earlier')}</h3>
              {#each groups.months as m (m.key)}
                <div class="hist-month" data-testid="hp-month-group-{m.key}">
                  <button
                    type="button"
                    class="hist-month-toggle"
                    aria-expanded={monthOpen(m)}
                    data-testid="hp-month-{m.key}"
                    onclick={() => toggleMonth(m.key)}
                  >
                    {#if monthOpen(m)}<ChevronDown size={13} aria-hidden="true" />{:else}<ChevronRight size={13} aria-hidden="true" />{/if}
                    {m.label}
                  </button>
                  {#if monthOpen(m)}
                    <HistoryRecordList sessions={m.sessions} selected={selectedId} onSelect={(id) => void pick(id)} {recording} {newestId} onRename={rename} onDelete={removeOne} onStop={() => onToggleRecord(false)} onGenerateSummary={generateFor} onReplacePreview={previewReplace} onReplace={replaceWords} onUndoReplace={undoReplace} {picked} onToggleSelect={toggleSelect} />
                  {/if}
                </div>
              {/each}
            </div>
          {/if}
          </div>
        {/if}
      </nav>

      <div class="hist-detail min-w-0 flex-1" data-testid="hp-detail">
        {#if searchActive && hits !== null && hits.length === 0}
          <EmptyState compact icon={SearchX} title={t('history.search.no_result')} data-testid="hp-detail-no-match">
            <p class="m-0 mb-3 text-small text-[var(--ink-2)]">{t('history.search.right_hint')}</p>
            <Button size="sm" onclick={clearSearch}>{t('history.search.clear')}</Button>
          </EmptyState>
        {:else if selected}
          {#if searchActive}
            <div class="mb-2 flex items-center gap-2" data-testid="hp-hitnav">
              <span class="text-small text-[var(--ink-2)]" data-testid="hp-hit-count">{tf('history.search.count', { n: String(sessionHits.length) })}</span>
              <Button size="sm" disabled={sessionHits.length === 0} data-testid="hp-prev" onclick={() => goMatch(-1)}>{t('history.search.prev')}</Button>
              <Button size="sm" disabled={sessionHits.length === 0} data-testid="hp-next" onclick={() => goMatch(1)}>{t('history.search.next')}</Button>
            </div>
          {/if}
          {#if detailLoading}
            <div class="flex flex-col gap-2" role="status" data-testid="hp-loading" aria-label={t('settings.history.loading')}>
              {#each [0, 1, 2, 3] as i (i)}<div class="h-12 animate-pulse rounded-[var(--radius)] bg-[var(--surface-2)]"></div>{/each}
            </div>
          {:else if detailFailed}
            <Alert tone="warn" data-testid="hp-load-failed">
              {t('history.load_retry')}
              {#snippet actions()}
                <Button size="sm" data-testid="hp-retry" onclick={() => selectedId !== null && void pick(selectedId)}>{t('common.retry')}</Button>
              {/snippet}
            </Alert>
          {:else if selectedLive}
            <div class="mb-2 flex items-center justify-between gap-3" data-testid="hp-live-head">
              <h2 class="m-0 text-title-sm font-semibold text-[var(--ink)]" data-testid="hp-live-title">{tf('history.rec.progress', { n: String(elapsedMin) })}</h2>
              <Button size="sm" disabled={recBusy} data-testid="hp-stop-detail" onclick={() => onToggleRecord(false)}>{t('history.menu.stop')}</Button>
            </div>
            <div class="max-h-[52vh] min-h-[160px] overflow-auto rounded-[var(--radius-lg)] border border-[var(--line)] bg-[var(--surface)]" data-testid="hp-live-lines">
              <HistoryTranscript {lines} sessionStartMs={selected.started_at} markQuery={q} {focusId} colors={speakerColors} editable={false} />
            </div>
          {:else}
            <div class="mb-2 flex flex-wrap items-center justify-between gap-2">
              <h2 class="m-0 text-title-sm font-semibold text-[var(--ink)]" data-testid="hp-summary-title">{t('history.summary.title')}</h2>
              <div class="flex flex-wrap items-center gap-2">
                {#if minutesSnap !== null && minutesSnap.items.length > 0}
                  <Button size="sm" aria-expanded={minutesOpen} data-testid="hp-minutes-toggle" onclick={() => (minutesOpen = !minutesOpen)}>
                    {tf('history.minutes.entry', { n: String(minutesSnap.items.length) })}
                  </Button>
                {/if}
                {#if summary === null && timely.length > 0}
                  <Button size="sm" disabled={copyBusy} data-testid="hp-summary-copy" onclick={() => void copyTimely()}>
                    {copyBusy ? t('history.copy.busy') : t('history.copy.button')}
                  </Button>
                {/if}
                {#if copyNotice !== null}
                  <span
                    role="status"
                    class="text-small {copyFailed ? 'text-[var(--bad)]' : 'text-[var(--ink-2)]'}"
                    data-testid="hp-copy-notice"
                    data-failed={copyFailed ? 'true' : 'false'}>{copyNotice}</span>
                  {#if copyFailed}
                    <Button size="sm" data-testid="hp-copy-retry" onclick={() => void copyTimely()}>{t('history.copy.retry')}</Button>
                  {/if}
                {/if}
                <ExportMenu session={exportSession} loadDay={loadDayExport} bind:open={exportOpen} initialMore={mockQ?.get('more') === '1'} />
              </div>
            </div>
            {#each sessionFacts(selected) as fact (fact.kind)}
              <p class="m-0 mb-2 text-small text-[var(--ink-2)]" data-testid="hp-session-notice" data-fact={fact.kind}>{sessionFactDetail(fact, selected.utt_count)}</p>
            {/each}
            <div class="mb-2" data-testid="hp-interruptions">
              <button
                type="button"
                class="inline-flex items-center gap-1 rounded-sm border-0 bg-transparent p-0 text-small text-[var(--ink-2)] outline-none hover:text-[var(--ink)] focus-visible:ring-2 focus-visible:ring-[var(--focus-ring)]"
                aria-expanded={interruptionsOpen}
                data-testid="hp-interruptions-toggle"
                onclick={() => void toggleInterruptions()}
              >
                {interruptionsOpen ? t('history.interruptions.hide') : t('history.interruptions.show')}
                <span class="inline-flex transition-transform duration-150" class:rotate-90={interruptionsOpen} aria-hidden="true"><ChevronRight size={13} /></span>
              </button>
              {#if interruptionsOpen}
                {#if interruptionsBusy}
                  <p class="m-0 mt-1 text-small text-[var(--ink-2)]" role="status" data-testid="hp-interruptions-loading">{t('history.interruptions.loading')}</p>
                {:else if interruptions.length === 0}
                  <p class="m-0 mt-1 text-small text-[var(--ink-2)]" data-testid="hp-interruptions-none">{t('history.interruptions.none')}</p>
                {:else}
                  <ul class="m-0 mt-1 flex list-none flex-col gap-1 p-0" data-testid="hp-interruptions-list">
                    {#each interruptions as it (it.kind + ':' + it.at + ':' + (it.utterance_id ?? ''))}
                      <li class="flex flex-wrap items-center gap-2 text-small text-[var(--ink-2)]" data-testid="hp-interruption-row" data-kind={it.kind}>
                        <span class="font-medium text-[var(--ink)]">{interruptionKindLabel(it.kind)}</span>
                        <span class="tabular-nums">{clock(it.at)}</span>
                        {#if it.kind === 'abnormal' && it.from !== null}
                          <span class="tabular-nums">{it.to === null ? tf('history.interruptions.from', { from: clock(it.from) }) : tf('history.interruptions.range', { from: clock(it.from), to: clock(it.to) })}</span>
                        {/if}
                        {#if it.utterance_id !== null}
                          <button type="button" class="border-0 bg-transparent p-0 text-small text-[var(--ink-2)] underline" data-testid="hp-interruption-jump" onclick={() => jumpToLine(it.utterance_id!)}>{t('history.interruptions.jump')}</button>
                        {/if}
                      </li>
                    {/each}
                  </ul>
                {/if}
              {/if}
            </div>
            {#if minutesOpen && minutesSnap !== null}
              <div class="mb-3" data-testid="hp-minutes">
                {#if minutesFailed}
                  <Alert tone="warn" data-testid="hp-minutes-failed">
                    {t('minutes.load_failed')}
                    {#snippet actions()}
                      <Button size="sm" data-testid="hp-minutes-retry" onclick={() => void reloadMinutes()}>{t('common.retry')}</Button>
                    {/snippet}
                  </Alert>
                {:else}
                  <MinutesPanel
                    sessionId={selected.id}
                    items={minutesSnap.items}
                    topics={minutesSnap.topics}
                    title={selected.title}
                    titleDisplay={displayTitle(selected)}
                    round={minutesSnap.round}
                    lines={sourceLines}
                    enabled={minutesSnap.enabled}
                    live={minutesSnap.live}
                    failStreak={minutesSnap.failStreak}
                    readOnly={readOnly}
                    emptyMode="ended"
                    onEdit={(id, text) => svc.editMinutesItem(id, text)}
                    onPin={(id, pinned) => svc.pinMinutesItem(id, pinned)}
                    onDelete={(id) => svc.deleteMinutesItem(id)}
                    onRenameTitle={(title) => rename(selected.id, title)}
                    onTopicRename={(id, title) => renameTopic(selected.id, id, title)}
                    onTopicDelete={(id) => deleteTopic(selected.id, id)}
                    onExport={(f) => svc.exportMinutes(selected.id, f)}
                  />
                {/if}
              </div>
            {/if}
            <SummaryCard
              sessionId={selected.id}
              {summary}
              {timely}
              {lines}
              {provider}
              generating={genBusy}
              failed={genFailed}
              bind:panel={genPanel}
              bind:prompt={genPrompt}
              onGenerate={(p) => void generate(p)}
              onJump={jumpToLine}
            />
            <div class="mt-3">
              <button
                type="button"
                class="inline-flex items-center gap-1 rounded-sm border-0 bg-transparent p-0 text-small text-[var(--ink-2)] outline-none hover:text-[var(--ink)] focus-visible:ring-2 focus-visible:ring-[var(--focus-ring)]"
                aria-expanded={transcriptOpen}
                data-testid="hp-transcript-toggle"
                onclick={() => (transcriptOpen = !transcriptOpen)}
              >
                {transcriptOpen ? t('history.transcript.hide') : t('history.transcript.show')}
                <span class="inline-flex transition-transform duration-150" class:rotate-90={transcriptOpen} aria-hidden="true"><ChevronRight size={13} /></span>
              </button>
            </div>
            {#if transcriptOpen}
              <div class="mt-2 max-h-[46vh] min-h-[160px] overflow-auto rounded-[var(--radius-lg)] border border-[var(--line)] bg-[var(--surface)]">
                <HistoryTranscript {lines} sessionStartMs={selected.started_at} markQuery={q} {focusId} colors={speakerColors} editable onSave={saveLine} onUndo={undoLine} />
              </div>
            {/if}
          {/if}
        {:else}
          <EmptyState compact icon={FileClock} title={t('history.pick')} data-testid="hp-pick" />
        {/if}
      </div>
    </div>
    {#if selected && spkReady}
      <div class="mt-4">
        <SpeakersSection
          bind:open={spkOpen}
          data={spkData}
          {ops}
          sessionId={selectedId}
          {diarOn}
          {recording}
          running={selectedRunning}
          hasRecord={selected !== null}
          style={spkStyle}
          colors={speakerColors}
          onToggleDiar={toggleDiar}
          onStartRecord={() => onToggleRecord(true)}
          onChanged={speakersChanged}
        />
      </div>
    {/if}
    {#if inline}<p role="status" class="m-0 mt-2 text-small text-[var(--ink-2)]" data-testid="hp-inline">{inline}</p>{/if}
  {/if}
</section>

<style>
  .hp-left {
    width: 300px;
  }
  @media (max-width: 800px) {
    .hp-left {
      width: 220px;
    }
  }
  /* Session list card: single card for the whole column with today/yesterday/earlier dividers. */
  .hist-list-card {
    overflow: hidden;
    border: 1px solid var(--line);
    border-radius: var(--radius-lg);
    background: var(--surface);
  }
  .hist-group + .hist-group {
    border-top: 1px solid var(--line);
  }
  .hist-detail {
    border: 1px solid var(--line);
    border-radius: var(--radius-lg);
    background: var(--surface);
    padding: 16px;
  }
  .hist-group-title {
    margin: 0;
    padding: 8px 16px;
    border-bottom: 1px solid var(--line);
    font-size: var(--fs-small, 12px);
    font-weight: 500;
    color: var(--ink-2);
  }
  .hist-group :global([data-testid='hp-list']) {
    padding: 6px;
  }
  .hist-month + .hist-month {
    border-top: 1px solid var(--line);
  }
  .hist-month-toggle {
    display: flex;
    width: 100%;
    align-items: center;
    gap: 4px;
    padding: 6px 16px;
    border: 0;
    background: transparent;
    color: var(--ink-2);
    font-size: var(--fs-small, 12px);
    text-align: left;
    cursor: pointer;
    transition: background-color 140ms ease, color 140ms ease;
  }
  .hist-month-toggle:hover {
    /* 统一用既有中性叠色令牌（令牌 §2.4：surface 上 hover 6%），不再自造 4% 底。 */
    background: var(--mute-soft);
    color: var(--ink);
  }
  .hist-month-toggle:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: -2px;
  }
  @media (prefers-reduced-motion: reduce) {
    .hist-month-toggle {
      transition: none;
    }
  }
</style>
