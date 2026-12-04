<script lang="ts">
  import { onMount } from 'svelte';
  import Button from '$lib/components/Button.svelte';
  import HelpTip from '$lib/components/HelpTip.svelte';
  import SettingGroup from '../SettingGroup.svelte';
  import { t, tf } from '$lib/i18n';
  import { tauriQuickApi, type QuickApi } from '$lib/quick/api';
  import QuickPhrasePanel from '$lib/quick-phrases/QuickPhrasePanel.svelte';
  import { MAX_PHRASES, type Phrase } from '$lib/quick-phrases/types';
  import { addPhrase, newPhraseId, parseSpeakCfg, phrasesPatch, removePhrase, updatePhrase } from './config';

  // 设置 → 常用语：增删改 `speak.phrases`（经 set_config 整体替换数组），[说] 走 speak_phrase（仍遵守发送前确认），
  // [重播上一句] 走 replay_last。挂载方式见 PRODUCT.md「常用语设置页」：主窗口设置里新增子页 `phrases` 渲染本组件。
  let { api = tauriQuickApi }: { api?: Pick<QuickApi, 'getConfig' | 'setConfig' | 'speakPhrase' | 'replayLast'> } = $props();

  let phrases = $state<Phrase[]>([]);
  let loadError = $state(false);
  /** 成功读到过盘上的常用语才允许编辑；否则保存会用空数组覆盖盘上的。 */
  let loaded = $state(false);

  async function load() {
    try {
      const c = await api.getConfig();
      if (!c) throw new Error('no config');
      phrases = parseSpeakCfg(c).phrases;
      loadError = false;
      loaded = true;
    } catch {
      loadError = true;
      loaded = false;
    }
  }
  onMount(() => void load());

  // 写入串行：连点时后一次基于前一次落盘后的结果，避免互相覆盖
  let chain: Promise<unknown> = Promise.resolve();
  function write(make: (cur: Phrase[]) => Phrase[]): Promise<void> {
    const job = async () => {
      if (!loaded) throw { user_message: t('settings.phrases.load_failed') };
      const next = make(phrases);
      try {
        const after = await api.setConfig(phrasesPatch(next));
        phrases = after ? parseSpeakCfg(after).phrases : next;
      } catch {
        await load(); // 以盘上的为准
        throw { user_message: t('settings.phrases.save_failed') };
      }
    };
    const run = chain.then(job, job);
    chain = run.catch(() => {});
    return run;
  }
</script>

<section class="flex flex-col gap-3" data-testid="phrases-page">
  <SettingGroup title={t('settings.sub.phrases')} description={tf('settings.phrases.desc', { max: String(MAX_PHRASES) })}>
    {#snippet actions()}<HelpTip text={t('settings.phrases.help')} testid="help-phrases" />{/snippet}
    {#if loadError}
      <p role="alert" class="m-0 mb-2" data-testid="phrases-load-error" style="color: var(--bad)">{t('settings.phrases.load_failed')}</p>
      <Button size="sm" class="w-fit" data-testid="phrases-retry" onclick={() => void load()}>{t('common.retry')}</Button>
    {:else}
      <QuickPhrasePanel
        heading={false}
        {phrases}
        onAdd={(label, text) => write((cur) => addPhrase(cur, label, text, newPhraseId))}
        onUpdate={(id, label, text) => write((cur) => updatePhrase(cur, id, label, text))}
        onRemove={(id) => write((cur) => removePhrase(cur, id))}
        onSend={async (id) => {
          await api.speakPhrase(id);
        }}
        onReplay={() => api.replayLast()}
      />
    {/if}
  </SettingGroup>
</section>
