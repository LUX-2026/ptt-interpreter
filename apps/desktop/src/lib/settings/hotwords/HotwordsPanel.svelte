<script lang="ts">
  import { onMount } from 'svelte';
  import { t } from '$lib/i18n';
  import Button from '$lib/components/Button.svelte';
  import { friendlyMessage } from '$lib/privacy/logic';
  import HotwordQuickFold from './HotwordQuickFold.svelte';
  import HotwordsPage from './HotwordsPage.svelte';
  import { realHotwordServices, type HotwordData, type HotwordServices } from './services';
  import type { Hotword, HotwordSide } from './types';
  import type { PatchFn } from '../types';

  // 热词子页的接线层：读 `hotwords.*` → HotwordsPage；编辑即存（hotwords_set / set_config），成功后用已保存的列表更新本地，
  // 失败抛给页面显示白话原因（页面会保留未保存的编辑状态，不丢用户输入）。
  // 两个总开关优先走外壳的 patch，这样保存状态会落在对应的 SettingRow 上。
  let { services = realHotwordServices, patch = undefined }: { services?: HotwordServices; patch?: PatchFn } = $props();

  let data = $state<HotwordData | null>(null);
  let failure = $state<string | null>(null);

  async function load() {
    failure = null;
    try {
      data = await services.load();
    } catch (e) {
      failure = friendlyMessage(e);
    }
  }

  async function change(side: HotwordSide, list: Hotword[]) {
    await services.setList(side, list);
    if (data) data = side === 'peer' ? { ...data, peer: list } : { ...data, mine: list };
  }

  async function toggle(key: 'enabled' | 'pinyin', value: boolean, rowId: string) {
    if (patch) {
      const ok = await patch(`hotwords.${key}`, value, rowId);
      if (ok === false) throw new Error(t('common.not_ready'));
    } else {
      await services.toggle(key, value);
    }
    if (data) data = { ...data, [key]: value };
  }

  onMount(load);
</script>

{#if data}
  <div class="mb-3">
    <HotwordQuickFold list={data.peer} onAdd={(term, side) => services.add(term, side)} onAdded={() => void load()} />
  </div>
  <HotwordsPage
    peer={data.peer}
    mine={data.mine}
    enabled={data.enabled}
    pinyinOn={data.pinyin}
    onChange={change}
    onToggle={toggle}
    getPinyin={(term) => services.pinyin(term)}
  />
{:else if failure}
  <div role="alert" data-testid="hotwords-load-failed" style="color: var(--bad)">
    <p>{failure}</p>
    <Button size="sm" onclick={load}>{t('common.retry')}</Button>
  </div>
{:else}
  <p data-testid="hotwords-loading" style="color: var(--ink-2)">{t('settings.hotwords.loading')}</p>
{/if}
