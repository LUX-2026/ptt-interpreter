<script lang="ts">
  // 字幕窗 · 总结带（字幕窗 §4 / §6.2）：内容区上方的一条带，不再是整窗模式。
  // 条目 = 一句总结 + 一行出处；行尾动作只在悬停/聚焦出现；删除单行就地确认。
  // 默认显示三行，第 4 条起滚动（底部淡出遮罩提示还可滚）；可整体收起；在底部时跟随新条目，上翻时不打断。
  // 刷新：每 30 秒或每积累 3 条新字幕（定稿字幕由 OverlayWindow 计数传入）；失败只动带内一行，不清已有条目。
  // 顶行是「当前话题」（SPEC-MT-01）：状态点 + 单行省略号标题，完整标题进可访问名。
  import { onDestroy, onMount, tick } from 'svelte';
  import { t, tf } from '$lib/i18n';
  import { isNotReady } from '$lib/ipc';
  import { resolveSources } from '$lib/minutes-panel/logic';
  import type { MinutesItem, MinuteTopic, SourceLine } from '$lib/minutes-panel/types';
  import type { OverlayMinutesApi } from './minutes';
  import { atBottom, bandScrollable, BAND_ROWS, orderedItems, shouldRefresh, sourceLineOf } from './minutes-logic';

  let {
    api,
    translateBroken = false,
    finalCount = 0,
    pollMs = 5000,
    refreshMs = 30_000,
  }: {
    api: OverlayMinutesApi;
    /** 旁听侧连续 2 句最终翻译失败（`listen_health.translate_broken`）：独立只读事实。 */
    translateBroken?: boolean;
    /** 已到达的定稿字幕条数（字幕窗计数器）；每 3 条触发一次刷新。 */
    finalCount?: number;
    pollMs?: number;
    refreshMs?: number;
  } = $props();

  let items = $state<MinutesItem[]>([]);
  let topics = $state<MinuteTopic[]>([]);
  let live = $state(false);
  let enabled = $state(false);
  let lines = $state<SourceLine[]>([]);
  let sessionId = $state<number | null>(null);
  let failStreak = $state(0);
  let refreshFailed = $state(false);
  let editingId = $state<number | null>(null);
  let draft = $state('');
  let deletingId = $state<number | null>(null);
  let expandedId = $state<number | null>(null);
  let actionError = $state<string | null>(null);
  let busy = false;
  let disposed = false;

  const view = $derived(orderedItems(items));
  const stale = $derived(failStreak > 0 || refreshFailed);
  /** 当前话题（P0a 至多一条，`status:"current"`）。 */
  const topic = $derived(topics[0] ?? null);
  /** 标题出现前先给一行「正在整理话题…」：只看“总结在跑且还没有话题”，失败态仍由顶栏那行说明。 */
  const topicPending = $derived(topic === null && live && enabled);

  // 总结带：默认三行、超出滚动、可整体收起；收起只是让出空间，条目仍在内存里。
  let collapsed = $state(false);
  const scrollable = $derived(bandScrollable(view.length));
  let bodyEl: HTMLElement | undefined = $state();
  /** 是否跟随最新条目：用户上翻即停跟，滚回底部恢复。 */
  let follow = $state(true);

  function onScroll(): void {
    if (bodyEl) follow = atBottom(bodyEl);
  }

  $effect(() => {
    void view.length;
    void collapsed;
    if (!follow || collapsed) return;
    void tick().then(() => {
      // tick 期间用户可能刚上翻：再确认一次，不把视口抢回底部
      if (!follow) return;
      if (bodyEl) bodyEl.scrollTop = bodyEl.scrollHeight;
    });
  });

  async function load(): Promise<void> {
    try {
      const snap = await api.get();
      if (disposed) return;
      // 更新失败：本轮什么都不动（已有条目保持），只在顶栏给一行可重试事实。
      sessionId = snap.sessionId;
      items = snap.items;
      topics = snap.topics;
      live = snap.live;
      enabled = snap.enabled;
      failStreak = snap.failStreak;
      // 轮询读成功不代表总结任务成功：只有一次显式刷新成功才撤掉顶栏那行（§6.2）。
      if (sessionId !== null) {
        try {
          lines = await api.sourceLines(sessionId);
        } catch {
          // 出处句读不到：条目照常显示，出处行回落到「发言人 ?」，不整窗报错。
        }
      }
    } catch {
      if (!disposed) refreshFailed = true;
    }
  }

  async function refresh(): Promise<void> {
    if (busy) return;
    busy = true;
    try {
      await api.refresh();
      refreshFailed = false;
      await load();
    } catch {
      refreshFailed = true;
    } finally {
      busy = false;
    }
  }

  // 每 30 秒一次；新字幕每 3 条一次（两个触发点独立，互不代替）。
  let pendingFinals = 0;
  let lastFinals = 0;
  $effect(() => {
    const n = finalCount;
    if (n < lastFinals) {
      lastFinals = n;
      pendingFinals = 0;
      return;
    }
    pendingFinals += n - lastFinals;
    lastFinals = n;
    if (shouldRefresh(pendingFinals)) {
      pendingFinals = 0;
      void refresh();
    }
  });

  let timer: ReturnType<typeof setInterval> | null = null;
  let refreshTimer: ReturnType<typeof setInterval> | null = null;
  onMount(() => {
    void load();
    timer = setInterval(() => void load(), pollMs);
    refreshTimer = setInterval(() => void refresh(), refreshMs);
  });
  onDestroy(() => {
    disposed = true;
    if (timer !== null) clearInterval(timer);
    if (refreshTimer !== null) clearInterval(refreshTimer);
  });

  async function guarded(fn: () => Promise<void>): Promise<boolean> {
    if (busy) return false;
    busy = true;
    actionError = null;
    try {
      await fn();
      return true;
    } catch (e) {
      actionError = isNotReady(e) ? t('common.not_ready') : t('minutes.live.action_failed');
      return false;
    } finally {
      busy = false;
    }
  }

  async function togglePin(it: MinutesItem): Promise<void> {
    const to = !it.pinned;
    if (await guarded(() => api.pin(it.id, to))) {
      items = orderedItems(items.map((x) => (x.id === it.id ? { ...x, pinned: to } : x)));
    }
  }

  function startEdit(it: MinutesItem): void {
    editingId = it.id;
    draft = it.text;
    deletingId = null;
  }

  async function saveEdit(): Promise<void> {
    const id = editingId;
    const text = draft.replace(/\s+/g, ' ').trim();
    if (id === null) return;
    if (text === '') {
      actionError = t('minutes.live.action_failed');
      return;
    }
    if (await guarded(() => api.edit(id, text))) {
      items = items.map((x) => (x.id === id ? { ...x, text: [...text].slice(0, 200).join(''), user_edited: true } : x));
      editingId = null;
    }
  }

  async function confirmDelete(id: number): Promise<void> {
    if (await guarded(() => api.remove(id))) {
      items = items.filter((x) => x.id !== id);
      deletingId = null;
      if (expandedId === id) expandedId = null;
    }
  }

  const sourcesOf = (it: MinutesItem) => resolveSources(it, lines);
