<script lang="ts">
  import { onMount } from 'svelte';
  import { commands, events } from '$lib/bindings';
  import { t } from '$lib/i18n';

  // 开场说明询问（01 §3.4〔V1-068〕）：克隆声第一次发言前，后端发 `disclosure_ask{}`；
  // 非模态一行「要在开头播放一句说明吗？[播放说明] [这次不用]」，回答走 `disclosure_answer{play}`；绝不自动播放，也不挡路。
  // 放在字幕窗提示区（不依赖输入坞是否展开，否则收起时会错过询问）。
  let open = $state(false);
  let busy = $state(false);
  let failed = $state(false);

  onMount(() => {
    let alive = true;
    let off: (() => void) | undefined;
    void events.disclosureAsk
      .listen(() => {
        failed = false;
        open = true;
      })
      .then((u) => (alive ? (off = u) : u()))
      .catch(() => {});
    return () => {
      alive = false;
      off?.();
    };
  });

  async function answer(play: boolean) {
    if (busy) return;
    busy = true;
    failed = false;
    try {
      const r = await commands.disclosureAnswer(play);
      if (r.status === 'error') failed = true;
      else open = false;
    } catch {
      failed = true;
    } finally {
      busy = false;
    }
  }
</script>

{#if open}
  <div class="ask" role="status" data-testid="disclosure-ask">
    <span>{t('dock.disclosure.ask')}</span>
    <button type="button" class="hud-btn" data-testid="disclosure-play" disabled={busy} onclick={() => void answer(true)}>{t('dock.disclosure.play')}</button>
    <button type="button" class="hud-btn" data-testid="disclosure-skip" disabled={busy} onclick={() => void answer(false)}>{t('dock.disclosure.skip')}</button>
    {#if failed}<span class="bad" role="alert">{t('dock.disclosure.failed')}</span>{/if}
  </div>
{/if}

<style>
  .ask {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-2);
    font-size: var(--hud-fs);
    color: var(--hud-ink-2);
  }
  .bad {
    color: var(--hud-bad-ink);
  }
  /* HUD 文本按钮皮肤统一在 styles/hud.css `.hud-btn`（票 15）。 */
</style>
