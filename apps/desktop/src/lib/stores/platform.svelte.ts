// 平台能力 store：前端不做平台判断，一律读 get_platform_caps（spec/ipc.md「平台能力」）。
import { commands, type PlatformCapsDto } from '$lib/bindings';
import { setHotkeyRules } from '$lib/settings/hotkeys/rules-state.svelte';
import type { IpcResult } from '$lib/ipc';

export type CapsLoader = () => Promise<IpcResult<PlatformCapsDto>>;

class PlatformStore {
  caps = $state<PlatformCapsDto | null>(null);
  error = $state<string | null>(null);
  /** 是否需要“虚拟麦克风”步骤（能力未加载时按需要处理，避免漏掉安装步骤）。 */
  needsVirtualMic = $derived(this.caps?.needs_virtual_mic_driver ?? true);

  async load(loader: CapsLoader = () => commands.getPlatformCaps()): Promise<void> {
    try {
      const r = await loader();
      if (r.status === 'ok') {
        this.caps = r.data;
        // 热键的保留键/展示规则随后端能力表下发，前端不再写死 macOS 规则（票 bl-13）。
        setHotkeyRules(r.data.hotkey_rules);
      } else this.error = r.error.user_message;
    } catch (e) {
      this.error = e instanceof Error ? e.message : String(e);
    }
  }

  reset(): void {
    this.caps = null;
    this.error = null;
    setHotkeyRules(null);
  }
}

export const platform = new PlatformStore();
