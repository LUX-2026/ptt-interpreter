<script lang="ts">
  import { t, tf } from '$lib/i18n';
  import { rovingKeydown } from '$lib/a11y/roving';
  import Button from '$lib/components/Button.svelte';
  import HelpTip from '$lib/components/HelpTip.svelte';
  import Switch from '$lib/components/Switch.svelte';
  import { Input } from '$lib/components/ui/input';
  import { Textarea } from '$lib/components/ui/textarea';
  import SettingGroup from '../SettingGroup.svelte';
  import SettingRow from '../SettingRow.svelte';
  import { saveAsFile } from '$lib/export/download';
  import { friendlyMessage } from '$lib/privacy/logic';
  import {
    addHotword,
    filterHotwords,
    importSummary,
    mergeImported,
    parseCsv,
    parsePasted,
    pinyinLine,
    removeHotword,
    termErrorText,
    toCsv,
    updateHotword,
    usageText,
  } from './logic';
  import { IMPORT_MAX_BYTES, IMPORT_MAX_ROWS, MAX_HOTWORDS_PER_SIDE, type Hotword, type HotwordSide, type PinyinPreview } from './types';

  // 设置→热词（UI设计 §8.8）：两个标签页（我说 / 对方说），每页一张表，编辑即存（经 `hotwords_set`，由上层回调写回）。
  // 拼音预览经 `hotword_pinyin` 回调取（未接线时不显示预览，不影响添加）；未传 onChange 时提示“还没准备好”。
  let {
    peer = [],
    mine = [],
    enabled = true,
    pinyinOn = true,
    onChange,
    onToggle,
    getPinyin,
  }: {
    peer?: Hotword[];
    mine?: Hotword[];
    /** `hotwords.enabled`。 */
    enabled?: boolean;
    /** `hotwords.pinyin`。 */
    pinyinOn?: boolean;
    onChange?: (side: HotwordSide, list: Hotword[]) => Promise<void> | void;
    /** 总开关写入；第三参是本行 rowId（`SettingRow` 的 testid），让保存状态落在正确行上。 */
    onToggle?: (key: 'enabled' | 'pinyin', value: boolean, rowId: string) => Promise<void> | void;
    getPinyin?: (term: string) => Promise<PinyinPreview>;
  } = $props();

  const SIDES: HotwordSide[] = ['mine', 'peer'];
  let side = $state<HotwordSide>('mine');
  let edited = $state<Partial<Record<HotwordSide, Hotword[]>>>({});
  let query = $state('');
  let newTerm = $state('');
  let newTarget = $state('');
  let newNote = $state('');
  let pasteText = $state('');
  let preview = $state<PinyinPreview | null>(null);
  let formError = $state<string | null>(null);
  let rowError = $state<{ index: number; text: string } | null>(null);
  let notice = $state<string | null>(null);
  let error = $state<string | null>(null);
  let seq = 0;

  // 上层传来新的热词（配置/导入更新）后，本地“已编辑”缓存作废，以新 props 为准。
  $effect.pre(() => {
    void peer;
    void mine;
    edited = {};
  });

  const list = $derived(edited[side] ?? (side === 'peer' ? peer : mine));
  const shown = $derived(filterHotwords(list, query));
  const full = $derived(list.length >= MAX_HOTWORDS_PER_SIDE);

  // 票 10：两个标签是互斥 tablist，←/→ 循环、Home/End 到首尾；只有当前页在 Tab 序列里。
  function selectSide(next: HotwordSide): void {
    side = next;
    rowError = null;
    formError = null;
    notice = null;
  }
  function onTabKeydown(e: KeyboardEvent): void {
    rovingKeydown(e, 'horizontal', (i) => {
      const next = SIDES[i];
      if (next) selectSide(next);
    });
  }

  async function commit(next: Hotword[]): Promise<boolean> {
    error = null;
    const s = side; // await 之后用户可能已切走标签，全程用调用时的方向
    if (!onChange) {
      error = t('common.not_ready');
      return false;
    }
    try {
      await onChange(s, next);
      edited = { ...edited, [s]: next };
      return true;
    } catch (e) {
      error = friendlyMessage(e);
      return false;
    }
  }

  async function onTermInput() {
    const term = newTerm.trim();
    const mySeq = ++seq;
    if (!getPinyin || term === '') {
      preview = null;
      return;
    }
    try {
      const p = await getPinyin(term);
      if (mySeq === seq) preview = p;
    } catch {
      if (mySeq === seq) preview = null; // 预览是锦上添花，失败不打扰
    }
  }

  async function add() {
    formError = null;
    notice = null;
    const r = addHotword(list, { term: newTerm, target: newTarget || null, note: newNote, on: true });
    if (r.error) {
      formError = termErrorText(r.error);
      return;
    }
    if (await commit(r.list)) {
      newTerm = newTarget = newNote = '';
      preview = null;
    }
  }

  /** `revert`：被拒或保存失败时把输入框还原成原值（否则框里仍显示没存上的文字）。 */
  async function editRow(index: number, patch: Partial<Hotword>, revert: () => void) {
    rowError = null;
    const r = updateHotword(list, index, patch);
    if (r.error) {
      rowError = { index, text: termErrorText(r.error) };
      revert();
      return;
    }
    if (!(await commit(r.list))) revert();
  }

  async function addPasted() {
    notice = null;
    error = null;
    const items = parsePasted(pasteText);
    if (pasteText.length > IMPORT_MAX_BYTES || items.length > IMPORT_MAX_ROWS) {
      error = t('settings.hotwords.import.too_big');
      return;
    }
    const { list: next, report } = mergeImported(list, items);
    if (report.added > 0 && !(await commit(next))) return;
    notice = importSummary(report);
    if (report.added > 0) pasteText = '';
  }

  async function importFile(e: Event & { currentTarget: HTMLInputElement }) {
    notice = null;
    error = null;
    const input = e.currentTarget;
    const file = input.files?.[0];
    if (!file) return;
    try {
      if (file.size > IMPORT_MAX_BYTES) {
        error = t('settings.hotwords.import.too_big');
        return;
      }
      const items = parseCsv(await file.text());
      if (items.length > IMPORT_MAX_ROWS) {
        error = t('settings.hotwords.import.too_big');
        return;
      }
      const { list: next, report } = mergeImported(list, items);
      if (report.added > 0 && !(await commit(next))) return;
      notice = importSummary(report);
    } catch {
      error = t('settings.hotwords.import.failed');
    } finally {
      input.value = '';
    }
  }

  function exportCsv() {
    const name = `hotwords-${side}.csv`;
    notice = saveAsFile(name, toCsv(list), 'text/csv;charset=utf-8')
      ? tf('export.saved', { name })
      : t('export.failed');
  }

  let importEl = $state<HTMLInputElement | null>(null);
  // 两个总开关：受控显示本地值，没存上（未接线或失败）时还原，不让界面显示一个没生效的状态
  let enabledShown = $state(true);
  let pinyinShown = $state(true);
  $effect.pre(() => {
    enabledShown = enabled;
    pinyinShown = pinyinOn;
  });
  async function toggle(key: 'enabled' | 'pinyin', value: boolean) {
    error = null;
    const rowId = key === 'enabled' ? 'hw-row-enabled' : 'hw-row-pinyin';
    const set = (v: boolean) => (key === 'enabled' ? (enabledShown = v) : (pinyinShown = v));
    if (!onToggle) {
      error = t('common.not_ready');
      return;
    }
    set(value);
    try {
      await onToggle(key, value, rowId);
    } catch (e) {
      error = friendlyMessage(e);
      set(!value);
    }
  }
