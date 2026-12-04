<script lang="ts">
  // 引导第 4 步「语言对」（票 35）：我说 中文/English；对方说 自动识别/中文/English。
  // 预选齐，不操作也能下一步；选项只有中文/英文/自动识别（见 `docs/design/DESIGN.md`）。
  import { t } from '$lib/i18n';
  import SelectField from '$lib/components/SelectField.svelte';

  export type LangPick = 'auto' | 'zh' | 'en';

  let {
    mine,
    peer,
    onPick,
  }: {
    mine: LangPick;
    peer: LangPick;
    onPick: (which: 'mine' | 'peer', value: LangPick) => void;
  } = $props();

  const onChange = (which: 'mine' | 'peer') => (e: Event) => {
    onPick(which, (e.currentTarget as HTMLSelectElement).value as LangPick);
  };
</script>

<section class="flex flex-col gap-3" data-testid="wizard-step-4">
  <div class="panel">
    <div class="row" data-testid="wizard-lang-mine-row">
      <span class="flex-1" id="wizard-lang-mine-label">{t('wizard.lang.mine')}</span>
      <SelectField
        class="w-40"
        aria-labelledby="wizard-lang-mine-label"
        value={mine}
        onchange={onChange('mine')}
        data-testid="wizard-lang-mine"
      >
        <option value="zh">{t('wizard.lang.zh')}</option>
        <option value="en">{t('wizard.lang.en')}</option>
      </SelectField>
    </div>

    <div class="row" data-testid="wizard-lang-peer-row">
      <span class="flex-1" id="wizard-lang-peer-label">{t('wizard.lang.peer')}</span>
      <SelectField
        class="w-40"
        aria-labelledby="wizard-lang-peer-label"
        value={peer}
        onchange={onChange('peer')}
        data-testid="wizard-lang-peer"
      >
        <option value="auto">{t('wizard.lang.auto')}</option>
        <option value="zh">{t('wizard.lang.zh')}</option>
        <option value="en">{t('wizard.lang.en')}</option>
      </SelectField>
    </div>
  </div>

  <p class="m-0 text-small text-[var(--ink-2)]">{t('wizard.lang.hint')}</p>
</section>

<style>
  .panel {
    background: var(--surface);
    border: 1px solid var(--line);
    border-radius: var(--radius-lg);
    box-shadow: var(--shadow-card);
  }
  .row {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 12px 14px;
    font-size: var(--fs-body);
  }
  .row + .row {
    border-top: 1px solid var(--line);
  }
</style>
