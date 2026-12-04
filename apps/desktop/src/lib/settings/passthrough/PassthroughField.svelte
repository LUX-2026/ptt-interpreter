<script lang="ts">
  import HelpTip from '$lib/components/HelpTip.svelte';
  import { onMount } from 'svelte';
  import { t, tf } from '$lib/i18n';
  import AutoOverrideField from '$lib/components/AutoOverrideField.svelte';
  import Badge from '$lib/components/Badge.svelte';
  import Button from '$lib/components/Button.svelte';
  import { PASS_OFF, canQuickOff, nextStepKey, reasonKey, routeOf, stateLabelKey, toneOf, VMIC_NAME, type PassMode, type PassView, type RouteItem } from './logic';
  import { realPassthroughServices, type PassthroughServices } from './services';

  // 设置→设备“原声直通”：三态（自动【默认】/ 始终开 / 关）+ 当前状态胶囊（直通中/译音中/已暂停（原因））+ 一键关闭 + [恢复自动]。
  // 自动决策可见、可覆盖、可恢复（PRODUCT.md）。只显示与回调，不做平台判断。
  // 挂载位置：设备页（U6 的设置壳）；本组件自带取值/订阅，可直接放进去。
  let { services = realPassthroughServices }: { services?: PassthroughServices } = $props();

  let mode = $state<PassMode>('auto');
  let view = $state<PassView>(PASS_OFF);
  let error = $state<string | null>(null);
  let loaded = $state(false);

  const options = [
    { value: 'on' as PassMode, label: t('passthrough.mode.on') },
    { value: 'off' as PassMode, label: t('passthrough.mode.off') },
  ];
  const reason = $derived(reasonKey(view));
  const next = $derived(nextStepKey(view));

  // N-210：虚拟麦克风通路状态行（复用会前自检的设备条目；会议软件里的选择读不到，只给指引）。
  let items = $state<RouteItem[] | null>(null);
  let routeBusy = $state(false);
  let copied = $state(false);
  const route = $derived(routeOf(items));
  const passWord = $derived(
    view.state === 'passing'
      ? t('route.pass.on')
      : view.state === 'translating'
        ? t('route.pass.translating')
        : view.state === 'paused'
          ? t('route.pass.paused')
          : t('route.pass.off'),
  );

  async function refreshRoute() {
    if (!services.route) return;
    routeBusy = true;
    try {
      items = await services.route();
    } catch {
      items = null; // 探测失败：如实显示“探测不到”，不冒充通过
    } finally {
      routeBusy = false;
    }
  }

  async function copyName() {
    try {
      await navigator.clipboard.writeText(route.vmicName || VMIC_NAME);
      copied = true;
    } catch {
      copied = false;
    }
  }

  async function apply(next: PassMode) {
    error = null;
    const prev = mode;
    mode = next;
    try {
      await services.setMode(next);
    } catch {
      mode = prev;
      error = t('passthrough.save_failed');
    }
  }

  onMount(() => {
    let un: (() => void) | undefined;
    let gone = false;
    void (async () => {
      try {
        mode = await services.mode();
        view = await services.state();
        loaded = true;
        void refreshRoute();
        const u = await services.onState((v) => (view = v));
        if (gone) u();
        else un = u;
      } catch {
        loaded = true; // 读不到就保持默认显示；设置本身仍可改
      }
    })();
    return () => {
      gone = true;
      un?.();
    };
  });
</script>

<div class="flex flex-col gap-2" data-testid="passthrough">
  <AutoOverrideField
    label={t('passthrough.label')}
    autoValue={'auto' as PassMode}
    autoLabel={t('passthrough.auto_label')}
    autoReason={t('passthrough.auto_reason')}
    {options}
    override={mode === 'auto' ? null : mode}
    onChange={(next) => apply(next ?? 'auto')}
    disabled={!loaded}
    testid="passthrough-field"
    hint={t('passthrough.hint')}
  />
  <div class="flex flex-wrap items-center gap-2">
    <span role="status" data-testid="passthrough-pill" data-state={view.state}>
      <Badge tone={toneOf(view)}>{t(stateLabelKey(view))}{reason ? `（${t(reason)}）` : ''}</Badge>
    </span>
    {#if loaded && canQuickOff(mode)}
      <Button size="sm" variant="ghost" data-testid="passthrough-off" onclick={() => apply('off')}>
        {t('passthrough.quick_off')}
      </Button>
    {/if}
  </div>
  {#if next}
    <p class="m-0 text-small" data-testid="passthrough-next" style="color: var(--ink-2)">{t(next)}</p>
  {/if}
  {#if services.route}
    <div class="mt-1 flex flex-col gap-1 text-small" data-testid="route-row">
      <div class="flex items-center gap-2">
        <strong>{t('route.heading')}</strong>
        <Button size="sm" variant="ghost" data-testid="route-refresh" disabled={routeBusy} onclick={refreshRoute}>{t('route.refresh')}</Button>
      </div>
      <p class="m-0" data-testid="route-pass">
        {tf('route.pass', { state: passWord })}{reason ? tf('route.pass.reason', { reason: t(reason) }) : ''}
      </p>
      {#if items === null}
        <p class="m-0" data-testid="route-vmic">{routeBusy ? t('route.loading') : t('route.vmic.unknown')}</p>
      {:else}
        <p class="m-0" data-testid="route-vmic" style={route.vmicFound === false ? 'color: var(--bad)' : ''}>
          {route.vmicFound === true
            ? tf('route.vmic.ok', { name: route.vmicName })
            : route.vmicFound === false
              ? tf('route.vmic.missing', { name: route.vmicName })
              : t('route.vmic.unknown')}
        </p>
        {#if route.input}<p class="m-0" data-testid="route-mic">{tf('route.mic', { name: route.input })}</p>{/if}
        <p class="m-0" data-testid="route-output">{route.output ? tf('route.output', { name: route.output }) : t('route.output.none')}</p>
        {#if route.outputVirtual}
          <p class="m-0" role="alert" data-testid="route-output-warn" style="color: var(--bad)">
            {tf('route.output.virtual_warn', { name: route.output ?? VMIC_NAME })}
          </p>
        {/if}
      {/if}
      <p class="m-0 flex items-center gap-1" data-testid="route-lang-note">{t('route.lang_note')}<HelpTip text={t('route.lang_note.tip')} testid="route-lang-tip" /></p>
      <div data-testid="route-meeting">
        <div class="flex items-center gap-1">{t('route.meeting_title')}<HelpTip text={t('route.meeting_title.tip')} testid="route-meeting-tip" /></div>
        <ul class="m-0 pl-4">
          <li>{tf('route.meeting.mic', { name: route.vmicName })}</li>
          <li class="flex items-center gap-1">{t('route.meeting.speaker')}<HelpTip text={t('route.meeting.speaker.tip')} testid="route-speaker-tip" /></li>
        </ul>
        <Button size="sm" variant="ghost" data-testid="route-copy" onclick={copyName}>{copied ? t('route.copied') : t('route.copy')}</Button>
      </div>
    </div>
  {/if}
  {#if error}<p role="alert" class="m-0 text-small" style="color: var(--bad)">{error}</p>{/if}
</div>
