<script lang="ts">
  import { tick } from 'svelte';
  import { t, tf, type MessageKey } from '$lib/i18n';
  import type { CloudStatusDto } from '$lib/bindings';
  import Segmented from '$lib/components/Segmented.svelte';
  import SelectField from '$lib/components/SelectField.svelte';
  import { cloudStatusKnown } from './readiness';
  import ConsentCard from './ConsentCard.svelte';
  import {
    MODE_OPTIONS,
    asProvider,
    asScheme,
    canConfigure,
    doubaoVoiceClones,
    modeLabel,
    modeNote,
    linkCloudModel,
    providerLabel,
    providerStatus,
    textRouteCanReachCloud,
    unavailableReason,
    type Direction,
    type MethodScheme,
    type Provider,
    type Scheme,
  } from './scheme';

  // 双同传方案选择（ADR-0020 / 票 05）：一个方向的方案 + 服务商 + 模式 + 未配置原因 + 成本一行。
  // 批 D：两个方向都是本地时，服务商 / 模式 / 原因整段不渲染；云端口永不置灰，点它就地展开原因。
  // 首次选云端 / 云端在跑时换到未告知的服务商 → 就地一次性告知卡；确认前不调用写入。
  let {
    direction,
    scheme,
    provider,
    mode,
    consented,
    anyCloudActive,
    status,
    config = null,
    onScheme,
    onProvider,
    onMode,
    onConfirm,
    onConfigure,
    onRetryStatus = undefined,
    compact = false,
    sessionRunning = false,
    reserveLockLine = false,
  }: {
    direction: Direction;
    /** 三值（local / text / cloud）：text 是设置页票 09 的新值，面板 compact 仍按「音频不上云」显示本地。 */
    scheme: MethodScheme;
    provider: Provider;
    mode: string;
    /** 按服务商记账的首次告知（`link.cloud.consent.<provider>`）。 */
    consented: Record<Provider, boolean>;
    /** 任一方向当前是云端：换服务商前必须重新告知。 */
    anyCloudActive: boolean;
    status: CloudStatusDto | null;
    /** 票 76：只读 `link.cloud.*` 的模型名，给服务商选项内联「现在用：{模型}」。 */
    config?: Record<string, unknown> | null;
    /** 三选一只写本方向 scheme（local / text / cloud），改内容去对应配置弹框。 */
    onScheme: (next: MethodScheme) => void;
    onProvider: (next: Provider) => void;
    onMode: (next: string) => void;
    /** 告知卡确认：provider = 要记账的服务商；scheme=cloud 时同时把本方向切到云端。 */
    onConfirm: (provider: Provider, scheme: Scheme | null) => void;
    onConfigure: () => void;
    /** 票 13：`cloud_status` 还没读到 / 读失败 / 超时——统一 unknown，就地重试。 */
    onRetryStatus?: () => void;
    compact?: boolean;
    /** 会话进行中（票 22 / M9）：方案 / 服务商 / 模式与设置页同锁。 */
    sessionRunning?: boolean;
    /** 固定占位「会话进行中」那一行（票 05）：首页按住说话时按下试说卡不能让下方按钮因状态行插入而位移。 */
    reserveLockLine?: boolean;
  } = $props();

  let pending = $state<{ provider: Provider; scheme: Scheme | null } | null>(null);
  // 点过云端口但当前服务商不可用：即便还没选云端，也要就地展开服务商与原因（不给死灰点）。
  let showUnavailable = $state(false);
  // 受控显示：确认前不把「云端」乐观选中；父级配置真的变了才跟随。
  let shownScheme = $derived(asScheme(scheme));

  // 票 14：方式只看 scheme 三值——纯本地永不触云；云端文字只在文字路由可能出网时写「文字上云」。
  const textCanReachCloud = $derived(textRouteCanReachCloud(config));
  const consequence = $derived<MessageKey>(
    scheme === 'cloud'
      ? 'scheme.consequence.cloud'
      : scheme === 'text' && textCanReachCloud
        ? 'scheme.consequence.text'
        : 'scheme.consequence.local',
  );
  // 首页（非 compact）按 scheme 三值选中；面板（compact）保持二选一。
  let shownChoice = $derived<string>(scheme);
  const current = $derived(providerStatus(status, provider));
  // 票 13：status=null = 还没读到 / 读失败 / 超时，是 unknown，不是「可用」也不是「未配置」。
  const cloudUnknown = $derived(!cloudStatusKnown(status));
  const reason = $derived(unavailableReason(current?.reason));
  const cloudAvailable = $derived(current?.available === true);
  const showConfigure = $derived(reason !== null && canConfigure(current?.reason));
  const showUnconfigured = $derived(reason !== null && current?.reason !== 'not_wired');
  /** 本地用户的首页 / 面板不出现云端噪音；任一方向云端或点过云端口才渲染。 */
  const showCloud = $derived(anyCloudActive || showUnavailable);
  const providerOptions = $derived(
    (['gemini', 'doubao'] as const).map((p) => {
      const st = providerStatus(status, p);
      // 票 76：每个服务商选项内联一句真实状态，不只在不可用时才写原因。
      let inline: string | null = null;
      if (st?.available === false) {
        // 票 76 三态里的「还没填 Key / 没用通」；缺 Key 的原因归为一类，其余不可用统一「没用通」。
        const missingKey =
          st.reason === 'adc_missing' ||
          st.reason === 'api_key_missing' ||
          st.reason === 'key_missing' ||
          st.reason === 'credential_incomplete';
        inline = missingKey ? t('translate.inline.missing_key') : t('translate.inline.unusable');
      } else if (p === provider && shownScheme === 'cloud') {
        const model = linkCloudModel(config, p);
        inline = model
          ? tf('translate.inline.in_use', { model })
          : tf('translate.inline.in_use_provider', { provider: providerLabel(p) });
      }
      return {
        value: p,
        label: inline ? `${providerLabel(p)} · ${inline}` : providerLabel(p),
        // 票 10 热切：服务商在会话中照常可切（下一句生效）；只保留「云腿在跑且该服务商不可用」。
        disabled: anyCloudActive && st?.available === false,
      };
    }),
  );
  const modeOptions = $derived(
    MODE_OPTIONS[provider].map((m) => ({ value: m, label: modeLabel(provider, m) })),
  );
  const note = $derived(modeNote(provider, mode));
  const agree = $derived(consented[provider] === true);
  const clonesVoice = $derived(provider === 'doubao' && doubaoVoiceClones(config));
  // 配置已是云端但该服务商没记账（导入 / 旧配置 / 他处写入）：常驻同一张告知卡，不再死锁。
  const standing = $derived(scheme === 'cloud' && !agree && pending === null);

  // 另一处告知卡先确认后，本处的待确认卡随之关掉（同一 provider 的告知只做一次）。
  $effect(() => {
    if (pending && consented[pending.provider]) pending = null;
  });

  // 票 10：link.* 热切换——会话中也可就地切，后端按句边界收尾（在途句明确取消/定稿），说明行写「下一句生效」。
  function chooseScheme(next: MethodScheme): void {
    if (next === 'local' || next === 'text') {
      // 纯本地 / 云端文字只写本方向 scheme；配置内容在下方三个弹框里改。
      pending = null;
      showUnavailable = false;
      onScheme(next);
      return;
    }
    if (!cloudAvailable) {
      // 云端口永不置灰：点它不写配置，只展开原因 +「去配置」。
      pending = null;
      showUnavailable = true;
      return;
    }
    if (!agree) {
      pending = { provider, scheme: 'cloud' };
      return;
    }
    showUnavailable = false;
    onScheme('cloud');
  }

  async function chooseProvider(next: Provider, el: HTMLSelectElement): Promise<void> {
    if (next === provider) return;
    if (anyCloudActive && !consented[next]) {
      pending = { provider: next, scheme: null };
      // 确认前下拉显示回到原值：告知卡就地展开在下方。等本次渲染落定再回写，避免被绑定值覆盖。
      await tick();
      el.value = provider;
      return;
    }
    pending = null;
    onProvider(next);
  }

  function confirm(): void {
    const p = pending;
    if (!p) return;
    pending = null;
    onConfirm(p.provider, p.scheme);
  }