</script>

<section aria-labelledby="hotwords-title" class="flex flex-col gap-3" data-testid="hotwords-page">
  <h2 id="hotwords-title" class="sr-only">{t('settings.hotwords.title')}</h2>

  <SettingGroup description={t('settings.hotwords.intro')}>
    {#snippet actions()}<HelpTip text={t('settings.hotwords.intro_help')} testid="help-hotwords-intro" />{/snippet}
    <SettingRow title={t('settings.hotwords.enabled')} testid="hw-row-enabled" path="hotwords.enabled">
      <Switch label={t('settings.hotwords.enabled')} checked={enabledShown} controlled data-testid="hw-enabled" onchange={(v) => toggle('enabled', v)} />
    </SettingRow>
    <SettingRow title={t('settings.hotwords.pinyin_on')} description={t('settings.hotwords.pinyin_on_hint')} help={t('settings.hotwords.pinyin_help')} testid="hw-row-pinyin" path="hotwords.pinyin">
      <Switch label={t('settings.hotwords.pinyin_on')} checked={pinyinShown} controlled data-testid="hw-pinyin-on" onchange={(v) => toggle('pinyin', v)} />
    </SettingRow>
  </SettingGroup>

  <SettingGroup>
    <div class="flex flex-col gap-3">
      <div role="tablist" aria-label={t('settings.hotwords.title')} class="flex gap-2" tabindex="-1" onkeydown={onTabKeydown}>
        {#each SIDES as s (s)}
          <Button
            role="tab"
            size="sm"
            variant={side === s ? 'primary' : 'secondary'}
            aria-selected={side === s}
            tabindex={side === s ? 0 : -1}
            data-testid="hw-tab-{s}"
            onclick={() => selectSide(s)}>{t(`settings.hotwords.tab.${s}` as const)}</Button
          >
        {/each}
      </div>

      <div class="flex flex-wrap items-center gap-2">
        <Input
          type="search"
          class="w-44"
          aria-label={t('settings.hotwords.search')}
          placeholder={t('settings.hotwords.search')}
          data-testid="hw-search"
          bind:value={query}
        />
        <span role="status" class="text-small" style="color: var(--ink-2)" data-testid="hw-usage">{usageText(list.length)}</span>
        <span class="flex-1"></span>
        <Button size="sm" variant="ghost" data-testid="hw-export" disabled={list.length === 0} onclick={exportCsv}>{t('settings.hotwords.export')}</Button>
        <Button size="sm" variant="ghost" data-testid="hw-import-btn" onclick={() => importEl?.click()}>{t('settings.hotwords.import')}</Button>
        <Input type="file" accept=".csv,text/csv" class="hidden" data-testid="hw-import" bind:ref={importEl} onchange={importFile} />
      </div>

      <form
        class="flex flex-col gap-2 rounded-[var(--radius)] border border-[var(--line)] p-3"
        data-testid="hw-add-form"
        onsubmit={(e) => {
          e.preventDefault();
          void add();
        }}
      >
        <div class="flex flex-wrap items-center gap-2">
          <Input
            class="w-40"
            aria-label={t('settings.hotwords.col.term')}
            placeholder={t('settings.hotwords.col.term')}
            data-testid="hw-new-term"
            bind:value={newTerm}
            oninput={onTermInput}
          />
          <Input
            class="w-40"
            aria-label={t('settings.hotwords.col.target')}
            placeholder={t('settings.hotwords.col.target_hint')}
            data-testid="hw-new-target"
            bind:value={newTarget}
          />
          <Input
            class="w-40"
            aria-label={t('settings.hotwords.col.note')}
            placeholder={t('settings.hotwords.col.note')}
            data-testid="hw-new-note"
            bind:value={newNote}
          />
          <Button type="submit" size="sm" variant="primary" data-testid="hw-add" disabled={full}>{t('settings.hotwords.add')}</Button>
        </div>
        <p class="m-0 text-small" style="color: var(--ink-2)" data-testid="hw-pinyin-preview">{pinyinLine(preview)}</p>
        {#if full}
          <p role="alert" class="m-0 text-small" style="color: var(--ink-2)" data-testid="hw-full">{termErrorText('full')}</p>
        {/if}
        {#if formError}
          <p role="alert" class="m-0 text-small" style="color: var(--bad)" data-testid="hw-form-error">{formError}</p>
        {/if}
        <details>
          <summary class="cursor-pointer text-small text-[var(--ink-2)]">{t('settings.hotwords.paste')}</summary>
          <div class="flex flex-col gap-2 pt-2">
            <Textarea
              rows={3}
              aria-label={t('settings.hotwords.paste')}
              placeholder={t('settings.hotwords.paste_hint')}
              data-testid="hw-paste"
              bind:value={pasteText}
            />
            <div>
              <Button size="sm" data-testid="hw-paste-add" disabled={pasteText.trim() === ''} onclick={addPasted}>{t('settings.hotwords.paste_add')}</Button>
            </div>
          </div>
        </details>
      </form>

      <p role="status" class="m-0 text-small" style="color: var(--ink-2)" data-testid="hw-notice">{notice ?? ''}</p>

      {#if list.length === 0}
        <p class="m-0" data-testid="hw-empty" style="color: var(--ink-2)">{t('settings.hotwords.empty')}</p>
      {:else if shown.length === 0}
        <p class="m-0" data-testid="hw-no-match" style="color: var(--ink-2)">{t('settings.hotwords.no_match')}</p>
      {:else}
        <table class="w-full text-left text-body" data-testid="hw-table">
          <thead>
            <tr class="text-small" style="color: var(--ink-2)">
              <th scope="col" class="pb-1 font-medium">{t('settings.hotwords.col.term')}</th>
              <th scope="col" class="pb-1 font-medium">{t('settings.hotwords.col.target')}</th>
              <th scope="col" class="pb-1 font-medium">{t('settings.hotwords.col.note')}</th>
              <th scope="col" class="pb-1 font-medium">{t('settings.hotwords.col.on')}</th>
              <th scope="col"><span class="sr-only">{t('settings.hotwords.col.actions')}</span></th>
            </tr>
          </thead>
          <tbody>
            {#each shown as { item, index } (index)}
              <tr data-testid="hw-row" class="border-t border-[var(--line)]">
                <td class="py-1.5 pr-2">
                  <Input
                    class="h-7 w-full"
                    aria-label={t('settings.hotwords.col.term')}
                    value={item.term}
                    data-testid="hw-row-term"
                    onchange={(e) => {
                      const el = e.currentTarget;
                      void editRow(index, { term: el.value }, () => (el.value = item.term));
                    }}
                  />
                  {#if rowError && rowError.index === index}
                    <span role="alert" class="text-small" style="color: var(--bad)" data-testid="hw-row-error">{rowError.text}</span>
                  {/if}
                </td>
                <td class="py-1.5 pr-2">
                  <Input
                    class="h-7 w-full"
                    aria-label={t('settings.hotwords.col.target')}
                    value={item.target ?? ''}
                    data-testid="hw-row-target"
                    onchange={(e) => {
                      const el = e.currentTarget;
                      void editRow(index, { target: el.value || null }, () => (el.value = item.target ?? ''));
                    }}
                  />
                </td>
                <td class="py-1.5 pr-2">
                  <Input
                    class="h-7 w-full"
                    aria-label={t('settings.hotwords.col.note')}
                    value={item.note ?? ''}
                    data-testid="hw-row-note"
                    onchange={(e) => {
                      const el = e.currentTarget;
                      void editRow(index, { note: el.value }, () => (el.value = item.note ?? ''));
                    }}
                  />
                </td>
                <td class="py-1.5 pr-2">
                  <Switch
                    label={t('settings.hotwords.col.on')}
                    checked={item.on !== false}
                    controlled
                    data-testid="hw-row-on"
                    onchange={(v) => void editRow(index, { on: v }, () => {})}
                  />
                </td>
                <td class="py-1.5">
                  <Button size="sm" variant="ghost" data-testid="hw-row-remove" onclick={() => commit(removeHotword(list, index))}>{t('settings.hotwords.remove')}</Button>
                </td>
              </tr>
            {/each}
          </tbody>
        </table>
      {/if}

      {#if error}
        <p role="alert" class="m-0" data-testid="hw-error" style="color: var(--bad)">{error}</p>
      {/if}
    </div>
  </SettingGroup>
</section>
