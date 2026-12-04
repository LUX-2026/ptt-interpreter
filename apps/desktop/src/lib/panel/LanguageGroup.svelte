<script lang="ts">
  // 快捷面板 · 语言组（票 47 / 快捷面板 §4.5）：我说、对方说、对调；与设置 / 首页同一份 lang 配置，只影响下一句。
  import { t } from '$lib/i18n';
  import SelectField from '$lib/components/SelectField.svelte';
  import { LANG_OPTIONS_ALL } from '$lib/settings/languages';
  import Group from './Group.svelte';

  let {
    mine,
    peer,
    onSetLang,
    onSwap,
  }: {
    mine: string;
    peer: string;
    onSetLang: (which: 'mine' | 'peer', value: string) => void;
    onSwap: () => void;
  } = $props();

  const options = LANG_OPTIONS_ALL.filter((l) => l.enabled !== false && l.verified !== false);
</script>

<Group id="language" title={t('panel.language.title')}>
  <div class="row">
    <span class="label">{t('panel.language.mine')}</span>
    <SelectField
      class="min-w-0 flex-1"
      size="sm"
      aria-label={t('panel.language.mine')}
      data-testid="panel-language-mine"
      value={mine}
      onchange={(e) => onSetLang('mine', (e.currentTarget as HTMLSelectElement).value)}
    >
      {#each options as l (l.code)}
        <option value={l.code}>{l.name}</option>
      {/each}
    </SelectField>
  </div>

  <div class="row">
    <span class="label">{t('panel.language.peer')}</span>
    <SelectField
      class="min-w-0 flex-1"
      size="sm"
      aria-label={t('panel.language.peer')}
      data-testid="panel-language-peer"
      value={peer}
      onchange={(e) => onSetLang('peer', (e.currentTarget as HTMLSelectElement).value)}
    >
      <option value="auto">{t('panel.language.auto')}</option>
      {#each options as l (l.code)}
        <option value={l.code}>{l.name}</option>
      {/each}
    </SelectField>
  </div>

  <button type="button" class="swap" data-testid="panel-language-swap" onclick={onSwap}>
    {t('panel.language.swap')}
  </button>
</Group>

<style>
  .row {
    display: flex;
    align-items: center;
    gap: 8px;
    min-height: 28px;
  }

  .label {
    flex: none;
    min-width: 48px;
    color: var(--ink-2);
    font-size: var(--fs-small);
  }

  .swap:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 2px;
  }

  .swap {
    align-self: flex-start;
    padding: 2px 8px;
    border: 1px solid var(--line-strong);
    border-radius: var(--radius);
    background: transparent;
    color: var(--ink);
    font: inherit;
    font-size: var(--fs-small);
    cursor: pointer;
  }

  .swap:hover {
    background: var(--mute-soft);
  }
</style>
