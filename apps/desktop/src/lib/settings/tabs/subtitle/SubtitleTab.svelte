<script lang="ts">
  // 高级设置·字幕（03 §4，N-837B 重排）：显示 → 外观（常用三项在前，其余折叠）→ 位置与窗口 → 区分说话人（管理说话人折叠）→ 隐私与共享屏幕 → 高级选项（折叠）。
  // 页首 [恢复此页默认值]；偏离默认的行带“已改”标记（N-922）。主文案 ≤28 字，长说明放行标题旁的 HelpTip。
  // 全部经外壳的 patch(path, value, rowId) → set_config：行内保存状态按 rowId 显式归属（N-413），字幕窗按配置热更新；
  // 不透明度只在松手时写盘（oncommit）。旧的 OverlayPage（自带存盘通道）已并入这里，会议检测移到「高级」。
  import SelectField from '$lib/components/SelectField.svelte';
  import Slider from '$lib/components/Slider.svelte';
  import Segmented from '$lib/components/Segmented.svelte';
  import Switch from '$lib/components/Switch.svelte';
  import Alert from '$lib/components/Alert.svelte';
  import Button from '$lib/components/Button.svelte';
  import PageSection from '$lib/components/PageSection.svelte';
  import SettingGroup from '../../SettingGroup.svelte';
  import { provideDefaultsScope } from '../../defaultsScope.svelte';
  import { t, type MessageKey } from '$lib/i18n';
  import { onMount } from 'svelte';
  import { commands, events, type TapCapsDto } from '$lib/bindings';
  import type { QuickController } from '$lib/quick/controller.svelte';
  import SettingRow from '../../SettingRow.svelte';
  import NumberField from '../../NumberField.svelte';
  import Fold from '../Fold.svelte';
  import { getPath } from '$lib/settings/logic';
  import { SUBTITLE_RANGES } from '../../ranges';
  import { SPEAKER_STYLES, speakerStyle } from '../../overlay/logic';
  import type { ConfigView, PatchFn } from '$lib/settings/types';

  let {
    view,
    ready,
    patch,
    section = null,
    controller = undefined,
    onNavigate = undefined,
  }: {
    view: ConfigView | null;
    ready: boolean;
    patch: PatchFn;
    /** 当前分区（路由深链）：命中的折叠分区强制展开。 */
    section?: string | null;
    /** [找回字幕] 要经快捷操作控制器发 `cmd.overlay.show`；没给则该按钮置灰并写原因。 */
    controller?: QuickController;
    /** B3 [在历史里管理说话人]：由上层写路由跳历史页。 */
    onNavigate?: (route: string) => void;
  } = $props();

  const disabled = $derived(!ready);
  provideDefaultsScope(() => view);
  const fontSize = $derived(Number(getPath(view, 'subtitle.font_size') ?? 20));
  /** 原文行字号（`subtitle.font_size_raw`，10–40）；译文主行仍用 `subtitle.font_size`。不夹取：越界由输入行提示。 */
  const rawSize = $derived(Number(getPath(view, 'subtitle.font_size_raw') ?? 13));
  /** 形态 D 顶部字幕条字号（`subtitle.bar.font`，01 §2.9）：schema 只有缺省 18、没有 minimum/maximum
   *  （生成表无此叶子，N-1283 保持原区间 12–32）。不夹取：越界由输入行提示。 */
  const barFont = $derived(Number(getPath(view, 'subtitle.bar.font') ?? 18));
  const showMode = $derived(((getPath(view, 'subtitle.show') as string) ?? 'both') as string);
  /** 出字节奏（票 19）：两个方向各一份设置；缺省 word＝既有逐词流式行为。 */
  const rhythmListen = $derived(((getPath(view, 'subtitle.rhythm.listen') as string) ?? 'word') as string);
  const rhythmSpeak = $derived(((getPath(view, 'subtitle.rhythm.speak') as string) ?? 'word') as string);
  /** 边说边显示草稿：自动（A/B 档开、C 档关）/ 开 / 关（`listen.draft_asr`，spec/audio-pipeline/01 §2a/§2d）。 */
  const draftMode = $derived(((getPath(view, 'listen.draft_asr') as string) ?? 'auto') as string);
  const bg = $derived(((getPath(view, 'subtitle.bg_mode') as string) ?? 'dark_translucent') as string);

  /** 不透明度：界面 70%–100%（D16），旧值读入时夹到 0.7，不弹提示。 */
  const opacity = $derived(Math.min(1, Math.max(0.7, Number(getPath(view, 'subtitle.opacity') ?? 0.82))));
  let opacityDraft = $state<number | null>(null);
  const opacityShown = $derived(opacityDraft ?? opacity);

  /** AC-01：tap 声道探测（三态）。null / `unprobed` = 还没结论（显示「检测中」）；`probe_failed` 显示不支持检测。 */
  let tapCaps = $state<TapCapsDto | null>(null);
  const trimAvailable = $derived(tapCaps?.state === 'probed');
  /** 读命令的在途序号：`tap_caps` 事件到达即 +1，作废旧读取，慢响应不会盖掉后到的事件。 */
  let tapCapsSeq = 0;

  async function probeTapCaps(): Promise<void> {
    const seq = ++tapCapsSeq;
    try {
      const r = await commands.probeTapCaps();
      if (seq === tapCapsSeq) tapCaps = r.status === 'ok' ? r.data : null;
    } catch {
      if (seq === tapCapsSeq) tapCaps = null;
    }
  }

  onMount(() => {
    // 冷启动时后端还没有探测结论：打开本页触发一次轻量探测（不启动采集），避免把「未探测」误显示成「不支持」。
    void probeTapCaps();
    const unlisteners: (() => void)[] = [];
    let disposed = false;
    const bind = (p: Promise<() => void>) => {
      void p
        .then((un) => {
          if (disposed) un();
          else unlisteners.push(un);
        })
        .catch(() => {
          // 事件通道不可用（例如浏览器测试）：保留首读结果。
        });
    };
    // 设备变更后旧结论作废：再轻量探测一次；若采集在重建，`tap_caps` 事件会给出最终结果。
    bind(events.deviceChanged.listen(() => void probeTapCaps()));
    bind(
      events.tapCaps.listen((e) => {
        // 事件是更新的探测结论：作废在途的命令读取，避免它的慢响应把结果改回去。
        tapCapsSeq += 1;
        tapCaps = e.payload.data;
      }),
    );
    return () => {
      disposed = true;
      for (const un of unlisteners) un();
    };
  });

  function flag(path: string, fallback = false): boolean {
    const v = getPath(view, path);
    return typeof v === 'boolean' ? v : fallback;
  }
  function num(path: string, fallback: number): number {
    const v = getPath(view, path);
    return typeof v === 'number' ? v : fallback;
  }

  // C1 字号三档 16/20/26；其余数值走自定义输入（分段不高亮）
  const SIZES = [16, 20, 26] as const;
  const sizeSeg = $derived(SIZES.includes(fontSize as 16 | 20 | 26) ? String(fontSize) : '');

  // C4 阅读速度：中/英每秒字数成对写（03 C4【待核实映射】：慢 7/13、正常 9/17、快 12/22）
  const CPS = { slow: [7, 13], normal: [9, 17], fast: [12, 22] } as const;
  const cpsSeg = $derived.by(() => {
    const zh = num('subtitle.read_cps_zh', 9);
    const en = num('subtitle.read_cps_en', 17);
    const hit = (Object.keys(CPS) as (keyof typeof CPS)[]).find((k) => CPS[k][0] === zh && CPS[k][1] === en);
    return hit ?? '';
  });

  // 字幕窗点击行为（N-803：三档的唯一规范位置；首页/简单页的“锁定”只是快捷方式，读写同键）

  // D1 [找回字幕]：先让字幕窗回默认位置，再确保它显示（同首页的 [重置字幕位置]）
  let recovered = $state(false);
  async function recover() {
    // 后端 reset_pos 只负责“显示 + 回默认位置”；再走一次幂等 show，把“字幕开着”也写回 subtitle.enabled（找回 = 之后也保持显示，D62）
    await controller?.run('cmd.overlay.reset_pos');
    await controller?.run('cmd.overlay.show');
    recovered = true;
    setTimeout(() => (recovered = false), 3000);
  }
