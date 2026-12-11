<script lang="ts">
  import { onDestroy, onMount, tick, untrack, type Component } from 'svelte';
  import { listen } from '@tauri-apps/api/event';
  import Alert from '$lib/components/Alert.svelte';
  import Button from '$lib/components/Button.svelte';
  import PageHeader from '$lib/components/PageHeader.svelte';
  import ArrowLeft from '@lucide/svelte/icons/arrow-left';
  import ClipboardCheck from '@lucide/svelte/icons/clipboard-check';
  import FileClock from '@lucide/svelte/icons/file-clock';
  import SettingsIcon from '@lucide/svelte/icons/settings';
  import { t, tf } from '$lib/i18n';
  import { readConfigOnce } from '$lib/link/readiness';
  import { linkRebuild, staleRebuildText } from '$lib/link/rebuild.svelte';
  import { chains } from '$lib/stores/chains.svelte';
  import { platform } from '$lib/stores/platform.svelte';
  import { events } from '$lib/bindings';
  import { announceMinutesSeen } from '$lib/window/minutesSeen';
  import HistoryView from '$lib/history/HistoryView.svelte';
  import SettingsShell from '$lib/settings/SettingsShell.svelte';
  import TermsPage from '$lib/settings/subpages/TermsPage.svelte';
  import PhrasesPage from '$lib/settings/phrases/PhrasesPage.svelte';
  import MicGuidePage from '$lib/settings/subpages/MicGuidePage.svelte';
  import AboutPage from '$lib/settings/subpages/AboutPage.svelte';
  import ScenesPage from '$lib/settings/scenes/ScenesPage.svelte';
  import ModelsPanel from '$lib/settings/models/ModelsPanel.svelte';
  import type { SettingsSubpageId } from '$lib/settings/types';
  import { deriveTranslateRealtime } from '$lib/settings/ai/logic';
  import { loadSetupState } from '$lib/settings/ai/services';
  import type { ConfigView } from '$lib/settings/types';
  import { sessionActive } from '$lib/settings/lock';
  import { realSettingsServices } from '$lib/settings/services';
  import { LANG_OPTIONS_ALL } from '$lib/settings/languages';
  import StatusBar from '$lib/status-bar/StatusBar.svelte';
  import ReadOnlyBanner from '$lib/components/ReadOnlyBanner.svelte';
  import { setReadOnlyInfo, type ReadOnlyInfo } from '$lib/read-only';
  import { deriveStatusBar, focusProblemRow } from '$lib/status-bar/conclusion';
  import { getSelfTestStore, type SelfTestStore } from '$lib/selftest/store.svelte';
  import { tauriSelfTestActions } from '$lib/selftest/actions';
  import ToastHost from '$lib/quick/ToastHost.svelte';
  import HealthNotice from '$lib/quick/HealthNotice.svelte';
  import BannerGuide from '$lib/quick/BannerGuide.svelte';
  import SetupAiBanner from '$lib/wizard/SetupAiBanner.svelte';
  import { showSetupAiBanner } from '$lib/wizard/logic';
  import { QuickController, mainWindowOptions } from '$lib/quick/controller.svelte';
  import {
    currentRoute,
    navigateHash,
    parseRoute,
    routeHash,
    routeString,
    type MainPageId,
    type MainRoute,
  } from '$lib/quick/navigation';
  import HomePage from '$lib/home/HomePage.svelte';
  import { createHomeStore, type HomeStore } from '$lib/home/home.svelte';
  import { cfgBool } from '$lib/home/logic';
  import {
    focusInputDeviceRow,
    focusListenSourceRow,
    focusSpeakRow,
    INPUT_DEVICE_FOCUS,
    LISTEN_SOURCE_FOCUS,
    SPEAK_FOCUS,
  } from '$lib/listen/source';
  import { QuitFlow } from '$lib/quit/quit.svelte';
  import QuitConfirm from '$lib/quit/QuitConfirm.svelte';

  // 主窗口外壳（票 24，主窗口 §1.3）：左栏三项「设备状态 / 历史记录 / 设置」+ 吸底页脚 + 三页常驻全局状态条。
  // 路由真相源 = `location.hash`（`#/home|hist|hist/minutes|settings/<tab>`）：窗内导航写 hash，`hashchange` 驱动页面，前进/后退可用。
  // 「设备状态」= `home`；独立体检页（旧 `status`）已删除，旧深链由 navigation 归一到 home。
  const PAGES: MainPageId[] = ['home', 'hist', 'settings'];
  const ICONS: Record<MainPageId, Component<{ size?: number; 'aria-hidden'?: boolean | 'true' | 'false' }>> = {
    home: ClipboardCheck,
    hist: FileClock,
    settings: SettingsIcon,
  };
  const NAV_LABEL = { home: 'nav.device', hist: 'home.nav.history', settings: 'nav.settings' } as const;
  const SUBPAGE_TITLE: Record<SettingsSubpageId, 'settings.v3.more.scenes' | 'settings.v3.more.terms' | 'settings.v3.more.phrases' | 'settings.v3.more.models' | 'settings.v3.more.mic_guide' | 'settings.v3.more.about'> = {
    scenes: 'settings.v3.more.scenes',
    terms: 'settings.v3.more.terms',
    phrases: 'settings.v3.more.phrases',
    models: 'settings.v3.more.models',
    'mic-guide': 'settings.v3.more.mic_guide',
    about: 'settings.v3.more.about',
  };

  let {
    loadSetup = loadSetupState,
    onOpenAi,
    quick = undefined,
    home: homeProp = undefined,
    selftest: selftestProp = undefined,
  }: {
    loadSetup?: () => Promise<{ onboardingGuided: boolean; aiConfigured: boolean }>;
    /** 打开“AI 服务”设置页时的额外通知（可选）。 */
    onOpenAi?: () => void;
    /** 快捷操作控制器（测试可注入替身；默认用生产接线）。 */
    quick?: QuickController;
    /** 首页数据与动作（测试可注入替身；默认用生产接线）。 */
    home?: HomeStore;
    /** 体检结果（状态条数据源；测试可注入替身；默认用跨窗口单例）。 */
    selftest?: SelfTestStore;
  } = $props();

  let route = $state<MainRoute>(currentRoute());
  let setup = $state<{ onboardingGuided: boolean; aiConfigured: boolean } | null>(null);
  let liveDegraded = $state(false);
  let navEls = $state<HTMLButtonElement[]>([]);

  /** 窗内导航：写 hash（标签/子页切换 replace，不堆历史），页面由 route 渲染。 */
  function go(target: string | MainRoute, replace = false) {
    const r = typeof target === 'string' ? parseRoute(target) : target;
    if (!r) return;
    route = r;
    navigateHash(r, replace);
  }
  // 快捷操作落点（`quick://open`，字幕窗/菜单/热键）：未识别的落点主窗口已被打开，停在当前页，不报错
  function goRoute(payload: unknown) {
    const r = parseRoute(payload);
    if (r) go(r);
  }
  const onHash = () => (route = currentRoute());

  // 控制器的两个钩子要读到自己，所以先建壳再赋值
  let controllerRef: QuickController | undefined;
  const controller: QuickController = untrack(
    () => quick ?? (controllerRef = new QuickController(undefined, undefined, mainWindowOptions((r) => goRoute(r), () => controllerRef))),
  );
  const home: HomeStore = untrack(() => homeProp ?? createHomeStore(controller));
  // 统一退出确认块（P-03/P-04）：四路退出都经后端判定，主窗口只负责承接与保存握手。
  const quitFlow = new QuitFlow();
  const selftest: SelfTestStore = untrack(() => selftestProp ?? getSelfTestStore());
  // 先订阅再让进入页的 effect 决定是否开跑（否则 enter 可能早于 lastGet，把“今天已有结果”误判成没结果）。
  const detachSelftest = selftest.attach();
  onDestroy(detachSelftest);

  // 三页常驻状态条：同一份体检结果 + 同一份翻译配置实时态 + 同一个共享事实，三页显示逐字相同（主窗口 §1.5）。
  const translateRealtime = $derived(deriveTranslateRealtime(home.config, selftest.result?.items ?? null));
  const statusState = $derived(
    deriveStatusBar({
      // 跑完之前一律「正在检查」：旧结果在重测期间不作数，绝不提前承诺「可以开会了」。
      checking: selftest.running || !selftest.loaded || !selftest.result,
      items: selftest.result?.items ?? null,
      issues: selftest.result?.issues ?? null,
      sharing: controller.state.tray?.health === 'sharing_hidden',
      translateKind: translateRealtime?.kind ?? null,
      // 运行关时首屏要带上「已停止」：与运行组读同一个配置真值（M5）。
      runOff: !cfgBool(home.config, 'run.enabled', true),
    }),
  );

  // 启动期只读（migration-truth/03）：横幅与深层写入失败的解释共用同一份原因（`tray_state.read_only`）。
  const readOnly = $derived((controller.state.tray?.read_only ?? null) as ReadOnlyInfo | null);
  $effect(() => {
    setReadOnlyInfo(readOnly);
  });

  /** 「去修」/「还有 N 项」：回设备状态页并聚焦第一处问题行（真正的修复按钮在行尾，状态条不复制）。 */
  async function goFix(firstProblemId: string | null) {
    go('home');
    await tick();
    focusProblemRow(firstProblemId);
  }
  const recheckPermissions = () => void selftest.enter('now');

  async function readSetup() {
    if (!loadSetup) return;
    try {
      setup = await loadSetup();
    } catch {
      setup = null;
    }
  }
  $effect(() => {
    if (route.page === 'home') void readSetup();
  });

  // 设置：进入设置页时读一次配置（标签切换不重读）
  let settingsConfig = $state<ConfigView | null>(null);
  let settingsLoad = $state<'loading' | 'ready' | 'failed'>('loading');
  async function loadSettings() {
    // 票 13：与首页 / 面板共用读取入口；失败 / 未返回清掉旧值，设置外壳按 unknown 渲染。
    const r = await readConfigOnce(() => realSettingsServices.loadConfig());
    settingsConfig = r.config;
    settingsLoad = r.state;
  }
  const onSettingsPage = $derived(route.page === 'settings');
  /** 会话进行中（票 22）：首页 / 设置页共用同一判据，不各写一份。 */
  const sessionRunning = $derived(
    sessionActive({ recording: home.rec, listen: chains.listen, speak: chains.speak }),
  );
  /** 票 16：新配置没建成、仍用旧链路时的失败码（双方向可同时存在）；恢复后事件自然清空。 */
  const rebuildStales = $derived(linkRebuild.entries);
  /** 分组标题复用「旁听 / 发言」既有文案（i18n 归 D2 车道，本批不新增 key）。 */
  const directionName = (d: 'listen' | 'speak') =>
    t(d === 'speak' ? 'privacy.realtime.speak' : 'privacy.realtime.listen');
  // 票 08 P1-2：设置二级页（术语表）改词后返回设置页，必须重读配置——此前只依赖 page，
  // 子页返回时 page 仍是 settings，投影预览停在旧值。现在依赖 subpage：离开子页（回 null）即重读。
  $effect(() => {
    const sub = route.subpage;
    if (onSettingsPage && sub === null) untrack(() => void loadSettings());
  });
  // 票 22：设置页订阅 `config://changed`（与面板/字幕窗同一通道），并用获焦兜底重读——
  // 别处改了服务商 / 认证后回来，不能出现「认证状态新、服务商旧」的半新半旧。
  $effect(() => {
    if (!onSettingsPage) return;
    let off: (() => void) | undefined;
    let gone = false;
    void listen<{ paths: string[] }>('config://changed', () => {
      if (!gone) void loadSettings();
    })
      .then((u) => (gone ? u() : (off = u)))
      .catch(() => {});
    const onFocus = () => void loadSettings();
    window.addEventListener('focus', onFocus);
    return () => {
      gone = true;
      off?.();
      window.removeEventListener('focus', onFocus);
    };
  });

  // 路由规范化（03 §0.7，N-803 / 票 16）：parseRoute 已把旧标签 / 旧子页 / 旧高级分区归一为最接近的有效页；
  // 这里把地址栏改写成 canonical（replace，不堆历史），避免刷新回到旧值。旧落点可能跨页
  // （`settings/adv/diagnostics` → 设备状态），所以不能只看 settings 页。
  // 空 hash 保持空（首屏不凭空写历史）；`home?focus=…` 由下面的定位 effect 自己去掉参数。
  $effect(() => {
    // 先把依赖读全：初始空 hash 时提前 return，也不能让 effect 丢掉 route 的订阅（否则后续 hashchange 不触发规范化）。
    const canonical = routeHash(route);
    const focus = route.focus;
    if (typeof location === 'undefined' || location.hash === '' || focus !== null) return;
    if (location.hash !== canonical) {
      untrack(() => navigateHash(route, true));
    }
  });

  // 落点定位（spec/ipc/09 的 `focus`，F-P2-10 / 票 A4）：导航完成后滚到目标行并短暂高亮（≈2 秒），
  // 处理完即从地址栏去掉 `focus`（replace，不堆历史、刷新不重复闪）。目前接 `listen_source`
  // （`E_LISTEN_ROOM_UNSET` 的「去设备状态」/ LOST 的「重新选择」）、`input_device`
  // （`E_AUTO_DEFAULT_RESTORE` 的「重新选择」，票 16）与 `speak`（引导「试一试」，票 29）；
  // 未识别的值只完成导航、不滚动、不报错。
  $effect(() => {
    const focus = route.focus;
    if (focus === null) return;
    // 二级页（模型 / 麦克风引导）自己消费 `focus`：应用后同样清掉查询串，否则第二次「去下载」
    // 指向同一目标时路由值不变、子页的定位 effect 不会重跑（spec/ipc/04:30）。
    if (route.subpage) {
      untrack(() => {
        void tick().then(() => {
          if (route.focus === focus) go({ ...route, focus: null }, true);
        });
      });
      return;
    }
    if (route.page !== 'home') return;
    // 票 13：配置首读未定前首页不铺六组行（不按缺省值冒充真值）。深链定位要等首读落定再执行，
    // 否则目标行还不存在，tick 一次就永久丢掉这次落点。读 configState 也让本 effect 在就绪时重跑。
    if (home.configState === 'loading') return;
    untrack(() => {
      if (focus === LISTEN_SOURCE_FOCUS) {
        void tick().then(() => focusListenSourceRow(focus));
      } else if (focus === INPUT_DEVICE_FOCUS) {
        void tick().then(() => focusInputDeviceRow(focus));
      } else if (focus === SPEAK_FOCUS) {
        void tick().then(() => focusSpeakRow(focus));
      }
      go({ ...route, focus: null }, true);
    });
  });

  // 历史页单页两栏（主窗口 §3）：旧 `#/hist/minutes` 深链归一到 `#/hist`，地址栏不再出现已删除的标签。
  $effect(() => {
    if (route.page === 'hist' && route.sub === 'minutes') untrack(() => go({ ...route, sub: null }, true));
  });

  // N-770（2026-11-18 修订：历史页不再分标签）：进入历史页即视为看过纪要与总结（右列直接展示），
  // 字幕窗纪要徽章清零；停留期间纪要又写一轮也再发一次，避免角标在眼前冒出来。
  $effect(() => {
    if (route.page !== 'hist') return;
    const seen = () => {
      if (typeof document === 'undefined' || document.visibilityState !== 'hidden') void announceMinutesSeen();
    };
    seen();
    let off: (() => void) | null = null;
    let gone = false;
    events.minutesCount
      .listen(seen)
      .then((u) => (gone ? u() : (off = u)))
      .catch(() => {});
    return () => {
      gone = true;
      off?.();
    };
  });

  // 设备状态页进入时跑静默检查（今天已有结果则只显示结果）；检查结果同时喂三页顶部的状态条。
  // e2e（H6 / N-1134）：`e2e_no_selftest` 为真时**不发**这道 `if_stale`——它走 `trigger:'manual'`，
  // 绕过后端自动触发闸门；等能力表就绪再判，避免启动期 `platform.caps` 还是 null 时漏判。
  $effect(() => {
    if (route.page !== 'home') return;
    // 等能力表首次加载结束：成功看 e2e 标志；失败（caps 仍为 null 但有 error）按旧行为照常检查。
    if (!platform.caps && !platform.error) return;
    if (platform.caps?.e2e_no_selftest) return;
    untrack(() => void selftest.enter('if_stale'));
  });

  // 状态 → 首页数据（胶囊输入）：tray_state + speak 链相位
  $effect(() => {
    const tray = controller.state.tray;
    const phase = chains.ready ? chains.speak : 'unknown';
    untrack(() => home.applyTray(tray, phase));
  });

  // N-770：主窗口正在看“历史 → 纪要”时，字幕窗的纪要徽章清零（进入该页时发一次；停留期间纪要又写一轮也再发，避免角标在眼前冒出来）。
  // FT-106：`hist?session=<id>` 直达并选中那一场（重启后菜单「本场已保存 · 查看」）。
  const histFocus = $derived(route.page === 'hist' && route.session !== null ? { session: route.session, utt: 0 } : null);

  onMount(() => {
    window.addEventListener('hashchange', onHash);
    chains.init().catch(() => (liveDegraded = true));
    // 票 16：首页 / 设置页共用同一条 `link_state` 订阅（热重建失败 → 仍用旧链路）。
    void linkRebuild.attach().catch(() => {});
    void platform.load(); // load 内部已捕获错误
    let detach: (() => void) | null = null;
    let detachOpen: (() => void) | null = null;
    let detachHome: (() => void) | null = null;
    let detachQuit: (() => void) | null = null;
    let gone = false;
    controller
      .attach()
      .then((u) => (gone ? u() : (detach = u)))
      .catch(() => (liveDegraded = true));
    controller
      .onOpen(goRoute)
      .then((u) => (gone ? u() : (detachOpen = u)))
      .catch(() => (liveDegraded = true));
    home
      .attach()
      .then((u) => (gone ? u() : (detachHome = u)))
      .catch(() => (liveDegraded = true));
    quitFlow
      .attach()
      .then((u) => (gone ? u() : (detachQuit = u)))
      .catch(() => {
        /* 事件通道不可用：面板退出仍能经命令返回打开本窗口确认 */
      });
    return () => {
      gone = true;
      window.removeEventListener('hashchange', onHash);
      detach?.();
      detachOpen?.();
      detachHome?.();
      detachQuit?.();
      if (!homeProp) home.dispose();
      chains.dispose();
      linkRebuild.dispose();
    };
  });

  function onNavKey(e: KeyboardEvent, i: number) {
    let n: number;
    const len = PAGES.length;
    if (e.key === 'ArrowDown') n = (i + 1) % len;
    else if (e.key === 'ArrowUp') n = (i + len - 1) % len;
    else if (e.key === 'Home') n = 0;
    else if (e.key === 'End') n = len - 1;
    else return;
    e.preventDefault();
    const next = PAGES[n];
    if (next) go(next);
    navEls[n]?.focus();
  }

  // ⌘1/2 切 设备状态/历史记录；⌘, 打开设置（票 24：⌘3 进独立体检页的路由已删除）
  function onWindowKey(e: KeyboardEvent) {
    if (!(e.metaKey || e.ctrlKey) || e.altKey || e.shiftKey) return;
    const map: Record<string, MainPageId> = { '1': 'home', '2': 'hist', ',': 'settings' };
    const p = map[e.key];
    if (!p) return;
    e.preventDefault();
    go(p);
  }

  const advanced = $derived(route.page === 'settings' && route.tab === 'adv');
  const pageTitle = $derived(
    route.subpage
      ? t(SUBPAGE_TITLE[route.subpage])
      : advanced
        ? t('settings.adv.page.title')
        : t(NAV_LABEL[route.page]),
  );
  const backToSettings = () => go(route.subpage ? 'settings?section=more' : 'settings', true);
  // AI 服务引导横幅（票 22 / 引导收尾）：引导已走完但 AI 未配置时出现；tray 已有一条非 AI 缺项横幅时
  // 让位给那一条，避免同一行位置叠两条「下一步」（spec/ipc/10 横幅单一来源）。
  // `BannerGuide` 不渲染 `kind === 'ai'`，所以那种情况仍由本横幅负责，不能一起藏掉。
  const trayBanner = $derived(controller.state.tray?.banner ?? null);
  const otherTrayBanner = $derived(trayBanner !== null && trayBanner.kind !== 'ai');
  const showAiBanner = $derived(
    setup !== null && showSetupAiBanner(setup.onboardingGuided, setup.aiConfigured) && !otherTrayBanner,
  );

  // 读屏：状态变化读一次「同传箱状态：{胶囊}。{问题}」（节流在 pill store 里；字幕行本身不进 live 区）
  const srText = $derived(
    tf('status.sr.prefix', { status: home.pill.announce }) + (home.pill.state.tone === 'bad' && home.pill.state.why ? `。${home.pill.state.why}` : ''),
  );

  // 历史页的 toast：带可选动作（如 [撤销]，固定 10 秒）；复用控制器的 toast 栈
  function notifyHistory(text: string, opts?: { warn?: boolean; action?: { label: string; run: () => void } }) {
    controller.toasts.push(text, { tone: opts?.warn ? 'warn' : 'info', extra: opts?.action ? [opts.action] : undefined, ttlMs: opts?.action ? 10_000 : undefined });
  }
  function goSetupAi() {
    go('settings/ai');
    onOpenAi?.();
  }
  // 首页的“去设置 AI”（提示栈横幅 / 问题卡）与设置首屏的 [去设置] 同一出口：进 AI 服务页并通知上层
  const navigateFromHome = (r: string) => (r === 'settings/ai' ? goSetupAi() : go(r));
