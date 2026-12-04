<script lang="ts">
  import Pause from '@lucide/svelte/icons/pause';
  import X from '@lucide/svelte/icons/x';
  import Lock from '@lucide/svelte/icons/lock';
  import Minus from '@lucide/svelte/icons/minus';
  import Keyboard from '@lucide/svelte/icons/keyboard';
  import Settings from '@lucide/svelte/icons/settings-2';
  import IconButton from '$lib/components/IconButton.svelte';
  import Segmented from '$lib/components/Segmented.svelte';
  import Slider from '$lib/components/Slider.svelte';
  import Popover from '$lib/components/Popover.svelte';
  import HudIconButton from '$lib/components/hud/IconButton.svelte';
  import HudSegmented from '$lib/components/hud/Segmented.svelte';
  import HudSlider from '$lib/components/hud/Slider.svelte';
  import HudStatusPill from '$lib/components/hud/StatusPill.svelte';
  import HudPopover from '$lib/components/hud/Popover.svelte';
  import TextField from '$lib/components/TextField.svelte';
  import TextArea from '$lib/components/TextArea.svelte';
  import ListRow from '$lib/components/ListRow.svelte';
  import Kbd from '$lib/components/Kbd.svelte';
  import Switch from '$lib/components/Switch.svelte';
  import HudSurface from '$lib/components/HudSurface.svelte';
  import Card from '$lib/components/Card.svelte';
  import StatusPill from '$lib/components/StatusPill.svelte';
  import ErrorCard from '$lib/components/ErrorCard.svelte';
  import NoticeStack, { type NoticeItem } from '$lib/components/NoticeStack.svelte';
  import Tabs from '$lib/components/Tabs.svelte';
  import PipelineProgress, { type Stage } from '$lib/components/PipelineProgress.svelte';
  import LevelMeter from '$lib/components/LevelMeter.svelte';
  import InlineConfirm from '$lib/components/InlineConfirm.svelte';
  import { derivePill, type PillInputs } from '$lib/pill/pill';
  import SelectField from '$lib/components/SelectField.svelte';
  import HelpTip from '$lib/components/HelpTip.svelte';
  import PageSection from '$lib/components/PageSection.svelte';
  import SettingGroup from '$lib/settings/SettingGroup.svelte';
  import SettingRow from '$lib/settings/SettingRow.svelte';
  import Button from '$lib/components/Button.svelte';
  import Badge from '$lib/components/Badge.svelte';
  import Alert from '$lib/components/Alert.svelte';
  import UiKit from './UiKit.svelte';

  // 仅开发：组件各状态一页看全（任务窗皮肤跟随系统浅/深；HUD 固定深色，叠在“白色会议画面”上看最坏对比度）
  let seg = $state('both');
  let seg2 = $state('both');
  let opacity = $state(82);
  let size = $state(20);
  let open = $state(true);
  let sw = $state(true);
  // 批 1B：胶囊 12 行（各取一例）、出错卡、提示栈、标签、管线进度、电平条、行内确认
  const base: Partial<PillInputs> = { micReady: true, micPerm: 'granted', driver: 'ok', llm: 'ok', passthrough: 'on' };
  const pillCases: Partial<PillInputs>[] = [
    { ...base, stopped: true },
    { ...base, muted: true },
    { ...base, micReady: false },
    { ...base, driver: 'missing' },
    { ...base, llm: 'down', speakMode: 'auto' },
    { ...base, langPending: true, speakMode: 'auto' },
    { ...base, confirmPending: true },
    { ...base, phase: 'outputting', speakMode: 'hold' },
    { ...base, phase: 'translating', speakMode: 'hold' },
    { ...base, preparing: { done: 2, total: 5 } },
    { ...base, waking: true },
    { ...base },
    { ...base, voicedRecent: true, speakMode: 'auto' },
  ];
  let tab = $state('a');
  const tabItems = [
    { id: 'a', label: '翻译' },
    { id: 'b', label: '发言' },
    { id: 'c', label: '声音', disabled: true },
    { id: 'd', label: '高级' },
  ];
  const stages: Stage[] = [
    { id: 'in', label: '声音进入', state: 'pass' },
    { id: 'out', label: '送出通道', state: 'running' },
    { id: 'asr', label: '识别', state: 'pending' },
    { id: 'tr', label: '翻译', state: 'pending' },
    { id: 'sub', label: '字幕', state: 'pending' },
  ];
  const doneStages: Stage[] = [
    { id: 'in', label: '声音进入', state: 'pass' },
    { id: 'out', label: '送出通道', state: 'unverified', detail: '这一项没能确认' },
    { id: 'asr', label: '识别', state: 'warn', detail: '识别偏慢' },
    { id: 'tr', label: '翻译', state: 'fail', detail: '翻译没设置' },
    { id: 'sub', label: '字幕', state: 'pass' },
  ];
  const notices: NoticeItem[] = [
    { id: '1', kind: 'perf', text: '这台 Mac 有点吃力' },
    { id: '2', kind: 'error', text: '翻译服务暂时不可用', title: '翻译不可用', actions: [{ label: '重试', kind: 'primary', run: () => {} }, { label: '去设置', run: () => {} }] },
    { id: '3', kind: 'backlog', text: '字幕落后 8 秒' },
  ];
  let confirmOpen = $state(true);
  const options = [
    { value: 'both', label: '原文+译文' },
    { value: 'tr', label: '仅译文' },
    { value: 'raw', label: '仅原文' },
  ];
