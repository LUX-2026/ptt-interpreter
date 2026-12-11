<script lang="ts">
  import HelpTip from '$lib/components/HelpTip.svelte';
  import { untrack } from 'svelte';
  import Badge from '$lib/components/Badge.svelte';
  import Button from '$lib/components/Button.svelte';
  import Card from '$lib/components/Card.svelte';
  import SelectField from '$lib/components/SelectField.svelte';
  import { Input } from '$lib/components/ui/input';
  import EmptyState from '$lib/components/EmptyState.svelte';
  import { t, tf, type MessageKey } from '$lib/i18n';
  import { IpcError } from '$lib/ipc';
  import type { QuickController } from '$lib/quick/controller.svelte';
  import type { SceneDto, SceneGroup, SceneList } from '$lib/quick/types';
  import ShortcutRecorder from '$lib/settings/hotkeys/ShortcutRecorder.svelte';
  import { parseConflictError, reasonText } from '$lib/settings/hotkeys/logic';
  import PresetBar from '$lib/settings/PresetBar.svelte';
  import { realSettingsServices } from '$lib/settings/services';
  import type { ConfigView } from '$lib/settings/types';
  import Pin from '@lucide/svelte/icons/pin';
  import Layers from '@lucide/svelte/icons/layers';

  // 常用方案二级页（票 25，主窗口 §4.6.7）：内置常用方案一键切换 + 我的方案列表、重命名、置顶、
  // 绑定热键、删除、另存为、“会议开始时套用”。高频的“套用/切换”也在菜单、字幕 chip、⌃⌥G；
  // 这里做整理，并把内置四项收在一处（不再用第二张列表重复同样的四个预设）。
  // 所有写入走后端命令（apply_preset、scene_*、set_config），删除/另存为都带 10 秒撤销；
  // 错误给白话与下一步，不出现错误码。
  let {
    controller,
    presetServices = realSettingsServices,
  }: {
    controller: QuickController;
    /** 内置常用方案（`apply_preset`）服务；测试可注入替身。 */
    presetServices?: Pick<typeof realSettingsServices, 'applyPreset'>;
  } = $props();

  const GROUPS: { id: SceneGroup; labelKey: MessageKey }[] = [
    { id: 'lang', labelKey: 'settings.scenes.group.lang' },
    { id: 'io', labelKey: 'settings.scenes.group.io' },
    { id: 'voice', labelKey: 'settings.scenes.group.voice' },
    { id: 'ai', labelKey: 'settings.scenes.group.ai' },
    { id: 'subtitle', labelKey: 'settings.scenes.group.subtitle' },
  ];

  let list = $state<SceneList | null>(null);
  let config = $state<ConfigView | null>(null);
  let loadFailed = $state(false);
  let onStart = $state('');
  let onStartSaving = false;
  let busy = $state<string | null>(null);
  let rowError = $state<{ id: string; text: string } | null>(null);
  let renaming = $state<{ id: string; name: string } | null>(null);
  let saveName = $state('');
  let saveGroups = $state<Record<SceneGroup, boolean>>({ lang: true, io: true, voice: true, ai: true, subtitle: true });
  let saveError = $state<string | null>(null);

  const state_ = $derived(list?.state ?? { current_id: null, dirty: false });
  const all = $derived([...(list?.user ?? []), ...(list?.builtin ?? [])]);

  const detailOf = (e: unknown): string => (e instanceof IpcError ? (e.dto.detail ?? '') : '');
  function friendly(e: unknown): string {
    const d = detailOf(e);
    if (d === 'scene_name_taken') return t('settings.scenes.err.name_taken');
    if (d === 'scene_limit') return t('settings.scenes.err.limit');
    if (d === 'scene_name_invalid') return t('settings.scenes.err.name_invalid');
    // 热键失败说具体原因（系统保留 / 已被占用 / 规格不合法…），与“快捷键”页同一套白话
    const conflict = parseConflictError(e);
    if (conflict) return reasonText(conflict.reason);
    if (d.startsWith('hotkey:') || (e instanceof IpcError && e.dto.code === 'E_HOTKEY_CONFLICT')) return t('settings.scenes.err.hotkey');
    if (d === 'scene_live_unconfirmed') return t('settings.scenes.err.live_unconfirmed');
    if (d === 'scene_no_groups') return t('settings.scenes.err.no_groups');
    return e instanceof IpcError && e.dto.user_message ? e.dto.user_message : t('quick.toast.generic_fail');
  }

  async function load() {
    try {
      const r = await controller.api.sceneList();
      list = r;
      loadFailed = r === null;
      const cfg = await controller.api.getConfig();
      config = cfg;
      const v = cfg && typeof cfg === 'object' ? (cfg as { scene_on_start?: unknown }).scene_on_start : '';
      // 用户正在改“会议开始时套用”时，不拿旧值覆盖他刚选的
      if (!onStartSaving) onStart = typeof v === 'string' ? v : '';
    } catch {
      loadFailed = true;
    }
  }

  // 首次进入、以及场景名单/当前场景真的变了（撤销删除、别处套用）才重读；
  // tray_state 每次推送都是新数组，直接依赖它会每秒重读并重置控件，所以用稳定的字符串 key。
  const scenesKey = $derived((controller.state.tray?.scenes ?? []).map((s) => `${s.id}:${s.name}`).join('|'));
  $effect(() => {
    void scenesKey;
    void controller.state.sceneId;
    untrack(() => void load());
  });

  async function guard<T>(id: string, fn: () => Promise<T>): Promise<T | undefined> {
    busy = id;
    rowError = null;
    try {
      return await fn();
    } catch (e) {
      rowError = { id, text: friendly(e) };
      return undefined;
    } finally {
      busy = null;
    }
  }

  const apply = (s: SceneDto) => void controller.run(`scene.${s.id}`);

  async function commitRename() {
    const r = renaming;
    if (!r) return;
    const ok = await guard(r.id, () => controller.api.sceneUpdate(r.id, { name: r.name.trim() }));
    if (ok) {
      renaming = null;
      await load();
    }
  }

  async function togglePin(s: SceneDto) {
    await guard(s.id, () => controller.api.sceneUpdate(s.id, { pinned: !s.pinned }));
    await load();
  }

  async function setHotkey(s: SceneDto, spec: string) {
    const ok = await guard(s.id, () => controller.api.sceneUpdate(s.id, { hotkey: spec }));
    if (ok) await load();
  }

  async function remove(s: SceneDto) {
    const receipt = await guard(s.id, () => controller.api.sceneDelete(s.id));
    if (receipt) controller.toasts.push(tf('settings.scenes.deleted', { name: s.name }), { undo: receipt });
    await load();
  }

  async function saveCurrent() {
    saveError = null;
    const picked = GROUPS.filter((g) => saveGroups[g.id]).map((g) => g.id);
    if (picked.length === 0) {
      saveError = t('settings.scenes.err.no_groups');
      return;
    }
    try {
      busy = 'save';
      const s = await controller.api.sceneSave(saveName.trim() === '' ? null : saveName.trim(), picked.length === GROUPS.length ? null : picked, null);
      if (s) {
        controller.toasts.push(tf('quick.toast.scene_saved', { name: s.name }), {
          extra: [
            {
              label: t('quick.toast.undo_btn'),
              run: async () => {
                try {
                  await controller.api.sceneDelete(s.id);
                  controller.toasts.push(t('quick.toast.undone'));
                } catch (e) {
                  controller.toasts.push(friendly(e), { tone: 'warn' });
                }
                await load();
              },
            },
          ],
        });
        saveName = '';
      }
      await load();
    } catch (e) {
      saveError = friendly(e);
    } finally {
      busy = null;
    }
  }

  async function setOnStart(v: string) {
    const prev = onStart;
    onStart = v;
    onStartSaving = true;
    try {
      await controller.api.setConfig({ scene_on_start: v });
      controller.toasts.push(t('settings.scenes.on_start.saved'));
    } catch (e) {
      onStart = prev;
      controller.toasts.push(friendly(e), { tone: 'warn' });
    } finally {
      onStartSaving = false;
    }
  }
