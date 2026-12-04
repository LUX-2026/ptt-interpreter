<script lang="ts">
  import { t, tf } from '$lib/i18n';
  import Button from '$lib/components/Button.svelte';
  import { Input } from '$lib/components/ui/input';
  import { checkPhrase, displayName, friendlyMessage, hotkeyLabel, phraseRejectMessage, statusText } from './logic';
  import type { CacheStatus, Phrase } from './types';

  // 仅 UI 与回调：常用语的增删改经 `set_config speak.phrases` 写回，发送经 `speak_phrase`，重播经 `replay_last`；
  // 这些由上层接线（未接线的回调缺省 → “还没准备好”）。
  let {
    phrases = [],
    statuses = {},
    canReplay = true,
    onSend,
    onAdd,
    onUpdate,
    onRemove,
    onReplay,
    heading = true,
  }: {
    phrases?: Phrase[];
    /** 预翻译缓存状态（事件 `phrase_cache`）；缺省按“还没准备”显示。 */
    statuses?: Record<string, CacheStatus>;
    /** 是否有可重播的上一句译音（没有时按钮置灰）。 */
    canReplay?: boolean;
    onSend?: (id: string) => Promise<void> | void;
    onAdd?: (label: string, text: string) => Promise<void> | void;
    onUpdate?: (id: string, label: string, text: string) => Promise<void> | void;
    onRemove?: (id: string) => Promise<void> | void;
    onReplay?: () => Promise<void> | void;
    /** 是否显示自带标题“快捷短语”（设置页已有分组标题时传 false）。 */
    heading?: boolean;
  } = $props();

  let error = $state<string | null>(null);
  let note = $state<string | null>(null);
  let busy = $state(false);
  let editing = $state<string | null>(null);
  let draftLabel = $state('');
  let draftText = $state('');
  let newLabel = $state('');
  let newText = $state('');

  async function act(fn: (() => Promise<void> | void) | undefined, okNote?: string): Promise<boolean> {
    error = null;
    note = null;
    if (!fn) {
      error = t('common.not_ready');
      return false;
    }
    busy = true;
    try {
      await fn();
      if (okNote) note = okNote;
      return true;
    } catch (e) {
      error = friendlyMessage(e);
      return false;
    } finally {
      busy = false;
    }
  }

  const statusOf = (id: string): CacheStatus => statuses[id] ?? 'missing';

  function send(p: Phrase) {
    const direct = statusOf(p.id) === 'ready';
    return act(onSend && (() => onSend(p.id)), direct ? t('quick.phrases.sent_direct') : t('quick.phrases.sent_live'));
  }

  async function add() {
    const c = checkPhrase(newLabel, newText, phrases.length, true);
    if (!c.ok) {
      error = phraseRejectMessage(c.reason);
      note = null;
      return;
    }
    if (await act(onAdd && (() => onAdd(c.label, c.text)))) {
      newLabel = '';
      newText = '';
    }
  }

  function startEdit(p: Phrase) {
    editing = p.id;
    draftLabel = p.label;
    draftText = p.text;
    error = null;
  }

  async function saveEdit(id: string) {
    const c = checkPhrase(draftLabel, draftText, phrases.length, false);
    if (!c.ok) {
      error = phraseRejectMessage(c.reason);
      note = null;
      return;
    }
    if (await act(onUpdate && (() => onUpdate(id, c.label, c.text)))) editing = null;
  }
</script>

