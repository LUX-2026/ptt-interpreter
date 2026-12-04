// 设备状态页「谁在用麦克风」只读事实（v1 卡 05，主窗口 §2.13）。
// 输入是后端 `mic_routing_facts`（应用此刻打开的输入设备）；输出是页面行。
// 只陈述事实：不是会议软件的设置，不代表对方听得见；任何状态都不出现「已接通」。
import type { MicRoutingFactsDto } from '$lib/bindings';
import { t, tf } from '$lib/i18n';

export interface MicRouteRow {
  key: string;
  name: string;
  /** 后端状态：virtual / other / idle / unknown（原样带出，便于测试与排查） */
  state: string;
  text: string;
}

export type MicRoutingView =
  | { kind: 'loading'; rows: MicRouteRow[] }
  | { kind: 'unreadable'; rows: MicRouteRow[]; note: string }
  | { kind: 'empty'; rows: MicRouteRow[]; note: string }
  | { kind: 'rows'; rows: MicRouteRow[] };

function rowText(app: MicRoutingFactsDto['apps'][number]): string | null {
  switch (app.state) {
    case 'virtual':
      return tf('device.mic_routes.virtual', { app: app.name });
    case 'other':
      return app.device
        ? tf('device.mic_routes.other', { app: app.name, device: app.device })
        : tf('device.mic_routes.unknown', { app: app.name });
    case 'idle':
      return tf('device.mic_routes.idle', { app: app.name });
    case 'unknown':
      return tf('device.mic_routes.unknown', { app: app.name });
    default:
      // 后端新增了本界面不认识的形态：宁可不显示，也不猜。
      return null;
  }
}

export function deriveMicRoutes(facts: MicRoutingFactsDto | null): MicRoutingView {
  if (!facts) return { kind: 'loading', rows: [] };
  if (!facts.readable) {
    return { kind: 'unreadable', rows: [], note: t('device.mic_routes.unreadable') };
  }
  const rows: MicRouteRow[] = [];
  facts.apps.forEach((app, i) => {
    const text = rowText(app);
    if (text) rows.push({ key: `${app.name}:${i}`, name: app.name, state: app.state, text });
  });
  if (facts.apps.length === 0) {
    return { kind: 'empty', rows: [], note: t('device.mic_routes.empty') };
  }
  return { kind: 'rows', rows };
}
