<script lang="ts">
  import { onDestroy } from 'svelte';
  import { t, tf } from '$lib/i18n';
  import { friendlyMessage } from '$lib/privacy/logic';
  import { Button } from '$lib/components/ui/button';
  import Switch from '$lib/components/Switch.svelte';
  import PageSection from '$lib/components/PageSection.svelte';
  import SettingGroup from '../SettingGroup.svelte';
  import SettingRow from '../SettingRow.svelte';
  import ShortcutRecorder from './ShortcutRecorder.svelte';
  import {
    commonCombos,
    defaultSpec,
    hotkeyLabel,
    isDefault,
    isLegacyOptionOnly,
    issueText,
    issuesFor,
    parseConflictError,
    reasonText,
    testResultText,
    verdict,
  } from './logic';
  import {
    EDITABLE_HOTKEYS,
    HOTKEY_GROUPS,
    isSceneRowKey,
    type HotkeyChanges,
    type HotkeyIssue,
    type RowKey,
    type SceneKeyRow,
  } from './types';

  // 设置→快捷键（UI设计 §8.6、§16、§18.5；N-837B 换皮）。分组：会中必备 / 常用方案与常用语 / 高级（折叠，有问题时自动展开）。
  // 每个键一个 SettingRow（右列 = 录入框 + [测试] + [恢复默认]；问题与保存状态在行内下方）。页标题与一句说明由「快捷键」标签给出。
  // 保存、检查、[测试]、录入期间暂停全局键都经回调交给上层（见 services.ts 与 spec/ipc.md）；未传 `onChange` 时提示“还没准备好”。
  let {
    values = {},
    scenes = [],
    autoOpenRun = false,
    onChange,
    onCheck,
    onTest,
    onSuspend,
    onAutoOpenRunChange,
  }: {
    /** `hotkeys.*` 当前取值（缺的键用默认值）。 */
    values?: Partial<Record<string, string>>;
    /** 用户场景（可绑定热键）。 */
    scenes?: readonly SceneKeyRow[];
    /** 批量保存；场景键传空串=取消绑定。失败抛错（`E_HOTKEY_CONFLICT` 会被翻成原因），旧键保持不动。 */
    onChange?: (changes: HotkeyChanges) => Promise<void> | void;
    /** 保存前的后端校验（`hotkeys_check`），结果优先于本地镜像规则。 */
    onCheck?: (map: Record<string, string>) => Promise<HotkeyIssue[]>;
    /** 返回是否收到了按键（对应事件 `hotkey_test_result`）；不传则不显示 [测试]。 */
    onTest?: (name: RowKey) => Promise<boolean>;
    /** 录入期间暂停/恢复应用自己的全局热键；不传则无此保护。 */
    onSuspend?: (on: boolean) => Promise<void> | void;
    /** `hotkeys.auto_open_run`（票 10，默认关）：运行关着时按说话热键是否先开运行。 */
    autoOpenRun?: boolean;
    onAutoOpenRunChange?: (on: boolean) => Promise<void> | void;
  } = $props();

  /** 撤销窗口（毫秒）。 */
  const UNDO_MS = 10_000;
  /** “已保存”提示停留（毫秒）。 */
  const SAVED_MS = 2500;

  let overrides = $state<Record<string, string>>({});
  let rejected = $state<Record<string, string[] | undefined>>({});
  let testText = $state<Record<string, string | undefined>>({});
  let savedKey = $state<string | null>(null);
  let error = $state<string | null>(null);
  let confirmAll = $state(false);
  let advOpen = $state(false);
  let undo = $state<{ text: string; restore: HotkeyChanges; id: number } | null>(null);
  let undoSeq = 0;
  let undoTimer: ReturnType<typeof setTimeout> | undefined;
  let savedTimer: ReturnType<typeof setTimeout> | undefined;
  const recorders = $state<Record<string, { start: () => void } | undefined>>({});

  // 上层传来新的键位（配置/预设/导入更新）后，本地覆盖缓存作废，以新 props 为准。
  $effect.pre(() => {
    void values;
    void scenes;
    overrides = {};
  });

  const base = $derived.by(() => {
    const m: Record<string, string | undefined> = { ...values };
    for (const s of scenes) m[`scene_${s.id}`] = s.hotkey;
    return m;
  });
  const merged = $derived({ ...base, ...overrides });
  const nameOf = (k: string) => hotkeyLabel(k, scenes);

  /** 该行当前已保存取值的问题（配置里就带着冲突/旧的仅 Option 键）。 */
  const standing = (name: RowKey) => issuesFor(merged, name);
  const problemsOf = (name: RowKey): string[] => rejected[name] ?? standing(name).map((i) => issueText(i, nameOf));
  const hasProblem = (name: RowKey) => problemsOf(name).length > 0;

  const allKeys = $derived<RowKey[]>([
    ...EDITABLE_HOTKEYS,
    ...scenes.map((s) => `scene_${s.id}`),
  ]);
  const problemCount = $derived(allKeys.filter(hasProblem).length);
  const advancedHasProblem = $derived(HOTKEY_GROUPS.advanced.some(hasProblem));
  const resettable = $derived(EDITABLE_HOTKEYS.filter((k) => !isDefault(merged, k)));

  $effect(() => {
    if (advancedHasProblem) advOpen = true;
  });

  onDestroy(() => {
    clearTimeout(undoTimer);
    clearTimeout(savedTimer);
  });

  function showUndo(text: string, restore: HotkeyChanges) {
    clearTimeout(undoTimer);
    const id = ++undoSeq;
    undo = { text, restore, id };
    undoTimer = setTimeout(() => {
      if (undo?.id === id) undo = null;
    }, UNDO_MS);
  }

  function flashSaved(name: RowKey) {
    savedKey = name;
    clearTimeout(savedTimer);
    savedTimer = setTimeout(() => (savedKey = null), SAVED_MS);
  }

  function setRejected(key: RowKey, texts: string[] | undefined) {
    rejected = { ...rejected, [key]: texts };
  }

  /** 写入一批改动。成功返回 true；失败保留旧键并把原因挂到对应行。 */
  async function save(changes: HotkeyChanges): Promise<boolean> {
    error = null;
    if (!onChange) {
      error = t('common.not_ready');
      return false;
    }
    try {
      await onChange(changes);
    } catch (err) {
      const c = parseConflictError(err);
      if (c) {
        const key = c.key in changes ? c.key : (Object.keys(changes)[0] ?? c.key);
        setRejected(key, [reasonText(c.reason)]);
      } else {
        error = friendlyMessage(err);
      }
      return false;
    }
    overrides = { ...overrides, ...changes };
    for (const k of Object.keys(changes)) setRejected(k, undefined);
    return true;
  }

  /** 录到一个组合：先过校验（后端优先），通过才保存；任何失败都保持旧键。 */
  async function commit(name: RowKey, spec: string) {
    testText = { ...testText, [name]: undefined };
    const issues = await verdict(merged, name, spec, onCheck);
    if (issues.length > 0) {
      setRejected(name, issues.map((i) => issueText(i, nameOf)));
      return;
    }
    setRejected(name, undefined);
    if (await save({ [name]: spec })) flashSaved(name);
  }

  function prevOf(name: RowKey): string {
    return merged[name] || defaultSpec(name);
  }

  /** 恢复默认（场景行=取消绑定），10 秒内可撤销。 */
  async function reset(name: RowKey) {
    const prev = isSceneRowKey(name) ? (merged[name] ?? '') : prevOf(name);
    const next = defaultSpec(name);
    const hadProblem = hasProblem(name);
    setRejected(name, undefined);
    if (isDefault(merged, name) && !hadProblem) return;
    if (await save({ [name]: next })) {
      showUndo(
        tf(isSceneRowKey(name) ? 'settings.hotkeys.undo.clear_one' : 'settings.hotkeys.undo.reset_one', { name: nameOf(name) }),
        { [name]: prev },
      );
    }
  }

  async function resetAll() {
    confirmAll = false;
    const changes: HotkeyChanges = {};
    const prev: HotkeyChanges = {};
    for (const k of EDITABLE_HOTKEYS) {
      if (isDefault(merged, k) && !hasProblem(k)) continue;
      changes[k] = defaultSpec(k);
      prev[k] = prevOf(k);
    }
    if (Object.keys(changes).length === 0) return;
    if (await save(changes)) showUndo(t('settings.hotkeys.undo.reset_all'), prev);
  }

  async function doUndo() {
    const u = undo;
    if (!u) return;
    clearTimeout(undoTimer);
    undo = null;
    await save(u.restore);
  }

  async function test(name: RowKey) {
    error = null;
    if (!onTest) return;
    testText = { ...testText, [name]: t('settings.hotkeys.testing') };
    try {
      testText = { ...testText, [name]: testResultText(await onTest(name)) };
    } catch (err) {
      testText = { ...testText, [name]: undefined };
      error = friendlyMessage(err);
    }
  }

  async function suspend(on: boolean) {
    try {
      await onSuspend?.(on);
    } catch {
      /* 暂停失败不影响录入；上层可在日志里看到 */
    }
  }

  function startRecording(name: RowKey) {
    setRejected(name, undefined);
    recorders[name]?.start();
  }
