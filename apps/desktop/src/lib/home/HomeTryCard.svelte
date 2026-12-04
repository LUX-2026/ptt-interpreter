<script lang="ts">
  import { commands } from '$lib/bindings';
  import Button from '$lib/components/Button.svelte';
  import Card from '$lib/components/Card.svelte';
  import { t, tf } from '$lib/i18n';

  // 「试一下按键翻译」卡（02 §3.1/§3.2 P3，仅发言方式=按键翻译时出现）：用鼠标按住按钮模拟按住说话键。
  // 走真实的 speak_press / speak_release（与悬浮球按住同源），不是演示动画；松开/取消/失焦都结束录音，不让麦一直开着。
  // 票 05：按住期间捕获指针——页面布局若发生位移（例如会话状态行插入），指针短暂离开按钮也不结束，
  // 只有 pointerup / pointercancel / lostpointercapture / 失焦才结束；键盘（空格）路径不经过指针处理。
  let {
    holdKey = '',
    press = async () => {
      await commands.speakPress();
    },
    release = async () => {
      await commands.speakRelease();
    },
  }: { holdKey?: string; press?: () => Promise<void>; release?: () => Promise<void> } = $props();

  let held = $state(false);
  /** 已捕获的指针 id 与元素；非 null 表示 capture 生效，pointerleave 不结束说话。 */
  let capturedId: number | null = null;
  let capturedEl: HTMLElement | null = null;

  function start() {
    if (held) return;
    held = true;
    void press().catch(() => {});
  }
  /** 结束说话；无论键盘 / 失焦 / 指针哪种路径都释放指针捕获。 */
  function up() {
    if (!held) return;
    held = false;
    dropCapture();
    void release().catch(() => {});
  }
  /** 尽量捕获指针；浏览器不支持或指针已失效时返回 null，退回 pointerleave 兜底。 */
  function capture(el: HTMLElement | null, pointerId: number): number | null {
    if (!el || typeof el.setPointerCapture !== 'function') return null;
    try {
      el.setPointerCapture(pointerId);
      return pointerId;
    } catch {
      return null;
    }
  }
  function dropCapture(): void {
    const id = capturedId;
    const el = capturedEl;
    capturedId = null;
    capturedEl = null;
    if (id === null || !el || typeof el.releasePointerCapture !== 'function') return;
    try {
      el.releasePointerCapture(id);
    } catch {
      /* 捕获已失效（例如指针已抬起）：无需处理 */
    }
  }
  function down(e: PointerEvent) {
    if (e.button !== 0 || held) return;
    const el = e.currentTarget as HTMLElement | null;
    capturedId = capture(el, e.pointerId);
    capturedEl = capturedId === null ? null : el;
    start();
  }
  function leave() {
    // capture 生效时按钮可能因布局位移不再位于指针下：这不是「用户移出取消」，继续按住。
    if (capturedId !== null) return;
    up();
  }
  function lost() {
    // 捕获意外丢失（元素移除等）：结束说话，麦不能常开。
    capturedId = null;
    capturedEl = null;
    up();
  }
</script>

<Card data-testid="home-try">
  <div class="flex flex-wrap items-center gap-3">
    <div class="min-w-0 flex-1 basis-60">
      <b class="text-title-sm">{t('home.try.title')}</b>
      <p class="m-0 mt-0.5 text-small text-[var(--ink-2)]">{tf('home.try.desc', { key: holdKey || '⌃⌥Return' })}</p>
    </div>
    <Button
      size="lg"
      variant="secondary"
      data-testid="home-try-hold"
      aria-pressed={held}
      onpointerdown={down}
      onpointerup={up}
      onpointerleave={leave}
      onpointercancel={up}
      onlostpointercapture={lost}
      onkeydown={(e: KeyboardEvent) => {
        if (e.key === ' ' && !e.repeat) {
          e.preventDefault();
          start();
        }
      }}
      onkeyup={(e: KeyboardEvent) => e.key === ' ' && up()}
      onblur={up}
    >{t('home.try.button')}</Button>
  </div>
</Card>
