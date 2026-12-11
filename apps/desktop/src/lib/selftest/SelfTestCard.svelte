<script lang="ts" module>
  import HelpTip from '$lib/components/HelpTip.svelte';
  /** `status` = 状态与诊断页里的“整体状态 + 一键体检”精简版：只给结论与体检按钮，修复项/配合项/细节/导出由状态页各分区承载（lib/status）。 */
  export type SelfTestMode = 'prep' | 'diag' | 'wizard' | 'status';
</script>

<script lang="ts">
  // 自测卡（02 §4；07 §D3/§D5）：会前准备页 `prep`、设置·高级·诊断内嵌 `diag`、向导末步 `wizard` 三处承载同一张卡、同一个 store（同一 run_id）。
  // 原则：软件自己测软件，全自动，不让用户勾选；结论先行（不是 ✓/✗ 清单）、真实进度（只显示后端给的读数，无数据不渲染）、细节折叠；
  // 软件测不了的只给文字提示，绝不显示成通过；`unverified` = “无法确认”（不标红，给文字指引）。
  import { tick } from 'svelte';
  import Button from '$lib/components/Button.svelte';
  import Alert from '$lib/components/Alert.svelte';
  import LevelMeter from '$lib/components/LevelMeter.svelte';
  import PipelineProgress from '$lib/components/PipelineProgress.svelte';
  import CircleCheck from '@lucide/svelte/icons/circle-check';
  import CircleQuestionMark from '@lucide/svelte/icons/circle-question-mark';
  import CircleX from '@lucide/svelte/icons/circle-x';
  import ClipboardCheck from '@lucide/svelte/icons/clipboard-check';
  import LoaderCircle from '@lucide/svelte/icons/loader-circle';
  import TriangleAlert from '@lucide/svelte/icons/triangle-alert';
  import type { SelftestExplain } from '$lib/bindings';
  import DiagExportBox from '$lib/privacy/DiagExportBox.svelte';
  import ExplainList from './ExplainList.svelte';
  import { t, tf, type MessageKey } from '$lib/i18n';
  import { MIC_TAG_KEY, micTag } from '$lib/home/logic';
  import { getSelfTestStore, type EnterMode, type SelfTestStore } from './store.svelte';
  import { tauriSelfTestActions, type SelfTestActions } from './actions';
  import {
    STAGE_IDS,
    STAGE_LABEL,
    STATE_WORD,
    currentStage,
    dbToLevel,
    deriveView,
    fixedLine,
    issueView,
    nodeStages,
    parseAction,
    unverifiedStages,
    vmicReadout,
    whenLabel,
    type ParsedAction,
    type StageId,
  } from './logic';

  let {
    mode,
    entry = undefined,
    store = getSelfTestStore(),
    actions = undefined,
    navigate = undefined,
    now = () => new Date(),
  }: {
    mode: SelfTestMode;
    /** 进入策略；缺省：prep=今天无结果才自动开始，diag=不自动，wizard=首次自动运行。变化时重新套用（如已在会前准备页再点“自测”入口）。 */
    entry?: { auto: EnterMode; nonce?: number } | undefined;
    store?: SelfTestStore;
    /** 主按钮的真实命令（测试注入替身；缺省=生产接线）。 */
    actions?: SelfTestActions;
    /** 去某个设置页：主窗口传窗内导航；其他窗口缺省走 `quick_open_main`。 */
    navigate?: (route: string) => void;
    now?: () => Date;
  } = $props();

  const act: SelfTestActions = $derived(actions ?? tauriSelfTestActions(navigate));

  $effect(() => store.attach());

  // 进入即按策略开始（`?selftest=run` = now；已在运行则加入同一 run_id，store.enter 里处理）
  $effect(() => {
    const e = entry ?? { auto: mode === 'wizard' ? 'wizard' : mode === 'diag' ? 'never' : 'if_stale' };
    void store.enter(e.auto);
  });

  const view = $derived(deriveView({ running: store.running, rejected: store.rejected, result: store.result, stages: store.stages }));
  const result = $derived(store.result);
  const issues = $derived(result ? result.issues.map(issueView) : []);
  const primary = $derived(issues[0] ?? null);
  const nodes = $derived(nodeStages(result, store.stages, store.running));
  const cur = $derived(currentStage(store.stages));
  const stageName = $derived(cur ? t(STAGE_LABEL[cur.id]) : '');
  const runSummary = $derived(cur ? tf('selftest.running.aria', { stage: stageName, k: String(cur.k) }) : t('selftest.running.title'));
  const unv = $derived<StageId[]>(result ? unverifiedStages(result, store.stages) : []);
  const fixLine = $derived(result ? fixedLine(result.fixes) : null);
  const when = $derived(result ? whenLabel(result.at, now()) : '');

  // 运行中读数：① 真实底噪电平；② 写端指标（没有电平，永不画条）。无数据整条不渲染。
  const micDb = $derived(store.stages['mic']?.level_dbfs ?? null);
  const outReadout = $derived(vmicReadout(store.stages['out']));

  // 结果出现时把焦点移到主按钮（无则 [重新自测]）；仅对“本卡亲眼看着跑完”的一轮生效，避免页面一打开就抢焦点
  let prevView: string = '';
  let titleEl = $state<HTMLElement | null>(null);
  let btnRow = $state<HTMLElement | null>(null);
  $effect(() => {
    const v = view;
    const was = prevView;
    prevView = v;
    if (was === 'running' && v !== 'running') void tick().then(() => (btnRow?.querySelector<HTMLElement>('[data-testid="selftest-primary"], [data-testid="selftest-rerun"]') ?? titleEl)?.focus());
  });
  // 症状入口（entry.auto === 'now'）：卡置顶并获焦
  $effect(() => {
    if (entry?.auto === 'now') void tick().then(() => titleEl?.focus());
  });

  const iconTone = $derived(
    view === 'ok' || view === 'fixed' ? 'var(--ok)' : view === 'step' || view === 'unverified' ? 'var(--warn)' : view === 'fail' ? 'var(--bad)' : 'var(--accent)',
  );

  const title = $derived.by(() => {
    switch (view) {
      case 'none':
        return t('selftest.none.title');
      case 'stopped':
        return t('selftest.none.stopped');
      case 'running':
        return t('selftest.running.title');
      case 'ok':
      case 'fixed':
        return t('selftest.ok.title');
      case 'unverified':
        return t('selftest.unverified.title');
      case 'step':
        return primary ? tf('selftest.step.title', { problem: primary.problem }) : t('selftest.step.title_unknown');
      default: {
        const st = failStage();
        return st ? tf('selftest.fail.title', { stage: st }) : t('selftest.fail.title_unknown');
      }
    }
  });

  function failStage(): string | null {
    const s = issues[0]?.stage;
    if (s && (STAGE_IDS as readonly string[]).includes(s)) return t(STAGE_LABEL[s as StageId]);
    const bad = STAGE_IDS.find((id) => store.stages[id]?.state === 'bad');
    return bad ? t(STAGE_LABEL[bad]) : null;
  }

  const unverifiedKey = (s: StageId): MessageKey =>
    s === 'out' ? 'selftest.unverified.out' : s === 'listen' ? 'selftest.unverified.listen' : 'selftest.unverified.other';

  // 主按钮 / 次级办法
  const busy = $derived(store.busy !== null);
  async function runPrimary() {
    if (primary) await store.runAction(primary.action, primary.id, act);
  }
  async function runAlt(a: ParsedAction, id: string) {
    await store.runAction(a, id, act);
  }
  async function resumeAndTest() {
    await store.runAction({ kind: 'resume_and_test' }, 'stopped', act);
  }

  // 复制名称（§4.7）：复制后按钮变「已复制 ✓」2 秒；复制失败=提示手动输入
  let copied = $state<'idle' | 'ok' | 'fail'>('idle');
  let copyTimer: ReturnType<typeof setTimeout> | undefined;
  async function copyName() {
    try {
      await navigator.clipboard.writeText(t('prep.mic.name'));
      copied = 'ok';
    } catch {
      copied = 'fail';
    }
    clearTimeout(copyTimer);
    copyTimer = setTimeout(() => (copied = 'idle'), 2000);
  }
  $effect(() => () => clearTimeout(copyTimer));

  // 现在探测翻译（N-813）：体检只读日志里最近一次结果；想确认“此刻能不能连”时显式发一句（耗一次额度）。
  let probing = $state(false);
  let probe = $state<{ ok: boolean; text: string } | null>(null);
  async function probeTranslate() {
    if (probing) return;
    probing = true;
    probe = null;
    try {
      const r = await act.probeTranslate();
      probe = r.ok
        ? { ok: true, text: tf('selftest.translate.ok', { ms: String(r.ms) }) }
        : { ok: false, text: tf('selftest.translate.fail', { why: r.error?.user_message ?? t('selftest.translate.fail_unknown') }) };
    } catch {
      probe = { ok: false, text: t('selftest.translate.fail_unknown') };
    } finally {
      probing = false;
    }
  }

  // 每一步的人话解释（测了什么/依据/原因/要不要你配合）：事实现读自引擎同一个事实接口（`selftest_explain`）。
  let explain = $state<SelftestExplain | null>(null);
  $effect(() => {
    void result;
    if (!store.running) void act.explain().then((e) => (explain = e));
  });
  async function runExplainAction(a: { action: string }, stage: string) {
    await store.runAction(parseAction(a.action), `explain:${stage}`, act);
  }

  const stageWord = (id: StageId): string => {
    const s = store.stages[id]?.state ?? (result ? (result.issues.some((i) => i.stage === id) ? 'bad' : result.unverified.includes(id) ? 'unverified' : 'ok') : 'pending');
    return t(STATE_WORD[s] ?? 'selftest.state.pending');
  };
  const lastLine = $derived(result ? tf('selftest.last', { when, result: t(MIC_TAG_KEY[micTag(result)]) }) : null);
  const slim = $derived(mode === 'status');
  const showExt = $derived(!slim && (view === 'ok' || view === 'fixed' || view === 'unverified'));
  const showResultTail = $derived(view !== 'none' && view !== 'running' && view !== 'stopped');
