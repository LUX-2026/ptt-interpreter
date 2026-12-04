<script lang="ts">
  // 快捷面板 · 出口组（票 27 / 票 47 / 票 06）：同网络看字幕 → 上次会议 → 打开主窗口 → 分隔 → 退出。
  // 退出是唯一破坏性动作，降权并隔开；运行关着也始终可用。
  import { t } from '$lib/i18n';
  import Group from './Group.svelte';
  import LanCaptionsRow from './LanCaptionsRow.svelte';
  import LastMeetingRow from './LastMeetingRow.svelte';

  let {
    onOpenMain,
    onOpenLast,
    onQuit,
  }: {
    onOpenMain: () => void;
    /** 点「上次会议」：宿主带 `hist?session=<id>` 直达该场并收起面板。 */
    onOpenLast: (sessionId: number) => void;
    onQuit: () => void;
  } = $props();
</script>

<Group id="exit" title={t('panel.exit.title')}>
  <LanCaptionsRow />
  <LastMeetingRow onOpen={onOpenLast} />
  <button type="button" class="exit-btn" data-variant="primary" data-testid="panel-open-main" onclick={onOpenMain}>
    {t('panel.open_main')}
  </button>
  <hr class="separator" data-testid="panel-exit-separator" />
  <button type="button" class="exit-btn panel-secondary" data-variant="quiet" data-testid="panel-exit" onclick={onQuit}>
    {t('panel.exit')}
  </button>
</Group>

<style>
  .exit-btn {
    min-height: 28px;
    padding: 3px 10px;
    border: 1px solid var(--line);
    border-radius: var(--radius);
    background: transparent;
    color: var(--ink);
    font: inherit;
    font-size: var(--fs-small);
    text-align: left;
    cursor: pointer;
    transition:
      color var(--dur) var(--ease),
      background-color var(--dur) var(--ease),
      border-color var(--dur) var(--ease);
  }

  .exit-btn:hover {
    background: var(--mute-soft);
  }

  .exit-btn:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 2px;
  }

  /* 退出低于「打开主窗口」：用描边次级按钮（票 21），分隔线先把它和上面的入口断开。 */
  .exit-btn[data-variant='quiet'] {
    /* 票 15：退出虽降权，仍是可点行，命中高度 ≥ 令牌 §四 28。 */
    min-height: 28px;
    padding: 3px 10px;
    border-color: var(--line);
    color: var(--ink-2);
  }

  .exit-btn[data-variant='quiet']:hover {
    color: var(--ink);
  }

  .separator {
    width: 100%;
    margin: 2px 0 0;
    border: 0;
    border-top: 1px solid var(--line);
  }
</style>
