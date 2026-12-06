<script lang="ts">
  // 测试壳：与主窗口同样的内容结构（首页 + toast），但不带路由/导航，便于只测首页。
  import ToastHost from '$lib/quick/ToastHost.svelte';
  import type { QuickController } from '$lib/quick/controller.svelte';
  import HomePage from './HomePage.svelte';
  import type { HomeStore } from './home.svelte';
  import type { SelfTestStore } from '$lib/selftest/store.svelte';
  import type { SelfTestActions } from '$lib/selftest/actions';

  let {
    controller,
    home,
    navigate,
    aiConfigured = true,
    selftest = null,
    selfTestActions = undefined,
    onboardingGuided = true,
    sessionRunning = false,
  }: {
    controller: QuickController;
    home: HomeStore;
    navigate: (r: string) => void;
    aiConfigured?: boolean | null;
    selftest?: SelfTestStore | null;
    selfTestActions?: SelfTestActions;
    onboardingGuided?: boolean;
    sessionRunning?: boolean;
  } = $props();
</script>

<HomePage {controller} {home} {navigate} {aiConfigured} {selftest} {selfTestActions} {onboardingGuided} {sessionRunning} />
<ToastHost toasts={controller.toasts} variant="main" />