</script>

<div class="flex flex-col gap-4" data-testid="scenes-page">
  <p class="m-0 flex items-center gap-1 text-body text-[var(--ink-2)]" data-testid="scenes-intro">{t('settings.scenes.intro')}<HelpTip text={t('settings.scenes.intro.tip')} testid="scenes-intro-tip" /></p>

  <Card title={t('settings.preset.label')} description={t('settings.preset.short')}>
    <PresetBar config={config} disabled={config === null} onApply={(id) => presetServices.applyPreset(id)} onApplied={(next) => (config = next)} />
  </Card>

  {#if loadFailed}
    <div class="flex items-center gap-3 rounded-[var(--radius)] border border-[var(--line)] bg-[var(--surface-2)] px-3 py-2.5 text-body" role="status" data-testid="scenes-load-failed">
      <span class="flex-1">{t('settings.scenes.load_failed')}</span>
      <Button size="sm" variant="secondary" onclick={() => void load()}>{t('settings.scenes.retry')}</Button>
    </div>
  {/if}

  {#if (list?.user.length ?? 0) === 0}
    <EmptyState compact icon={Layers} title={t('settings.scenes.empty_title')} description={t('settings.scenes.empty_desc')} data-testid="scenes-empty">
      <Button size="sm" variant="secondary" data-testid="scenes-empty-action" onclick={() => document.getElementById('scene-save-name')?.focus()}>
        {t('settings.scenes.save_btn')}
      </Button>
    </EmptyState>
  {:else}
    <Card title={t('settings.scenes.mine')}>
      <ul class="m-0 flex list-none flex-col gap-2 p-0">
        {#each list?.user ?? [] as s (s.id)}
          <li class="flex flex-col gap-2 rounded-[var(--radius)] border border-[var(--line)] px-3 py-2.5" data-testid={`scene-row-${s.id}`}>
            <div class="flex flex-wrap items-center gap-2">
              {#if renaming?.id === s.id}
                <Input
                  class="min-w-0 flex-1"
                  aria-label={t('settings.scenes.rename')}
                  data-testid="scene-rename-input"
                  maxlength={20}
                  value={renaming.name}
                  oninput={(e) => (renaming = { id: s.id, name: e.currentTarget.value })}
                  onkeydown={(e) => {
                    if (e.key === 'Enter') void commitRename();
                    else if (e.key === 'Escape') renaming = null;
                  }}
                />
                <Button size="sm" variant="primary" data-testid="scene-rename-ok" onclick={() => void commitRename()}>{t('settings.scenes.save')}</Button>
                <Button size="sm" variant="ghost" onclick={() => (renaming = null)}>{t('settings.scenes.cancel')}</Button>
              {:else}
                <span class="min-w-0 flex-1 truncate text-body font-medium">{s.name}</span>
                {#if s.pinned}<Badge tone="neutral"><Pin size={11} aria-hidden="true" />{t('settings.scenes.pinned')}</Badge>{/if}
                {#if state_.current_id === s.id}
                  <Badge tone={state_.dirty ? 'warn' : 'listen'} data-testid="scene-current">{state_.dirty ? t('settings.scenes.current_dirty') : t('settings.scenes.current')}</Badge>
                {/if}
              {/if}
            </div>
            <div class="flex flex-wrap items-center gap-2">
              <Button size="sm" variant="secondary" data-testid="scene-apply" loading={busy === s.id} onclick={() => apply(s)}>{t('settings.scenes.apply')}</Button>
              <Button size="sm" variant="secondary" data-testid="scene-rename" onclick={() => (renaming = { id: s.id, name: s.name })}>{t('settings.scenes.rename')}</Button>
              <Button size="sm" variant="secondary" data-testid="scene-pin" aria-pressed={!!s.pinned} onclick={() => void togglePin(s)}>{s.pinned ? t('settings.scenes.unpin') : t('settings.scenes.pin')}</Button>
              <span class="flex items-center gap-1.5 text-small text-[var(--ink-2)]">
                {t('settings.scenes.hotkey')}
                <ShortcutRecorder
                  value={s.hotkey ?? ''}
                  name={tf('settings.scenes.hotkey_for', { name: s.name })}
                  clearMode="clear"
                  testid={`scene-hotkey-${s.id}`}
                  onCommit={(spec) => void setHotkey(s, spec)}
                  onClear={() => void setHotkey(s, '')}
                />
              </span>
              <span class="flex-1"></span>
              <Button size="sm" variant="danger" data-testid="scene-delete" onclick={() => void remove(s)}>{t('settings.scenes.delete')}</Button>
            </div>
            {#if rowError?.id === s.id}
              <p class="m-0 text-small text-[var(--bad)]" role="alert" data-testid="scene-row-error">{rowError.text}</p>
            {/if}
          </li>
        {/each}
      </ul>
    </Card>
  {/if}

  <Card title={t('settings.scenes.save_title')}>
    <form
      class="flex flex-col gap-3"
      onsubmit={(e) => {
        e.preventDefault();
        void saveCurrent();
      }}
    >
      <label class="flex flex-col gap-1 text-body" for="scene-save-name">
        <span>{t('settings.scenes.save_name')}</span>
        <Input id="scene-save-name" class="max-w-xs" maxlength={20} placeholder={t('settings.scenes.save_name_ph')} bind:value={saveName} data-testid="scene-save-name" />
      </label>
      <fieldset class="m-0 flex flex-wrap gap-x-4 gap-y-1.5 border-0 p-0">
        <legend class="mb-1 p-0 text-small text-[var(--ink-2)]">{t('settings.scenes.save_groups')}</legend>
        {#each GROUPS as g (g.id)}
          <label class="flex items-center gap-1.5 text-body">
            <input type="checkbox" bind:checked={saveGroups[g.id]} data-testid={`scene-group-${g.id}`} />{t(g.labelKey)}
          </label>
        {/each}
      </fieldset>
      <div class="flex items-center gap-3">
        <Button type="submit" variant="primary" size="sm" data-testid="scene-save-btn" loading={busy === 'save'}>{t('settings.scenes.save_btn')}</Button>
        <span class="text-small text-[var(--ink-2)]">{t('settings.scenes.save_note')}</span>
      </div>
      {#if saveError}
        <p class="m-0 text-small text-[var(--bad)]" role="alert" data-testid="scene-save-error">{saveError}</p>
      {/if}
    </form>
  </Card>

  <!-- 低频的“整体策略”放在列表之后：先看到场景，再决定开会时默认套哪个 -->
  <Card title={t('settings.scenes.on_start.title')}>
    <label class="flex flex-col gap-1.5 text-body" for="scene-on-start">
      <span class="text-[var(--ink-2)]">{t('settings.scenes.on_start.hint')}</span>
      <SelectField
        id="scene-on-start"
        data-testid="scene-on-start"
        class="max-w-xs"
        value={onStart}
        options={[
          { value: '', label: t('settings.scenes.on_start.none') },
          { value: 'last', label: t('settings.scenes.on_start.last') },
          ...all.map((s) => ({ value: s.id, label: s.name })),
        ]}
        onchange={(e) => void setOnStart(e.currentTarget.value)}
      />
    </label>
  </Card>
</div>