</script>

<main class="grid gap-6 p-6" style="max-width: 980px; margin: 0 auto">
  <h1 class="text-title">组件画廊（批 1）</h1>

  <UiKit />

  <Card title="任务窗皮肤（跟随系统浅/深）">
    <div class="flex flex-wrap items-center gap-3">
      <IconButton icon={Settings} label="设置" />
      <IconButton icon={Pause} label="暂停" pressed />
      <IconButton icon={Keyboard} label="键入发言" badge />
      <IconButton icon={Lock} label="锁定" disabled />
      <Segmented bind:value={seg} {options} label="显示内容" />
      <Switch bind:checked={sw} label="示例开关" />
      <Kbd>⌃⌥S</Kbd>
      <Popover label="示例弹层" side="bottom" align="start">
        {#snippet trigger(props)}
          <IconButton icon={Settings} label="主窗弹层" {...props} />
        {/snippet}
        <p class="m-0">主窗皮肤弹层</p>
      </Popover>
    </div>
    <div class="mt-4 grid gap-4" style="grid-template-columns: 1fr 1fr">
      <TextField label="名称" hint="一句白话说明" value="示例" />
      <TextField label="名称（错误态）" error="不能为空，请输入名称" />
      <TextArea label="备注" maxlength={50} value="多行输入" />
      <div class="grid gap-3">
        <Slider bind:value={opacity} min={70} max={100} label="透明度" format={(v) => `${v}%`} />
        <Slider bind:value={size} min={14} max={36} label="字号" format={(v) => `${v}px`} />
      </div>
    </div>
    <div class="mt-4 grid gap-4" style="grid-template-columns: 1fr 1fr" data-testid="gallery-page-kit">
      <SettingGroup title="设置分组（SettingGroup）">
        <SettingRow title="下拉（SelectField）" description="原生 select 换皮" testid="gal-select" help="这是 HelpTip 的补充说明">
          <SelectField aria-labelledby="lbl-gal-select" value="a" options={[{ value: 'a', label: '选项甲' }, { value: 'b', label: '选项乙' }]} />
        </SettingRow>
        <SettingRow title="开关" testid="gal-sw"><Switch bind:checked={sw} label="示例开关" /></SettingRow>
      </SettingGroup>
      <PageSection title="页内小节（PageSection）" description="不带卡片外壳">
        <div class="flex flex-wrap items-center gap-2">
          <Button variant="primary">主操作</Button><Button>次要</Button><Button variant="ghost">幽灵</Button><Button variant="danger">危险</Button><Button variant="speak">译音</Button><Button size="sm">小</Button><Button loading>加载</Button>
          <HelpTip text="悬停或聚焦出现" />
        </div>
        <div class="flex gap-2"><Badge>中性</Badge><Badge tone="listen">旁听</Badge><Badge tone="ok">正常</Badge><Badge tone="bad">错误</Badge></div>
        <Alert tone="warn">提示条示例</Alert>
      </PageSection>
    </div>
    <div class="mt-4">
      <ListRow title="字幕透明度" description="数值越小越透出会议画面"><Kbd>70–100%</Kbd></ListRow>
      <ListRow title="整行可点" description="点击进入子页" onclick={() => {}}><Kbd>›</Kbd></ListRow>
    </div>
  </Card>

  <Card title="批 1B：状态胶囊（12 行 + 待命虚线 + 窄宽）">
    <div class="flex flex-wrap items-center gap-3">
      {#each pillCases as c, i (i)}
        <StatusPill state={derivePill(c)} />
      {/each}
    </div>
    <div class="mt-3 flex flex-wrap items-center gap-3">
      <StatusPill state={derivePill({ ...base, voicedRecent: true, speakMode: 'auto' })} narrow />
      <StatusPill state={derivePill({ ...base })} narrow />
    </div>
  </Card>

  <Card title="批 1B：出错卡 / 标签 / 管线进度 / 电平条 / 行内确认">
    <div class="grid gap-4">
      <ErrorCard title="麦克风权限被关掉了" desc="没有它同传箱收不到你的声音。" actions={[{ label: '打开系统设置', kind: 'primary', run: () => {} }, { label: '自测一下', run: () => {} }]} onclose={() => {}} />
      <ErrorCard tone="warn" title="警告示例" desc="一句说明" />
      <Tabs bind:value={tab} tabs={tabItems} label="示例分类">
        {#snippet children(active)}<p class="m-0 p-3 text-small">当前面板：{active}</p>{/snippet}
      </Tabs>
      <PipelineProgress {stages} summary="正在测：送出通道（2/5）" />
      <PipelineProgress stages={doneStages} compact onselect={() => {}} />
      <LevelMeter level={0.42} label="送出电平" readout="底噪 −62 dBFS" />
      <LevelMeter level={null} label="无数据时整条不渲染" />
      {#if confirmOpen}
        <InlineConfirm prompt="删除这个音色？音频会从这台 Mac 上彻底删除。" confirmLabel="删除" danger onconfirm={() => void (confirmOpen = false)} oncancel={() => (confirmOpen = false)} />
      {/if}
    </div>
  </Card>

  <section class="grid gap-4" style="background: var(--hud-preview-scene); padding: 24px; border-radius: 12px" aria-label="HUD 叠在白色会议画面上">
    <p class="m-0 text-small" style="color: var(--hud-preview-note)">HUD 皮肤（固定深色，叠在纯白画面上 = 最坏情形）。左：默认 0.82；右：透明度下限 0.7。</p>
    <div class="flex flex-wrap items-start gap-6">
      {#each [0.82, 0.7] as op (op)}
        <HudSurface opacity={op} class="flex flex-col gap-3 p-3" style="min-width: 360px">
          <div class="flex items-center gap-1">
            <span class="mr-2" style="color: var(--hud-orig)">● 旁听中</span>
            <span class="flex-1"></span>
            <HudIconButton icon={Pause} label="暂停" prominent />
            <HudIconButton icon={Keyboard} label="键入发言" />
            <HudIconButton icon={Lock} label="锁定" pressed />
            <HudIconButton icon={Minus} label="缩成胶囊" />
            <HudIconButton icon={X} label="隐藏字幕" badge />
          </div>
          <HudSegmented bind:value={seg2} {options} label="显示内容" />
          <HudSlider bind:value={opacity} min={70} max={100} label="透明度" format={(v) => `${v}%`} />
          <div class="flex items-center gap-2" style="color: var(--hud-ink-3)">
            提示字（ink-3） <span>⌃⌥S</span> <span style="color: var(--hud-bad)">⚠ 错误示例</span>
          </div>
        </HudSurface>
      {/each}
    </div>
    <HudSurface opacity={0.7} class="grid gap-2 p-3" style="min-width: 360px">
      <HudStatusPill state={derivePill({ ...base, voicedRecent: true, speakMode: 'auto' })} />
      <HudStatusPill state={derivePill({ ...base })} />
      <HudStatusPill state={derivePill({ ...base, micReady: false })} />
      <NoticeStack items={notices} moreLabel={(n) => `还有 ${n} 条提示`} />
    </HudSurface>
    <HudSurface pill class="flex w-fit items-center gap-1 px-2 py-1">
      <span style="color: var(--hud-orig)">● 胶囊</span>
      <HudPopover bind:open label="显示设置" side="bottom" align="start">
        {#snippet trigger(props)}
          <HudIconButton icon={Settings} label="显示设置" pressed={open} {...props} />
        {/snippet}
        <HudSegmented bind:value={seg2} {options} label="显示内容" />
      </HudPopover>
    </HudSurface>
    <div style="height: 120px"></div>
  </section>
</main>
