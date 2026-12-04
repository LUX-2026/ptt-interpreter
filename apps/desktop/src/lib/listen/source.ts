// 听源（ADR-0023 / 票 A4）的只读派生与写入 patch。
// 唯一真值是配置 `link.listen.source`（system|room|both）与 `link.listen.room_mic`（输入设备 UID）。
// 首页与面板共用本模块 + `ListenSource.svelte`，不复制第二份本地状态（红线 12）。
import { cfgStr } from '$lib/home/logic';

export type ListenSource = 'system' | 'room' | 'both';

export interface ListenSourceView {
  source: ListenSource;
  /** 房间麦输入设备 UID；null = 未选（不回落系统默认输入）。 */
  roomMic: string | null;
}

export const DEFAULT_LISTEN_SOURCE: ListenSource = 'system';

export function asListenSource(v: unknown): ListenSource {
  return v === 'room' || v === 'both' ? v : 'system';
}

/** 从完整配置快照读听源；缺省 = 系统声音（schema default，不写迁移）。 */
export function readListenSource(raw: Record<string, unknown> | null): ListenSourceView {
  const room = cfgStr(raw, 'link.listen.room_mic');
  return {
    source: asListenSource(cfgStr(raw, 'link.listen.source')),
    roomMic: room !== null && room.trim() !== '' ? room : null,
  };
}

/** 只写听源；房间麦键不出现（JSON merge patch 保留原值）。 */
export function listenSourcePatch(next: ListenSource): Record<string, unknown> {
  return { link: { listen: { source: next } } };
}

/** 只写房间麦 UID；null = 未选。 */
export function roomMicPatch(uid: string | null): Record<string, unknown> {
  return { link: { listen: { room_mic: uid } } };
}

/** room/both 下麦克风由旁听占用：发言整组不可用（判定在状态机，界面只如实置灰）。 */
export function speakBlockedByListenSource(source: ListenSource): boolean {
  return source !== 'system';
}

/** 设备行是否可用：已选 UID 必须仍在本机输入设备清单里（不按名称、不回落默认输入）。 */
export function roomMicAvailable(
  roomMic: string | null,
  inputs: readonly { readonly uid?: string }[] | null | undefined,
): boolean {
  if (roomMic === null) return false;
  return (inputs ?? []).some((d) => d.uid === roomMic);
}

/**
 * `both` 下房间腿失效时系统腿照常，行上如实写「只听电脑声音」：房间麦未选 / UID 已不在设备清单，
 * 或后端 `tray_state.room_leg` 报告运行时失效（权限被拒 / 设备丢失 / 打开失败，N-1293）。
 * `room` 整条旁听依赖房间麦，失效不是「只听电脑声音」，不降级成这一句。
 */
export function onlySystemLeg(
  source: ListenSource,
  roomMic: string | null,
  inputs: readonly { readonly uid?: string }[] | null | undefined,
  runtimeFailed = false,
): boolean {
  return source === 'both' && (runtimeFailed || !roomMicAvailable(roomMic, inputs));
}

/** 听源错误出口的落点参数（`quick_open_main` 的 `focus`，spec/ipc/09）：滚到听源/房间麦克风行并短暂高亮。 */
export const LISTEN_SOURCE_FOCUS = 'listen_source';
export const LISTEN_SOURCE_ROUTE = `home?focus=${LISTEN_SOURCE_FOCUS}`;
export const LISTEN_SOURCE_ROW_SELECTOR = '[data-listen-source-row]';

/** 自动切换默认输入还原失败的落点（spec/ipc/09 `focus`）：设备状态页设备组的输入设备行。 */
export const INPUT_DEVICE_FOCUS = 'input_device';
export const INPUT_DEVICE_ROUTE = `home?focus=${INPUT_DEVICE_FOCUS}`;
export const INPUT_DEVICE_ROW_SELECTOR = '[data-device-input-row]';

/** 引导完成页「打开主窗口试一试」的落点（spec/ipc/09 `focus`，票 29）：首页说组的发言方式 / 试说入口。 */
export const SPEAK_FOCUS = 'speak';
export const SPEAK_ROUTE = `home?focus=${SPEAK_FOCUS}`;
export const SPEAK_ROW_SELECTOR = '[data-testid="speak-mode-row"]';

/** 滚到锚点行、聚焦行内控件并短暂高亮（≈2 秒）；行不在时返回 false（只完成导航，不报错）。 */
function focusAnchorRow(row: HTMLElement | null, control: string): boolean {
  if (!row) return false;
  row.scrollIntoView?.({ block: 'center' });
  row.dataset.flash = '1';
  row.querySelector<HTMLElement>(control)?.focus();
  setTimeout(() => {
    delete row.dataset.flash;
  }, 2000);
  return true;
}

/** 错误横幅「去设备状态 / 重新选择」：滚到该行、聚焦听源下拉并短暂高亮（≈2 秒）。 */
export function focusListenSourceRow(focus: string | null, doc: Document | null = typeof document === 'undefined' ? null : document): boolean {
  if (focus !== LISTEN_SOURCE_FOCUS || doc === null) return false;
  return focusAnchorRow(doc.querySelector<HTMLElement>(LISTEN_SOURCE_ROW_SELECTOR), '[data-testid="listen-source-select"]');
}

/** `E_AUTO_DEFAULT_RESTORE` 的「重新选择」：滚到输入设备行、聚焦输入设备下拉并短暂高亮（≈2 秒）。 */
export function focusInputDeviceRow(focus: string | null, doc: Document | null = typeof document === 'undefined' ? null : document): boolean {
  if (focus !== INPUT_DEVICE_FOCUS || doc === null) return false;
  return focusAnchorRow(doc.querySelector<HTMLElement>(INPUT_DEVICE_ROW_SELECTOR), '[data-testid="device-input-select"]');
}

/**
 * 引导「打开主窗口试一试」：滚到说组发言方式行并短暂高亮；有试说卡时聚焦「按住说话」按钮，
 * 否则聚焦发言方式单选（自动 / 关闭时试说卡不出现）。行不在时只完成导航，不报错。
 */
export function focusSpeakRow(focus: string | null, doc: Document | null = typeof document === 'undefined' ? null : document): boolean {
  if (focus !== SPEAK_FOCUS || doc === null) return false;
  const row = doc.querySelector<HTMLElement>(SPEAK_ROW_SELECTOR);
  if (!row) return false;
  const ok = focusAnchorRow(row, '[data-testid="home-speak-mode"] [role="radio"]');
  row
    .closest('[data-testid="group-speak"]')
    ?.querySelector<HTMLElement>('[data-testid="home-try-hold"]')
    ?.focus();
  return ok;
}
