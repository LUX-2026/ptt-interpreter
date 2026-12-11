<script lang="ts">
  import { onMount } from 'svelte';
  import { t, tf } from '$lib/i18n';
  import Switch from '$lib/components/Switch.svelte';
  import Segmented from '$lib/components/Segmented.svelte';
  import SelectField from '$lib/components/SelectField.svelte';
  import DeviceChecks from '$lib/status/DeviceChecks.svelte';
  import { vmicCheckShowsIssue } from '$lib/status/deviceChecks';
  import MicRoutingFacts from '$lib/status/MicRoutingFacts.svelte';
  import type { SelfTestStore } from '$lib/selftest/store.svelte';
  import type { SelfTestActions } from '$lib/selftest/actions';
  import { hotkeyRows } from '$lib/quick/hotkeys';
  import type { QuickController } from '$lib/quick/controller.svelte';
  import { LANG_OPTIONS_ALL } from '$lib/settings/languages';
  import type { HomeStore } from './home.svelte';
  import RunOffNotice from '$lib/quit/RunOffNotice.svelte';
  import VoiceSlots from '$lib/panel/VoiceSlots.svelte';
  import VmicMissingNotice from '$lib/speak/VmicMissingNotice.svelte';
  import SchemePicker from '$lib/link/SchemePicker.svelte';
  import { configKnown } from '$lib/link/readiness';
  import { readLinkConfig, schemePatch, providerPatch, modePatch, consentPatch, translateCoverage, type Direction, type MethodScheme, type Provider, type Scheme } from '$lib/link/scheme';
  import ListenSource from '$lib/listen/ListenSource.svelte';
  import {
    listenSourcePatch,
    readListenSource,
    roomMicPatch,
    speakBlockedByListenSource,
    type ListenSource as ListenSourceId,
  } from '$lib/listen/source';
  import { commands } from '$lib/bindings';
  import { peerDisplay, peerLangCode, peerLangPatch, swapLangPatch } from '$lib/lang/swap';
  import LatencyCard from './LatencyCard.svelte';
  import HomeTryCard from './HomeTryCard.svelte';
  import {
    cfgBool,
    cfgStr,
    inputDeviceName,
    listenVoiceOn,
    outputDeviceName,
    recordedMinutes,
    runScopeText,
  } from './logic';

  // 首页（主窗口 §2.5，票 25）：只留「配置 + 设备状态」六组，顺序固定
  // 运行 → 设备 → 听 → 说 → 记 → 语言；术语表与出口不在首页，也不再有「上次会议」聚合（UX-12）。
  // 每一项读写同一份配置（同一配置键与面板同源同值，GF-4）；设备行显示实际在用的设备。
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
    navigate: (route: string) => void;
    /** 翻译服务是否已配置（没填 Key 是一等状态，UX-15；只影响听组的说明行，不挡原文/直通）。
     *  `null` = 读取失败/还没读到：不冒充「已配置」，也不冒充「没填 Key」。 */
    aiConfigured?: boolean | null;
    /** 体检结果与进度（票 26：六个核心检查行）。缺省 = 不渲染检查组（独立测试壳）。 */
    selftest?: SelfTestStore | null;
    /** 检查行「去修」的真实动作接线；只在有 selftest 时需要。 */
    selfTestActions?: SelfTestActions;
    /** 引导流程是否已走完（`onboarding.guided`）：`false` 时页顶给「继续设置」（主窗口 §1.2 / §2.10）。
     *  不能用 `onboarding.done`（四项底座）：用户点「稍后」后 `guided=true, done=false` 仍是有效状态。 */
    onboardingGuided?: boolean;
    /** 会话进行中（票 10）：方案类控件（`link.*`）照常可切，与设置页同一句「切换在下一句生效」；只有 `perf.*` 仍需重开应用。 */
    sessionRunning?: boolean;
  } = $props();

  const config = $derived(home.config);
  // 票 13：配置读不到 / 未返回时，下面六组整段不按缺省值渲染；只给「暂时读不到配置」+ 重试。
  const configReady = $derived(home.configState === 'ready' && configKnown(config));
  const runOn = $derived(cfgBool(config, 'run.enabled', true));
  const subtitleOn = $derived(cfgBool(config, 'subtitle.enabled', false));
  const autoDefaultInputOn = $derived(cfgBool(config, 'devices.auto_default_input', false));
  const voiceOn = $derived(listenVoiceOn(config));
  const minutesOn = $derived(cfgBool(config, 'llm.tasks.minutes.enabled', false));
  const alwaysOn = $derived(home.speakMode === 'auto');
  // 听源（ADR-0023 / 票 A4）：与面板同一份 `link.listen.*`，room/both 下麦克风被旁听占用，说组整组不可用。
  const listen = $derived(readListenSource(config));
  const roomBlocked = $derived(speakBlockedByListenSource(listen.source));
  // 票 05：按住说话且有试说卡时，方案行给「会话进行中」状态行固定占位，按下不让卡片位置被推走。
  // 运行关闭时发言整组不可用，试说卡也不能可点（triage: 运行关闭时「试一试按住说话」不可点）。
  const holdTry = $derived(runOn && home.speakMode === 'hold' && !roomBlocked);
  // N-1293：`both` 房间腿的运行时失效由后端 `tray_state.room_leg` 给事实，不按一次性横幅猜。
  const roomLegFailed = $derived(controller.state.roomLeg?.state === 'failed');
  /** 发言方式三态（N-1164）：关闭 / 按住说话 / 一直说，与设置、面板同一份 `speak.mode`。 */
  const speakModeOptions = $derived(
    [
      { value: 'off', label: t('home.speak.mode.off'), disabled: !runOn || roomBlocked },
      { value: 'hold', label: t('home.speak.mode.hold'), disabled: !runOn || roomBlocked },
      { value: 'auto', label: t('home.speak.mode.auto'), disabled: !runOn || roomBlocked },
    ] as const,
  );
  const standby = $derived(runOn && !subtitleOn && !voiceOn && !home.rec && !minutesOn);
  // N-1165：运行开、待命、从没用过字幕 → 一次性带路（只讲发现性，不启动采集/翻译）。
  // 票 134 6.1：点过「不用了」也在本窗口内立即收起。
  let nudgeDismissed = $state(false);
  /** 非检查项六组默认折叠（本批必修）：首页一屏放下状态条 + 引导 + 检查项 + 详情。
   *  这是正常模式的状态位，不随 selftest / 截图开关分叉；运行态与截图共用同一个布尔。 */
  let groupsOpen = $state(false);
  const showSubtitleNudge = $derived(runOn && standby && !nudgeDismissed && !home.hintSeen('subtitle_discovery'));
  const mine = $derived(cfgStr(config, 'lang.mine') ?? 'zh');
  const peerBase = $derived(cfgStr(config, 'lang.peer') ?? 'en');
  // 票 08：自动识别由 `per_sentence` 派生（旧 peer='auto' 同样视为自动识别），首页与设置/面板同源。
  const peerAuto = $derived(cfgBool(config, 'lang.per_sentence', false) || peerBase === 'auto');
  const peerValue = $derived(peerDisplay(peerAuto, peerBase));
  // 双同传方案（ADR-0020 / 票 05）：听、说各写各的 `link.*.scheme`，服务商与模式共用链路级配置。
  const link = $derived(readLinkConfig(config));
  // N-1298：本地 LLM 警告只看「还需要本地翻译服务」的方向；双方向云端实时时不再提示没填 Key。
  const coverage = $derived(translateCoverage(link));
  const noKeyNote = $derived(
    coverage === 'listen_cloud'
      ? t('translate.inline.cloud_listen')
      : coverage === 'speak_cloud'
        ? t('translate.inline.cloud_speak')
        : null,
  );
  const showNoKey = $derived(aiConfigured !== true && coverage !== 'both_cloud');
  const noKeyText = $derived(
    noKeyNote ?? (aiConfigured === null ? t('home.listen.ai_unknown') : t('home.listen.no_key')),
  );
  const consent = $derived({
    gemini: cfgBool(config, 'link.cloud.consent.gemini', false),
    doubao: cfgBool(config, 'link.cloud.consent.doubao', false),
  });

  const holdKey = $derived(hotkeyRows(controller.state.hotkeys, config).find((r) => r.id === 'hold')?.keys ?? '');
  const devices = $derived(home.devices ?? null);
  const inputName = $derived(inputDeviceName(config, devices));
  const outputName = $derived(outputDeviceName(config, devices));
  // 跟随系统的选项文案：拿不到具体设备名时只写「跟随系统输入 / 输出」，不重复成「（当前：跟随系统输入）」。
  const inputFollowLabel = $derived(
    inputName === t('home.device.follow_input') ? inputName : tf('home.device.follow_input_with', { name: inputName }),
  );
  const outputFollowLabel = $derived(
    outputName === t('home.device.follow_output') ? outputName : tf('home.device.follow_output_with', { name: outputName }),
  );
  const scope = $derived(runOn ? runScopeText(config, home.rec) : t('home.run.scope_off'));
  const recordMinutes = $derived(recordedMinutes(home.recordSince ?? null, home.nowMs ?? Date.now()));

  const reasons = $derived(home.pauseReasons ?? []);
  const deviceUnavailable = $derived(reasons.includes('device_unavailable'));
  const volumeZero = $derived(reasons.includes('output_volume_zero'));
  const unreadPaused = $derived(reasons.includes('unread'));
  const paused = $derived(deviceUnavailable || volumeZero || unreadPaused);

  const languageOptions = $derived(LANG_OPTIONS_ALL.filter((l) => l.enabled && l.verified));
  /** N-1185：配置里保存的语言/设备可能已不在当前可用列表（旧配置、设备已拔）。
   *  下拉必须把已保存值补进选项，否则 value 匹配不到 option 会显示空白；补在末尾，保持既有排序。 */
  function withSavedLang(current: string) {
    if (current === '' || languageOptions.some((l) => l.code === current)) return languageOptions;
    const known = LANG_OPTIONS_ALL.find((l) => l.code === current);
    return [...languageOptions, known ?? { code: current, name: current }];
  }
  function withSavedDevice(list: readonly { uid?: string; name: string }[] | undefined, current: string | null) {
    const options = [...(list ?? [])];
    if (current && !options.some((d) => d.name === current)) options.push({ uid: '', name: current });
    return options;
  }
  const mineOptions = $derived(withSavedLang(mine));
  // 「自动识别」是首项，且只写 per_sentence；具体语言选项不把旧的 `auto` 当语言码。
  const peerOptions = $derived([
    { code: 'auto', name: t('settings.v3.value.auto') },
    ...withSavedLang(peerLangCode(peerBase)),
  ]);
  const inputOptions = $derived(withSavedDevice(devices?.inputs, cfgStr(config, 'devices.mic')));
  const outputOptions = $derived(withSavedDevice(devices?.outputs, cfgStr(config, 'devices.tts_out')));

  /** 关运行前的字幕告知（WB-1）：本次运行字幕有内容且记录关着时先问一句，可取消。 */
  let runOffAsk = $state(false);

  // 系统通知被真拒过（N-1173）：页顶给一次「通知没开 · 去系统设置打开」，不弹窗。
  let notifyDenied = $state(false);
  onMount(() => {
    // 应用麦克风事实（v1 卡 05）：打开设备页读一次；之后只在 `device_changed` 时刷新，不轮询。
    void home.refreshMicRoutes();
    void commands
      .notifyPermissionDenied()
      .then((denied) => {
        notifyDenied = denied === true;
      })
      .catch(() => {});
  });
  function openNotifySettings(): void {
    // 成功：系统设置打开、入口消失；失败：入口保留（可重试）并给一句轻提示，不让点了没反应。
    void commands
      .permsOpenSettings('notification')
      .then((r) => {
        if (r.status === 'ok') {
          notifyDenied = false;
          return;
        }
        controller.toasts.push(t('quick.toast.generic_fail'), { tone: 'warn' });
      })
      .catch(() => {
        controller.toasts.push(t('quick.toast.generic_fail'), { tone: 'warn' });
      });
  }

  async function toggleRun(on: boolean): Promise<void> {
    if (!on && !runOffAsk && !home.rec && (await home.subtitleHasContent())) {
      runOffAsk = true;
      return;
    }
    void home.patchConfig({ run: { enabled: on } });
  }
  function confirmRunOff(): void {
    runOffAsk = false;
    void home.patchConfig({ run: { enabled: false } });
  }
  /** 崩溃恢复行（WD-5）：点进那一场；同一场只提示一次。 */
  function openRecovery(): void {
    const id = home.recovery?.session_id;
    void home.dismissRecovery();
    if (id !== null && id !== undefined) navigate(`hist?session=${id}`);
  }
  function toggleSubtitle(on: boolean): void {
    void home.patchConfig({ subtitle: { enabled: on } });
  }
  // 发言方式：切「一直说」被同传箱麦克风前置门拦下时，就地写原因 + 安装入口（WG-16 / WC-2）。
  let speakBlocked = $state(false);
  // 页内检查行（DeviceChecks）已经在说同一条「虚拟麦缺失」时不再就地重复（triage: 只保留横幅 + 检查行）。
  const vmicCheckIssue = $derived(
    !!selftest && !!selfTestActions && vmicCheckShowsIssue(selftest.result?.items ?? null),
  );
  /** N-1164：发言方式三态（设置页与本组同一份配置，走 speak_mode_set 的既有语义）。 */
  function setSpeakMode(mode: 'off' | 'hold' | 'auto'): void {
    void home.setSpeakMode(mode).then((outcome) => {
      speakBlocked = outcome === 'blocked';
    });
  }
  /** 打开同传箱麦克风指引（与面板「去安装」同一落点）。 */
  function installVirtualMic(): void {
    void commands.quickRun('cmd.window.vmic', null).catch(() => {});
  }
  /** N-1165：一次性带路只打开字幕（不开始采集、不发起翻译）；点过即不再出现。 */
  function openSubtitleFromNudge(): void {
    void home.markHint('subtitle_discovery');
    void home.patchConfig({ subtitle: { enabled: true } });
  }
  /** 票 134 6.1：「不用了」只记 (hint id, version)，不改任何配置；读不到版本时本次先收起。 */
  function dismissSubtitleNudge(): void {
    nudgeDismissed = true;
    void home.markHint('subtitle_discovery');
  }
  // 用户从任何入口打开过字幕后，这条带路就不再出现（即使后来又把字幕关了）。
  $effect(() => {
    if (subtitleOn && !home.hintSeen('subtitle_discovery')) void home.markHint('subtitle_discovery');
  });
  function toggleVoice(on: boolean): void {
    void home.patchConfig({ listen: { voice: on } });
  }
  /** 听源（ADR-0023）：与面板同一份 `link.listen.*`，不另存镜像。 */
  function setListenSource(next: ListenSourceId): void {
    void home.patchConfig(listenSourcePatch(next));
  }
  function setRoomMic(uid: string | null): void {
    void home.patchConfig(roomMicPatch(uid));
  }
  /** 方案按方向独立写：听只动 `link.listen.scheme`，说只动 `link.speak.scheme`（票 05 验收）。 */
  function setLinkScheme(direction: Direction, next: MethodScheme): void {
    void home.patchConfig(schemePatch(direction, next));
  }
  function setLinkProvider(next: Provider): void {
    void home.patchConfig(providerPatch(next));
  }
  function setLinkMode(next: string): void {
    void home.patchConfig(modePatch(link.provider, next));
  }
  /** 首次告知确认：记账到该服务商；若本次是「切云端」，同时写本方向方案。 */
  function confirmLinkConsent(direction: Direction, provider: Provider, scheme: Scheme | null): void {
    void home.patchConfig(consentPatch(direction, provider, scheme));
  }
  function configureLink(): void {
    // 云端组只在设置单页（`#/settings`）；锚点让落地页滚到该组并高亮（票 22）。
    navigate('settings?section=link-cloud');
  }
  function toggleMinutes(on: boolean): void {
    void home.patchConfig({ llm: { tasks: { minutes: { enabled: on } } } });
  }
  function setInput(name: string): void {
    const uid = devices?.inputs.find((d) => d.name === name)?.uid ?? '';
    void home.patchConfig({ devices: { mic: name === '' ? null : name, mic_uid: uid } });
  }
  function setOutput(name: string): void {
    const uid = devices?.outputs.find((d) => d.name === name)?.uid ?? '';
    void home.patchConfig({ devices: { tts_out: name === '' ? null : name, tts_out_uid: uid } });
  }
  function setLang(which: 'mine' | 'peer', value: string): void {
    if (which === 'peer') {
      void home.patchConfig(peerLangPatch(value, peerBase));
      return;
    }
    void home.patchConfig({ lang: { mine: value } });
  }
  function swapLang(): void {
    void home.patchConfig(swapLangPatch(mine, peerBase));
  }
  function recheck(): void {
    void controller.run('cmd.listen.recheck');
  }
