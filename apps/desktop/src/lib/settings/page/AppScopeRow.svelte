<script lang="ts">
  // 设置 · 更多 · 只翻译这些应用（见 `docs/design/DESIGN.md`；票 A6）：
  // 就地展开多选，`link.listen.apps` 是唯一真值；列表来自只读命令 `system_audio_apps`（此刻正在出声的应用）。
  // 已保存但当前没在出声的应用仍显示、可取消勾选，**不自动删除**。
  import { t, tf } from '$lib/i18n';
  import Button from '$lib/components/Button.svelte';
  import { commands, type AudibleAppDto, type SystemAudioAppsDto } from '$lib/bindings';
  import type { IpcResult } from '$lib/ipc';
  import { platform } from '$lib/stores/platform.svelte';
  import { getPath } from '../logic';
  import type { ConfigView, PatchFn } from '../types';
  import SettingRow from '../SettingRow.svelte';

  export interface AppScopeApi {
    list(): Promise<IpcResult<SystemAudioAppsDto>>;
  }

  let {
    view,
    ready,
    patch,
    api = { list: () => commands.systemAudioApps() },
  }: {
    view: ConfigView | null;
    ready: boolean;
    patch: PatchFn;
    /** 只读列表来源（测试可注入）。 */
    api?: AppScopeApi;
  } = $props();

  let open = $state(false);
  let loading = $state(false);
  let loaded = $state(false);
  let readable = $state(true);
  let apps = $state<AudibleAppDto[]>([]);

  const disabled = $derived(!ready);
  // 平台不支持按应用采集：整行不显示（不给灰控件）。
  const canPerApp = $derived(platform.caps?.can_per_app_audio === true);
  const selected = $derived.by(() => {
    const v = getPath(view, 'link.listen.apps');
    return Array.isArray(v) ? v.filter((x): x is string => typeof x === 'string') : [];
  });
  // 已选但当前不在出声列表里的应用：显示在顶部，标明事实，不自动删除。
  const quiet = $derived(selected.filter((id) => !apps.some((a) => a.bundle_id === id)));
  const rowId = 'set-more-apps';

  async function load() {
    loading = true;
    try {
      const r = await api.list();
      if (r.status === 'ok') {
        readable = r.data.readable;
        apps = r.data.apps;
      } else {
        readable = false;
        apps = [];
      }
    } catch {
      readable = false;
      apps = [];
    }
    loading = false;
    loaded = true;
  }

  function expand() {
    open = true;
    void load();
  }

  function toggle(bundleId: string, checked: boolean) {
    const next = checked ? [...selected, bundleId] : selected.filter((id) => id !== bundleId);
    void patch('link.listen.apps', next, rowId);
  }

  function allApps() {
    open = false;
    void patch('link.listen.apps', [], rowId);
  }
</script>

{#if canPerApp}
  <SettingRow
    title={t('settings.v3.row.apps_scope')}
    path="link.listen.apps"
    applies="next"
    testid={rowId}
  >
    <span class="text-small" style="color: var(--ink-2)" data-testid="set-more-apps-summary">
      {#if selected.length === 0}
        {t('settings.v3.apps.all')}
      {:else}
        {tf('settings.v3.apps.selected_count', { n: String(selected.length) })}
      {/if}
    </span>
    <Button
      size="sm"
      variant="secondary"
      {disabled}
      data-testid="set-more-apps-pick"
      aria-expanded={open}
      onclick={() => (open ? (open = false) : expand())}
    >
      {open ? t('settings.v3.apps.collapse') : t('settings.v3.apps.pick')}
    </Button>
    {#snippet below()}
      {#if open}
        <div class="flex flex-col gap-2 pt-1" data-testid="set-more-apps-panel">
          <div class="flex flex-wrap items-center justify-between gap-2">
            <span class="text-small" style="color: var(--ink-2)">{t('settings.v3.apps.fact')}</span>
            <div class="flex items-center gap-1">
              <Button
                size="sm"
                variant="ghost"
                disabled={loading}
                data-testid="set-more-apps-refresh"
                onclick={() => void load()}
              >
                {t('settings.v3.apps.refresh')}
              </Button>
              <Button
                size="sm"
                variant="ghost"
                disabled={disabled || selected.length === 0}
                data-testid="set-more-apps-all"
                onclick={allApps}
              >
                {t('settings.v3.apps.all_action')}
              </Button>
            </div>
          </div>

          {#if quiet.length > 0}
            <ul class="m-0 flex list-none flex-col gap-1 p-0" data-testid="set-more-apps-quiet">
              {#each quiet as id (id)}
                <li>
                  <label class="flex cursor-pointer items-center gap-2 rounded px-2 py-1 hover:bg-[var(--raised)]">
                    <input
                      type="checkbox"
                      checked
                      {disabled}
                      data-testid={`set-more-apps-quiet-${id}`}
                      onchange={() => toggle(id, false)}
                    />
                    <span class="text-body font-mono text-small">{id}</span>
                    <span class="text-small" style="color: var(--ink-2)">{t('settings.v3.apps.quiet')}</span>
                  </label>
                </li>
              {/each}
            </ul>
          {/if}

          {#if loading}
            <span class="text-small" style="color: var(--ink-2)" role="status">{t('common.loading')}</span>
          {:else if !loaded}
            <span></span>
          {:else if !readable}
            <div class="flex flex-wrap items-center gap-2 text-small" role="status" data-testid="set-more-apps-unreadable">
              <span style="color: var(--bad)">{t('settings.v3.apps.unreadable')}</span>
              <Button size="sm" variant="ghost" data-testid="set-more-apps-retry" onclick={() => void load()}>
                {t('common.retry')}
              </Button>
            </div>
          {:else if apps.length === 0}
            <span class="text-small" style="color: var(--ink-2)" data-testid="set-more-apps-empty">
              {t('settings.v3.apps.empty')}
            </span>
          {:else}
            <ul class="m-0 flex list-none flex-col gap-1 p-0" data-testid="set-more-apps-list">
              {#each apps as app (app.bundle_id)}
                <li>
                  <label class="flex cursor-pointer items-center gap-2 rounded px-2 py-1 hover:bg-[var(--raised)]">
                    <input
                      type="checkbox"
                      checked={selected.includes(app.bundle_id)}
                      {disabled}
                      data-testid={`set-more-apps-item-${app.bundle_id}`}
                      onchange={(e) => toggle(app.bundle_id, e.currentTarget.checked)}
                    />
                    <span class="flex min-w-0 flex-col">
                      <span class="truncate text-body">{app.name}</span>
                      <span class="truncate font-mono text-small" style="color: var(--ink-2)">{app.bundle_id}</span>
                    </span>
                  </label>
                </li>
              {/each}
            </ul>
          {/if}
        </div>
      {/if}
    {/snippet}
  </SettingRow>
{/if}
