<script lang="ts" module>
  import HelpTip from '$lib/components/HelpTip.svelte';
  import type { PackPlanDto } from '$lib/bindings';
  /** `export_diagnostics` 的结果（bindings `DiagnosticsExport` 的子集，测试好构造）。 */
  export interface ExportInfo {
    path: string;
    location: string;
    revealed: boolean;
    overall: string;
    summary_md: string;
    /** 包型 / 计划 / 每槽来源（验收 41）；旧数据缺失时显示“未知”。 */
    pack_plan?: PackPlanDto | null;
  }
</script>

<script lang="ts">
  // 导出诊断包 + 导出后的“它在哪、怎么用”：完整路径、保存位置白话、[在访达中显示]、[复制路径]、[复制摘要]。
  // 三处复用：会前准备页自测卡、设置·高级·诊断、（后续）菜单入口。导出成功后后端已自动在访达里选中文件。
  import Button from '$lib/components/Button.svelte';
  import { t, tf } from '$lib/i18n';
  import { friendlyMessage } from './logic';
  import PackPlanFacts from './PackPlanFacts.svelte';

  let {
    exporter,
    reveal,
    testid = 'diag-export',
    /** 已有的摘要全文（如一键体检后）：导出前也能“复制摘要”。 */
    summary = '',
  }: {
    exporter: () => Promise<ExportInfo>;
    reveal?: (path: string) => Promise<boolean>;
    testid?: string;
    summary?: string;
  } = $props();

  let busy = $state(false);
  let info = $state<ExportInfo | null>(null);
  let error = $state<string | null>(null);
  let note = $state<string | null>(null);

  const fileName = $derived(info ? (info.path.split(/[\\/]/).pop() ?? info.path) : '');
  const md = $derived(info?.summary_md || summary);

  async function doExport() {
    busy = true;
    error = null;
    note = null;
    try {
      info = await exporter();
    } catch (e) {
      info = null;
      error = friendlyMessage(e);
    } finally {
      busy = false;
    }
  }

  async function copy(text: string, okKey: 'diagx.copied_path' | 'diagx.copied_summary') {
    try {
      await navigator.clipboard.writeText(text);
      note = t(okKey);
    } catch {
      note = t('diagx.copy_failed');
    }
  }

  async function doReveal() {
    if (!info || !reveal) return;
    try {
      note = (await reveal(info.path)) ? t('diagx.revealed') : t('diagx.reveal_failed');
    } catch {
      note = t('diagx.reveal_failed');
    }
  }
</script>

<div class="flex flex-col gap-2" data-testid="{testid}-box">
  <div class="flex flex-wrap items-center gap-3">
    <Button disabled={busy} loading={busy} onclick={() => void doExport()} data-testid={testid}>{t('diagx.export')}</Button>
    {#if md}
      <Button size="sm" onclick={() => void copy(md, 'diagx.copied_summary')} data-testid="{testid}-copy-summary">{t('diagx.copy_summary')}</Button>
    {/if}
  </div>
  <p class="m-0 flex items-center gap-1 text-small text-[var(--ink-2)]" data-testid="{testid}-where-hint">{t('diagx.where_hint')}<HelpTip text={t('diagx.where_hint.tip')} testid="{testid}-where-tip" /></p>

  {#if error}
    <div role="alert" class="text-body" style="color: var(--bad)" data-testid="{testid}-error">
      <p class="m-0">{tf('diagx.failed', { reason: error })}</p>
    </div>
  {/if}

  {#if info}
    <div class="rounded-[var(--radius)] border border-[var(--line)] p-3 text-body" role="status" data-testid="{testid}-done">
      <p class="m-0 font-medium">{tf('diagx.saved_at', { location: info.location })}</p>
      <p class="mt-1 mb-0 font-mono text-small break-all select-all" data-testid="{testid}-path">{info.path}</p>
      <p class="mt-1 mb-0 text-small text-[var(--ink-2)]" data-testid="{testid}-filename">{tf('diagx.filename', { name: fileName })}</p>
      <p class="mt-2 mb-0" data-testid="{testid}-next">{info.revealed ? t('diagx.next_revealed') : t('diagx.next_not_revealed')}</p>
      <div class="mt-2 flex flex-wrap gap-2">
        {#if reveal}<Button size="sm" onclick={() => void doReveal()} data-testid="{testid}-reveal">{t('diagx.reveal')}</Button>{/if}
        <Button size="sm" onclick={() => void copy(info!.path, 'diagx.copied_path')} data-testid="{testid}-copy-path">{t('diagx.copy_path')}</Button>
      </div>
      <div class="mt-3"><PackPlanFacts plan={info.pack_plan ?? null} testid="{testid}-pack-plan" /></div>
    </div>
  {/if}
  {#if note}<p class="m-0 text-small" role="status" data-testid="{testid}-note">{note}</p>{/if}
</div>
