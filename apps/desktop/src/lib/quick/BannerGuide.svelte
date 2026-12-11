<script lang="ts">
  import { tick } from 'svelte';
  import Alert from '$lib/components/Alert.svelte';
  import Button from '$lib/components/Button.svelte';
  import { t, type MessageKey } from '$lib/i18n';
  import type { QuickController } from './controller.svelte';

  // 缺项横幅（菜单/字幕里的 perm|model|vmic）点进主窗口后的“下一步”引导：说清楚怎么做 + 一个直达按钮。
  // 不抢画面：非模态、可“稍后”；AI 横幅由首页既有的 SetupAiBanner 负责，这里不重复。
  // `dismissed`（用户点了“稍后”的那一类）可绑定，让会议页的横幅仲裁知道它已收起；`visible=false` 时由仲裁让位给更高优先级的横幅。
  let {
    controller,
    visible = true,
    dismissed = $bindable(null),
  }: { controller: QuickController; visible?: boolean; dismissed?: string | null } = $props();

  const banner = $derived(controller.state.tray?.banner ?? null);
  const kind = $derived(banner && banner.kind !== 'ai' ? banner.kind : null);
  /** 票 133：默认输入横幅的动作标签按「能不能一键恢复」分两种（后端仍是同一个回退动作）。 */
  const defaultInputOriginal = $derived(controller.state.tray?.default_input?.original ?? 'ready');

  type GuideKind = 'perm' | 'model' | 'storage' | 'vmic' | 'default_input';
  const STEPS: Record<GuideKind, MessageKey[]> = {
    perm: ['quick.guide.perm.s1', 'quick.guide.perm.s2'],
    model: ['quick.guide.model.s1', 'quick.guide.model.s2'],
    storage: [],
    vmic: ['quick.guide.vmic.s1', 'quick.guide.vmic.s2'],
    // 票 133：默认输入提醒是一句事实 + 一个动作，不列步骤。
    default_input: [],
  };
  const GO: Record<GuideKind, MessageKey> = {
    perm: 'quick.guide.perm.go',
    model: 'quick.guide.model.go',
    storage: 'quick.banner.storage_action',
    vmic: 'quick.guide.vmic.go',
    default_input: 'quick.banner.default_input_action',
  };
  /** 原麦不在 / 没记下原麦：一键恢复不可用，标签改说「打开声音设置」，动作仍是后端给的同一个 cmd。 */
  const goLabel = $derived(
    kind === 'default_input' && (defaultInputOriginal === 'gone' || defaultInputOriginal === 'unknown')
      ? 'quick.banner.default_input_open_settings'
      : kind
        ? GO[kind]
        : GO.perm,
  );
  // 票 133 的「知道了」是本会话收起（不是普通的“稍后”）；其余种类沿用“稍后”。
  const LATER: Record<GuideKind, MessageKey> = {
    perm: 'quick.guide.later',
    model: 'quick.guide.later',
    storage: 'quick.guide.later',
    vmic: 'quick.guide.later',
    default_input: 'quick.banner.default_input_dismiss',
  };

  function go() {
    if (kind === 'model') void controller.navigate('settings/models');
    else if (kind === 'storage') void controller.navigate('settings/history');
    // spec/ipc/10 ⑬：权限横幅的唯一出路由后端动作给出（`cmd.window.permissions`，向导权限步骤同时覆盖
    // 麦克风与系统声音）。前端不写死麦克风页，否则系统声音被拒时会把用户带错地方。
    else if (kind === 'perm') {
      if (banner) void controller.run(banner.action.cmd);
    } else if (kind === 'default_input') {
      // 票 133：恢复原输入走后端动作（按记住的原麦还原；原麦不在了就打开系统声音设置）。
      if (banner) void controller.run(banner.action.cmd);
    } else void controller.navigate('settings/sub/mic-guide?focus=vmic');
  }

  /** “稍后”会移除当前焦点按钮；把焦点交还页面标题或主内容区，键盘用户不从页面开头重找。 */
  async function later(): Promise<void> {
    // 票 133：「知道了」要落到后端会话（跨主窗重开仍有效），本组件只做即时收起。
    if (kind === 'default_input') void controller.run('cmd.auto_default.dismiss');
    dismissed = kind;
    await tick();
    const target =
      (document.getElementById('page-title') as HTMLElement | null) ??
      (document.querySelector('[data-testid="main-content"]') as HTMLElement | null);
    target?.focus?.();
  }
</script>

{#if visible && banner && kind && dismissed !== kind}
  <Alert tone="warn" role="status" data-testid="banner-guide" data-kind={kind}>
    <p class="m-0 font-medium">{banner.text}</p>
    {#if STEPS[kind].length > 0}
      <ol class="m-0 mt-1.5 flex list-decimal flex-col gap-0.5 pl-5 text-small text-[var(--ink-2)]">
        {#each STEPS[kind] as k (k)}<li>{t(k)}</li>{/each}
      </ol>
    {/if}
    {#snippet actions()}
      <Button size="sm" variant="secondary" data-testid="banner-guide-go" onclick={go}>{t(goLabel)}</Button>
      <Button size="sm" variant="ghost" data-testid="banner-guide-later" onclick={later}>{t(LATER[kind])}</Button>
    {/snippet}
  </Alert>
{/if}