</script>

<div class="link-scheme" class:compact data-testid={`scheme-${direction}`}>
  <div class="row">
    <span class="label">{t('scheme.label')}</span>
    {#if compact}
      <Segmented
        label={t('scheme.label')}
        bind:value={shownScheme}
        options={[
          { value: 'local', label: t('scheme.local') },
          { value: 'cloud', label: t('scheme.cloud') },
        ]}
        data-testid={`scheme-${direction}-scheme`}
        onchange={(v) => {
          shownScheme = asScheme(scheme);
          chooseScheme(v as Scheme);
        }}
      />
    {:else}
      <!-- 票 28：首页一级三选一，直接映射 scheme 三值；配置内容在设置页弹框里改。 -->
      <Segmented
        label={t('scheme.label')}
        bind:value={shownChoice}
        options={[
          { value: 'local', label: t('scheme.method.local') },
          { value: 'text', label: t('scheme.method.text') },
          { value: 'cloud', label: t('scheme.method.s2s') },
        ]}
        data-testid={`scheme-${direction}-scheme`}
        onchange={(v) => {
          shownChoice = scheme;
          chooseScheme(v as MethodScheme);
        }}
      />
    {/if}
  </div>

  <!-- 后果就在选择旁边说清（票 06 / L3；票 27 起首页也常显）：纯本地只本机，云端文字才可能出网，
       云端音到音音频进云端；计费仍由方案=云端时的既有成本行承担。 -->
  <p class="note consequence" data-testid={`scheme-${direction}-consequence`}>
    {t(consequence)}
  </p>

  {#if showCloud}
    <div class="row">
      <span class="label">{t('scheme.provider.shared')}</span>
      <SelectField
        class={compact ? 'max-w-48' : 'max-w-60'}
        aria-label={t('scheme.provider')}
        data-testid={`scheme-${direction}-provider`}
        value={provider}
        onchange={(e) => void chooseProvider(asProvider((e.currentTarget as HTMLSelectElement).value), e.currentTarget as HTMLSelectElement)}
      >
        {#each providerOptions as o (o.value)}
          <option value={o.value} disabled={o.disabled}>{o.label}</option>
        {/each}
      </SelectField>
    </div>

    <div class="row">
      <span class="label">{t('scheme.mode.shared')}</span>
      <Segmented
        label={t('scheme.mode')}
        value={mode}
        options={modeOptions}
        data-testid={`scheme-${direction}-mode`}
        onchange={(v) => onMode(v)}
      />
    </div>
  {/if}

  {#if showCloud && note}
    <p class="note" data-testid={`scheme-${direction}-mode-note`}>{note}</p>
  {/if}
  {#if showCloud && cloudUnknown}
    <!-- 票 13：读不到 ≠ 可用，也 ≠ 未配置；不显示可用/未配置/去配置，只写 unknown 并就地重试。 -->
    <p class="note" data-testid={`scheme-${direction}-unknown`}>
      <span>{t('scheme.cloud.unknown')}</span>
      {#if onRetryStatus}
        <button type="button" class="link" data-testid={`scheme-${direction}-retry-status`} onclick={onRetryStatus}>
          {t('common.retry')}
        </button>
      {/if}
    </p>
  {:else if showCloud && reason}
    <p class="note" data-testid={`scheme-${direction}-reason`}>
      {#if showUnconfigured}
        <span class="badge" data-testid={`scheme-${direction}-unconfigured`}>{t('scheme.unconfigured')}</span>
      {/if}
      <span>{reason}</span>
      {#if showConfigure}
        <button type="button" class="link" data-testid={`scheme-${direction}-configure`} onclick={onConfigure}>
          {t('scheme.configure')}
        </button>
      {/if}
    </p>
  {/if}
  {#if sessionRunning}
    <p class="note lock" role="status" data-testid={`scheme-${direction}-session-lock`}>{t('settings.lock.hot_switch')}</p>
  {:else if shownScheme === 'cloud'}
    <!-- 票 10：云端腿热切换，不再要求重开应用；常驻说明切换立即生效。 -->
    <p class="note lock" role="status" data-testid={`scheme-${direction}-restart-note`}>{t('scheme.restart_note')}</p>
  {:else if reserveLockLine}
    <!-- 票 05：与上面两行同字体同行的固定占位，会话开始/结束时整段高度不变（首页试说卡不被推走）。 -->
    <p class="note lock" aria-hidden="true" data-testid={`scheme-${direction}-lock-slot`}>&nbsp;</p>
  {/if}
  {#if scheme === 'cloud'}
    <p class="note cost" data-testid={`scheme-${direction}-cost`}>{t('scheme.cost')}</p>
  {/if}

  {#if pending}
    <ConsentCard
      provider={pending.provider}
      testid={`scheme-${direction}-consent`}
      showClone={pending.provider === 'doubao' &&
        doubaoVoiceClones(config)}
      cancelLabel={pending.scheme === 'cloud' ? t('scheme.consent.cancel') : t('scheme.consent.keep')}
      onConfirm={confirm}
      onCancel={() => (pending = null)}
    />
  {:else if standing}
    <ConsentCard
      provider={provider}
      testid={`scheme-${direction}-consent`}
      standing
      showClone={clonesVoice}
      onConfirm={() => onConfirm(provider, null)}
      onCancel={() => onScheme('local')}
    />
  {/if}
</div>

<style>
  .link-scheme {
    display: flex;
    flex-direction: column;
    gap: 6px;
    margin-top: 8px;
  }
  .row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 8px 12px;
    /* 控件行最小命中高 28（spacing.hit-min）；不再按 compact 压到 26。 */
    min-height: 28px;
  }
  .label {
    /* 宽行：标签可收缩换行，控件保持自身宽度；放不下时控件整体落到下一行，永不溢出内边距。 */
    flex: 0 1 auto;
    min-width: 0;
    font-size: var(--fs-body, 13px);
    color: var(--ink-2);
  }
  .row > :global(.ptt-seg),
  .row > :global([data-slot='native-select-wrapper']) {
    flex: 0 0 auto;
    max-width: 100%;
  }
  .note {
    margin: 0;
    color: var(--ink-2);
    font-size: var(--fs-small, 12px);
  }
  .cost {
    color: var(--ink-2);
  }
  /* 切换后的后果是重要信息，不是占位元信息：用 ink-2 保住可读性（票 13）。 */
  .consequence {
    color: var(--ink-2);
  }
  .badge {
    margin-right: 6px;
    padding: 0 5px;
    border: 1px solid var(--line-strong);
    border-radius: var(--radius-sm);
    color: var(--ink-2);
    font-size: var(--fs-small, 12px);
  }
  .link {
    margin-left: 6px;
    padding: 4px 6px;
    border: 0;
    border-radius: var(--radius);
    background: transparent;
    color: var(--accent);
    font: inherit;
    font-size: var(--fs-small, 12px);
    cursor: pointer;
  }
  .link:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 2px;
  }
  /* 面板组内已由 8 段间距分隔；方案在组首，不再叠一层上边距（票 06 密度）。
     票 21：紧凑态再压一档行距，首屏留给动作。 */
  .link-scheme.compact {
    margin-top: 0;
    gap: 4px;
  }
  .link-scheme.compact .note {
    line-height: 1.35;
  }
</style>
