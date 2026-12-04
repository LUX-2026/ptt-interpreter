<script lang="ts">
  import Button from '$lib/components/Button.svelte';
  import { t } from '$lib/i18n';
  import PageSection from '$lib/components/PageSection.svelte';
  import SettingGroup from './SettingGroup.svelte';
  import SettingRow from './SettingRow.svelte';
  import { saveAsFile } from '$lib/export/download';
  import { isReadOnlyWriteError, readOnlyWriteMessage } from '$lib/read-only';
  import { friendlyError, importNotes } from './logic';
  import type { ConfigView, ImportIssue, ImportOutcome } from './types';

  // 备份与恢复：导出（不含密钥）/ 导入（校验失败不改当前设置，逐条列原因）/ 恢复推荐设置（二次确认）。
  // 读写由上层回调完成（app 层 config_export / config_import / restore_recommended，已接线：见 settings/services.ts）。
  let {
    onExport,
    onImport,
    onRestore,
    onConfig,
    disabled = false,
  }: {
    onExport?: () => Promise<string>;
    onImport?: (text: string) => Promise<ImportOutcome>;
    onRestore?: () => Promise<ConfigView>;
    /** 导入/恢复成功后把新配置交给上层。 */
    onConfig?: (config: ConfigView) => void;
    disabled?: boolean;
  } = $props();

  let notes = $state<string[]>([]);
  let issues = $state<ImportIssue[]>([]);
  let truncated = $state(false);
  let error = $state<string | null>(null);
  let confirming = $state(false);
  let busy = $state(false);
  let fileEl: HTMLInputElement | undefined = $state();

  function reset() {
    notes = [];
    issues = [];
    truncated = false;
    error = null;
  }

  /** 只读下写入被拒（detail=config_read_only / store_read_only）：与顶部横幅同一条原因，不显示泛化失败。 */
  function errText(e: unknown, fallback: string): string {
    return isReadOnlyWriteError(e) ? readOnlyWriteMessage() : friendlyError(e, fallback);
  }

  async function doExport() {
    reset();
    confirming = false;
    if (!onExport) {
      error = t('common.not_ready');
      return;
    }
    busy = true;
    try {
      const text = await onExport();
      if (saveAsFile('ptt-settings.json', text, 'application/json')) {
        notes = [t('settings.backup.export_done')];
      } else {
        error = t('settings.backup.export_failed');
      }
    } catch (e) {
      error = errText(e, t('settings.backup.export_failed'));
    } finally {
      busy = false;
    }
  }

  function readText(file: File): Promise<string> {
    return new Promise((resolve, reject) => {
      const r = new FileReader();
      r.onload = () => resolve(typeof r.result === 'string' ? r.result : '');
      r.onerror = () => reject(new Error('read'));
      r.readAsText(file);
    });
  }

  async function onPick(e: Event) {
    reset();
    confirming = false;
    const input = e.currentTarget as HTMLInputElement;
    const file = input.files?.[0];
    if (!file) return;
    if (!onImport) {
      error = t('common.not_ready');
      input.value = '';
      return;
    }
    busy = true;
    try {
      let text: string;
      try {
        text = await readText(file);
      } catch {
        error = t('settings.backup.import_read_failed');
        return;
      }
      const r = await onImport(text);
      if (r.kind === 'applied') {
        notes = importNotes(r);
        onConfig?.(r.config);
      } else {
        issues = r.issues;
        truncated = r.truncated;
      }
    } catch (err) {
      error = errText(err, t('settings.backup.import_read_failed'));
    } finally {
      busy = false;
      input.value = '';
    }
  }

  async function doRestore() {
    reset();
    confirming = false;
    if (!onRestore) {
      error = t('common.not_ready');
      return;
    }
    busy = true;
    try {
      const c = await onRestore();
      notes = [t('settings.backup.restore_done')];
      onConfig?.(c);
    } catch (e) {
      error = errText(e, t('settings.backup.restore_failed'));
    } finally {
      busy = false;
    }
  }
</script>

<section data-testid="backup-panel">
  <PageSection title={t('settings.backup.title')} id="backup-title">
    <SettingGroup>
      <SettingRow title={t('settings.backup.export')} description={t('settings.backup.export.desc')} testid="set-backup-export">
        <Button size="sm" disabled={disabled || busy} data-testid="backup-export" onclick={doExport}>{t('settings.backup.export.btn')}</Button>
      </SettingRow>
      <SettingRow title={t('settings.backup.import')} description={t('settings.backup.import.desc')} testid="set-backup-import">
        <Button size="sm" disabled={disabled || busy} data-testid="backup-import" onclick={() => fileEl?.click()}>{t('settings.backup.import.btn')}</Button>
        <input
          bind:this={fileEl}
          type="file"
          accept="application/json,.json"
          class="hidden"
          tabindex="-1"
          aria-label={t('settings.backup.import')}
          data-testid="backup-file"
          onchange={onPick}
        />
      </SettingRow>
      <SettingRow title={t('settings.backup.restore')} description={confirming ? '' : t('settings.backup.restore.short')} help={confirming ? '' : t('settings.backup.restore.desc')} testid="set-backup-restore">
        {#if !confirming}
          <Button
            size="sm"
            disabled={disabled || busy}
            data-testid="backup-restore"
            onclick={() => {
              reset();
              confirming = true;
            }}>{t('settings.backup.restore.btn')}</Button>
        {:else}
          <span class="text-body" data-testid="backup-restore-confirm">{t('settings.backup.restore_confirm')}</span>
          <Button size="sm" variant="primary" disabled={busy} data-testid="backup-restore-yes" onclick={doRestore}>{t('settings.backup.restore_yes')}</Button>
          <Button size="sm" data-testid="backup-restore-no" onclick={() => (confirming = false)}>{t('common.cancel')}</Button>
        {/if}
      </SettingRow>
    </SettingGroup>
    <div role="status" aria-live="polite" class="text-body empty:hidden" data-testid="backup-notes">
      {#each notes as n (n)}
        <p class="m-0 pt-2">{n}</p>
      {/each}
    </div>
    {#if issues.length > 0}
      <div role="alert" class="pt-2 text-body" style="color: var(--ink)" data-testid="backup-issues">
        <p class="m-0">{t('settings.backup.import_rejected')}</p>
        <ul class="m-0 list-disc pl-5">
          {#each issues as it, i (i)}
            <li>{it.message}</li>
          {/each}
        </ul>
        {#if truncated}
          <p class="m-0 text-small">{t('settings.backup.import_truncated')}</p>
        {/if}
      </div>
    {/if}
    {#if error}
      <p role="alert" class="m-0 pt-2 text-body" style="color: var(--ink)" data-testid="backup-error">{error}</p>
    {/if}
  </PageSection>
</section>
