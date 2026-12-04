<script lang="ts">
  // 简单设置里的“快捷键”行（N-921）：每个键一行，点录入框直接改键，不用跳到高级设置。
  // 校验与保存沿用高级·快捷键的同一套（verdict = 后端 hotkeys_check 优先 + 本地镜像规则；services.apply 先试注册再落盘），
  // 冲突/写法不对：旧键保持不动，原因挂在这一行。录入期间暂停全局热键（hotkeys_suspend）。
  import { onDestroy } from 'svelte';
  import { t } from '$lib/i18n';
  import { friendlyMessage } from '$lib/privacy/logic';
  import { Button } from '$lib/components/ui/button';
  import ShortcutRecorder from './ShortcutRecorder.svelte';
  import { commonCombos, defaultSpec, hotkeyLabel, isDefault, issueText, issuesFor, parseConflictError, reasonText, verdict } from './logic';
  import { realHotkeyServices, type HotkeyServices } from './services';
  import type { RowKey } from './types';

  let {
    names,
    values = {},
    testidPrefix = 'set-simple-key',
    disabled = false,
    services = realHotkeyServices,
  }: {
    /** 要显示的键（`hotkeys.*` 键名）。 */
    names: readonly RowKey[];
    /** 当前 `hotkeys.*` 取值（缺的用默认值）。 */
    values?: Partial<Record<string, string>>;
    testidPrefix?: string;
    disabled?: boolean;
    services?: Pick<HotkeyServices, 'check' | 'apply' | 'suspend'>;
  } = $props();

  // 本地覆盖：保存成功后立刻显示新键（外壳的配置视图不经过这条保存通道，不会马上更新）
  let overrides = $state<Record<string, string>>({});
  let rejected = $state<Record<string, string[] | undefined>>({});
  let saved = $state<string | null>(null);
  let timer: ReturnType<typeof setTimeout> | undefined;
  const recorders = $state<Record<string, { start: () => void } | undefined>>({});

  const merged = $derived({ ...values, ...overrides });
  const nameOf = (k: string) => hotkeyLabel(k);
  const problemsOf = (name: RowKey): string[] => rejected[name] ?? issuesFor(merged, name).map((i) => issueText(i, nameOf));

  onDestroy(() => clearTimeout(timer));

  async function save(name: RowKey, spec: string): Promise<boolean> {
    try {
      await services.apply({ [name]: spec });
    } catch (err) {
      const c = parseConflictError(err);
      rejected = { ...rejected, [name]: [c ? reasonText(c.reason) : friendlyMessage(err)] };
      return false;
    }
    overrides = { ...overrides, [name]: spec };
    rejected = { ...rejected, [name]: undefined };
    saved = name;
    clearTimeout(timer);
    timer = setTimeout(() => (saved = null), 2500);
    return true;
  }

  async function commit(name: RowKey, spec: string) {
    const issues = await verdict(merged, name, spec, (m) => services.check(m));
    if (issues.length > 0) {
      rejected = { ...rejected, [name]: issues.map((i) => issueText(i, nameOf)) };
      return;
    }
    await save(name, spec);
  }

  async function suspend(on: boolean) {
    try {
      await services.suspend(on);
    } catch {
      /* 暂停失败不影响录入 */
    }
  }
</script>

<!-- 三个键竖排在同一个设置行的右列里（简单页行数不变）：左 = 名字，右 = 录入框 + [恢复默认]，出错的原因在下面 -->
<ul class="m-0 flex list-none flex-col gap-2 p-0" data-testid="simple-keys">
  {#each names as name (name)}
    {@const problems = problemsOf(name)}
    <li class="flex flex-col items-end gap-1" data-testid="simple-key-{name}">
      <div class="flex flex-wrap items-start justify-end gap-x-3 gap-y-1">
        <span class="pt-2 text-body">{nameOf(name)}</span>
        <ShortcutRecorder
          bind:this={recorders[name]}
          value={merged[name] ?? defaultSpec(name)}
          name={nameOf(name)}
          invalid={problems.length > 0}
          {disabled}
          testid="{testidPrefix}-{name}-field"
          onCommit={(spec) => commit(name, spec)}
          onClear={() => commit(name, defaultSpec(name))}
          onUnsupported={() => (rejected = { ...rejected, [name]: [t('settings.hotkeys.invalid.unknown_key')] })}
          onRecordingChange={suspend}
          suggestions={commonCombos(merged, name)}
        />
        {#if !isDefault(merged, name)}
          <Button size="sm" variant="ghost" {disabled} data-testid="{testidPrefix}-{name}-reset" onclick={() => commit(name, defaultSpec(name))}>{t('settings.hotkeys.reset')}</Button>
        {/if}
      </div>
      {#if problems.length > 0}
        <div class="text-right text-small text-[var(--bad)]" role="alert" data-testid="{testidPrefix}-{name}-issue">
          {#each problems as p, i (i)}<p class="m-0">{p}</p>{/each}
          <Button
            size="xs"
            variant="outline"
            data-testid="{testidPrefix}-{name}-retry"
            onclick={() => {
              rejected = { ...rejected, [name]: undefined };
              recorders[name]?.start();
            }}>{t('settings.hotkeys.another')}</Button
          >
        </div>
      {:else if saved === name}
        <span class="text-small" style="color: var(--ink-2)" role="status" data-testid="{testidPrefix}-{name}-saved">{t('settings.hotkeys.saved')}</span>
      {/if}
    </li>
  {/each}
</ul>
