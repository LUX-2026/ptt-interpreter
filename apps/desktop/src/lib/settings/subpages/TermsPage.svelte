<script lang="ts">
  import { onDestroy, onMount } from 'svelte';
  import { t, tf } from '$lib/i18n';
  import Button from '$lib/components/Button.svelte';
  import InlineConfirm from '$lib/components/InlineConfirm.svelte';
  import Switch from '$lib/components/Switch.svelte';
  import { friendlyMessage } from '$lib/privacy/logic';
  import {
    MAX_COMBINED_WORDS,
    combinedWordCount,
    glossaryErrorText,
    tablesFor,
    wordCount,
  } from './terms.logic';
  import { realTermsServices, type TermsServices } from './terms.services';
  import {
    MAX_TABLE_NAME_CHARS,
    MAX_WORD_CHARS,
    MAX_WORDS_PER_TABLE,
    type GlossaryTable,
    type GlossaryWord,
    type TermsSide,
  } from './terms';

  // 设置二级页·术语表（票 33；主窗口 §4.6.1）：两栏「我说 / 对方说」，每栏多张表，
  // 每行表名 / 整表开关 / 词条数 / 编辑 / 删除；新建默认激活、可同时激活多张；进表四列编辑（票 21）。
  // 改即存：逐次操作「保存中 → 已保存 ✓」1.5 秒；失败回滚（重读后端）+ 原因 + 重试。
  let { services = realTermsServices }: { services?: TermsServices } = $props();

  const SIDES: { side: TermsSide; key: 'mine' | 'peer' }[] = [
    { side: 'mine', key: 'mine' },
    { side: 'peer', key: 'peer' },
  ];

  let tables = $state<GlossaryTable[]>([]);
  let loadState = $state<'loading' | 'ready' | 'failed'>('loading');
  let loadError = $state<string | null>(null);
  /** 正在看哪张表（null = 两栏列表）。 */
  let view = $state<string | null>(null);
  let busy = $state(false);
  let saveState = $state<'idle' | 'saving' | 'saved' | 'error'>('idle');
  let saveError = $state<string | null>(null);
  let retryAction = $state<(() => Promise<void>) | null>(null);
  let savedTimer: ReturnType<typeof setTimeout> | null = null;

  let creating = $state(false);
  let newName = $state('');
  let newDirection = $state<TermsSide>('mine');
  let renameFor = $state<string | null>(null);
  let renameText = $state('');
  let deleting = $state<string | null>(null);
  let deletingWord = $state<string | null>(null);
  let addText = $state('');
  let addInput: HTMLInputElement | undefined = $state();
  // 逐词改译名 / 常被听成 / 开关时，失败要能把输入框还原成后端值；输入框统一用受控 `value`，
  // `run()` 失败会重读 tables，界面随之回到真值。
  let wordListEl: HTMLDivElement | undefined = $state();
  /** 后端刚拒绝过第 201 条（与「当前已满」一起决定是否给容量提示与删除出口）。 */
  let capacityBlocked = $state(false);

  const current = $derived(view ? (tables.find((x) => x.id === view) ?? null) : null);
  const isFull = (t: GlossaryTable | null) => t !== null && wordCount(t) >= MAX_WORDS_PER_TABLE;
  const full = $derived(isFull(current));
  /** 两个方向合计会投递的词数（上限 200，与预览/后端投影同口径）。 */
  const combinedCount = $derived(combinedWordCount(tables));
  /** 行尾容量事实：满额只管这一张表。 */
  const countText = (table: GlossaryTable) =>
    isFull(table)
      ? t('settings.sub.terms.full_count')
      : tf('settings.sub.terms.word_count', { n: String(wordCount(table)) });

  function stopTimer() {
    if (savedTimer) clearTimeout(savedTimer);
    savedTimer = null;
  }

  async function load() {
    loadState = 'loading';
    loadError = null;
    capacityBlocked = false;
    try {
      tables = await services.list();
      loadState = 'ready';
    } catch (e) {
      loadError = friendlyMessage(e);
      loadState = 'failed';
    }
  }
  onMount(load);
  onDestroy(stopTimer);

  function upsert(table: GlossaryTable) {
    const i = tables.findIndex((x) => x.id === table.id);
    tables = i >= 0 ? tables.map((x) => (x.id === table.id ? table : x)) : [...tables, table];
  }

  /** 统一写路径：保存中 → 成功「已保存 ✓」1.5 秒；失败重读后端回滚 + 原因 + 重试。返回是否成功。 */
  async function run(action: () => Promise<void>): Promise<boolean> {
    if (busy) return false;
    busy = true;
    saveState = 'saving';
    saveError = null;
    retryAction = action;
    stopTimer();
    try {
      await action();
      saveState = 'saved';
      retryAction = null;
      savedTimer = setTimeout(() => (saveState = 'idle'), 1500);
      return true;
    } catch (e) {
      const detail = (e as { dto?: { detail?: string } })?.dto?.detail;
      const code = detail?.replace(/^rejected:/, '');
      if (code === 'glossary_full') {
        // 满额不是“保存失败”：就地给容量事实与删除出口，不显示重试（重试只会再撞上限）。
        capacityBlocked = true;
        saveError = null;
        retryAction = null;
        saveState = 'idle';
      } else {
        saveError = glossaryErrorText(detail) ?? friendlyMessage(e);
        saveState = 'error';
        // 输入不合法（表名 / 词）重试同一份输入只会再被拒；不给误导性的「重试」。
        if (code === 'glossary_name' || code === 'glossary_word') retryAction = null;
      }
      // 回滚：以后端为准，避免界面停在没保存上的状态。
      try {
        tables = await services.list();
      } catch {
        /* 重读失败不覆盖原因；下次操作或重试再读 */
      }
      return false;
    } finally {
      busy = false;
    }
  }

  async function retry() {
    const action = retryAction;
    if (action) await run(action);
  }

  async function create() {
    const name = newName.trim();
    if (name.length === 0 || [...name].length > MAX_TABLE_NAME_CHARS) {
      saveState = 'error';
      saveError = glossaryErrorText('rejected:glossary_name');
      return;
    }
    let createdId: string | null = null;
    await run(async () => {
      const created = await services.create(name, newDirection);
      upsert(created);
      createdId = created.id;
    });
    if (createdId) {
      creating = false;
      newName = '';
      view = createdId;
    }
  }

  function startRename(table: GlossaryTable) {
    renameFor = table.id;
    renameText = table.name;
  }

  async function commitRename(table: GlossaryTable) {
    const name = renameText.trim();
    if (name === table.name) {
      renameFor = null;
      return;
    }
    await run(async () => upsert(await services.rename(table.id, name)));
    if (saveState !== 'error') {
      renameFor = null;
    } else {
      // 保存失败立即回滚到改前的表名，别把失败值留在输入框里。
      renameText = table.name;
    }
  }

  async function toggle(table: GlossaryTable, on: boolean) {
    await run(async () => upsert(await services.setEnabled(table.id, on)));
  }

  async function confirmDelete(id: string) {
    deleting = null;
    await run(async () => {
      await services.remove(id);
      tables = tables.filter((x) => x.id !== id);
      if (view === id) view = null;
    });
  }

  async function addWord() {
    const word = addText.trim();
    if (!current || word.length === 0 || [...word].length > MAX_WORD_CHARS) {
      saveState = 'error';
      saveError = glossaryErrorText('rejected:glossary_word');
      return;
    }
    const id = current.id;
    await run(async () => {
      upsert(await services.addWord(id, word));
      addText = '';
      capacityBlocked = false;
    });
  }

  /** 满额出口：把焦点送到词条行尾的「删除」（选中哪个由用户定，不替用户删词）。 */
  function focusWordDelete() {
    const el = wordListEl?.querySelector<HTMLButtonElement>('[data-testid^="terms-word-delete-"]');
    el?.scrollIntoView?.({ block: 'center' });
    el?.focus();
  }

  async function removeWord(word: string) {
    if (!current) return;
    deletingWord = null;
    const id = current.id;
    await run(async () => {
      upsert(await services.removeWord(id, word));
      capacityBlocked = false;
    });
  }

  /** 原地改词（N-1108）：满额表也不占新槽，不会先撞 200 上限。空/超长在本地拦下并还原输入框。 */
  async function commitWord(old: string, raw: string, el: HTMLInputElement) {
    const next = raw.trim();
    if (!current || next === old) {
      el.value = old;
      return;
    }
    if (next.length === 0 || [...next].length > MAX_WORD_CHARS) {
      saveState = 'error';
      saveError = glossaryErrorText('rejected:glossary_word');
      el.value = old;
      return;
    }
    const id = current.id;
    const ok = await run(async () => {
      upsert(await services.updateWord(id, old, next));
    });
    if (saveState === 'error' && !ok) el.value = old;
  }

  /** 「常被听成」输入：逗号/顿号/分号分隔；空项丢弃。 */
  function parseMisheard(raw: string): string[] {
    return raw
      .split(/[、,，;；]/)
      .map((s) => s.trim())
      .filter((s) => s.length > 0);
  }

  /** 逐词写目标译名 / 常被听成 / 开关（改即存；空译名合法，只是该行不会发送）。 */
  async function commitWordFields(
    w: GlossaryWord,
    patch: Partial<Pick<GlossaryWord, 'target' | 'misheard' | 'on'>>,
  ) {
    if (!current) return;
    const id = current.id;
    const target = (patch.target ?? w.target).trim();
    const misheard = patch.misheard ?? w.misheard;
    const on = patch.on ?? w.on;
    if (target === w.target.trim() && misheard === w.misheard && on === w.on) return;
    await run(async () => {
      upsert(await services.setWord(id, w.word, target, misheard, on));
    });
  }
