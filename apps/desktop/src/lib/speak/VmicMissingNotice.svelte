<script lang="ts">
  // 共用：切「一直说」被同传箱麦克风拦下时就地写原因 + 安装入口（首页 / 设置）。
  // 只呈现事实与下一步，不改模式、不开始采集；安装动作由调用方注入（面板同类入口打开同一张指引）。
  import { t } from '$lib/i18n';
  import { VMIC_BLOCKED_KEY, VMIC_INSTALL_KEY } from './vmic';

  let {
    onInstall = undefined,
    testid = 'speak-vmic-blocked',
  }: {
    /** 打开同传箱麦克风指引；省略时只写原因、不显示按钮。 */
    onInstall?: () => void;
    testid?: string;
  } = $props();
</script>

<div class="blocked" data-testid={testid}>
  <span role="status">{t(VMIC_BLOCKED_KEY)}</span>
  {#if onInstall}
    <button type="button" class="link" data-testid={`${testid}-install`} onclick={onInstall}>
      {t(VMIC_INSTALL_KEY)}
    </button>
  {/if}
</div>

<style>
  .blocked {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 4px 8px;
    margin-top: 4px;
    color: var(--ink-2);
    font-size: var(--fs-small);
  }

  .link {
    padding: 0;
    border: 0;
    background: none;
    color: var(--accent);
    font: inherit;
    font-size: var(--fs-small);
    cursor: pointer;
  }

  .link:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 2px;
  }
</style>
