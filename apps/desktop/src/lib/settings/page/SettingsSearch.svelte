<script lang="ts">
  import { onMount, tick } from 'svelte';
  import { t } from '$lib/i18n';
  import { searchSettings, type SearchEntry, type SearchTab } from '../search';
  import type { Provider } from '$lib/link/capabilities';

  // 设置搜索（票 08 → 票 74 → 票 16）：输入中文界面词 / 英文词 / 服务商名，点结果定位到对应设置项并高亮。
  // 索引覆盖默认单页与高级设置六分区；命中先切页，再展开折叠、滚到 `set-*` 行并高亮。
  // 只做定位，不改任何配置（仅为「目标只在豆包/Gemini 下渲染」的结果切 provider）。
  let {
    provider = 'gemini',
    tab = 'simple',
    onProvider,
    onNavigate,
    onTab,
    onSimple,
  }: {
    provider?: Provider;
    /** 当前所在标签；`simple` = 简单设置单页。 */
    tab?: SearchTab;
    /** 切服务商：写 `link.cloud.provider` 并等视图刷新；返回 false = 被首次告知闸门拦下。 */
    onProvider?: (p: Provider) => void | boolean | Promise<unknown>;
    /** 目标不在当前页时切页（真实路由）。 */
    onNavigate?: (route: string) => void;
    /** 切到高级标签。 */
    onTab?: (tab: Exclude<SearchTab, 'simple'>) => void;
    /** 从高级标签回到简单设置页。 */
    onSimple?: () => void;
  } = $props();

  let query = $state('');
  let hits = $derived(searchSettings(query));
  let inputEl = $state<HTMLInputElement | null>(null);
  const tabLabel = (id: SearchTab) => (id === 'simple' ? t('settings.title') : t('settings.adv.page.title'));

  async function waitForEl(testid: string, timeoutMs = 1200): Promise<HTMLElement | null> {
    const end = Date.now() + timeoutMs;
    while (Date.now() < end) {
      const el = document.querySelector<HTMLElement>(`[data-testid="${testid}"]`);
      if (el) return el;
      await new Promise((r) => setTimeout(r, 16));
    }
    return null;
  }

  async function go(h: SearchEntry) {
    if (h.route) {
      onNavigate?.(h.route);
      return;
    }
    if (h.tab !== tab) {
      if (h.tab === 'simple') onSimple?.();
      else onTab?.(h.tab);
      await tick();
    }
    const expandChain = h.expandChain ?? (h.expand ? [h.expand] : []);
    if (h.provider && h.provider !== provider) {
      const ok = await onProvider?.(h.provider);
      if (ok === false) {
        // 首次告知闸门拒绝：不写配置、不滚到不存在的行；滚到服务商行，告知卡就在那里。
        // 票 16：切到高级页后云端分区默认折叠，先展开它，否则服务商行与告知卡都没有挂载。
        for (const key of expandChain) {
          if (key !== 'set-adv-link-cloud') continue;
          const sec = await waitForEl(key, 600);
          const summary = sec?.querySelector<HTMLElement>('summary');
          if (summary && !sec?.querySelector('details[open]')) summary.click();
          await tick();
        }
        const row = await waitForEl('set-cloud-provider');
        if (!row) return;
        row.scrollIntoView?.({ block: 'center' });
        row.classList.add('settings-search-hl');
        setTimeout(() => row.classList.remove('settings-search-hl'), 1200);
        return;
      }
      await tick();
    }
    for (const key of expandChain) {
      // Fold 的内容只在 open 时挂载；点 summary 让 bind:open 生效，再等下一层目标出现。
      const sec = await waitForEl(key, 600);
      const summary = sec?.querySelector<HTMLElement>('summary');
      if (summary && !sec?.querySelector('details[open]')) summary.click();
      await tick();
    }
    if (!h.target) return;
    const el = await waitForEl(h.target);
    if (!el) return;
    el.scrollIntoView?.({ block: 'center' });
    el.classList.add('settings-search-hl');
    setTimeout(() => el.classList.remove('settings-search-hl'), 1200);
  }

  function clear() {
    query = '';
    inputEl?.focus();
  }

  // ⌘F / Ctrl+F 聚焦搜索框（03 §0.1）。
  onMount(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'f') {
        e.preventDefault();
        inputEl?.focus();
        inputEl?.select();
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  });
</script>

<div class="wrap" role="search">
  <input
    bind:this={inputEl}
    class="field"
    type="search"
    autocomplete="off"
    spellcheck="false"
    placeholder={t('settings.search.placeholder')}
    aria-label={t('settings.search.placeholder')}
    bind:value={query}
    data-testid="settings-search-input"
  />
  {#if query.trim() !== ''}
    <div class="panel">
      {#if hits.length === 0}
        <p class="empty" data-testid="settings-search-empty">
          {t('settings.search.empty')}
          <button type="button" class="clear" data-testid="settings-search-clear" onclick={clear}>{t('settings.search.clear')}</button>
        </p>
      {:else}
        <ul class="results" data-testid="settings-search-results">
          {#each hits as h (`${h.route ?? h.target ?? ''}|${h.label}`)}
            <li>
              <button
                type="button"
                class="hit"
                data-testid={`settings-search-hit-${h.target ?? `route-${h.label}`}`}
                onclick={() => void go(h)}
              >
                <span>{h.label}</span>
                {#if h.tab !== tab}<span class="tab">{tabLabel(h.tab)}</span>{/if}
              </button>
            </li>
          {/each}
        </ul>
      {/if}
    </div>
  {/if}
</div>

<style>
  .wrap {
    position: relative;
    width: 100%;
  }
  .field {
    width: 100%;
    min-height: 32px;
    border: 1px solid var(--line-strong);
    border-radius: var(--radius);
    background: var(--surface-2);
    color: var(--ink);
    padding: 0 10px;
    font-size: var(--fs-body, 13px);
  }
  .panel {
    position: absolute;
    top: calc(100% + 4px);
    right: 0;
    z-index: 40;
    width: min(320px, 80vw);
    max-height: 55vh;
    overflow: auto;
    padding: 6px;
    border: 1px solid var(--line-strong);
    border-radius: var(--radius);
    background: var(--surface);
    box-shadow: var(--shadow-card);
  }
  .results {
    display: flex;
    flex-direction: column;
    gap: 2px;
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .hit {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    width: 100%;
    padding: 6px 8px;
    border: 0;
    border-radius: var(--radius-sm, 4px);
    background: transparent;
    color: var(--ink);
    font-size: var(--fs-small, 12px);
    text-align: left;
    cursor: pointer;
  }
  .hit:hover {
    background: var(--accent-soft);
    color: var(--accent);
  }
  /* 票 10：命中项焦点用焦点环令牌（accent-listen，在 surface 上 ≥3:1），不再用 1.2:1 的淡底+去 outline。
     环向内收 2px，避免被 6px 面板内边距裁掉；键盘焦点与悬停可同时出现，互不覆盖。 */
  .hit:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: -2px;
    background: var(--surface-2);
    color: var(--ink);
  }
  .tab {
    flex: none;
    color: var(--ink-2);
    font-size: 11px;
  }
  .empty {
    display: flex;
    align-items: center;
    gap: 8px;
    margin: 0;
    padding: 4px 6px;
    color: var(--ink-2);
    font-size: var(--fs-small, 12px);
  }
  .clear {
    border: 0;
    background: transparent;
    color: var(--accent);
    font-size: inherit;
    cursor: pointer;
  }
</style>
