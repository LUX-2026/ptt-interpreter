<script lang="ts">
  import { onMount } from 'svelte';
  import Alert from '$lib/components/Alert.svelte';
  import Button from '$lib/components/Button.svelte';
  import Card from '$lib/components/Card.svelte';
  import EmptyState from '$lib/components/EmptyState.svelte';
  import SelectField from '$lib/components/SelectField.svelte';
  import FileText from '@lucide/svelte/icons/file-text';
  import Switch from '$lib/components/Switch.svelte';
  import { t, tf } from '$lib/i18n';
  import { friendlyMessage } from '$lib/privacy/logic';
  import { LANG_OPTIONS } from '$lib/settings/languages';
  import { getPath } from '$lib/settings/logic';
  import { realSettingsServices } from '$lib/settings/services';
  import { sessionTitle } from '$lib/settings/history/logic';
  import { displayTitle } from '$lib/history/logic';
  import { getReadOnlyInfo } from '$lib/read-only';
  import type { SessionSummary } from '$lib/settings/history/types';
  import MinutesPanel from './MinutesPanel.svelte';
  import { createMinutesServices, type MinutesApi, type MinutesSnapshot } from './services';
  import type { SourceLine } from './types';

  // 纪要标签页（02 §6.6，D9）：顶卡（开关+一行摘要+费用/数据去向）→ 状态条 → 分组列表 → 导出行。
  // 开关「生成会议纪要」= `llm.tasks.minutes.enabled` 的唯一主位置（默认关）；间隔/语言在 设置 → 翻译与语言 → 纪要。
  // 选一场（默认：正在开的，否则最近一场）→ 读纪要与来源句 → 进行中每 5 秒轮询（`round` 去重，旧快照由 MinutesPanel 丢弃）。
  let {
    api,
    pollMs = 5000,
    enabled: enabledProp,
    recording,
    onStartRecord,
    onGoSettings,
    onViewInTalk,
  }: {
    /** 测试注入：纪要开关的初值（缺省读配置）。 */
    enabled?: boolean;
    api?: MinutesApi;
    pollMs?: number;
    /** 记录开关现状（首页同一个）。 */
    recording?: boolean;
    onStartRecord?: () => void;
    onGoSettings?: () => void;
    /** 来源句「在对话中查看」：切到对话标签并定位（记录 id + 句 id）。 */
    onViewInTalk?: (session: number, utt: number) => void;
  } = $props();

  const svc = $derived(createMinutesServices(api));

  // ───────── 顶卡：开关 + 摘要（读配置）
  let on = $state(false);
  const langName = (c: string) => LANG_OPTIONS.find((o) => o.code === c)?.name ?? c;
  let intervalMin = $state(5);
  let langCfg = $state('follow_subtitle');
  // 数据去向（N-711）：读与隐私页同一个事实源 `get_data_flow`，不按配置猜；读不到先不写死。
  let flow = $state<'local' | 'cloud' | null>(null);
  let toggleFailed = $state<string | null>(null);

  onMount(() => {
    if (enabledProp !== undefined) on = enabledProp;
    readOnly = getReadOnlyInfo() !== null;
    void init();
    void svc
      .dataFlow()
      .then((f) => (flow = f))
      .catch(() => {});
    void realSettingsServices
      .loadConfig()
      .then((c) => {
        if (enabledProp === undefined) on = getPath(c, 'llm.tasks.minutes.enabled') === true;
        const iv = getPath(c, 'llm.tasks.minutes.interval_min');
        if (typeof iv === 'number') intervalMin = iv;
        const l = getPath(c, 'llm.tasks.minutes.lang');
        if (typeof l === 'string') langCfg = l;
      })
      .catch(() => {});
  });

  async function toggle(next: boolean) {
    toggleFailed = null;
    try {
      await realSettingsServices.patch('llm.tasks.minutes.enabled', next);
      on = next;
    } catch (e) {
      toggleFailed = friendlyMessage(e);
    }
  }

  const summary = $derived(
    langCfg === 'follow_subtitle' ? tf('minutes.summary', { n: String(intervalMin) }) : tf('minutes.summary_lang', { n: String(intervalMin), lang: langName(langCfg) }),
  );

  // ───────── 数据
  let sessions = $state<SessionSummary[]>([]);
  let sessionId = $state<number | null>(null);
  let snap = $state<MinutesSnapshot | null>(null);
  let sourceLines = $state<SourceLine[]>([]);
  let loaded = $state(false);
  let failed = $state(false);
  /** 启动期只读（数据来自更新版本 / 迁移失败）：隐藏改名与整理入口。 */
  let readOnly = $state(false);
  let seq = 0;

  const currentSession = $derived(sessions.find((s) => s.id === sessionId) ?? null);
  const currentTitle = $derived(currentSession?.title ?? null);
  const currentTitleDisplay = $derived(currentSession ? displayTitle(currentSession) : '');
  // 会议刚结束后的“收尾补轮询”（P3-v2-07-3）：结束时会再做最后一轮纪要（flush），它比“会议结束”事件晚几秒落库；
  // live 一变成 false 就再轮询一小段时间，纪要有新一轮（round 变大）或超时就停。
  const SETTLE_MS = 30_000;
  let settling = $state(false);
  let settleRound = 0;
  let settleTimer: ReturnType<typeof setTimeout> | undefined;
  $effect(() => () => clearTimeout(settleTimer));

  async function init() {
    try {
      sessions = [...(await svc.listSessions())].sort((a, b) => b.started_at - a.started_at);
      failed = false;
    } catch {
      failed = true;
    }
    loaded = true;
    if (sessionId === null) sessionId = sessions[0]?.id ?? null;
  }

  async function load(id: number, withLines: boolean) {
    const my = ++seq;
    try {
      const s = await svc.get(id);
      if (my !== seq) return;
      if (snap?.live && !s.live) {
        settling = true;
        settleRound = s.round;
        clearTimeout(settleTimer);
        settleTimer = setTimeout(() => (settling = false), SETTLE_MS);
      } else if (settling && s.round > settleRound) {
        settling = false;
      }
      snap = s;
      failed = false;
      if (withLines) {
        const d = await svc.sourceLines(id);
        if (my === seq) sourceLines = d;
      }
    } catch {
      if (my === seq) failed = true;
    }
  }

  // 换会议：整页重读（含来源句）。
  $effect(() => {
    const id = sessionId;
    if (id === null) {
      snap = null;
      return;
    }
    snap = null;
    sourceLines = [];
    void load(id, true);
  });

  // ── 会议标题 / 话题维护（SPEC-MT-02）：先写库，再按库里的结果刷新快照 ──
  async function renameTitle(title: string | null) {
    if (sessionId === null) return;
    const s = await svc.renameSession(sessionId, title);
    sessions = sessions.map((x) => (x.id === sessionId ? { ...x, title: s.title } : x));
  }
  async function renameTopic(topicId: number, title: string) {
    if (sessionId === null) return;
    await svc.renameTopic(sessionId, topicId, title);
    await load(sessionId, false);
  }
  async function deleteTopic(topicId: number) {
    if (sessionId === null) return;
    await svc.deleteTopic(sessionId, topicId);
    await load(sessionId, false);
  }

  // 会议进行中轮询；刚结束的一小段时间里（settling）也轮询，等最后一轮纪要落库。
  $effect(() => {
    const id = sessionId;
    const live = snap?.live === true;
    if (id === null || !(live || settling)) return;
    const timer = setInterval(() => void load(id, false), pollMs);
    return () => clearInterval(timer);
  });

  const working = $derived(settling || (snap?.live === true && on && (snap?.items.length ?? 0) === 0 && recording !== false));
