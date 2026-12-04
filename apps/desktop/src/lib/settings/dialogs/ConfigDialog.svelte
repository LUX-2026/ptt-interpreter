<script lang="ts">
  import type { Snippet } from 'svelte';
  import { t } from '$lib/i18n';
  import Button from '$lib/components/Button.svelte';
  import * as Dialog from '$lib/components/ui/dialog/index.js';

  // 票 09：三个翻译方式配置弹框共用的壳。
  // 居中、宽 min(520px, 92vw)、内容区最高 70vh；取消 / Esc / 点遮罩都只丢弃草稿。
  let {
    open = $bindable(false),
    title,
    subtitle,
    testid,
    saving = false,
    saveDisabled = false,
    locked = false,
    error = null,
    children,
    footer,
    onsave,
    onclose,
  }: {
    open?: boolean;
    title: string;
    subtitle: string;
    testid: string;
    saving?: boolean;
    saveDisabled?: boolean;
    /** P2-15：会话中链路类配置（llm.*）只读，保存禁用并说明「下次开始生效」。 */
    locked?: boolean;
    error?: string | null;
    children?: Snippet;
    footer?: Snippet;
    onsave: () => void;
    onclose: () => void;
  } = $props();
</script>

<Dialog.Root
  bind:open
  onOpenChange={(next) => {
    if (!next) onclose();
  }}
>
  <Dialog.Content
    class="flex w-[min(520px,92vw)] max-w-[min(520px,92vw)] sm:max-w-[min(520px,92vw)] flex-col gap-0 p-0"
    data-testid={testid}
  >
    <div class="px-4 pt-4 pb-2">
      <Dialog.Title class="m-0 text-title-sm font-semibold" data-testid={`${testid}-title`}>{title}</Dialog.Title>
      <Dialog.Description class="m-0 mt-1 text-small" style="color: var(--ink-2)" data-testid={`${testid}-subtitle`}>
        {subtitle}
      </Dialog.Description>
    </div>

    <div class="min-h-0 max-h-[70vh] overflow-y-auto px-4" data-testid={`${testid}-body`}>
      {@render children?.()}
    </div>

    {#if locked}
      <p class="px-4 pt-2 text-small" style="color: var(--ink-2)" role="status" data-testid={`${testid}-lock`}>
        {t('settings.lock.next_time')}
      </p>
    {/if}
    {#if error}
      <p class="px-4 pt-2 text-small" style="color: var(--danger-ink)" role="alert" data-testid={`${testid}-error`}>
        {error}
      </p>
    {/if}
    {#if footer}
      <div class="px-4 pt-2">{@render footer?.()}</div>
    {/if}

    <!-- 壳是 p-0：抵消 Dialog.Footer 默认为 p-4 内容准备的负外边距，避免按钮区溢出弹框左右缘。 -->
    <Dialog.Footer class="mt-3 mx-0 mb-0">
      <Button
        variant="secondary"
        data-testid={`${testid}-cancel`}
        disabled={saving}
        onclick={() => {
          open = false;
          onclose();
        }}
      >{t('common.cancel')}</Button>
      <Button
        variant="primary"
        data-testid={`${testid}-save`}
        disabled={saveDisabled || locked}
        loading={saving}
        onclick={onsave}
      >{t('common.save')}</Button>
    </Dialog.Footer>
  </Dialog.Content>
</Dialog.Root>