</script>

<section class="flex flex-col gap-3" aria-labelledby="terms-title" data-testid="terms-page">
  <h2 id="terms-title" class="sr-only">{t('settings.v3.more.terms')}</h2>

  {#if loadState === 'failed'}
    <p role="alert" class="m-0 flex flex-wrap items-center gap-2" data-testid="terms-load-failed">
      <span>{loadError ?? t('common.load_failed')}</span>
      <Button size="sm" onclick={() => void load()}>{t('common.retry')}</Button>
    </p>
  {:else if loadState === 'loading'}
    <p class="m-0" style="color: var(--ink-2)" data-testid="terms-loading">{t('common.loading')}</p>
  {:else if current}
    <!-- 表内：四列（词 / 目标译名 / 常被听成 / 启用），可增删改（改即存） -->
    <div class="flex flex-wrap items-baseline gap-2">
      <Button size="sm" variant="ghost" data-testid="terms-back" onclick={() => (view = null)}
        >‹ {t('settings.sub.terms.back_to_list')}</Button
      >
      <h3 class="m-0 text-title-sm" style="color: var(--ink)" data-testid="terms-table-title">{current.name}</h3>
      <span class="text-small" style="color: var(--ink-2)" data-testid="terms-table-count"
        >{countText(current)}</span
      >
    </div>

    {#if combinedCount > MAX_COMBINED_WORDS}
      <!-- 上限口径是「两个方向合计 200」：编辑时就提示，不等到预览才说。 -->
      <p class="m-0 text-small" style="color: var(--ink-2)" role="status" data-testid="terms-combined-hint">
        {tf('settings.sub.terms.combined_over', { n: String(combinedCount), max: String(MAX_COMBINED_WORDS) })}
      </p>
    {/if}

    {#if current.words.length === 0}
      <div class="flex flex-wrap items-center gap-2" data-testid="terms-words-empty">
        <p class="m-0" style="color: var(--ink-2)">{t('settings.sub.terms.words_empty')}</p>
        <Button size="sm" variant="ghost" data-testid="terms-words-empty-add" onclick={() => addInput?.focus()}
          >{t('settings.sub.terms.add_word')}</Button
        >
      </div>
    {:else}
      <div bind:this={wordListEl} class="overflow-x-auto">
        <table class="w-full text-left text-body" data-testid="terms-word-table">
          <thead>
            <tr class="text-small" style="color: var(--ink-2)">
              <th scope="col" class="pb-1 pr-2 font-medium">{t('settings.sub.terms.word')}</th>
              <th scope="col" class="pb-1 pr-2 font-medium">{t('settings.sub.terms.target')}</th>
              <th scope="col" class="pb-1 pr-2 font-medium">{t('settings.sub.terms.misheard')}</th>
              <th scope="col" class="pb-1 pr-2 font-medium">{t('settings.sub.terms.word_on')}</th>
              <th scope="col"><span class="sr-only">{t('settings.sub.terms.delete')}</span></th>
            </tr>
          </thead>
          <tbody>
            {#each current.words as w (w.word)}
              <tr class="border-t border-[var(--line)] align-top" data-testid="terms-word-{w.word}">
                <td class="py-1.5 pr-2">
                  <input
                    class="h-7 w-full min-w-32 rounded-[var(--radius)] border border-[var(--line-strong)] bg-[var(--surface)] px-2 text-body"
                    style="color: var(--ink)"
                    aria-label={t('settings.sub.terms.word')}
                    value={w.word}
                    data-testid="terms-word-input"
                    onchange={(e) => void commitWord(w.word, e.currentTarget.value, e.currentTarget)}
                  />
                </td>
                <td class="py-1.5 pr-2">
                  <input
                    class="h-7 w-full min-w-32 rounded-[var(--radius)] border border-[var(--line-strong)] bg-[var(--surface)] px-2 text-body"
                    style="color: var(--ink)"
                    aria-label={t('settings.sub.terms.target')}
                    placeholder={t('settings.sub.terms.target_placeholder')}
                    value={w.target}
                    data-testid="terms-word-target"
                    onchange={(e) => void commitWordFields(w, { target: e.currentTarget.value })}
                  />
                  {#if w.target.trim() === ''}
                    <span class="text-small" style="color: var(--ink-2)" data-testid="terms-word-target-hint"
                      >{t('settings.sub.terms.target_missing')}</span
                    >
                  {/if}
                </td>
                <td class="py-1.5 pr-2">
                  <input
                    class="h-7 w-full min-w-32 rounded-[var(--radius)] border border-[var(--line-strong)] bg-[var(--surface)] px-2 text-body"
                    style="color: var(--ink)"
                    aria-label={t('settings.sub.terms.misheard')}
                    placeholder={t('settings.sub.terms.misheard_placeholder')}
                    value={w.misheard.join('、')}
                    data-testid="terms-word-misheard"
                    onchange={(e) => void commitWordFields(w, { misheard: parseMisheard(e.currentTarget.value) })}
                  />
                </td>
                <td class="py-1.5 pr-2">
                  <Switch
                    label={t('settings.sub.terms.word_on')}
                    checked={w.on}
                    controlled
                    disabled={busy}
                    data-testid="terms-word-on"
                    onchange={(v) => void commitWordFields(w, { on: v })}
                  />
                </td>
                <td class="py-1.5">
                  {#if deletingWord === w.word}
                    <InlineConfirm
                      prompt={t('settings.sub.terms.delete_word_prompt')}
                      confirmLabel={t('settings.sub.terms.delete')}
                      cancelLabel={t('common.cancel')}
                      danger
                      onconfirm={() => removeWord(w.word)}
                      oncancel={() => (deletingWord = null)}
                    />
                  {:else}
                    <Button
                      size="sm"
                      variant="ghost"
                      data-testid="terms-word-delete-{w.word}"
                      onclick={() => (deletingWord = w.word)}>{t('settings.sub.terms.delete')}</Button
                    >
                  {/if}
                </td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
    {/if}

    {#if full || capacityBlocked}
      <!-- 容量事实与出口：满额时添加会被后端拒绝（§4.6.1），这里就地说明并把焦点送到删词。 -->
      <div
        class="flex flex-wrap items-center gap-2 text-small"
        style="color: var(--ink-2)"
        role="status"
        data-testid="terms-full-hint"
      >
        <span>{t('settings.sub.terms.full_hint')}</span>
        <Button size="sm" variant="secondary" data-testid="terms-full-delete" onclick={focusWordDelete}
          >{t('settings.sub.terms.delete_one')}</Button
        >
      </div>
    {/if}

    <form
      class="flex flex-wrap items-center gap-2"
      data-testid="terms-add-word-form"
      onsubmit={(e) => {
        e.preventDefault();
        void addWord();
      }}
    >
      <input
        bind:this={addInput}
        bind:value={addText}
        class="h-8 min-w-48 flex-1 rounded-[var(--radius)] border border-[var(--line-strong)] bg-[var(--surface)] px-2.5 text-body"
        style="color: var(--ink)"
        placeholder={t('settings.sub.terms.word_placeholder')}
        aria-label={t('settings.sub.terms.word')}
        data-testid="terms-add-word-input"
        maxlength={MAX_WORD_CHARS}
      />
      <Button size="sm" type="submit" disabled={busy} data-testid="terms-add-word">{t('settings.sub.terms.add_word')}</Button>
    </form>
  {:else}
    <!-- 两栏多表 -->
    <div class="grid gap-4 md:grid-cols-2" data-testid="terms-columns">
      {#each SIDES as { side, key } (side)}
        <section class="flex flex-col gap-2" aria-labelledby="terms-col-{side}" data-testid="terms-column-{side}">
          <h3 id="terms-col-{side}" class="m-0 text-title-sm" style="color: var(--ink)">{t(`settings.hotwords.tab.${key}`)}</h3>
          {#if tablesFor(tables, side).length === 0}
            <p class="m-0 text-small" style="color: var(--ink-2)" data-testid="terms-empty-{side}">
              {t('settings.sub.terms.empty')}
            </p>
          {:else}
            <ul class="flex flex-col divide-y divide-[var(--line)]">
              {#each tablesFor(tables, side) as table (table.id)}
                <li class="flex flex-wrap items-center gap-2 py-2" data-testid="terms-table-{table.id}">
                  {#if renameFor === table.id}
                    <input
                      class="h-7 min-w-32 flex-1 rounded-[var(--radius)] border border-[var(--line-strong)] bg-[var(--surface)] px-2 text-body"
                      style="color: var(--ink)"
                      aria-label={t('settings.sub.terms.table_name')}
                      bind:value={renameText}
                      onkeydown={(e) => {
                        if (e.key === 'Enter') void commitRename(table);
                        if (e.key === 'Escape') renameFor = null;
                      }}
                    />
                    <Button size="sm" disabled={busy} data-testid="terms-rename-save" onclick={() => void commitRename(table)}
                      >{t('settings.sub.terms.save')}</Button
                    >
                    <Button size="sm" variant="ghost" onclick={() => (renameFor = null)}>{t('common.cancel')}</Button>
                  {:else}
                    <button
                      type="button"
                      class="min-w-0 flex-1 truncate border-0 bg-transparent p-0 text-left text-body outline-none focus-visible:ring-2 focus-visible:ring-[var(--accent)]"
                      style="color: var(--ink)"
                      data-testid="terms-open-{table.id}"
                      onclick={() => (view = table.id)}>{table.name}</button
                    >
                    <span class="text-small tabular-nums" style="color: var(--ink-2)" data-testid="terms-count-{table.id}"
                      >{countText(table)}</span
                    >
                    <span class="text-small" style="color: var(--ink-2)" data-testid="terms-state-{table.id}"
                      >{table.on ? t('settings.sub.terms.enabled') : t('settings.sub.terms.disabled')}</span
                    >
                    <Switch
                      checked={table.on}
                      controlled
                      label={table.on ? t('settings.sub.terms.enabled') : t('settings.sub.terms.disabled')}
                      disabled={busy}
                      data-testid="terms-switch-{table.id}"
                      onchange={(v) => void toggle(table, v)}
                    />
                    <Button size="sm" variant="ghost" data-testid="terms-edit-{table.id}" onclick={() => startRename(table)}
                      >{t('settings.sub.terms.edit')}</Button
                    >
                    {#if deleting === table.id}
                      <div class="basis-full">
                        <InlineConfirm
                          prompt={t('settings.sub.terms.delete_prompt')}
                          confirmLabel={t('settings.sub.terms.delete')}
                          cancelLabel={t('common.cancel')}
                          danger
                          onconfirm={() => confirmDelete(table.id)}
                          oncancel={() => (deleting = null)}
                        />
                      </div>
                    {:else}
                      <Button
                        size="sm"
                        variant="ghost"
                        data-testid="terms-delete-{table.id}"
                        onclick={() => (deleting = table.id)}>{t('settings.sub.terms.delete')}</Button
                      >
                    {/if}
                  {/if}
                </li>
              {/each}
            </ul>
          {/if}
        </section>
      {/each}
    </div>

    {#if creating}
      <form
        class="flex flex-wrap items-center gap-2 border-t border-[var(--line)] pt-2"
        data-testid="terms-create-form"
        onsubmit={(e) => {
          e.preventDefault();
          void create();
        }}
      >
        <input
          bind:value={newName}
          class="h-8 min-w-40 flex-1 rounded-[var(--radius)] border border-[var(--line-strong)] bg-[var(--surface)] px-2.5 text-body"
          style="color: var(--ink)"
          placeholder={t('settings.sub.terms.table_name')}
          aria-label={t('settings.sub.terms.table_name')}
          data-testid="terms-create-name"
          maxlength={MAX_TABLE_NAME_CHARS}
        />
        <div role="group" aria-label={t('settings.sub.terms.direction')} class="flex gap-1">
          {#each SIDES as { side, key } (side)}
            <Button
              size="sm"
              variant={newDirection === side ? 'secondary' : 'ghost'}
              aria-pressed={newDirection === side}
              data-testid="terms-create-dir-{side}"
              onclick={() => (newDirection = side)}>{t(`settings.hotwords.tab.${key}`)}</Button
            >
          {/each}
        </div>
        <Button size="sm" type="submit" disabled={busy} data-testid="terms-create-submit">{t('settings.sub.terms.create')}</Button>
        <Button size="sm" variant="ghost" data-testid="terms-create-cancel" onclick={() => (creating = false)}
          >{t('common.cancel')}</Button
        >
      </form>
    {:else}
      <div>
        <Button size="sm" variant="secondary" data-testid="terms-new" onclick={() => (creating = true)}
          >{t('settings.sub.terms.new')}</Button
        >
      </div>
    {/if}
  {/if}

  {#if saveState === 'saving'}
    <p class="m-0 text-small" style="color: var(--ink-2)" role="status" data-testid="terms-saving">{t('common.saving')}</p>
  {:else if saveState === 'saved'}
    <p class="m-0 text-small" style="color: var(--ink-2)" role="status" data-testid="terms-saved">{t('common.saved')}</p>
  {:else if saveState === 'error'}
    <p role="alert" class="m-0 flex flex-wrap items-center gap-2 text-small" style="color: var(--danger-ink)" data-testid="terms-error">
      <span>{saveError}</span>
      {#if retryAction}
        <Button size="sm" variant="ghost" data-testid="terms-retry" onclick={() => void retry()}>{t('common.retry')}</Button>
      {/if}
    </p>
  {/if}
</section>