</script>

<div class="flex flex-col gap-6" data-testid="set-subtitle-body">
<section id="sec-content" data-section="content" data-testid="set-subtitle-show">
  <PageSection title={t('settings.sub.sec.content')}>
    <SettingGroup>
      <SettingRow title={t('settings.sub.enabled.row')} description={t('settings.sub.enabled.short')} help={t('settings.sub.enabled.desc')} testid="set-subtitle-enabled" path="subtitle.enabled">
        <Switch
          label={t('settings.sub.enabled.row')}
          checked={flag('subtitle.enabled', false)}
          controlled
          {disabled}
          data-testid="subtitle-enabled"
          onchange={(v) => patch('subtitle.enabled', v, 'set-subtitle-enabled')}
        />
      </SettingRow>
      <SettingRow title={t('settings.sub.show.row')} description={t('settings.sub.show.desc')} testid="set-subtitle-show-mode" path="subtitle.show">
        <Segmented
          label={t('settings.sub.show.row')}
          options={[
            { value: 'both', label: t('settings.sub.show.both') },
            { value: 'trans', label: t('settings.sub.show.trans') },
            { value: 'orig', label: t('settings.sub.show.orig') },
          ]}
          value={showMode}
          onchange={(v) => patch('subtitle.show', v, 'set-subtitle-show-mode')}
          {...{ 'data-testid': 'set-subtitle-show-seg', disabled }}
        />
      </SettingRow>
      <SettingRow title={t('settings.sub.rhythm.row')} description={t('settings.sub.rhythm.desc')} testid="set-subtitle-rhythm" path="subtitle.rhythm.listen,subtitle.rhythm.speak">
        <div class="flex flex-wrap items-center justify-end gap-x-3 gap-y-2">
          <label class="flex items-center gap-2 text-small" style="color: var(--ink-2)">
            {t('settings.sub.rhythm.listen')}
            <SelectField
              class="w-24"
              aria-label={t('settings.sub.rhythm.listen')}
              disabled={disabled}
              value={rhythmListen}
              options={[
                { value: 'word', label: t('settings.sub.rhythm.word') },
                { value: 'sentence', label: t('settings.sub.rhythm.sentence') },
              ]}
              onchange={(e) => patch('subtitle.rhythm.listen', e.currentTarget.value, 'set-subtitle-rhythm')}
              data-testid="set-subtitle-rhythm-listen"
            />
          </label>
          <label class="flex items-center gap-2 text-small" style="color: var(--ink-2)">
            {t('settings.sub.rhythm.speak')}
            <SelectField
              class="w-24"
              aria-label={t('settings.sub.rhythm.speak')}
              disabled={disabled}
              value={rhythmSpeak}
              options={[
                { value: 'word', label: t('settings.sub.rhythm.word') },
                { value: 'sentence', label: t('settings.sub.rhythm.sentence') },
              ]}
              onchange={(e) => patch('subtitle.rhythm.speak', e.currentTarget.value, 'set-subtitle-rhythm')}
              data-testid="set-subtitle-rhythm-speak"
            />
          </label>
        </div>
      </SettingRow>
      {#if showMode === 'both'}
        <SettingRow title={t('settings.sub.raw_lines.row')} description={t('settings.sub.raw_lines.desc')} testid="set-subtitle-raw-lines" path="subtitle.show_raw_lines">
          <SelectField
            class="w-24"
            aria-labelledby="lbl-set-subtitle-raw-lines"
            disabled={disabled}
            value={String(num('subtitle.show_raw_lines', 1))}
            options={[0, 1, 2].map((n) => ({ value: String(n), label: String(n) }))}
            onchange={(e) => patch('subtitle.show_raw_lines', Number(e.currentTarget.value), 'set-subtitle-raw-lines')}
          />
        </SettingRow>
      {/if}
    </SettingGroup>
  </PageSection>
</section>

<section id="sec-recognize" data-section="recognize" data-testid="set-subtitle-recognize">
  <PageSection title={t('settings.adv.recognize.title')}>
    <SettingGroup>
      <SettingRow title={t('settings.tr.lang.uncertain.row')} description={t('settings.tr.lang.uncertain.desc')} testid="set-adv-subtitle-uncertain" path="lang.uncertain">
        <SelectField
          class="w-56"
          aria-labelledby="lbl-set-adv-subtitle-uncertain"
          disabled={disabled}
          value={(getPath(view, 'lang.uncertain') as string) ?? 'ask'}
          options={[
            { value: 'ask', label: t('settings.tr.lang.uncertain.ask') },
            { value: 'keep_source', label: t('settings.tr.lang.uncertain.keep') },
            { value: 'drop', label: t('settings.tr.lang.uncertain.drop') },
          ]}
          onchange={(e) => patch('lang.uncertain', e.currentTarget.value, 'set-adv-subtitle-uncertain')}
          data-testid="set-adv-subtitle-uncertain-select"
        />
      </SettingRow>
      <SettingRow title={t('settings.adv.incr.row')} description={t('settings.adv.incr.short')} help={t('settings.adv.incr.desc')} testid="set-adv-subtitle-incremental" path="speak.incremental_asr">
        <SelectField
          class="w-24"
          aria-labelledby="lbl-set-adv-subtitle-incremental"
          disabled={disabled}
          value={(getPath(view, 'speak.incremental_asr') as string) ?? 'auto'}
          options={[
            { value: 'auto', label: t('settings.adv.incr.auto') },
            { value: 'on', label: t('settings.adv.incr.on') },
            { value: 'off', label: t('settings.adv.incr.off') },
          ]}
          onchange={(e) => patch('speak.incremental_asr', e.currentTarget.value, 'set-adv-subtitle-incremental')}
          data-testid="set-adv-subtitle-incremental-select"
        />
      </SettingRow>
      <SettingRow
        title={t('settings.sub.trim_mic.row')}
        help={t('settings.sub.trim_mic.help')}
        testid="set-subtitle-trim-mic"
        path="link.listen.trim_output_mic_channels"
        applies="next"
      >
        {#if tapCaps === null || tapCaps.state === 'unprobed'}
          <span class="text-small" style="color: var(--ink-2)" data-testid="set-subtitle-trim-mic-checking">
            {t('settings.sub.trim_mic.checking')}
          </span>
        {:else if tapCaps.state === 'probe_failed'}
          <span class="text-small" style="color: var(--ink-2)" data-testid="set-subtitle-trim-mic-unsupported-note">
            {t('settings.sub.trim_mic.unsupported')}
          </span>
        {:else if trimAvailable}
          <Switch
            label={t('settings.sub.trim_mic.row')}
            checked={flag('link.listen.trim_output_mic_channels')}
            {disabled}
            onchange={(v) => patch('link.listen.trim_output_mic_channels', v, 'set-subtitle-trim-mic')}
          />
        {/if}
      </SettingRow>
      <SettingRow
        title={t('settings.sub.aec.row')}
        help={t('settings.sub.aec.help')}
        testid="set-subtitle-aec"
        path="link.listen.aec"
        applies="next"
      >
        <Switch
          label={t('settings.sub.aec.row')}
          checked={flag('link.listen.aec')}
          {disabled}
          onchange={(v) => patch('link.listen.aec', v, 'set-subtitle-aec')}
        />
      </SettingRow>
    </SettingGroup>
  </PageSection>
</section>

<section id="sec-look" data-section="look" data-testid="set-subtitle-look">
  <PageSection title={t('settings.sub.look.heading')} description={t('settings.sub.look.desc')}>
    <SettingGroup>
      <SettingRow title={t('settings.sub.size.row')} description={t('settings.sub.size.desc')} testid="set-subtitle-font-size" path="subtitle.font_size">
        <Segmented
          label={t('settings.sub.size.row')}
          options={[
            { value: '16', label: t('settings.sub.size.s') },
            { value: '20', label: t('settings.sub.size.m') },
            { value: '26', label: t('settings.sub.size.l') },
          ]}
          value={sizeSeg}
          onchange={(v) => patch('subtitle.font_size', Number(v), 'set-subtitle-font-size')}
          {...{ 'data-testid': 'set-subtitle-size-seg', disabled }}
        />
        <NumberField
          value={fontSize}
          min={SUBTITLE_RANGES.fontSize.minimum}
          max={SUBTITLE_RANGES.fontSize.maximum}
          testid="set-subtitle-size-input"
          ariaLabel={t('settings.sub.size.custom')}
          inputClass="w-20"
          {disabled}
          onSave={(n) => patch('subtitle.font_size', n, 'set-subtitle-font-size')}
        />
      </SettingRow>
      <SettingRow title={t('settings.sub.bar_font.row')} description={t('settings.sub.bar_font.desc')} testid="set-subtitle-bar-font" path="subtitle.bar.font">
        <NumberField
          value={barFont}
          min={12}
          max={32}
          testid="set-subtitle-bar-font-input"
          ariaLabel={t('settings.sub.bar_font.row')}
          inputClass="w-20"
          {disabled}
          onSave={(n) => patch('subtitle.bar.font', n, 'set-subtitle-bar-font')}
        />
      </SettingRow>
      <SettingRow title={t('settings.sub.opacity.row')} description={t('settings.sub.opacity.desc')} testid="set-subtitle-opacity" path="subtitle.opacity">
        <div class="flex w-full min-w-[200px] max-w-xs items-center gap-3">
          <Slider
            label={t('settings.sub.opacity.row')}
            hideLabel
            min={0.7}
            max={1}
            step={0.01}
            value={opacityShown}
            format={(v: number) => `${Math.round(v * 100)}%`}
            disabled={disabled}
            onchange={(v: number) => (opacityDraft = v)}
            oncommit={(v: number) => {
              opacityDraft = null;
              void patch('subtitle.opacity', Math.round(v * 100) / 100, 'set-subtitle-opacity');
            }}
          />
        </div>
      </SettingRow>
      {#if opacityShown <= 0.7}
        <p class="m-0 mt-2 text-small" style="color: var(--ink-2)" data-testid="set-subtitle-opacity-min">{t('settings.sub.opacity.min')}</p>
      {/if}
      <SettingRow title={t('settings.sub.bg.row')} description={t('settings.sub.bg.desc')} testid="set-subtitle-bg" path="subtitle.bg_mode">
        <Segmented
          label={t('settings.sub.bg.row')}
          options={[
            { value: 'dark_translucent', label: t('settings.sub.bg.dark') },
            { value: 'solid', label: t('settings.sub.bg.solid') },
            { value: 'none', label: t('settings.sub.bg.none') },
          ]}
          value={bg}
          onchange={(v) => patch('subtitle.bg_mode', v, 'set-subtitle-bg')}
          {...{ 'data-testid': 'set-subtitle-bg-seg', disabled }}
        />
      </SettingRow>
      {#if bg === 'none'}
        <Alert tone="warn" class="mt-2" data-testid="set-subtitle-bg-warn">{t('settings.sub.bg.none_warn')}</Alert>
      {/if}
    </SettingGroup>
    <!-- 票 08：字幕样式实时预览。改字号 / 行数 / 显示方式立即在预览区反映，不需要开会。 -->
    <div class="preview" data-testid="set-subtitle-preview" aria-label={t('settings.sub.preview.title')}>
      <p class="preview-label">{t('settings.sub.preview.title')}</p>
      <div class="preview-lines" data-testid="set-subtitle-preview-lines">
        {#each [...Array(Math.min(4, Math.max(2, Number(getPath(view, 'subtitle.max_lines') ?? 2)))).keys()] as i (i)}
          {#if showMode !== 'trans'}
            <p class="line raw" style="font-size: {rawSize}px; opacity: {opacityShown}">
              {i === 0 ? t('settings.sub.preview.sample_orig') : ''}
            </p>
          {/if}
          {#if showMode !== 'orig'}
            <p class="line trans" style="font-size: {fontSize}px; opacity: {opacityShown}">
              {i === 0 ? t('settings.sub.preview.sample_trans') : ''}
            </p>
          {/if}
        {/each}
      </div>
      {#if getPath(view, 'subtitle.speaker_colors') !== 'off'}
        <div class="chips" data-testid="set-subtitle-preview-colors">
          <span class="chip a">{t('settings.sub.preview.speaker_a')}</span>
          <span class="chip b">{t('settings.sub.preview.speaker_b')}</span>
        </div>
      {/if}
    </div>
    <Fold secKey="look-more" title={t('settings.sub.look.more')} forceOpen={section === 'look'} testid="set-subtitle-look-more">
      <SettingGroup>
        <SettingRow title={t('settings.sub.blur.row')} description={t('settings.sub.blur.desc')} testid="set-subtitle-blur" path="subtitle.blur">
          <Switch label={t('settings.sub.blur.row')} checked={flag('subtitle.blur', true)} disabled={disabled} onchange={(v) => patch('subtitle.blur', v, 'set-subtitle-blur')} />
        </SettingRow>
        <SettingRow title={t('settings.sub.cps.row')} description={t('settings.sub.cps.desc')} testid="set-subtitle-cps" path="subtitle.read_cps_zh,subtitle.read_cps_en">
          <Segmented
            label={t('settings.sub.cps.row')}
            options={[
              { value: 'slow', label: t('settings.sub.cps.slow') },
              { value: 'normal', label: t('settings.sub.cps.normal') },
              { value: 'fast', label: t('settings.sub.cps.fast') },
            ]}
            value={cpsSeg}
            onchange={(v) => patch('subtitle', { read_cps_zh: CPS[v as keyof typeof CPS][0], read_cps_en: CPS[v as keyof typeof CPS][1] }, 'set-subtitle-cps')}
            {...{ 'data-testid': 'set-subtitle-cps-seg', disabled }}
          />
        </SettingRow>
        <SettingRow title={t('settings.sub.lines.row')} description={t('settings.sub.lines.desc')} testid="set-subtitle-max-lines" path="subtitle.max_lines">
          <SelectField
            class="w-24"
            aria-labelledby="lbl-set-subtitle-max-lines"
            disabled={disabled}
            value={String(num('subtitle.max_lines', 2))}
            options={[2, 3, 4].map((n) => ({ value: String(n), label: String(n) }))}
            onchange={(e) => patch('subtitle.max_lines', Number(e.currentTarget.value), 'set-subtitle-max-lines')}
          />
        </SettingRow>
        <SettingRow title={t('settings.sub.fade.row')} description={t('settings.sub.fade.desc')} testid="set-subtitle-fade" path="subtitle.auto_fade">
          <Switch label={t('settings.sub.fade.row')} checked={flag('subtitle.auto_fade', true)} disabled={disabled} onchange={(v) => patch('subtitle.auto_fade', v, 'set-subtitle-fade')} />
        </SettingRow>
      </SettingGroup>
    </Fold>
  </PageSection>
</section>

<section id="sec-position" data-section="position" data-testid="set-subtitle-position">
  <PageSection title={t('settings.sub.sec.position')}>
    <SettingGroup>
      <SettingRow title={t('settings.sub.pos.row')} description={controller ? t('settings.sub.pos.desc') : t('settings.sub.pos.no_ctl')} testid="set-subtitle-pos">
        <Button size="sm" variant="ghost" disabled={disabled || !controller} onclick={() => void recover()} data-testid="set-subtitle-recover">{t('settings.sub.pos.recover')}</Button>
        {#if recovered}
          <span class="text-small" style="color: var(--ink-2)" role="status" data-testid="set-subtitle-recovered">{t('settings.sub.pos.recovered')}</span>
        {/if}
      </SettingRow>
      <SettingRow title={t('settings.sub.screen.row')} description={t('settings.sub.screen.desc')} testid="set-subtitle-screen" path="subtitle.screen_follow">
        <Segmented
          label={t('settings.sub.screen.row')}
          options={[
            { value: 'fixed', label: t('settings.sub.screen.fixed') },
            { value: 'follow_cursor', label: t('settings.sub.screen.cursor') },
            { value: 'follow_meeting', label: t('settings.sub.screen.meeting') },
          ]}
          value={(getPath(view, 'subtitle.screen_follow') as string) ?? 'fixed'}
          onchange={(v) => patch('subtitle.screen_follow', v, 'set-subtitle-screen')}
          {...{ 'data-testid': 'set-subtitle-screen-seg', disabled }}
        />
      </SettingRow>
    </SettingGroup>
  </PageSection>
</section>

<section id="sec-speakers" data-section="speakers" data-testid="set-subtitle-speakers-sec">
  <PageSection title={t('settings.sub.sec.speakers')}>
    <SettingGroup>
      <SettingRow title={t('settings.sub.diar.row')} description={t('settings.sub.diar.short')} help={t('settings.sub.diar.desc')} testid="set-subtitle-diar" path="perf.diarization">
        <Switch
          label={t('settings.sub.diar.row')}
          checked={getPath(view, 'perf.diarization') !== 'off'}
          {disabled}
          onchange={(v) => patch('perf.diarization', v ? 'high' : 'off', 'set-subtitle-diar')}
        />
      </SettingRow>
      <SettingRow title={t('settings.sub.diar.mark.row')} description={t('settings.sub.diar.mark.desc')} testid="set-subtitle-speaker-style" path="subtitle.speaker_style">
        <Segmented
          label={t('settings.sub.diar.mark.row')}
          options={SPEAKER_STYLES.map((s) => ({ value: s, label: t(`settings.overlay.speaker.${s}` as MessageKey) }))}
          value={speakerStyle(view)}
          onchange={(v) => patch('subtitle.speaker_style', v, 'set-subtitle-speaker-style')}
          {...{ 'data-testid': 'speaker-style', disabled }}
        />
      </SettingRow>
      <SettingRow title={t('settings.sub.color.row')} description={t('settings.sub.color.desc')} testid="set-subtitle-speaker-colors" path="subtitle.speaker_colors">
        <Segmented
          label={t('settings.sub.color.row')}
          options={[
            { value: 'auto', label: t('settings.sub.color.auto') },
            { value: 'off', label: t('settings.sub.color.off') },
          ]}
          value={((getPath(view, 'subtitle.speaker_colors') as string) ?? 'auto')}
          onchange={(v) => patch('subtitle.speaker_colors', v, 'set-subtitle-speaker-colors')}
          {...{ 'data-testid': 'set-subtitle-speaker-colors-seg', disabled }}
        />
      </SettingRow>
      <SettingRow title={t('settings.sub.diar.manage')} description={t('speakers.empty')} testid="set-subtitle-manage-speakers">
        <Button size="sm" variant="ghost" data-testid="set-subtitle-manage-speakers-go" disabled={!onNavigate} onclick={() => onNavigate?.('hist')}>{t('settings.sub.diar.manage.go')}</Button>
      </SettingRow>
    </SettingGroup>
  </PageSection>
</section>

<section id="sec-privacy" data-section="privacy" data-testid="set-subtitle-privacy">
  <PageSection title={t('settings.sub.sec.privacy')}>
    <SettingGroup>
      <SettingRow title={t('settings.sub.share.row')} description={t('settings.sub.share.desc')} testid="set-subtitle-share" path="subtitle.hide_when_sharing">
        <Switch
          label={t('settings.sub.share.row')}
          checked={flag('subtitle.hide_when_sharing')}
          controlled
          {disabled}
          data-testid="share-hide"
          onchange={(v) => patch('subtitle.hide_when_sharing', v, 'set-subtitle-share')}
        />
      </SettingRow>
      <SettingRow title={t('settings.sub.sr.row')} description={t('settings.sub.sr.desc')} testid="set-subtitle-announce" path="ui.announce_subtitles">
        <Switch
          label={t('settings.sub.sr.row')}
          checked={flag('ui.announce_subtitles', true)}
          controlled
          {disabled}
          data-testid="announce-switch"
          onchange={(v) => patch('ui.announce_subtitles', v, 'set-subtitle-announce')}
        />
      </SettingRow>
    </SettingGroup>
  </PageSection>
</section>

<Fold secKey="more" title={t('settings.sub.sec.more')} forceOpen={section === 'more'} testid="set-subtitle-more">
  <SettingGroup>
    <SettingRow title={t('settings.sub.draft.row')} description={t('settings.sub.draft.short')} help={t('settings.sub.draft.desc')} testid="set-subtitle-draft" path="listen.draft_asr">
      <Segmented
        label={t('settings.sub.draft.row')}
        options={[
          { value: 'auto', label: t('settings.sub.draft.auto') },
          { value: 'on', label: t('settings.sub.draft.on') },
          { value: 'off', label: t('settings.sub.draft.off') },
        ]}
        value={draftMode}
        onchange={(v) => patch('listen.draft_asr', v, 'set-subtitle-draft')}
        {...{ 'data-testid': 'draft-mode', disabled }}
      />
    </SettingRow>
    <!-- 译文流式（性能包 A，2026-11-06 已接线：发言字幕行） -->
    <SettingRow title={t('settings.sub.stream.row')} description={t('settings.sub.stream.short')} help={t('settings.sub.stream.desc')} testid="set-subtitle-stream" path="subtitle.trans_stream">
      <Switch label={t('settings.sub.stream.row')} checked={flag('subtitle.trans_stream', true)} {disabled} onchange={(v) => patch('subtitle.trans_stream', v, 'set-subtitle-stream')} />
    </SettingRow>
    <SettingRow title={t('settings.sub.raw_size.row')} description={t('settings.sub.raw_size.desc')} testid="set-subtitle-raw-size" path="subtitle.font_size_raw">
      <NumberField
        value={rawSize}
        min={SUBTITLE_RANGES.fontSizeRaw.minimum}
        max={SUBTITLE_RANGES.fontSizeRaw.maximum}
        testid="set-subtitle-raw-size-input"
        ariaLabelledby="lbl-set-subtitle-raw-size"
        {disabled}
        onSave={(n) => patch('subtitle.font_size_raw', n, 'set-subtitle-raw-size')}
      />
    </SettingRow>
    <SettingRow title={t('settings.sub.cpl.row')} description={t('settings.sub.cpl.desc')} testid="set-subtitle-cpl" path="subtitle.max_cpl">
      <NumberField
        value={num('subtitle.max_cpl', 26)}
        min={SUBTITLE_RANGES.maxCpl.minimum}
        max={SUBTITLE_RANGES.maxCpl.maximum}
        testid="set-subtitle-cpl-input"
        ariaLabelledby="lbl-set-subtitle-cpl"
        {disabled}
        onSave={(n) => patch('subtitle.max_cpl', n, 'set-subtitle-cpl')}
      />
    </SettingRow>
  </SettingGroup>
</Fold>
</div>

<style>
  .preview {
    margin-top: 12px;
    padding: 10px 12px;
    border: 1px solid var(--line-strong);
    border-radius: var(--radius);
    background: var(--surface-2);
  }
  .preview-label {
    margin: 0 0 6px;
    color: var(--ink-2);
    font-size: var(--fs-small, 12px);
  }
  .preview-lines {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .line {
    margin: 0;
    min-height: 1em;
    color: var(--ink);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .line.raw {
    color: var(--ink-2);
  }
  .chips {
    display: flex;
    gap: 6px;
    margin-top: 6px;
  }
  .chip {
    padding: 0 6px;
    border-radius: var(--radius-sm);
    font-size: var(--fs-small, 12px);
  }
  .chip.a {
    background: var(--accent-soft);
    color: var(--accent);
  }
  .chip.b {
    background: var(--accent-speak-soft, var(--accent-soft));
    color: var(--accent-speak, var(--accent));
  }
</style>
