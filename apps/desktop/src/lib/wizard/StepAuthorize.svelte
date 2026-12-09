<script lang="ts">
  // 引导第 2 步「权限」（票 36）：两行——系统声音 / 麦克风；
  // 输入监控不需要（全局热键走 Carbon RegisterEventHotKey，spec/packaging.md），不在此展示；
  // 「去授权」先触发一次系统授权请求，被拒/已拒才退化为打开系统设置（WA-4）；
  // 系统声音刚授权 → 告知要重启同传箱并给动作（WA-5）；
  // 同传箱麦克风按 IA-4 只分「已安装 / 未安装」两态，安装走系统安装器（WA-6）。
  // 选麦指引允许真实设备名 BlackHole 2ch（附注即同传箱麦克风）；不出现虚拟声卡 / 驱动 / pkg 等技术名词；
  // 不自绘授权窗；任何位置不写「已接通」。
  // 一次性确认卡（`devices.virtual_mic_ack`）只在首次发言或进入设置时出现（spec/ipc/04a 第 14 条）；
  // 引导步用户还没开过会，这里只给就地指引，不提前确认（否则 ack 写死后真正的首次发言提醒不再出现）。
  import './wizard.css';
  import { t, tf, type MessageKey } from '$lib/i18n';
  import { formatBytes } from '$lib/settings/models/logic';
  import Alert from '$lib/components/Alert.svelte';
  import Button from '$lib/components/Button.svelte';
  import Card from '$lib/components/Card.svelte';
  import HelpTip from '$lib/components/HelpTip.svelte';
  import type { PermEntry, PermKind, PermState, VmicStatusView } from './types';
  import { permIsOk, type ModelBlockKind } from './flow';
  import VmicStatusBlock from '$lib/vmic/VmicStatusBlock.svelte';

  let {
    perms,
    permsLoading,
    sysAudioRestart,
    vmicStatus,
    vmicInstallerOpened,
    modelBlock,
    modelFailures,
    modelPausedBytes,
    plan,
    onAuthorize,
    onRetry,
    onRestartApp,
    onVmicInstall,
    onVmicSetTarget,
    onVmicRecheck,
    onOpenSoundSettings,
    onModelDownload,
    onModelRetry,
    onModelMirror,
    onModelRecheck,
    onModelLater,
    onChoosePlan,
    onUseFound,
  }: {
    perms: PermEntry[];
    /** 首次权限读取还没返回：两行都按「读取中」显示，不给动作。 */
    permsLoading: boolean;
    /** 系统声音刚在本步授权：需要重启同传箱才生效（WA-5）。 */
    sysAudioRestart: boolean;
    /** 同传箱麦克风四态快照；null = 还在检测/读不到，不占位。 */
    vmicStatus: VmicStatusView | null;
    /** 已点过「去安装」：提示装完重启并给动作。 */
    vmicInstallerOpened: boolean;
    /** 模型块分支（按包型分流，工单 07）：隐藏 / 组合选择 / 下载中 / 失败 / 找到已下载 / 稍后 / 坏包。 */
    modelBlock: ModelBlockKind;
    /** 失败模型逐条原因（名称 + 白话原因）。 */
    modelFailures: { id: string; name: string; reason: string }[];
    /** 暂停任务已下载字节（恢复「已暂停 / 继续」）。 */
    modelPausedBytes: number;
    /** 当前落盘组合（「找到已下载的模型」确认时写 minimal）。 */
    plan: 'recommended' | 'minimal' | 'custom';
    onAuthorize: (k: PermKind) => void;
    onRetry: () => void;
    onRestartApp: () => void;
    onVmicInstall: () => void;
    onVmicSetTarget: (uid: string, name: string) => void;
    onVmicRecheck: () => void;
    onOpenSoundSettings: () => void;
    /** 模型未就绪三动作（WA-10）：下载 / 重试 / 换镜像。 */
    onModelDownload: () => void;
    onModelRetry: () => void;
    onModelMirror: () => void;
    /** 清单读不出来时的「重新检测」：重读清单（不下载）。 */
    onModelRecheck: () => void;
    /** 最小包「稍后」：不挡下一步，主界面阻断横幅常驻。 */
    onModelLater: () => void;
    /** 最小包选组合并下载（只在用户显式点击时发生）。 */
    onChoosePlan: (plan: 'recommended' | 'minimal') => void;
    /** 用户目录已有模型：确认后只写计划，不重新下载。 */
    onUseFound: () => void;
  } = $props();

  // 系统声音在前：没有它就没有字幕，是旁听的命脉。
  const ROWS: {
    kind: PermKind;
    title: MessageKey;
    desc: MessageKey;
    why: MessageKey;
    consequence: MessageKey;
  }[] = [
    {
      kind: 'system_audio',
      title: 'wizard.perms.system_audio',
      desc: 'wizard.perm.sys_desc',
      why: 'wizard.perm.why_sys',
      consequence: 'wizard.perm.sys_consequence',
    },
    {
      kind: 'microphone',
      title: 'wizard.perms.microphone',
      desc: 'wizard.perm.mic_desc',
      why: 'wizard.perm.why_mic',
      consequence: 'wizard.perm.mic_consequence',
    },
  ];

  const stateOf = (k: PermKind): PermState => perms.find((p) => p.kind === k)?.state ?? 'not_determined';
  const isDenied = (s: PermState) => s === 'denied' || s === 'needs_system_settings';
  // 票 132：含发言（麦克风为必需项）时系统声音的后果句多一句「但说话照常」；只听态只说「字幕将不可用」。
  // 快照还没回来时按含发言处理（与 PERM-9「读不到按含发言」一致）。
  const speakRequired = $derived(perms.length === 0 || perms.some((p) => p.kind === 'microphone' && p.required));
  const consequenceOf = (row: (typeof ROWS)[number]): MessageKey =>
    row.kind === 'system_audio' && !speakRequired ? 'wizard.perm.sys_consequence_subtitle_only' : row.consequence;
  // 票 132 PERM-8：行只按权限快照自带的 `required` 取舍（Rust `required_perms` 是唯一来源）；
  // 快照还没回来时两行都先占位为「读取中」，不凭用途猜。
  const rows = $derived(perms.length === 0 ? ROWS : ROWS.filter((r) => perms.some((p) => p.kind === r.kind && p.required)));
