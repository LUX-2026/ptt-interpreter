<script lang="ts">
  import { onDestroy, onMount } from 'svelte';
  import { friendlyMessage } from '$lib/privacy/logic';
  import { ModelsController } from './controller.svelte';
  import ModelsPage from './ModelsPage.svelte';
  import { realModelsServices, type ModelsServices } from './services';

  // 语音模型页的接线层：进页先订阅进度再读清单；[检查] 重算哈希；缺失的必需模型 [一键备齐]、可选模型 [下载]/[取消]/[删除]；
  // 失败显示后端给的白话与 [重试]/[换镜像]。动作失败（如磁盘不够）抛出，由页面显示白话原因。
  let { services = realModelsServices, focus = null }: { services?: ModelsServices; focus?: string | null } = $props();

  // svelte-ignore state_referenced_locally
  const ctl = new ModelsController(services, friendlyMessage);

  onMount(() => {
    void ctl.start();
  });
  onDestroy(() => ctl.stop());
</script>

<ModelsPage
  rows={ctl.rows}
  progress={ctl.progress}
  failures={ctl.failures}
  pack={ctl.pack}
  leftovers={ctl.leftovers}
  announcement={ctl.announcement}
  loading={ctl.loading}
  loadError={ctl.loadError}
  onCheck={(id) => ctl.check(id)}
  onRepair={(id) => ctl.repair(id)}
  onDownload={(id) => ctl.download([id])}
  onDelete={(id) => ctl.remove(id)}
  onCancel={() => ctl.cancel()}
  onOpenStorage={() => ctl.openStorage()}
  onSwitchMirror={(id) => ctl.switchMirror(id)}
  onSetPlan={(plan) => ctl.setPlan(plan)}
  onDeleteLeftover={(id) => ctl.deleteLeftover(id)}
  onReload={() => ctl.refresh()}
  {focus}
  onSetPreferred={(slot, model) => ctl.setPreference(slot, model)}
/>
