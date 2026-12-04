<script lang="ts">
  import { onMount } from 'svelte';
  import { t, tf } from '$lib/i18n';
  import { friendlyMessage } from '$lib/privacy/logic';
  import { Button } from '$lib/components/ui/button';
  import Alert from '$lib/components/Alert.svelte';
  import HotkeysPage from './HotkeysPage.svelte';
  import { saveFailureText } from './logic';
  import { PartialApplyError, realHotkeyServices, type HotkeyData, type HotkeyServices } from './services';

  // 热键子页的接线层：读配置与场景 → 交给 HotkeysPage；保存走 services（先 hotkeys_check，再 set_config / scene_update）。
  // 录入期间暂停全局热键（hotkeys_suspend）、[测试]（hotkey_test）经 services 接后端（波 4b-E）。
  let { services = realHotkeyServices }: { services?: HotkeyServices } = $props();

  let data = $state<HotkeyData | null>(null);
  let failure = $state<string | null>(null);

  async function load() {
    failure = null;
    try {
      data = await services.load();
    } catch (err) {
      failure = friendlyMessage(err);
    }
  }

  async function apply(changes: Parameters<HotkeyServices['apply']>[0]) {
    try {
      await services.apply(changes);
    } catch (err) {
      // 失败也重读：多次落盘不是原子的，界面必须以实际落盘为准；部分保存时说清“已保存几项、第几项失败”。
      await load();
      if (err instanceof PartialApplyError) {
        const text = tf('settings.hotkeys.partial_failed', {
          saved: String(err.saved),
          failed: String(err.failedIndex),
          reason: saveFailureText(err.cause),
        });
        throw Object.assign(new Error(text), { user_message: text });
      }
      throw err;
    }
    await load();
  }

  onMount(load);
</script>

{#if data}
  <HotkeysPage
    values={data.values}
    scenes={data.scenes}
    autoOpenRun={data.autoOpenRun}
    onChange={apply}
    onCheck={(m) => services.check(m)}
    onTest={(name) => services.test(name)}
    onSuspend={(on) => services.suspend(on)}
    onAutoOpenRunChange={async (on) => {
      await services.setAutoOpenRun(on);
      await load();
    }}
  />
{:else if failure}
  <Alert tone="bad" data-testid="hotkeys-load-failed">
    <p class="m-0">{failure}</p>
    <Button size="sm" variant="outline" class="mt-2" onclick={load}>{t('settings.hotkeys.retry_load')}</Button>
  </Alert>
{:else}
  <p class="m-0 text-body" style="color: var(--ink-2)" role="status" data-testid="hotkeys-loading">{t('settings.hotkeys.loading')}</p>
{/if}
