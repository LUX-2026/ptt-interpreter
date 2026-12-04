// 自动选择与覆盖页的真实 IPC：get_config / set_config、capability_report、audio_devices_list、
// translate_route_reset 与 llm_status 事件。
import { commands, events } from '$lib/bindings';
import { unwrap } from '$lib/ipc';
import type { ConfigView } from '../types';
import type { AutoServices, TierLetter } from './types';

const isLetter = (v: string | null | undefined): v is TierLetter => v === 'A' || v === 'B' || v === 'C';

export const realAutoServices: AutoServices = {
  getConfig: async () => unwrap(await commands.getConfig()) as ConfigView,
  patchConfig: async (patch) => unwrap(await commands.setConfig(patch as never)) as ConfigView,
  autoTier: async () => {
    const r = unwrap(await commands.capabilityReport());
    if (!isLetter(r.tier)) return null;
    return {
      tier: r.tier,
      reason: r.reasons.join(''),
      source: r.tier_source === 'override' ? 'override' : 'auto',
      measured: r.measured,
    };
  },
  devices: async () => {
    const r = unwrap(await commands.audioDevicesList());
    const reason = r.self_monitor.reason;
    return {
      outputs: r.outputs,
      inputs: r.inputs,
      autoSelected: r.auto_selected_output,
      rejected: r.rejected,
      selfMonitor: {
        allowed: r.self_monitor.allowed,
        reason: reason === 'output_speaker' || reason === 'output_unavailable' ? reason : null,
      },
    };
  },
  onRouteSwitch: (cb) => {
    let off: (() => void) | undefined;
    let cancelled = false;
    void events.llmStatus
      .listen((e) => {
        const d = e.payload.data;
        if (d.task === 'translate' && d.state === 'switched') cb({ backend: d.backend, state: d.state });
      })
      .then((un) => {
        if (cancelled) un();
        else off = un;
      })
      .catch(() => {
        /* 订阅失败不影响设置页其他部分 */
      });
    return () => {
      cancelled = true;
      off?.();
    };
  },
  switchBack: async () => {
    unwrap(await commands.translateRouteReset());
  },
};