</script>

<section
  class="summary-band"
  data-testid="summary-band"
  data-rows={BAND_ROWS}
  data-scrollable={scrollable}
  data-collapsed={collapsed}
  data-follow={follow}
  aria-label={t('minutes.live.title')}
>
  {#if topic !== null || topicPending}
    <div
      class="topic-row"
      data-testid="summary-topic"
      data-status={topic?.status ?? 'pending'}
      aria-live="polite"
      aria-atomic="true"
    >
      <span class="topic-dot" data-testid="summary-topic-dot" aria-hidden="true"></span>
      {#if topic !== null}
        {#key topic.title}
          <span
            class="topic-text"
            data-testid="summary-topic-text"
            aria-label={tf('overlay.summary.topic', { title: topic.title })}
          >{tf('overlay.summary.topic', { title: topic.title })}</span>
        {/key}
      {:else}
        <span class="topic-text pending" data-testid="summary-topic-pending">{t('overlay.summary.topic_pending')}</span>
      {/if}
    </div>
  {/if}

  <div class="band-head">
    <span class="band-label" data-testid="summary-band-label">{t('overlay.summary.title')}</span>
    {#if stale}
      <button type="button" class="retry" data-testid="minutes-live-retry" onclick={() => void refresh()}>
        {t('minutes.live.retry')}
      </button>
    {/if}
    {#if translateBroken}
      <span class="health" role="status" data-testid="minutes-translate-broken">{t('minutes.live.translate_broken')}</span>
    {/if}
    <span class="spacer"></span>
    <button
      type="button"
      class="collapse-btn"
      data-testid="summary-collapse"
      aria-expanded={!collapsed}
      onclick={() => (collapsed = !collapsed)}
    >
      {collapsed ? t('overlay.summary.expand') : t('overlay.summary.collapse')}
    </button>
  </div>

  {#if actionError}
    <p role="alert" class="action-error" data-testid="minutes-live-action-error">{actionError}</p>
  {/if}

  {#if !collapsed}
    <div class="band-wrap">
      <ul class="list" data-testid="minutes-live-list" bind:this={bodyEl} onscroll={onScroll} style="--summary-rows: {BAND_ROWS}">
        {#each view as it (it.id)}
          <li class="row" data-testid="minutes-live-item" data-id={it.id} data-pinned={it.pinned ? 'true' : 'false'}>
            {#if editingId === it.id}
              <input
                type="text"
                class="edit-input"
                aria-label={t('minutes.live.edit.label')}
                data-testid="minutes-live-edit-input"
                maxlength={200}
                bind:value={draft}
                onkeydown={(e) => {
                  if (e.key === 'Enter') {
                    e.preventDefault();
                    void saveEdit();
                  } else if (e.key === 'Escape') editingId = null;
                }}
              />
              <div class="actions open">
                <button type="button" class="mini primary" data-testid="minutes-live-edit-save" onclick={() => void saveEdit()}>{t('minutes.edit.save')}</button>
                <button type="button" class="mini" data-testid="minutes-live-edit-cancel" onclick={() => (editingId = null)}>{t('common.cancel')}</button>
              </div>
            {:else}
              <p class="text" data-testid="minutes-live-text">{it.text}</p>
              <div class="actions">
                <button type="button" class="mini" aria-pressed={it.pinned} data-testid="minutes-live-pin" onclick={() => void togglePin(it)}>
                  {it.pinned ? t('minutes.unpin') : t('minutes.pin')}
                </button>
                <button type="button" class="mini" data-testid="minutes-live-edit" onclick={() => startEdit(it)}>{t('minutes.live.edit')}</button>
                {#if deletingId === it.id}
                  <span class="delete-prompt" role="alert" data-testid="minutes-live-delete-prompt">{t('minutes.live.delete.prompt')}</span>
                  <button type="button" class="mini danger" data-testid="minutes-live-delete-yes" onclick={() => void confirmDelete(it.id)}>{t('minutes.live.delete.yes')}</button>
                  <button type="button" class="mini" data-testid="minutes-live-delete-no" onclick={() => (deletingId = null)}>{t('common.cancel')}</button>
                {:else}
                  <button type="button" class="mini" data-testid="minutes-live-delete" onclick={() => (deletingId = it.id)}>{t('minutes.live.delete')}</button>
                {/if}
              </div>
            {/if}
            <button
              type="button"
              class="source"
              data-testid="minutes-live-source"
              aria-expanded={expandedId === it.id}
              onclick={() => (expandedId = expandedId === it.id ? null : it.id)}
            >
              {sourceLineOf(it, lines)}
            </button>
            {#if expandedId === it.id}
              <div class="sources" data-testid="minutes-live-source-lines">
                {#if sourcesOf(it).found.length === 0}
                  <span class="source-none">{t('minutes.source.none')}</span>
                {:else}
                  {#each sourcesOf(it).found.slice(0, 3) as l (l.id)}
                    <p class="source-line"><b>{l.speaker}</b>：{l.translated ?? l.raw}</p>
                  {/each}
                {/if}
              </div>
            {/if}
          </li>
        {/each}
      </ul>
      {#if scrollable && !follow}
        <div class="fade" data-testid="summary-fade" aria-hidden="true"></div>
      {/if}
    </div>
  {/if}
</section>

<style>
  /* 总结带：内容区上方的一条带，不抢消息区（字幕窗 §6.2）。
     A · Console：整条是一块近实底表面（pop-bg 保证 0.7 透明度下文字对比度），
     条目用细线分隔，不再是几块独立漂浮芯片。 */
  .summary-band {
    display: flex;
    flex: 0 0 auto;
    flex-direction: column;
    min-height: 0;
    gap: var(--space-1);
    padding: 5px 8px;
    border: 1px solid var(--hud-line);
    border-radius: var(--hud-r);
    background: var(--hud-pop-bg);
  }
  .band-head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-2);
    min-height: 0;
  }
  /* 当前话题（SPEC-MT-01）：顶行、单行省略号，标题更新时 160ms 淡入；减少动效时直接换字。 */
  .topic-row {
    display: flex;
    align-items: center;
    gap: var(--space-2);
    min-height: 28px;
    min-width: 0;
  }
  /* 状态点：6px 圆角方点，永远与文字成对出现（DESIGN「状态点」/ R15：HUD 内“在”用中性 ink，
     teal 只属于译文与焦点环；未知/待定用非文本档 ink-3）。 */
  .topic-dot {
    flex: none;
    width: 6px;
    height: 6px;
    border-radius: var(--hud-r-2xs);
    background: var(--hud-ink);
  }
  .topic-row[data-status='pending'] .topic-dot {
    background: var(--hud-ink-3);
  }
  .topic-text {
    flex: 1 1 auto;
    min-width: 0;
    overflow: hidden;
    color: var(--hud-ink);
    font-size: var(--hud-fs);
    text-overflow: ellipsis;
    white-space: nowrap;
    animation: topic-in var(--dur) var(--ease);
  }
  .topic-text.pending {
    color: var(--hud-ink-2);
    animation: none;
  }
  @keyframes topic-in {
    from {
      opacity: 0;
    }
    to {
      opacity: 1;
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .topic-text {
      animation: none;
    }
  }
  .band-label {
    color: var(--hud-ink-2);
    font-size: var(--hud-fs);
  }
  .spacer {
    flex: 1 1 auto;
    min-width: 0;
  }
  /* 类名不与 Tailwind 的 .collapse（visibility: collapse）撞名；否则按钮被全局样式藏起来。 */
  .collapse-btn {
    flex: none;
    min-height: 0;
    height: 22px;
    padding: 0 var(--space-2);
    border: 0;
    border-radius: var(--hud-r-sm);
    background: transparent;
    color: var(--hud-ink-2);
    font-size: var(--hud-fs);
    cursor: pointer;
    transition:
      background-color var(--dur) var(--ease),
      color var(--dur) var(--ease);
  }
  .collapse-btn:hover {
    background: var(--hud-hover);
    color: var(--hud-ink);
  }
  .band-wrap {
    position: relative;
    min-height: 0;
  }
  /* 默认三行；第 4 条起滚动。em 随带内字号走，不写死像素。 */
  .list {
    max-height: calc(var(--summary-rows, 3) * 3.4em);
    min-height: 0;
    margin: 0;
    padding: 0;
    overflow-y: auto;
    list-style: none;
    display: flex;
    flex-direction: column;
    gap: 0;
  }
  /* 还有更多内容在下面：底部淡出，提示可继续滚 */
  .fade {
    position: absolute;
    right: 0;
    bottom: 0;
    left: 0;
    height: 1.5em;
    pointer-events: none;
    background: linear-gradient(to bottom, transparent, var(--hud-pop-bg));
  }
  .retry {
    padding: 0;
    border: 0;
    background: none;
    color: var(--hud-warn);
    font: inherit;
    font-size: var(--hud-fs);
    text-decoration: underline;
    cursor: pointer;
  }
  .health {
    color: var(--hud-warn);
    font-size: var(--hud-fs);
  }
  .action-error {
    margin: 0;
    color: var(--hud-bad-ink);
    font-size: var(--hud-fs);
  }
  .list {
    flex: 1 1 0;
    min-height: 0;
    margin: 0;
    padding: 0;
    overflow: auto;
    list-style: none;
    display: flex;
    flex-direction: column;
    gap: 0;
  }
  /* 一行一条，用细线分隔（A · Console 的检查表）；表面底色来自 .summary-band。 */
  .row {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: var(--space-1) var(--space-2);
    padding: 4px 0;
    border-top: 1px solid var(--hud-line);
  }
  .row:first-child {
    border-top: 0;
  }
  .text {
    flex: 1 1 100%;
    margin: 0;
    color: var(--hud-ink);
    font-size: var(--hud-fs);
    overflow-wrap: anywhere;
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-1);
    opacity: 0;
    transition: opacity var(--dur) var(--ease);
  }
  /* 只在悬停该条 / 行内已有焦点 / 就地确认或编辑时出现；触屏没有悬停则常驻可达。 */
  .row:hover .actions,
  .row:focus-within .actions,
  .actions.open {
    opacity: 1;
  }
  @media (hover: none) {
    .actions {
      opacity: 1;
    }
  }
  .mini {
    min-height: 22px;
    padding: 0 6px;
    border: 1px solid var(--hud-line);
    border-radius: var(--hud-r-sm);
    background: transparent;
    color: var(--hud-ink-2);
    font-size: var(--hud-fs);
    cursor: pointer;
    transition:
      background-color var(--dur) var(--ease),
      color var(--dur) var(--ease),
      border-color var(--dur) var(--ease);
  }
  .mini:hover {
    color: var(--hud-ink);
    background: var(--hud-hover);
  }
  .mini:active {
    background: var(--hud-active);
  }
  .mini.primary {
    color: var(--hud-ink);
    border-color: var(--hud-ink-2);
  }
  .mini.danger {
    color: var(--hud-bad-ink);
    border-color: var(--hud-bad-ink);
  }
  .delete-prompt {
    color: var(--hud-bad-ink);
    font-size: var(--hud-fs);
  }
  .source {
    flex: 1 1 auto;
    padding: 0;
    border: 0;
    background: none;
    color: var(--hud-ink-2);
    font: inherit;
    font-size: var(--hud-fs);
    text-align: left;
    cursor: pointer;
    transition: color var(--dur) var(--ease);
  }
  .source:hover {
    color: var(--hud-ink);
  }
  .sources {
    flex: 1 1 100%;
    padding: var(--space-1) var(--space-2);
    border-radius: var(--hud-r-sm);
  }
  .source-line {
    margin: 0;
    font-size: var(--hud-fs);
    color: var(--hud-ink-2);
  }
  .source-none {
    font-size: var(--hud-fs);
    color: var(--hud-ink-2);
  }
  .edit-input {
    flex: 1 1 100%;
    min-height: 26px;
    padding: 2px 8px;
    border: 1px solid var(--hud-line);
    border-radius: var(--hud-r-sm);
    background: var(--hud-bg);
    color: var(--hud-ink);
    font: inherit;
    font-size: var(--hud-fs);
  }
  .edit-input:focus-visible {
    outline: 2px solid var(--hud-ink);
    outline-offset: 1px;
  }
  .retry:focus-visible,
  .collapse-btn:focus-visible,
  .mini:focus-visible,
  .source:focus-visible {
    outline: 2px solid var(--hud-ink);
    outline-offset: 1px;
  }
</style>
