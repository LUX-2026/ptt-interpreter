<script lang="ts">
  // 首次关窗一次性轻提示（票 41 / V6 / U-21）：主窗口照常关闭后，锚在菜单栏图标下方出现一次。
  // 5 秒自动收起；鼠标悬停或键盘聚焦时暂停计时；点「知道了」或自然收起后写 `ui.close_hint_seen`
  // （与引导窗共用同一个键，WA-11）。写失败不打断，下次关闭仍按未看过处理。
  import { onMount } from 'svelte';
  import { commands } from '$lib/bindings';
  import Button from '$lib/components/Button.svelte';
  import { t } from '$lib/i18n';

  const HINT_MS = 5000;

  let remaining = HINT_MS;
  let startedAt = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let paused = false;
  let done = false;

  function clearTimer() {
    if (timer !== undefined) {
      clearTimeout(timer);
      timer = undefined;
    }
  }

  function arm(ms: number) {
    startedAt = Date.now();
    timer = setTimeout(() => void dismiss(), ms);
  }

  /** 悬停 / 键盘聚焦：停表并记住剩余时间；移开 / 失焦后从剩余时间继续。 */
  function pause() {
    if (paused || done) return;
    paused = true;
    clearTimer();
    remaining = Math.max(0, remaining - (Date.now() - startedAt));
  }

  function resume() {
    if (!paused || done) return;
    paused = false;
    if (remaining <= 0) {
      void dismiss();
      return;
    }
    arm(remaining);
  }

  /** 点「知道了」或自然收起：先写标记（失败不打断），再关窗。 */
  async function dismiss() {
    if (done) return;
    done = true;
    clearTimer();
    try {
      await commands.uiStateSet({ close_hint_seen: true });
    } catch {
      // 写配置失败不阻断关闭；下次关窗仍按未看过处理。
    }
    try {
      await commands.closeWindow('close_hint');
    } catch {
      // 窗口已销毁 / mock 演示环境没有真实窗口：不再动作。
    }
  }

  onMount(() => {
    arm(HINT_MS);
    return clearTimer;
  });
</script>

<div
  class="bubble"
  data-testid="close-hint"
  role="dialog"
  aria-modal="false"
  aria-label={t('close_hint.text')}
  tabindex="-1"
  onmouseenter={pause}
  onmouseleave={resume}
  onfocusin={pause}
  onfocusout={resume}
>
  <span class="pointer" data-testid="close-hint-pointer" aria-hidden="true"></span>
  <p class="text">{t('close_hint.text')}</p>
  <div class="actions">
    <Button size="sm" variant="primary" data-testid="close-hint-ok" onclick={() => void dismiss()}>
      {t('close_hint.ok')}
    </Button>
  </div>
</div>

<style>
  :global(html),
  :global(body),
  :global(#app) {
    background: transparent !important;
    overflow: hidden;
  }

  .bubble {
    box-sizing: border-box;
    position: relative;
    display: flex;
    flex-direction: column;
    justify-content: space-between;
    gap: var(--space-2);
    width: 100%;
    height: calc(100% - 8px);
    margin-top: 8px;
    padding: var(--space-3) var(--space-4);
    color: var(--ink);
    background: var(--raised);
    border: 1px solid var(--hairline);
    border-radius: var(--radius-lg);
    box-shadow: var(--shadow-float);
    backdrop-filter: blur(var(--overlay-blur));
  }

  /* 指向菜单栏图标的箭头（主窗口 §1.8）：气泡锚在图标正下方，箭头居中对准图标；只是视觉连接，不加文案。 */
  .pointer {
    position: absolute;
    top: -7px;
    left: 50%;
    width: 14px;
    height: 14px;
    transform: translateX(-50%) rotate(45deg);
    background: var(--raised);
    border-top: 1px solid var(--hairline);
    border-left: 1px solid var(--hairline);
  }

  .text {
    margin: 0;
    font-size: var(--fs-body);
    line-height: 1.4;
  }

  .actions {
    display: flex;
    justify-content: flex-end;
  }
</style>