</script>

<section
  class="rounded-[var(--radius-lg)] border border-[var(--line)] bg-[var(--surface)] p-5 shadow-[var(--shadow-card)]"
  data-testid="selftest-card"
  data-mode={mode}
  data-view={view}
  data-run-id={store.runId ?? undefined}
  aria-busy={view === 'running' || busy}
>
  <div class="flex items-start gap-4">
    <span
      class="flex h-10 w-10 shrink-0 items-center justify-center rounded-full"
      style:background="color-mix(in srgb, {iconTone} 14%, transparent)"
      style:color={iconTone}
      aria-hidden="true"
      data-testid="selftest-icon"
    >
      {#if view === 'running' || busy}
        <LoaderCircle size={22} class="motion-safe:animate-spin" />
      {:else if view === 'ok' || view === 'fixed'}
        <CircleCheck size={22} />
      {:else if view === 'step'}
        <TriangleAlert size={22} />
      {:else if view === 'unverified'}
        <CircleQuestionMark size={22} />
      {:else if view === 'fail'}
        <CircleX size={22} />
      {:else}
        <ClipboardCheck size={22} />
      {/if}
    </span>

    <div class="min-w-0 flex-1">
      <h2 class="m-0 text-lead leading-7 font-semibold" tabindex="-1" bind:this={titleEl} data-testid="selftest-title">{title}</h2>

      {#if mode !== 'wizard' && !slim && showResultTail}
        <p class="mt-1 mb-0 text-body text-[var(--ink-2)]" data-testid="selftest-intro">{t('selftest.intro')}<HelpTip text={t('selftest.intro.tip')} testid="selftest-intro-tip" /></p>
      {/if}

      <!-- ── 各态正文 ── -->
      {#if view === 'none' || view === 'stopped'}
        <p class="mt-1 mb-0 text-body text-[var(--ink-2)]" data-testid="selftest-desc">{t('selftest.none.desc')}<HelpTip text={t('selftest.none.desc.tip')} testid="selftest-none-tip" /></p>
      {:else if view === 'running'}
        <p class="mt-1 mb-0 text-body text-[var(--ink-2)]" data-testid="selftest-desc">
          {cur ? tf('selftest.running.desc', { stage: stageName, k: String(cur.k) }) : t('selftest.running.title')}<HelpTip text={t('selftest.running.desc.tip')} testid="selftest-running-tip" />
        </p>
        {#if mode === 'wizard'}<p class="mt-1 mb-0 text-body text-[var(--ink-2)]" data-testid="selftest-wizard-hint">{t('selftest.running.wizard')}</p>{/if}
        <div class="mt-3"><PipelineProgress stages={nodes} summary={runSummary} /></div>
        {#if cur?.id === 'mic' && micDb !== null}
          <div class="mt-3" data-testid="selftest-live-mic">
            <LevelMeter level={dbToLevel(micDb)} label={t('selftest.stage.input')} readout={tf('selftest.level', { db: String(Math.round(micDb)) })} />
          </div>
        {/if}
        {#if cur?.id === 'out' && outReadout}
          <p class="mt-3 mb-0 text-body text-[var(--ink-2)]" data-testid="selftest-live-out">{outReadout}</p>
        {/if}
      {:else if view === 'ok' || view === 'fixed'}
        <p class="mt-1 mb-0 text-body text-[var(--ink-2)]" data-testid="selftest-desc">{tf('selftest.ok.desc', { when })}<HelpTip text={t('selftest.ok.desc.tip')} testid="selftest-ok-tip" /></p>
        {#if fixLine}<p class="mt-1 mb-0 text-body" data-testid="selftest-fixed">{fixLine}</p>{/if}
        <p class="mt-1 mb-0 text-small text-[var(--ink-2)]" data-testid="selftest-speak-proof">{t('selftest.ok.speak_proof')}</p>
      {:else if view === 'unverified'}
        {#each unv as s (s)}
          <p class="mt-1 mb-0 text-body text-[var(--ink-2)]" data-testid="selftest-unverified-{s}">{explain?.stages.find((x) => x.stage === s && x.state === 'unverified')?.reason ?? t(unverifiedKey(s))}{#if s === 'out'}<HelpTip text={t('selftest.unverified.out.tip')} testid="selftest-unverified-out-tip" />{/if}</p>
        {/each}
        <p class="mt-1 mb-0 text-body font-medium" data-testid="selftest-unverified-tail">{t('selftest.unverified.tail')}</p>
        {#if fixLine}<p class="mt-1 mb-0 text-body" data-testid="selftest-fixed">{fixLine}</p>{/if}
        <p class="mt-1 mb-0 text-small text-[var(--ink-2)]" data-testid="selftest-speak-proof">{t('selftest.ok.speak_proof')}</p>
      {:else if view === 'step'}
        {#if !slim && primary?.where}<p class="mt-1 mb-0 text-body text-[var(--ink-2)]" data-testid="selftest-where">{tf('selftest.step.where', { where: primary.where })}</p>{/if}
        {#if busy}<p class="mt-1 mb-0 text-body text-[var(--ink-2)]" data-testid="selftest-busy" role="status">{t('selftest.busy')}</p>{/if}
        {#if !slim && issues.length > 1}<p class="mt-1 mb-0 text-body text-[var(--ink-2)]" data-testid="selftest-more">{tf('selftest.step.more', { n: String(issues.length - 1) })}</p>{/if}
        {#if !slim && primary?.alt}
          <details class="mt-2 text-body" data-testid="selftest-alt">
            <summary class="cursor-pointer text-[var(--ink-2)]">{t('selftest.alt.title')}</summary>
            <div class="mt-2">
              <Button size="sm" disabled={busy} onclick={() => primary?.alt && void runAlt(primary.alt.action, `${primary.id}:alt`)} data-testid="selftest-alt-btn">{primary.alt.label}</Button>
            </div>
          </details>
        {/if}
      {:else if view === 'fail'}
        <p class="mt-1 mb-0 text-body text-[var(--ink-2)]" data-testid="selftest-desc">{tf('selftest.fail.desc', { reason: primary?.problem ?? t('selftest.fail.reason_unknown') })}</p>
      {/if}

      <!-- 顶部结论：发生了什么 → 为什么 → 你要做什么（取自解释接口，依据与引擎同源） -->
      {#if !slim && explain && showResultTail && view !== 'ok' && view !== 'fixed'}
        <dl class="mt-3 mb-0 rounded-[var(--radius)] border border-[var(--line)] p-3 text-body" data-testid="selftest-headline" data-state={explain.headline.state}>
          <dt class="font-medium">{t('selftest.explain.what')}</dt>
          <dd class="m-0 mb-1" data-testid="selftest-headline-what">{explain.headline.what}</dd>
          <dt class="font-medium">{t('selftest.explain.why')}</dt>
          <dd class="m-0 mb-1 text-[var(--ink-2)]" data-testid="selftest-headline-why">{explain.headline.why}</dd>
          <dt class="font-medium">{t('selftest.explain.todo')}</dt>
          <dd class="m-0" data-testid="selftest-headline-todo">{explain.headline.todo}</dd>
        </dl>
      {/if}

      <!-- 结果态：一行低调的 5 节点细条（只给问题/未确认节点着色，不逐个打勾）；点着色节点展开细节 -->
      {#if showResultTail}
        <div class="mt-3" data-testid="selftest-strip"><PipelineProgress stages={nodes} compact summary={t('selftest.details')} onselect={() => {}} /></div>
      {/if}

      <!-- 会议软件里的一处设置（§4.7）：同卡内、只出现一次 -->
      {#if showExt}
        <div class="mt-4 rounded-[var(--radius)] border border-[var(--warn)] bg-[var(--warn-soft)] p-3" data-testid="selftest-ext">
          <p class="m-0 text-body font-medium">{t('selftest.ext.title')}</p>
          <div class="mt-2 flex flex-wrap items-center gap-2">
            <span class="text-body">{tf('selftest.ext.pick', { name: t('prep.mic.name') })}</span>
            <Button size="sm" onclick={() => void copyName()} data-testid="selftest-copy">{copied === 'ok' ? t('common.copied') : t('prep.mic.copy')}</Button>
          </div>
          {#if copied === 'fail'}<p class="mt-1 mb-0 text-small text-[var(--ink-2)]" role="status" data-testid="selftest-copy-failed">{t('prep.mic.copy_failed')}</p>{/if}
          <details class="mt-2 text-small">
            <summary class="cursor-pointer text-[var(--ink-2)]">{t('selftest.ext.where_by_app')}</summary>
            <p class="mt-1 mb-0 text-[var(--ink-2)]">{t('selftest.ext.speaker')}</p>
            <p class="mt-1 mb-0 text-[var(--ink-2)]">{t('prep.apps.body')}</p>
            <p class="mt-1 mb-0 text-[var(--ink-2)]">{t('prep.apps.list')}</p>
          </details>
        </div>
      {/if}

      <!-- 按钮：每个态至多一个主按钮 -->
      <div class="mt-4 flex flex-wrap items-center gap-3" bind:this={btnRow}>
        {#if view === 'none'}
          <Button variant="primary" class="min-h-[40px]" onclick={() => void store.start('manual')} data-testid="selftest-start">{t('selftest.start')}</Button>
        {:else if view === 'stopped'}
          <Button variant="primary" class="min-h-[40px]" disabled={busy} loading={busy} onclick={() => void resumeAndTest()} data-testid="selftest-primary">{t('selftest.resume_start')}</Button>
        {:else if view === 'step'}
          {#if !slim && primary?.btn}
            <Button variant="primary" class="min-h-[40px]" disabled={busy} loading={busy} onclick={() => void runPrimary()} data-testid="selftest-primary">{primary.btn}</Button>
          {/if}
          <Button class="min-h-[40px]" disabled={busy} onclick={() => void store.start('manual')} data-testid="selftest-rerun">{t('selftest.rerun')}</Button>
        {:else if view === 'fail'}
          <Button variant="primary" class="min-h-[40px]" onclick={() => void store.start('manual')} data-testid="selftest-primary">{t('wizard.vmic.retest')}</Button>
        {:else if view === 'ok' || view === 'fixed' || view === 'unverified'}
          <Button class="min-h-[40px]" onclick={() => void store.start('manual')} data-testid="selftest-rerun">{t('selftest.rerun')}</Button>
        {:else}
          <Button class="min-h-[40px]" disabled data-testid="selftest-rerun">{t('selftest.rerun')}</Button>
        {/if}
      </div>

      {#if store.error}
        <Alert tone="warn" class="mt-3" data-testid="selftest-error">{t('quick.toast.generic_fail')}</Alert>
      {/if}

      <!-- 细节（排障时用）：折叠 -->
      {#if !slim && view !== 'none'}
        <details class="mt-4 text-body" data-testid="selftest-details" open={view === 'fail' || view === 'step' || view === 'unverified'}>
          <summary class="cursor-pointer text-[var(--ink-2)]">{t('selftest.details')}</summary>
          {#if explain}
            <div class="mt-2"><ExplainList {explain} {busy} onaction={(a, st) => void runExplainAction(a, st)} /></div>
          {:else}
            <ul class="mt-2 mb-0 list-none space-y-1 p-0">
              {#each STAGE_IDS as id (id)}
                <li class="flex gap-2" data-testid="selftest-detail-{id}"><span>{t(STAGE_LABEL[id])}</span><span class="text-[var(--ink-2)]">{stageWord(id)}</span></li>
              {/each}
            </ul>
          {/if}
          {#if lastLine}<p class="mt-2 mb-0 text-[var(--ink-2)]" data-testid="selftest-last">{lastLine}</p>{/if}
          <div class="mt-3 flex flex-wrap items-center gap-2" data-testid="selftest-translate-probe">
            <Button size="sm" disabled={probing} loading={probing} onclick={() => void probeTranslate()} data-testid="selftest-translate-probe-btn">{t('selftest.translate.probe')}</Button>
            {#if probe}
              <span class="text-small" style:color={probe.ok ? 'var(--ink-2)' : 'var(--danger-ink)'} role="status" data-testid="selftest-translate-probe-result">{probe.text}</span>
            {/if}
          </div>
        </details>

        <!-- 导出诊断包：路径/位置/访达/复制都在这里（导出后自动在访达中选中） -->
        <div class="mt-4"><DiagExportBox exporter={() => act.exportDiagnostics()} reveal={(p) => act.revealDiagnostics(p)} testid="selftest-export" /></div>
      {/if}
    </div>
  </div>
</section>

{#if mode === 'prep'}
  <p class="mt-3 mb-0 text-small text-[var(--ink-2)]" data-testid="selftest-auto-when">{t('prep.auto_when')}<HelpTip text={t('prep.auto_when.tip')} testid="selftest-auto-when-tip" /></p>
{/if}
