<script lang="ts">
  // 安装包与模型计划（验收 41）：只展示后端给的清单 id 与固定枚举（包型/计划/每槽来源/状态）。
  // 数据缺失或未知一律显示“未知”，不崩、不猜；不含路径、文件内容、识别/翻译文本或密钥。
  import { t, tf, type MessageKey } from '$lib/i18n';
  import type {
    PackPlanDto,
    PlanSlotOriginDto,
    PlanSlotStatusDto,
  } from '$lib/bindings';

  let {
    plan = null,
    testid = 'pack-plan',
  }: {
    /** `pack_plan_get` 或 `export_diagnostics().pack_plan`；`null`/缺字段 = 显示“未知”。 */
    plan?: PackPlanDto | null;
    testid?: string;
  } = $props();

  const packLabel = $derived.by(() => {
    const key: MessageKey =
      plan?.pack === 'minimal'
        ? 'diagx.pack.pack.minimal'
        : plan?.pack === 'recommended'
          ? 'diagx.pack.pack.recommended'
          : plan?.pack === 'packbroken'
            ? 'diagx.pack.pack.packbroken'
            : 'diagx.pack.pack.unknown';
    return t(key);
  });
  const planLabel = $derived.by(() => {
    switch (plan?.plan) {
      case 'recommended':
        return t('diagx.pack.plan.recommended');
      case 'minimal':
        return t('diagx.pack.plan.minimal');
      case 'custom':
        return t('diagx.pack.plan.custom');
      default:
        return t('diagx.pack.unknown');
    }
  });
  const slots = $derived(plan?.slots ?? []);

  function originLabel(origin: PlanSlotOriginDto): string {
    switch (origin) {
      case 'bundled':
        return t('diagx.pack.origin.bundled');
      case 'user':
        return t('diagx.pack.origin.user');
      default:
        return t('diagx.pack.unknown');
    }
  }

  function statusLabel(status: PlanSlotStatusDto): string {
    switch (status) {
      case 'ready':
        return t('diagx.pack.status.ready');
      case 'missing':
        return t('diagx.pack.status.missing');
      case 'corrupt':
        return t('diagx.pack.status.corrupt');
      case 'unsupported':
        return t('diagx.pack.status.unsupported');
      default:
        return t('diagx.pack.status.unknown');
    }
  }
</script>

<section class="flex flex-col gap-2" data-testid={testid}>
  <h3 class="m-0 text-body font-medium">{t('diagx.pack.title')}</h3>
  <dl class="m-0 flex flex-col gap-1 text-small">
    <div class="flex flex-wrap gap-2" data-testid="{testid}-type">
      <dt class="text-[var(--ink-2)]">{t('diagx.pack.type')}</dt>
      <dd class="m-0">{packLabel}</dd>
    </div>
    <div class="flex flex-wrap gap-2" data-testid="{testid}-plan">
      <dt class="text-[var(--ink-2)]">{t('diagx.pack.plan')}</dt>
      <dd class="m-0">{planLabel}</dd>
    </div>
  </dl>
  {#if slots.length}
    <ul class="m-0 flex list-none flex-col gap-1 p-0 text-small" data-testid="{testid}-slots">
      {#each slots as slot (slot.slot)}
        <li data-testid="{testid}-slot-{slot.slot}">
          <span class="font-medium">{tf('diagx.pack.slot', { slot: slot.slot })}</span>
          <span class="text-[var(--ink-2)]">
            {tf('diagx.pack.slot_detail', {
              model: slot.model_id,
              origin: originLabel(slot.origin),
              status: statusLabel(slot.status),
            })}
          </span>
        </li>
      {/each}
    </ul>
  {/if}
</section>