</script>

<div class="flex flex-col gap-4" data-testid="home-page">
  {#if !onboardingGuided}
    <!-- 引导未走完：页顶「继续设置」回到对应引导步骤（主窗口 §1.2 / §2.10）。不占结论行。 -->
    <div class="onboarding" data-testid="home-onboarding">
      <span>{t('home.onboarding.not_done')} ·</span>
      <button
        type="button"
        class="onboarding-action"
        data-testid="home-onboarding-continue"
        onclick={() => void controller.openWizard()}
      >
        {t('home.onboarding.continue')}
      </button>
    </div>
  {/if}
  {#if notifyDenied}
    <!-- 通知真的被拒过（N-1173）：只在真被拒时出现，一个动作直达系统通知设置。 -->
    <div class="onboarding" data-testid="home-notify-denied">
      <span>{t('home.notify.denied')} ·</span>
      <button type="button" class="onboarding-action" data-testid="home-notify-open" onclick={openNotifySettings}>
        {t('home.notify.open')}
      </button>
    </div>
  {/if}
  {#if home.recovery}
    <!-- 崩溃恢复行（WD-5）：控制区之上、页面标题之下；与「上次会议」聚合互斥（UX-12）。 -->
    <div class="recovery" data-testid="home-recovery">
      {#if home.recovery.session_id !== null && home.recovery.session_id !== undefined}
        <button type="button" class="recovery-row" data-testid="home-recovery-open" onclick={openRecovery}>
          <span data-testid="home-recovery-text">{tf('home.recovery.text', { n: String(home.recovery.count) })}</span>
          <span class="recovery-go">{t('home.recovery.open')}</span>
        </button>
      {:else}
        <!-- N-1104：该场已被丢弃/删除 → 只陈述事实，不给「查看这一场」动作（避免跳到无关旧场）。 -->
        <div class="recovery-row recovery-fact" data-testid="home-recovery-text">
          {tf('home.recovery.text', { n: String(home.recovery.count) })}
        </div>
      {/if}
      {#if !home.recovery.run_restored && !runOn}
        <!-- GC-2：崩溃前没在记录 → 运行保持关闭，并说明原因。 -->
        <p class="recovery-note" data-testid="home-recovery-run-off">{t('home.recovery.run_off')}</p>
      {/if}
    </div>
  {/if}
  {#if selftest && selfTestActions}
    <DeviceChecks {selftest} actions={selfTestActions} {home} {navigate} />
  {/if}
  {#if !configReady}
    <!-- 票 13：读不到配置 = unknown，不显示默认语言 / 方案 / 开关；恢复后显示真值。 -->
    <div class="config-unknown" role="status" data-testid="home-config-unknown">
      <span>{t('config.read_unknown')}</span>
      {#if home.configState === 'failed'}
        <button type="button" class="link" data-testid="home-config-retry" onclick={() => void home.refreshConfig()}>
          {t('common.retry')}
        </button>
      {/if}
    </div>
  {:else}
  <!-- 2026-12-11 首页整屏：六组默认折叠，只展开检查项；折叠是正常模式行为，不再用 `open={!selftest}`。 -->
  <details class="home-groups-details" data-testid="home-groups-details" bind:open={groupsOpen}>
    <summary class="home-groups-summary">{t('settings.v3.group.more')}</summary>
    <!-- 详情（默认折叠）：应用麦克风事实、本场延迟与六组配置。首屏只留状态条 + 引导 + 检查项，
         收起后 880×600 内容高内不出现整页滚动；展开才读这些次要信息。 -->
    <div class="home-more" data-testid="home-more">
      <MicRoutingFacts facts={home.micRoutes} />
      <LatencyCard />
      <div class="home-groups" data-testid="home-groups">
    <!-- 1 运行 -->
    <section class="group" data-testid="group-run" data-group="run" aria-labelledby="group-run-title">
      <div class="row">
        <h2 id="group-run-title" class="title">{t('home.group.run')}</h2>
        <div class="control">
          <span class="label" data-testid="run-label">{runOn ? t('home.run.on') : t('home.group.run')}</span>
          <Switch
            checked={runOn}
            controlled
            label={tf('home.switch_aria', { name: t('home.group.run') })}
            data-testid="run-switch"
            onchange={toggleRun}
          />
        </div>
      </div>
      <p class="note" data-testid="run-scope">{scope}</p>
      {#if showSubtitleNudge}
        <!-- N-1165：运行开 + 待命 + 从没用过字幕时的一次性带路；只打开字幕，不启动采集/翻译。 -->
        <p class="note nudge" data-testid="run-subtitle-nudge">
          <span>{t('home.run.subtitle_nudge.text')}</span>
          <button type="button" class="link" data-testid="run-subtitle-nudge-action" onclick={openSubtitleFromNudge}>
            {t('home.run.subtitle_nudge.action')}
          </button>
          <button type="button" class="link quiet" data-testid="run-subtitle-nudge-dismiss" onclick={dismissSubtitleNudge}>
            {t('home.run.subtitle_nudge.dismiss')}
          </button>
        </p>
      {/if}
      {#if runOffAsk}
        <RunOffNotice onConfirm={confirmRunOff} onCancel={() => (runOffAsk = false)} />
      {/if}
    </section>

    <!-- 2 设备（运行关着也允许改；改完在组尾写「开运行后生效」） -->
    <section class="group" data-testid="group-device" data-group="device" aria-labelledby="group-device-title">
      <div class="row">
        <h2 id="group-device-title" class="title">{t('home.group.device')}</h2>
      </div>
      <div class="row" data-device-input-row>
        <span class="label">{t('home.device.input')}</span>
        <SelectField
          class="min-w-0 max-w-96"
          aria-label={t('home.device.input')}
          data-testid="device-input-select"
          value={cfgStr(config, 'devices.mic') ?? ''}
          onchange={(e) => setInput((e.currentTarget as HTMLSelectElement).value)}
        >
          <option value="">{inputFollowLabel}</option>
          {#each inputOptions as d (d.uid || d.name)}
            <option value={d.name}>{d.name}</option>
          {/each}
        </SelectField>
      </div>
      <!-- 自动切换系统默认输入（票 16）：只在听源=系统声音时生效；room/both 下置灰并写明不切换。 -->
      <div class="row">
        <span class="label">{t('home.device.auto_default_input')}</span>
        <Switch
          checked={autoDefaultInputOn}
          controlled
          disabled={roomBlocked}
          label={tf('home.switch_aria', { name: t('home.device.auto_default_input') })}
          data-testid="auto-default-input-switch"
          onchange={(on) => void home.patchConfig({ devices: { auto_default_input: on } })}
        />
      </div>
      <p class="note" data-testid="auto-default-input-note">
        {roomBlocked ? t('home.device.auto_default_input_room') : t('home.device.auto_default_input_desc')}
      </p>
      <div class="row">
        <span class="label">{t('home.device.output')}</span>
        <SelectField
          class="min-w-0 max-w-96"
          aria-label={t('home.device.output')}
          data-testid="device-output-select"
          value={cfgStr(config, 'devices.tts_out') ?? ''}
          onchange={(e) => setOutput((e.currentTarget as HTMLSelectElement).value)}
        >
          <option value="">{outputFollowLabel}</option>
          {#each outputOptions as d (d.uid || d.name)}
            <option value={d.name}>{d.name}</option>
          {/each}
        </SelectField>
      </div>
      <div class="row voice-row">
        <VoiceSlots
          variant="home"
          {config}
          onConfig={(patch) => void home.patchConfig(patch)}
          onPreview={(args) => commands.voicePreview(args.lang, args.engine, args.voice, null)}
          onOpenModels={(anchor) => navigate(`settings/sub/models?focus=${anchor}`)}
        />
      </div>
      {#if !runOn}
        <p class="note" data-testid="device-after-run">{t('home.device.effective_after_run')}</p>
      {/if}
    </section>

    <!-- 3 听 -->
    <section class="group" data-testid="group-listen" data-group="listen" aria-labelledby="group-listen-title">
      <div class="row">
        <h2 id="group-listen-title" class="title">{t('home.group.listen')}</h2>
      </div>
      <!-- 听源：首页与面板同一控件、同一份 `link.listen.*`（红线 12）。 -->
      <ListenSource
        view={listen}
        inputs={devices?.inputs ?? []}
        disabled={!runOn}
        {roomLegFailed}
        onSetSource={setListenSource}
        onSetRoomMic={setRoomMic}
      />
      <div class="row">
        <span class="label">{t('home.listen.subtitle')}</span>
        <Switch
          checked={subtitleOn}
          controlled
          disabled={!runOn}
          label={tf('home.switch_aria', { name: t('home.listen.subtitle') })}
          data-testid="subtitle-switch"
          onchange={toggleSubtitle}
        />
      </div>
      <div class="row">
        <span class="label">{t('home.listen.voice')}</span>
        <Switch
          checked={voiceOn}
          controlled
          disabled={!runOn}
          label={tf('home.switch_aria', { name: t('home.listen.voice') })}
          data-testid="listen-switch"
          onchange={toggleVoice}
        />
      </div>
      <SchemePicker
        direction="listen"
        scheme={link.listenScheme}
        provider={link.provider}
        mode={link.provider === 'doubao' ? link.doubaoMode : link.geminiMode}
        consented={consent}
        anyCloudActive={link.listenScheme === 'cloud' || link.speakScheme === 'cloud'}
        status={home.cloudStatus}
        config={config}
        onScheme={(next) => setLinkScheme('listen', next)}
        onProvider={setLinkProvider}
        onMode={setLinkMode}
        onConfirm={(provider, scheme) => confirmLinkConsent('listen', provider, scheme)}
        onConfigure={configureLink}
        onRetryStatus={() => void home.refreshCloudStatus()}
        {sessionRunning}
        reserveLockLine={holdTry}
      />
      {#if showNoKey}
        <p class="note" data-testid="listen-no-key">
          <span>{noKeyText}</span>
          <button type="button" class="link" data-testid="listen-go-settings" onclick={() => navigate('settings/translate')}>
            {t('home.listen.go_settings')}
          </button>
        </p>
      {/if}
      {#if paused}
        <!-- 较早的写法是 if / else-if：同时有「设备不可用」与「会话已暂停」时只显示第一条，
             用户看不到「继续」出口。三个原因各自独立，全部写出。 -->
        <div class="note" data-testid="listen-pause">
          {#if deviceUnavailable}
            <p class="m-0">
              <span>{t('home.listen.device_unavailable')}</span>
              <button type="button" class="link" data-testid="listen-recheck" disabled={!runOn} onclick={recheck}>
                {t('home.listen.recheck')}
              </button>
            </p>
          {/if}
          {#if volumeZero}
            <p class="m-0"><span>{t('home.listen.volume_zero')}</span></p>
          {/if}
          {#if unreadPaused}
            <p class="m-0">
              <span>{t('home.listen.paused')}</span>
              <button type="button" class="link" data-testid="listen-continue" disabled={!runOn} onclick={() => void home.resumeListen()}>
                {t('home.listen.continue')}
              </button>
            </p>
          {/if}
        </div>
      {/if}
    </section>

    <!-- 4 说 -->
    <section class="group" data-testid="group-speak" data-group="speak" aria-labelledby="group-speak-title">
      <div class="row">
        <h2 id="group-speak-title" class="title">{t('home.group.speak')}</h2>
      </div>
      <div class="speak-controls" inert={roomBlocked}>
        <div class="row" data-testid="speak-mode-row" aria-disabled={!runOn || roomBlocked}>
          <span class="label">{t('home.speak.mode')}</span>
          <Segmented
            label={t('home.speak.mode')}
            value={home.speakMode}
            options={[...speakModeOptions]}
            data-testid="home-speak-mode"
            onchange={(v) => setSpeakMode(v)}
          />
        </div>
        <SchemePicker
          direction="speak"
          scheme={link.speakScheme}
          provider={link.provider}
          mode={link.provider === 'doubao' ? link.doubaoMode : link.geminiMode}
          consented={consent}
          anyCloudActive={link.listenScheme === 'cloud' || link.speakScheme === 'cloud'}
          status={home.cloudStatus}
          config={config}
          onScheme={(next) => setLinkScheme('speak', next)}
          onProvider={setLinkProvider}
          onMode={setLinkMode}
          onConfirm={(provider, scheme) => confirmLinkConsent('speak', provider, scheme)}
          onConfigure={configureLink}
          onRetryStatus={() => void home.refreshCloudStatus()}
          {sessionRunning}
          reserveLockLine={holdTry}
        />
        {#if speakBlocked && !roomBlocked && !vmicCheckIssue}
          <VmicMissingNotice testid="home-speak-vmic-blocked" onInstall={installVirtualMic} />
        {/if}
        {#if home.speakMode === 'hold'}
          <p class="note" data-testid="home-speak-hold-key">{tf('home.speak.hold_key', { key: holdKey || '⌃⌥Return' })}</p>
        {:else if alwaysOn}
          <p class="note" data-testid="hold-reason">{t('home.speak.auto_reason')}</p>
        {/if}
      </div>
      {#if holdTry}
        <!-- 票 26：首次试说卡（仅按住说话）。鼠标按住模拟发言热键，走同一 speak_press / speak_release；不是被 R1 删除的「说一句」自测。 -->
        <div class="try-card" data-testid="home-try-slot">
          <HomeTryCard {holdKey} />
        </div>
      {/if}
      {#if roomBlocked}
        <!-- 同室收音（ADR-0023）：整组不可用 + 只读事实 + 出路；判定与拒绝在状态机。 -->
        <p class="note" data-testid="home-speak-room-blocked">
          <span>{t('listen.source.speak_blocked')}</span>
          <span class="room-outlet">{t('listen.source.speak_blocked_outlet')}</span>
        </p>
      {/if}
    </section>

    <!-- 5 记 -->
    <section class="group" data-testid="group-record" data-group="record" aria-labelledby="group-record-title">
      <div class="row">
        <h2 id="group-record-title" class="title">{t('home.group.record')}</h2>
      </div>
      <div class="row">
        <span class="label">{t('home.path.record')}</span>
        <Switch
          checked={home.rec}
          controlled
          disabled={!runOn}
          label={tf('home.switch_aria', { name: t('home.path.record') })}
          data-testid="record-switch"
          onchange={(on) => void home.setRecord(on)}
        />
      </div>
      <div class="row">
        <span class="label">{t('home.path.minutes')}</span>
        <Switch
          checked={minutesOn}
          controlled
          disabled={!runOn}
          label={tf('home.switch_aria', { name: t('home.path.minutes') })}
          data-testid="minutes-switch"
          onchange={toggleMinutes}
        />
      </div>
      {#if home.rec}
        <p class="note" data-testid="record-line">{tf('home.record.on', { n: String(recordMinutes) })}</p>
      {:else if home.recordStopped}
        <p class="note" data-testid="record-stopped">{home.recordStopped.text}</p>
        {#if minutesOn}
          <!-- N-1102：记录停了而总结配置仍开时，明确写清不会运行，避免同组两个开关语义打架。 -->
          <p class="note" data-testid="minutes-stopped">{t('home.record.minutes_stopped')}</p>
        {/if}
      {/if}
    </section>

    <!-- 6 语言 -->
    <section class="group" data-testid="group-language" data-group="language" aria-labelledby="group-language-title">
      <div class="row">
        <h2 id="group-language-title" class="title">{t('home.group.language')}</h2>
      </div>
      <div class="row lang-row">
        <span class="pair">
          <span class="label">{t('home.language.mine')}</span>
          <SelectField
            class="max-w-64"
            aria-label={t('home.language.mine')}
            data-testid="lang-mine"
            disabled={!runOn}
            value={mine}
            onchange={(e) => setLang('mine', (e.currentTarget as HTMLSelectElement).value)}
          >
            {#each mineOptions as l (l.code)}
              <option value={l.code}>{l.name}</option>
            {/each}
          </SelectField>
        </span>
        <span class="pair">
          <span class="label">{t('home.language.peer')}</span>
          <SelectField
            class="max-w-64"
            aria-label={t('home.language.peer')}
            data-testid="lang-peer"
            disabled={!runOn}
            value={peerValue}
            onchange={(e) => setLang('peer', (e.currentTarget as HTMLSelectElement).value)}
          >
            {#each peerOptions as l (l.code)}
              <option value={l.code}>{l.name}</option>
            {/each}
          </SelectField>
        </span>
        <button type="button" class="link swap" data-testid="lang-swap" disabled={!runOn} onclick={swapLang}>
          {t('home.language.swap')}
        </button>
      </div>
    </section>
      </div>
    </div>
  </details>
  {/if}
</div>

<style>
  .home-groups-summary {
    cursor: pointer;
    font-size: var(--fs-small);
    color: var(--ink-2);
    /* 首页整屏：折叠摘要收到 2px 纵向留白，收起时只占一行。 */
    padding: 2px 0;
    user-select: none;
  }
  .home-groups-details[open] .home-groups-summary {
    margin-bottom: 8px;
  }
  /* 详情内容：麦克风事实、本场延迟与六组共用一列间距，展开后仍按卡片节奏排。 */
  .home-more {
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  /* 票 13：配置读不到时的唯一内容——一行事实 + 重试，不铺默认值。 */
  .config-unknown {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px 12px;
    padding: 8px 12px;
    border: 1px solid var(--line);
    border-radius: var(--radius);
    background: var(--surface);
    color: var(--ink-2);
    font-size: var(--fs-small, 12px);
  }
  /* 引导未走完 · 页顶继续设置（§2.10）：一行事实 + 一个动作，不抢结论行。 */
  .onboarding {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px 12px;
    padding: 8px 12px;
    border: 1px solid var(--line);
    border-radius: var(--radius);
    background: var(--surface);
    color: var(--ink);
    font-size: var(--fs-small);
  }
  .onboarding-action {
    padding: 0;
    border: 0;
    background: none;
    color: var(--accent);
    font: inherit;
    font-size: var(--fs-small);
    cursor: pointer;
  }
  .onboarding-action:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 2px;
  }
  .home-groups {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: 12px;
  }
  @media (min-width: 760px) {
    .home-groups {
      grid-template-columns: repeat(2, minmax(0, 1fr));
      gap: 16px;
      align-items: start;
    }
    .home-groups .row {
      grid-template-columns: minmax(0, 1fr) auto;
    }
  }
  .group {
    border: 1px solid var(--line);
    border-radius: var(--radius-lg);
    background: var(--surface);
    padding: 10px 16px;
  }
  /* 紧凑两列（票 09）：标签列有上限，控件紧接标签列，不再推到内容列最右；
     最小窗口（内容约 536px）下仍是两列，控件可收缩、不横向滚动。 */
  .row {
    display: grid;
    grid-template-columns: minmax(0, 220px) minmax(0, 1fr);
    align-items: center;
    gap: 8px 12px;
    min-height: 34px;
  }
  .row > :global(*) {
    min-width: 0;
  }
  /* 定位锚点（`home?focus=input_device`，`source.ts` 运行时写 data-flash ≈2 秒）：全局属性选择器避开 Svelte 静态「未使用」误报。 */
  .row:global([data-flash='1']) {
    outline: 2px solid var(--focus-ring);
    outline-offset: 4px;
    border-radius: var(--radius-sm);
  }
  /* 语言对是一行里两组「标签 + 下拉」加一个交换动作，保持横排自身换行，不套两列网格。 */
  .lang-row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: flex-start;
    gap: 8px 28px;
  }
  .voice-row {
    display: block;
  }
  .pair {
    display: inline-flex;
    align-items: center;
    gap: 8px;
    min-height: 34px;
  }
  .swap {
    margin-left: auto;
  }
  .title {
    margin: 0;
    font-size: var(--fs-title-sm, 15px);
    font-weight: 600;
    color: var(--ink);
  }
  .label {
    font-size: var(--fs-body, 13px);
    color: var(--ink-2);
  }
  .control {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .note {
    margin: 6px 0 0;
    font-size: var(--fs-small, 12px);
    color: var(--ink-2);
  }
  /* 同室收音：说组逐项禁用（三态选项各自 disabled）；不再整组压暗，
     选中项保留完整填充与文字色。只读事实与出路留在组内、不参与置灰。 */
  .room-outlet {
    margin-left: 8px;
    /* DESIGN.md:151：正文/说明文字用 ink-2，ink-3 只留给图标与非文字装饰。 */
    color: var(--ink-2);
  }
  /* 票 26：试说卡与上方三态行留出组内节奏，不与控件贴住。 */
  .try-card {
    margin-top: 12px;
  }
  .link:disabled {
    opacity: 0.55;
  }
  .link {
    border: 0;
    background: transparent;
    color: var(--accent);
    font-size: var(--fs-small, 12px);
    cursor: pointer;
    padding: 4px 6px;
    border-radius: var(--radius);
  }
  .recovery {
    padding: 8px 10px;
    border: 1px solid var(--line);
    border-radius: var(--radius);
    background: var(--surface-2);
  }
  .recovery-row {
    display: flex;
    align-items: baseline;
    justify-content: space-between;
    gap: 8px;
    width: 100%;
    padding: 0;
    border: 0;
    background: transparent;
    color: var(--ink);
    font-size: var(--fs-body, 13px);
    text-align: left;
    cursor: pointer;
  }
  .recovery-row:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 2px;
  }
  .recovery-row.recovery-fact {
    cursor: default;
  }
  .recovery-go {
    color: var(--accent);
    font-size: var(--fs-small, 12px);
    white-space: nowrap;
  }
  .recovery-note {
    margin: 4px 0 0;
    color: var(--ink-2);
    font-size: var(--fs-small, 12px);
  }
</style>