</script>

<svelte:window onkeydown={onWindowKey} />

<div class="fixed inset-0 flex overflow-hidden" data-testid="main-shell">
  <!-- macOS 左栏（主窗口 §1.3 / §1.7，D1）：一级页固定三项；二级页时收成单个「返回设置」，
       不把三项一级导航同时留在二级页里（spec/ipc/04a:18）。 -->
  <aside class="sidebar" data-testid="main-sidebar">
    <nav class="sidebar-nav" aria-label={t('nav.label')}>
      {#if route.subpage}
        <button
          type="button"
          class="nav-item"
          data-testid="nav-back-settings"
          onclick={() => go('settings?section=more', true)}
        >
          <ArrowLeft size={16} aria-hidden="true" />
          {t('settings.sub.back')}
        </button>
      {:else}
        {#each PAGES as page, i (page)}
          {@const Icon = ICONS[page]}
          <button
            type="button"
            class="nav-item"
            bind:this={navEls[i]}
            tabindex={route.page === page ? 0 : -1}
            aria-current={route.page === page ? 'page' : undefined}
            data-testid="nav-{page}"
            onclick={() => go(page)}
            onkeydown={(e) => onNavKey(e, i)}
          >
            <Icon size={16} aria-hidden="true" />
            {t(NAV_LABEL[page])}
          </button>
        {/each}
      {/if}
    </nav>
  </aside>

  <main class="min-w-0 flex-1 overflow-auto px-6 py-6" tabindex="-1" aria-labelledby="page-title" data-testid="main-content">
    <div class="mx-auto flex w-full max-w-[960px] flex-col gap-4" data-testid="content-column">
      {#if advanced}
        <!-- 高级设置（主窗口 §1.3 / §1.7，L4-04r）：回到设置页顶部；二级页的返回已收到左栏。 -->
        <PageHeader id="page-title" title={pageTitle}>
          {#snippet actions()}
            <button type="button" class="back-to-settings" data-testid="nav-back-settings" onclick={backToSettings}>
              <ArrowLeft size={16} aria-hidden="true" />
              {t('settings.sub.back')}
            </button>
          {/snippet}
        </PageHeader>
      {:else}
        <PageHeader id="page-title" title={pageTitle} />
      {/if}

      <!-- 启动期只读横幅（主窗口 §1.6）：内容区顶部一条；不弹模态、不遮导航、不锁页面 -->
      <ReadOnlyBanner info={readOnly} />

      <!-- 缺项横幅（票 22 的 `entry_state` 单一来源）：同时最多一条，说清下一步并给直达动作。
           组件自读 `tray.banner`，无横幅时什么都不渲染。 -->
      <BannerGuide {controller} />

      <!-- AI 服务引导（票 22）：引导走完但 AI 未配置；有 tray 横幅时让位，不并排两条「下一步」。 -->
      <SetupAiBanner visible={showAiBanner} onGo={goSetupAi} />

      <!-- Compact 32px header status row on home/settings only; expands into card on failure/action. -->
      {#if (route.page === 'home' || route.page === 'settings') && !route.subpage}
        <StatusBar
          state={statusState}
          onFix={(id) => void goFix(id)}
          onRecheck={recheckPermissions}
          retestAll={route.page === 'home' ? { disabled: selftest.running, run: () => void selftest.start('manual') } : null}
        />
      {/if}

      {#if route.page === 'home'}
        <!-- 运行时提示行（N-1293 / UI设计 §14 F3）：设备状态页顶部横幅与字幕窗同源（同一 `QuickStateStore.notice`、同一 HealthNotice）；
             面板不复制错误信息（快捷面板 §7），只在听源行写降级事实。 -->
        <HealthNotice {controller} />
      {/if}

      {#if chains.versionMismatch}
        <Alert tone="bad" class="mb-4">{t('common.version_mismatch')}</Alert>
      {:else if chains.error}
        <Alert tone="bad" class="mb-4">{t('common.load_failed')}：{chains.error}</Alert>
      {:else if liveDegraded}
        <Alert tone="warn" class="mb-4" data-testid="live-degraded">{t('common.live_degraded')}</Alert>
      {/if}

      <!-- 票 16：新配置热重建失败、旧腿仍在服务——把原因说出来，不冒充已按新配置工作；恢复后事件清空即消失。
           票 16 复核 P2：旁听 / 发言可能同时失败，按方向各给一条，不互相盖掉。 -->
      {#if (route.page === 'home' || route.page === 'settings') && !route.subpage && rebuildStales.length}
        {#each rebuildStales as stale (stale.direction)}
          <Alert
            tone="warn"
            class="mb-4"
            data-testid="link-rebuild-stale"
            data-direction={stale.direction}
          >
            {directionName(stale.direction)}：{staleRebuildText(stale.code)}
            {#snippet actions()}
              <Button
                size="sm"
                variant="secondary"
                data-testid="link-rebuild-go"
                onclick={() => go('settings?section=link-cloud')}
              >
                {t('scheme.rebuild.go')}
              </Button>
            {/snippet}
          </Alert>
        {/each}
      {/if}

      {#if route.page === 'home'}
        <HomePage
          {controller}
          {home}
          navigate={navigateFromHome}
          aiConfigured={setup === null ? null : setup.aiConfigured}
          onboardingGuided={setup === null ? false : setup.onboardingGuided}
          {selftest}
          selfTestActions={tauriSelfTestActions(navigateFromHome)}
          {sessionRunning}
        />
      {:else if route.page === 'hist'}
        <HistoryView
          focus={histFocus}
          recording={home.rec}
          recBusy={home.recBusy}
          onToggleRecord={(on) => void home.setRecord(on)}
          notify={notifyHistory}
          onGoSettings={(r) => go(r)}
          readOnly={readOnly !== null}
        />
      {:else if route.subpage}
        <!-- 设置二级页（票 32）：页面标题照常，内容区顶部给「返回设置」。 -->
        {#if route.subpage === 'scenes'}
          <ScenesPage {controller} />
        {:else if route.subpage === 'terms'}
          <TermsPage />
        {:else if route.subpage === 'phrases'}
          <PhrasesPage />
        {:else if route.subpage === 'models'}
          <ModelsPanel focus={route.focus} />
        {:else if route.subpage === 'mic-guide'}
          <MicGuidePage focus={route.focus} />
        {:else}
          <AboutPage />
        {/if}
      {:else}
        <!-- 设置（票 16 / 票 24：默认单页三组 + 高级设置内部页六分区；旧 6 标签外壳已删除） -->
        <SettingsShell
          config={settingsConfig}
          configState={settingsLoad}
          onRetryConfig={() => void loadSettings()}
          languages={LANG_OPTIONS_ALL}
          onPatch={realSettingsServices.patch}
          onSpeakMode={realSettingsServices.speakMode}
          {controller}
          tab={route.tab}
          section={route.section}
          onNavigate={(r) => go(r)}
          {sessionRunning}
          cloudStatus={home.cloudStatus}
          onRecheckCloud={() => void home.refreshCloudStatus()}
          onConfig={(c) => (settingsConfig = c)}
        />
      {/if}
    </div>
  </main>
</div>

<!-- 读屏播报区：只读「同传箱状态：…」，不放字幕行 -->
<div class="sr-only" role="status" aria-live="polite" data-testid="sr-status">{srText}</div>

<QuitConfirm flow={quitFlow} />
<ToastHost toasts={controller.toasts} variant="main" />

<span hidden data-route={routeString(route)} data-testid="route"></span>

<style>
  /* 主窗口 §1.7（D1）：macOS 左栏是唯一导航；旧内容宽度圆角条 / 顶部胶囊作废。 */
  .sidebar {
    flex: none;
    width: 176px;
    overflow-y: auto;
    padding: 12px 8px;
    border-right: 1px solid var(--line);
    background: var(--surface);
  }
  .sidebar-nav {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .nav-item {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    height: 34px;
    padding: 0 10px;
    border: 0;
    border-radius: var(--radius);
    background: transparent;
    color: var(--ink-2);
    font-size: var(--fs-body, 13px);
    font-weight: 500;
    text-align: left;
    cursor: pointer;
    transition: background-color 140ms ease, color 140ms ease;
  }
  .nav-item:hover {
    background: color-mix(in srgb, var(--ink) 5%, transparent);
    color: var(--ink);
  }
  .nav-item[aria-current='page'] {
    background: var(--surface-2);
    color: var(--ink);
    font-weight: 600;
  }
  .nav-item[aria-current='page']:hover {
    background: var(--surface-2);
  }
  .nav-item:active {
    background: color-mix(in srgb, var(--ink) 8%, transparent);
  }
  .nav-item:focus-visible,
  .back-to-settings:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: -2px;
  }
  .back-to-settings {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    padding: 4px 6px;
    border: 0;
    border-radius: var(--radius-sm);
    background: transparent;
    color: var(--ink-2);
    font-size: var(--fs-small, 12px);
    cursor: pointer;
    transition: background-color 140ms ease, color 140ms ease;
  }
  .back-to-settings:hover {
    background: color-mix(in srgb, var(--ink) 5%, transparent);
    color: var(--ink);
  }
  @media (prefers-reduced-motion: reduce) {
    .nav-item,
    .back-to-settings {
      transition: none;
    }
  }
</style>