</script>

<section class="flex flex-col gap-3" data-testid="minutes-screen">
  <!-- 顶卡：开关是纪要开关的唯一主位置 -->
  <Card data-testid="minutes-top-card">
    <div class="flex items-start gap-3">
      <div class="min-w-0 flex-1">
        <b class="text-body">{t('minutes.title')}</b>
        {#if on}
          <div class="mt-1 text-body text-[var(--ink-2)]" data-testid="minutes-summary">
            {summary}
            {#if onGoSettings}<button type="button" class="ml-1 border-0 bg-transparent p-0 underline" style="color: var(--accent)" data-testid="minutes-go-settings" onclick={onGoSettings}>{t('minutes.go_settings')}</button>{/if}
          </div>
          <div class="mt-1 text-small text-[var(--ink-2)]" data-testid="minutes-cost">{tf('minutes.cost_unknown', { n: String(intervalMin) })}</div>
          <div class="mt-1 text-small text-[var(--ink-2)]" data-testid="minutes-flow">{flow === 'local' ? t('minutes.flow.local') : flow === 'cloud' ? t('minutes.flow.cloud') : t('minutes.flow.unknown')}</div>
        {:else}
          <div class="mt-1 text-body text-[var(--ink-2)]">{t('minutes.desc')}</div>
        {/if}
        {#if toggleFailed}<p role="alert" class="m-0 mt-1 text-small" style="color: var(--bad)" data-testid="minutes-toggle-failed">{toggleFailed}</p>{/if}
      </div>
      <Switch id="minutes-enabled" data-testid="minutes-enabled" label={t('minutes.switch')} checked={on} controlled onchange={(v) => void toggle(v)} />
    </div>
  </Card>

  {#if working}
    <p role="status" class="m-0 text-body text-[var(--ink-2)]" data-testid="minutes-working">{t('minutes.status.working')}</p>
  {/if}

  {#if failed}
    <Alert tone="warn" data-testid="minutes-load-failed">
      {t('minutes.load_failed')}
      {#snippet actions()}
        <Button size="sm" onclick={() => (sessionId === null ? void init() : void load(sessionId, true))}>{t('common.retry')}</Button>
      {/snippet}
    </Alert>
  {/if}

  {#if !on}
    <EmptyState compact icon={FileText} title={t('minutes.off')} data-testid="minutes-off" />
  {:else}
    {#if loaded && sessions.length === 0 && !failed}
      <EmptyState compact icon={FileText} title={t('minutes.session.none')} data-testid="minutes-no-session" />
    {/if}

    {#if sessions.length > 0}
      <label class="flex items-center gap-2 text-body">
        {t('minutes.session.label')}
        <SelectField
          class="w-auto min-w-[12rem]"
          data-testid="minutes-session"
          value={String(sessionId)}
          onchange={(e) => (sessionId = Number((e.currentTarget as HTMLSelectElement).value))}
          options={sessions.map((s) => ({ value: String(s.id), label: sessionTitle(s) }))}
        />
      </label>
      {#if sessionId !== null && snap === null && !failed}
        <p role="status" class="m-0 text-body text-[var(--ink-2)]" data-testid="minutes-loading">{t('minutes.loading')}</p>
      {:else if sessionId !== null && snap !== null}
        <MinutesPanel
          sessionId={sessionId}
          items={snap?.items ?? []}
          topics={snap?.topics ?? []}
          title={currentTitle}
          titleDisplay={currentTitleDisplay}
          round={snap?.round ?? 0}
          lines={sourceLines}
          enabled={on}
          live={snap?.live ?? false}
          readOnly={readOnly}
          failStreak={snap?.failStreak ?? 0}
          emptyMode={snap?.live ? 'live' : 'ended'}
          {intervalMin}
          {recording}
          {onStartRecord}
          onViewLine={onViewInTalk ? (u) => onViewInTalk?.(sessionId as number, u) : undefined}
          onRefresh={svc.refresh}
          onRenameTitle={renameTitle}
          onTopicRename={renameTopic}
          onTopicDelete={deleteTopic}
          onEdit={svc.edit}
          onPin={svc.pin}
          onDelete={svc.remove}
          onExport={(f) => svc.exportText(sessionId as number, f)}
        />
      {/if}
    {/if}
  {/if}
</section>
