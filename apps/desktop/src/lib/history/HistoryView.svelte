<script lang="ts">
  import type { MinutesApi } from '$lib/minutes-panel/services';
  import type { HistoryApi } from '$lib/settings/history/services';
  import HistoryPage from './HistoryPage.svelte';

  // 历史记录页（主窗口 §3）：一页两栏，左列场次、右列总结为主。**没有「对话｜纪要」标签**（§3.2；
  // 会中及时总结条目按 §3.6 直接出现在右列，不另起一页）。
  // 旧 `#/hist/minutes` 深链仍被路由归一到这里，不 404。
  let {
    recording,
    recBusy = false,
    onToggleRecord,
    notify,
    onGoSettings,
    api,
    now,
    focus: focusProp = null,
    readOnly = false,
  }: {
    /** 旧「纪要」标签的路由值（兼容旧深链）；v3 历史页不再分标签。 */
    tab?: 'talk' | 'minutes';
    onTab?: (tab: 'talk' | 'minutes') => void;
    recording: boolean;
    recBusy?: boolean;
    onToggleRecord: (next: boolean) => void;
    notify?: (text: string, opts?: { warn?: boolean; action?: { label: string; run: () => void } }) => void;
    onGoSettings?: (route: string) => void;
    api?: HistoryApi;
    minutesApi?: MinutesApi;
    now?: () => number;
    /** 路由带来的定位（`hist?session=<id>`，FT-106）：重启后从菜单直达上一场。 */
    focus?: { session: number; utt: number } | null;
    /** 只读（tray_state 迟到也要生效）：透传给纪要面板，隐藏维护入口。 */
    readOnly?: boolean;
  } = $props();

  const focus = $derived(focusProp);
</script>

<div data-testid="history-view">
  <HistoryPage {recording} {recBusy} {onToggleRecord} {notify} onGoSettings={() => onGoSettings?.('settings')} {api} {now} {focus} {readOnly} />
</div>