<section aria-labelledby={heading ? 'phrases-title' : undefined} aria-label={heading ? undefined : t('quick.phrases.title')} class="flex flex-col gap-3" data-testid="quick-phrases">
  <div class="flex items-center justify-between gap-2">
    {#if heading}<h3 id="phrases-title" class="font-medium">{t('quick.phrases.title')}</h3>{:else}<span></span>{/if}
    <Button
      size="sm"
      data-testid="replay-last"
      title={t('quick.replay.hint')}
      disabled={busy || !canReplay}
      onclick={() => act(onReplay)}
    >
      {t('quick.replay.button')}
    </Button>
  </div>
  {#if !canReplay}
    <p data-testid="replay-none" class="m-0 text-small" style="color: var(--ink-2)">{t('quick.replay.none')}</p>
  {/if}

  {#if phrases.length === 0}
    <p data-testid="phrases-empty" class="m-0" style="color: var(--ink-2)">{t('quick.phrases.empty')}</p>
  {:else}
    <ul class="m-0 flex list-none flex-col gap-2 p-0">
      {#each phrases as p, i (p.id)}
        <li class="flex flex-col gap-1" data-testid="phrase-{p.id}">
          {#if editing === p.id}
            <Input
              type="text"
              data-testid="phrase-edit-label-{p.id}"
              aria-label={t('quick.phrases.label_placeholder')}
              placeholder={t('quick.phrases.label_placeholder')}
              bind:value={draftLabel}
            />
            <Input
              type="text"
              data-testid="phrase-edit-text-{p.id}"
              aria-label={t('quick.phrases.text_placeholder')}
              placeholder={t('quick.phrases.text_placeholder')}
              bind:value={draftText}
            />
            <div class="flex gap-2">
              <Button size="sm" variant="primary" data-testid="phrase-save-{p.id}" disabled={busy} onclick={() => saveEdit(p.id)}>
                {t('quick.phrases.save')}
              </Button>
              <Button size="sm" variant="ghost" onclick={() => (editing = null)}>{t('quick.phrases.cancel')}</Button>
            </div>
          {:else}
            <div class="flex items-center gap-2">
              <Button size="sm" data-testid="phrase-send-{p.id}" disabled={busy} onclick={() => send(p)}>
                {t('quick.phrases.send')}
              </Button>
              <span class="min-w-0 flex-1 truncate" data-testid="phrase-name-{p.id}">{displayName(p)}</span>
              {#if hotkeyLabel(i)}
                <span class="text-small" style="color: var(--ink-2)" data-testid="phrase-hotkey-{p.id}"
                  >{tf('quick.phrases.hotkey', { key: hotkeyLabel(i) ?? '' })}</span
                >
              {/if}
              <Button size="sm" variant="ghost" data-testid="phrase-edit-{p.id}" disabled={busy} onclick={() => startEdit(p)}>
                {t('quick.phrases.edit')}
              </Button>
              <Button
                size="sm"
                variant="ghost"
                data-testid="phrase-remove-{p.id}"
                disabled={busy}
                onclick={() => act(onRemove && (() => onRemove(p.id)))}
              >
                {t('quick.phrases.remove')}
              </Button>
            </div>
            <span class="text-small" style="color: var(--ink-2)" data-testid="phrase-status-{p.id}"
              >{statusText(statusOf(p.id))}</span
            >
          {/if}
        </li>
      {/each}
    </ul>
  {/if}

  <div class="flex flex-col gap-2 border-t border-[var(--line)] pt-3" data-testid="phrase-add">
    <Input
      type="text"
      data-testid="phrase-new-label"
      aria-label={t('quick.phrases.label_placeholder')}
      placeholder={t('quick.phrases.label_placeholder')}
      bind:value={newLabel}
    />
    <Input
      type="text"
      data-testid="phrase-new-text"
      aria-label={t('quick.phrases.text_placeholder')}
      placeholder={t('quick.phrases.text_placeholder')}
      bind:value={newText}
    />
    <Button size="sm" variant="primary" class="w-fit" data-testid="phrase-add-btn" disabled={busy} onclick={add}>{t('quick.phrases.add')}</Button>
  </div>

  {#if error}
    <p role="alert" class="m-0" data-testid="phrases-error" style="color: var(--bad)">{error}</p>
  {/if}
  {#if note}
    <p role="status" class="m-0" data-testid="phrases-note" style="color: var(--ink-2)">{note}</p>
  {/if}
</section>