</script>

<section class="flex flex-col gap-2" data-testid="wizard-step-2">
  <Card padded={false} data-testid="wizard-perms">
    {#each rows as row (row.kind)}
      {@const st = stateOf(row.kind)}
      {@const ok = permIsOk(st)}
      {@const known = perms.some((p) => p.kind === row.kind)}
      {@const unknown = permsLoading || !known}
      {@const restarting = row.kind === 'system_audio' && sysAudioRestart}
      <div class="row-wrap" data-testid="wizard-perm-{row.kind}" data-state={st}>
        <div class="srow">
          <div class="flex min-w-0 flex-1 flex-col">
            <span class="flex items-center gap-1">
              <b class="text-title-sm">{t(row.title)}</b>
              <HelpTip text={t(row.why)} testid="wizard-perm-why-{row.kind}" />
            </span>
            <span class="text-small text-[var(--ink-2)]">{t(row.desc)}</span>
            {#if !ok && !unknown}
              <span class="text-small text-[var(--ink-2)]" data-testid="wizard-perm-consequence-{row.kind}">{t(consequenceOf(row))}</span>
            {/if}
          </div>
          {#if unknown}
            <span class="state loading" data-testid="wizard-perm-status-{row.kind}">
              <span class="state-dot" aria-hidden="true"></span>{t('wizard.perm.status.loading')}
            </span>
          {:else if ok && restarting}
            <span class="state warn" data-testid="wizard-perm-status-{row.kind}">
              <span class="state-dot" aria-hidden="true"></span>{t('wizard.perm.status.restart')}
            </span>
          {:else if ok}
            <span class="state ok" data-testid="wizard-perm-status-{row.kind}">
              <span class="state-dot" aria-hidden="true"></span>{t('wizard.perm.status.ok')}
            </span>
          {:else}
            <div class="flex shrink-0 items-center gap-2">
              <span class="state warn" data-testid="wizard-perm-status-{row.kind}">
                <span class="state-dot" aria-hidden="true"></span>{t('wizard.perm.status.needs')}
              </span>
              <Button size="sm" variant="ghost" class="wizard-quiet" onclick={onRetry} data-testid="wizard-perm-retry-{row.kind}">{t('wizard.perm.retry')}</Button>
              <Button size="sm" variant="secondary" onclick={() => onAuthorize(row.kind)} data-testid="wizard-perm-allow-{row.kind}">{t('wizard.perm.allow')}</Button>
            </div>
          {/if}
        </div>
        {#if isDenied(st)}
          <div class="px-3.5 pb-3">
            <Alert tone="bad" data-testid="wizard-perm-denied-{row.kind}">
              <span class="block text-small text-[var(--ink-2)]">{tf('wizard.perm.denied_hint_row', { perm: t(row.title) })}</span>
            </Alert>
          </div>
        {/if}
        {#if row.kind === 'system_audio' && sysAudioRestart}
          <div class="px-3.5 pb-3">
            <Alert tone="warn" data-testid="wizard-perm-restart">
              <span class="block text-small text-[var(--ink-2)]">{t('perm.restart_hint')}</span>
              <Button size="sm" class="mt-2" onclick={onRestartApp} data-testid="wizard-perm-restart-app">{t('perm.restart_action')}</Button>
            </Alert>
          </div>
        {/if}
        {#if row.kind === 'system_audio'}
          <div class="px-3.5 pb-3">
            <span class="block text-small text-[var(--ink-2)]" data-testid="wizard-perm-sys-note">{t('wizard.perm.sys_name_hint')}</span>
          </div>
        {/if}
      </div>
    {/each}
  </Card>

  {#if vmicStatus}
    <Card padded={false} data-testid="wizard-vmic" data-state={vmicStatus.state}>
      <div class="flex flex-col gap-2 px-3.5 py-3">
        <VmicStatusBlock
          status={vmicStatus}
          compact
          busy={false}
          onRecheck={onVmicRecheck}
          onInstall={onVmicInstall}
          onSetTarget={onVmicSetTarget}
          onOpenSound={onOpenSoundSettings}
          onRestartApp={onRestartApp}
        />
        {#if vmicInstallerOpened && vmicStatus.state !== 'ready'}
          <span class="text-small text-[var(--ink-2)]" data-testid="wizard-vmic-after-install">{t('wizard.vmic2.after_install')}</span>
        {/if}
      </div>
    </Card>
  {/if}

  <!-- 模型块按包型分流（工单 07）：推荐包不出现组合选择/下载入口；最小包未就绪才出现；
       「稍后」不挡下一步，阻断横幅留在主界面，核心就绪后消失。 -->
  {#if modelBlock !== 'hidden'}
    <Card padded={false} data-testid="wizard-optional">
      <div class="srow {modelBlock === 'failed' ? 'tone-bad' : ''}" data-testid="wizard-model" data-state={modelBlock}>
        <div class="flex min-w-0 flex-1 flex-col gap-1">
          <b class="text-title-sm">{t('wizard.model.title')}</b>
          <!-- 只播报会变化的状态文案；固定标题不进 live region，避免每次变更重复朗读。 -->
          <div class="flex flex-col gap-1" role="status">
          {#if modelBlock === 'unreadable'}
            <span class="text-small text-[var(--bad)]">{t('wizard.model.unreadable')}</span>
            <span class="text-small text-[var(--ink-2)]">{t('wizard.model.unreadable_desc')}</span>
          {:else if modelBlock === 'incomplete'}
            <span class="text-small text-[var(--bad)]" data-testid="wizard-model-incomplete">{t('wizard.model.incomplete')}</span>
            <span class="text-small text-[var(--ink-2)]">{t('wizard.model.incomplete_desc')}</span>
          {:else if modelBlock === 'failed'}
            <span class="text-small text-[var(--bad)]">{t('wizard.model.failed')}</span>
            <ul class="m-0 list-none p-0" data-testid="wizard-model-failures">
              {#each modelFailures as f (f.id)}
                <li class="text-small text-[var(--ink-2)]" data-testid="wizard-model-failure-{f.id}">{f.name}：{f.reason}</li>
              {/each}
            </ul>
            <span class="text-small text-[var(--ink-2)]" data-testid="wizard-model-failed-desc">{t('wizard.model.failed_desc')}</span>
          {:else if modelBlock === 'downloading'}
            <span class="text-small text-[var(--ink-2)]" data-testid="wizard-model-downloading">{t('wizard.model.downloading')}</span>
            <span class="text-small text-[var(--ink-2)]">{t('wizard.model.downloading_desc')}</span>
          {:else if modelBlock === 'paused'}
            <span class="text-small" data-testid="wizard-model-paused">{tf('settings.models.status.paused', { size: formatBytes(modelPausedBytes) })}</span>
          {:else if modelBlock === 'found'}
            <span class="text-small" data-testid="wizard-model-found">{t('wizard.model.found')}</span>
            <span class="text-small text-[var(--ink-2)]">{t('wizard.model.found_desc')}</span>
          {:else if modelBlock === 'later'}
            <span class="text-small text-[var(--ink-2)]" data-testid="wizard-model-later">{t('wizard.model.later')}</span>
            <span class="text-small text-[var(--ink-2)]">{t('wizard.model.later_desc')}</span>
          {:else}
            <span class="text-small text-[var(--ink-2)]" data-testid="wizard-model-choose">{t('wizard.model.choose')}</span>
          {/if}
          </div>
        </div>
        {#if modelBlock === 'failed'}
          <div class="flex gap-2">
            <Button size="sm" variant="ghost" class="wizard-quiet" onclick={onModelDownload} data-testid="wizard-model-download">{t('wizard.done.action.download')}</Button>
            <Button size="sm" variant="ghost" class="wizard-quiet" onclick={onModelRetry} data-testid="wizard-model-retry">{t('wizard.done.action.retry')}</Button>
            <Button size="sm" variant="ghost" class="wizard-quiet" onclick={onModelMirror} data-testid="wizard-model-mirror">{t('wizard.done.action.mirror')}</Button>
          </div>
        {:else if modelBlock === 'unreadable' || modelBlock === 'incomplete'}
          <Button size="sm" variant="ghost" class="wizard-quiet" onclick={onModelRecheck} data-testid="wizard-model-recheck">{t('wizard.done.action.recheck')}</Button>
        {:else if modelBlock === 'paused'}
          <Button size="sm" variant="ghost" class="wizard-quiet" onclick={onModelDownload} data-testid="wizard-model-resume">{t('settings.models.action.resume')}</Button>
        {:else if modelBlock === 'found'}
          <Button size="sm" variant="ghost" class="wizard-quiet" onclick={onUseFound} data-testid="wizard-model-use-found">{t('wizard.model.use_found')}</Button>
        {:else if modelBlock === 'choose'}
          <div class="flex flex-wrap gap-2">
            <Button size="sm" variant="ghost" class="wizard-quiet" onclick={() => onChoosePlan('minimal')} data-testid="wizard-model-plan-minimal">{t('wizard.model.plan_minimal')}</Button>
            <Button size="sm" variant="ghost" class="wizard-quiet" onclick={() => onChoosePlan('recommended')} data-testid="wizard-model-plan-recommended">{t('wizard.model.plan_recommended')}</Button>
            <Button size="sm" variant="ghost" class="wizard-quiet" onclick={onModelLater} data-testid="wizard-model-later-action">{t('wizard.model.later_action')}</Button>
          </div>
        {:else if modelBlock === 'later'}
          <div class="flex gap-2">
            <Button size="sm" variant="ghost" class="wizard-quiet" onclick={() => onChoosePlan(plan === 'custom' ? 'minimal' : plan)} data-testid="wizard-model-download">{t(plan === 'custom' ? 'wizard.model.plan_custom_download' : 'wizard.done.action.download')}</Button>
          </div>
        {/if}
      </div>
    </Card>
  {/if}

  <p class="m-0 text-small text-[var(--ink-2)]" data-testid="wizard-perm-privacy">{t('wizard.perm.privacy')}</p>
</section>

<style>
  .srow {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 10px 14px;
  }
  .row-wrap + .row-wrap,
  :global(.srow + .srow) {
    border-top: 1px solid var(--line);
  }
  .tone-bad {
    background: var(--bad-soft);
  }
  .state {
    display: inline-flex;
    flex: none;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-small);
    color: var(--ink-2);
    white-space: nowrap;
  }
  .state-dot {
    /* 状态点与应用其它状态点同形（令牌 §2.3）：6px 圆角方点。 */
    width: 6px;
    height: 6px;
    border-radius: 2px;
  }
  .state.ok .state-dot {
    background: var(--state-ok);
  }
  .state.loading .state-dot {
    background: var(--ink-3);
  }
  .state.warn .state-dot {
    background: var(--state-warn);
  }
</style>