</script>

{#snippet row(name: RowKey)}
  {@const problems = problemsOf(name)}
  {@const legacy = !rejected[name] && isLegacyOptionOnly(standing(name))}
  {@const isScene = isSceneRowKey(name)}
  <SettingRow title={nameOf(name)} testid="hk-row-{name}" path={isScene ? undefined : `hotkeys.${name}`}>
    <div class="flex flex-wrap items-start justify-end gap-2">
      <ShortcutRecorder
        bind:this={recorders[name]}
        value={merged[name] ?? defaultSpec(name)}
        name={nameOf(name)}
        clearMode={isScene ? 'clear' : 'reset'}
        invalid={problems.length > 0}
        testid="hk-field-{name}"
        onCommit={(spec) => commit(name, spec)}
        onClear={() => reset(name)}
        onUnsupported={() => setRejected(name, [t('settings.hotkeys.invalid.unknown_key')])}
        onRecordingChange={suspend}
        suggestions={commonCombos(merged, name)}
      />
      <div class="flex gap-2 pt-0.5">
        {#if onTest}
          <Button size="sm" variant="outline" data-testid="hk-test-{name}" onclick={() => test(name)}>{t('settings.hotkeys.test')}</Button>
        {/if}
        {#if !isDefault(merged, name)}
          <Button size="sm" variant="ghost" data-testid="hk-reset-{name}" onclick={() => reset(name)}>
            {isScene ? t('settings.hotkeys.clear') : t('settings.hotkeys.reset')}
          </Button>
        {/if}
      </div>
    </div>
    {#if problems.length > 0}
      <div
        class="flex w-full flex-wrap items-center justify-between gap-2 rounded-[var(--radius)] border border-[color-mix(in_srgb,var(--accent-danger)_45%,transparent)] bg-[var(--surface)] px-3 py-2"
        role="alert"
        data-testid="hk-issue-{name}"
      >
        <div class="min-w-0 flex-1 basis-60 text-body leading-relaxed text-[var(--bad)]">
          {#if legacy}
            <p class="m-0">{t('settings.hotkeys.legacy')}</p>
          {:else}
            {#each problems as p, i (i)}<p class="m-0">{p}</p>{/each}
          {/if}
        </div>
        <div class="flex flex-wrap gap-2">
          <Button size="sm" variant="default" data-testid="hk-retry-{name}" onclick={() => startRecording(name)}>
            {legacy ? t('settings.hotkeys.legacy_action') : t('settings.hotkeys.another')}
          </Button>
          {#if !legacy && !isDefault(merged, name)}
            <Button size="sm" variant="ghost" data-testid="hk-problem-reset-{name}" onclick={() => reset(name)}>
              {isScene ? t('settings.hotkeys.clear') : t('settings.hotkeys.reset')}
            </Button>
          {/if}
        </div>
      </div>
    {/if}
    <p class="m-0 w-full text-right text-small leading-normal text-[var(--ink-2)] empty:hidden" role="status" data-testid="hk-test-result-{name}">
      {#if testText[name]}{testText[name]}{:else if savedKey === name}<span class="text-[var(--ink-2)]" data-testid="hk-saved-{name}">{t('settings.hotkeys.saved')}</span>{/if}
    </p>
  </SettingRow>
{/snippet}

<div class="flex min-w-0 flex-col gap-6" data-testid="hotkeys-page">
  <div class="flex justify-end">
    <Button
      size="sm"
      variant="outline"
      data-testid="hk-reset-all"
      disabled={resettable.length === 0 && problemCount === 0}
      onclick={() => (confirmAll = true)}>{t('settings.hotkeys.reset_all')}</Button
    >
  </div>

  {#if confirmAll}
    <div
      class="flex flex-wrap items-center justify-between gap-x-4 gap-y-2 rounded-[var(--radius-lg)] border border-[color-mix(in_srgb,var(--warn)_50%,transparent)] bg-[var(--warn-soft)] px-4 py-3"
      role="alertdialog"
      aria-labelledby="hk-confirm-text"
      data-testid="hk-confirm-all"
    >
      <p id="hk-confirm-text" class="m-0 min-w-0 flex-1 basis-64 text-body">{tf('settings.hotkeys.reset_all_confirm', { n: String(resettable.length) })}</p>
      <div class="flex gap-2">
        <Button size="sm" variant="default" data-testid="hk-confirm-yes" onclick={resetAll}>{t('settings.hotkeys.reset_all_yes')}</Button>
        <Button size="sm" variant="outline" data-testid="hk-confirm-no" onclick={() => (confirmAll = false)}>{t('settings.hotkeys.cancel')}</Button>
      </div>
    </div>
  {/if}

  {#if problemCount > 0}
    <p class="m-0 rounded-[var(--radius)] bg-[var(--bad-soft)] px-3 py-2 text-body text-[var(--bad)]" role="status" data-testid="hk-summary">{tf('settings.hotkeys.summary', { n: String(problemCount) })}</p>
  {/if}

  <PageSection title={t('settings.hotkeys.group.essential')} id="hk-g-essential">
    <SettingGroup testid="hk-group-essential">
      {#each HOTKEY_GROUPS.essential as name (name)}
        {@render row(name)}
      {/each}
    </SettingGroup>
  </PageSection>

  <PageSection title={t('settings.hotkeys.group.scenes')} id="hk-g-scenes">
    <SettingGroup testid="hk-group-scenes">
      {#each HOTKEY_GROUPS.scenes as name (name)}
        {@render row(name)}
      {/each}
      {#each scenes as s (s.id)}
        {@render row(`scene_${s.id}`)}
      {/each}
      {#if scenes.length === 0}
        <p class="m-0 pt-2 text-small leading-relaxed text-[var(--ink-2)]">{t('settings.hotkeys.no_scenes')}</p>
      {/if}
    </SettingGroup>
  </PageSection>

  <!-- 高级：折叠卡（内容始终在 DOM 里，折叠只是收起；有问题时自动展开） -->
  <details class="rounded-[var(--radius-lg)] border border-[var(--line)] bg-[var(--surface)] px-4" bind:open={advOpen} data-testid="hk-group-advanced">
    <summary class="flex h-10 cursor-pointer items-center text-body font-medium"><h3 class="m-0 text-body font-medium">{t('settings.hotkeys.group.advanced')}</h3></summary>
    <div class="pb-2">
      {#each HOTKEY_GROUPS.advanced as name (name)}
        {@render row(name)}
      {/each}
      <!-- 票 10 / U-36：运行关着按说话热键时，是否先开运行再执行本次触发（默认关）。 -->
      <SettingRow
        title={t('settings.hotkeys.auto_open_run.title')}
        description={t('settings.hotkeys.auto_open_run.desc')}
        testid="set-hotkeys-auto-open-run"
        path="hotkeys.auto_open_run"
      >
        <Switch
          checked={autoOpenRun}
          controlled
          label={t('settings.hotkeys.auto_open_run.title')}
          onchange={(v: boolean) => void onAutoOpenRunChange?.(v)}
        />
      </SettingRow>
    </div>
  </details>

  {#if error}
    <p role="alert" class="m-0 text-body text-[var(--bad)]" data-testid="hk-error">{error}</p>
  {/if}

  {#if undo}
    {#key undo.id}
      <div
        class="sticky bottom-4 flex max-w-full items-center gap-3 self-center rounded-[var(--radius-pill)] border border-[var(--line-strong)] bg-[var(--surface)] py-2 pr-3 pl-4 text-body shadow-[var(--shadow-float)]"
        role="status"
        data-testid="hk-undo"
      >
        <span>{undo.text}</span>
        <Button size="sm" variant="link" data-testid="hk-undo-btn" onclick={doUndo}>{t('settings.hotkeys.undo')}</Button>
      </div>
    {/key}
  {/if}
</div>
