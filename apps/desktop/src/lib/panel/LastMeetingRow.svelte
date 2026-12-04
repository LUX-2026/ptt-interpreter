<script lang="ts">
  import { onMount } from 'svelte';
  import { commands } from '$lib/bindings';
  import { tf } from '$lib/i18n';
  import { unwrap } from '$lib/ipc';
  import { lastMeetingRow, type LastMeetingLike, type LastMeetingRow } from './last-meeting';

  // 快捷面板 · 出口组「上次会议」（WB-13）：有上次会议时多一行，点它收起面板并直接进入该场记录。
  // 没有上次会议时整行不出现、不留空态占位；首页不再聚合（UX-12），这里是「刚才那场」的唯一直达行。
  let {
    onOpen,
    api = null,
    now = () => new Date(),
  }: {
    /** 进入该场历史（面板宿主传 `hist?session=<id>` 的导航）。 */
    onOpen: (sessionId: number) => void;
    /** 测试注入；生产读 `list_sessions`。 */
    api?: { listSessions(): Promise<LastMeetingLike[] | null> } | null;
    now?: () => Date;
  } = $props();

  let row = $state<LastMeetingRow | null>(null);

  onMount(() => {
    void (async () => {
      try {
        const sessions = api
          ? await api.listSessions()
          : ((unwrap(await commands.listSessions(null, null)) ?? null) as LastMeetingLike[] | null);
        row = lastMeetingRow(sessions, now());
      } catch {
        // 读不到历史：整行不出现（不猜、不占位）
        row = null;
      }
    })();
  });
</script>

{#if row}
  <button type="button" class="last-meeting" data-testid="panel-last-meeting" onclick={() => onOpen(row!.id)}>
    {tf('panel.last_meeting.row', { when: row.when, min: String(row.minutes), n: String(row.count) })}
  </button>
{/if}

<style>
  .last-meeting {
    display: block;
    width: 100%;
    min-height: 28px;
    margin-top: 8px;
    padding: 0;
    border: 0;
    border-radius: var(--radius);
    background: transparent;
    color: var(--ink);
    font-size: var(--fs-body, 13px);
    text-align: left;
    cursor: pointer;
  }
  .last-meeting:hover {
    background: var(--surface-2);
  }
</style>
