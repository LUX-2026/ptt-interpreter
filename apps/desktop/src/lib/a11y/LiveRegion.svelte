<script lang="ts">
  import { SubtitleAnnouncer, type SubtitleEvent } from './announcer';

  // 字幕流的读屏播报区：视觉隐藏，aria-live=polite，只播报定稿句（策略见 announcer.ts）。
  // 用法：<LiveRegion bind:this={live} {enabled} />，收到字幕事件时 live.push(ev)；新会话 live.reset()。
  // 状态栏变化另用 role="status"（不在本组件内）。
  let {
    enabled = true,
    tickMs = 300,
  }: {
    /** `ui.announce_subtitles`；关闭后立即清空队列并停止播报。 */
    enabled?: boolean;
    tickMs?: number;
  } = $props();

  const ZERO_WIDTH = String.fromCharCode(0x200b);
  const announcer = new SubtitleAnnouncer();
  let message = $state('');
  let flip = false;

  $effect(() => {
    announcer.setEnabled(enabled);
    if (!enabled) message = '';
  });

  $effect(() => {
    const id = setInterval(() => {
      const text = announcer.next(Date.now());
      if (text !== null) {
        // 相邻两句文字完全相同时 DOM 不变就不会再念，交替追加零宽字符。
        flip = !flip;
        message = flip ? text : text + ZERO_WIDTH;
      }
    }, tickMs);
    return () => clearInterval(id);
  });

  export function push(ev: SubtitleEvent): boolean {
    return announcer.push(ev);
  }

  export function reset(): void {
    announcer.reset();
    message = '';
  }
</script>

<div
  class="sr-only"
  aria-live={enabled ? 'polite' : 'off'}
  aria-atomic="true"
  role="log"
  data-testid="subtitle-live"
>
  {message}
</div>
