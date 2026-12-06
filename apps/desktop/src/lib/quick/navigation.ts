// 主窗口路由（07 §C-19 / G21，唯一定义）：`home | hist | hist/minutes | settings[/adv[/<section>]] | settings/sub/<id>`。
// 票 24：左栏三项「设备状态 / 历史记录 / 设置」；设备状态 = `home`。独立体检页（旧 `status`）已删除：
// 旧 `status` / `prep` 深链一律解析为 `home`（不再有独立页），后端旧落点不会把用户挡在门外。
// 票 16（D3）：设置页只有两层——
//   `settings` = 默认单页三组（语言与翻译 / 说话方式 / 更多）；
//   `settings/adv` = 高级设置内部页，固定六分区 `link-cloud` / `local` / `memory` / `subtitle` / `keys` / `general`（无标签条）；
//   `settings/sub/<id>` = 常用方案 / 术语表 / 常用语 / 麦克风指引 / 关于。
// 旧 6 标签与旧 14 子页深链一律归一到最接近的有效页（不 404）：
//   `settings/keys` → `settings/adv/keys`，`settings/subtitle*` → `settings/adv/subtitle`，
//   `settings?section=link-cloud` → `settings/adv/link-cloud`，`settings/translate|speak|voice` → `settings`；
//   云端 / 能力 / 模型等旧高级分区 → 本页能完成对应操作的页（云端分区 / 设备状态 / 更多）。
// 路由值 = 去掉前导 `#/` 的字符串（`quick_open_main{route}`、`quick://open` 一律不带 `#/`）；主窗口真相源 = `location.hash`，
// 窗内导航写 `location.hash = '#/' + route`，`hashchange` 驱动页面。
import { isSettingsSubpage, SUBPAGES, type SettingsSubpageId } from '$lib/settings/types';

export type MainPageId = 'home' | 'hist' | 'settings';

/** 高级设置固定六分区（主窗口 §4.6.6 / 票 24）。 */
export const ADV_SECTIONS = ['link-cloud', 'local', 'memory', 'subtitle', 'keys', 'general'] as const;
export type AdvSection = (typeof ADV_SECTIONS)[number];

/** 设置页只有「默认单页」与「高级设置」两种；`adv` 是唯一内部页。 */
export const SETTINGS_TABS = ['adv'] as const;
export type SettingsTab = (typeof SETTINGS_TABS)[number];

export interface MainRoute {
  page: MainPageId;
  /** 仅 hist：`minutes` = 纪要标签。 */
  sub: 'minutes' | null;
  /** 仅 settings：`adv` = 高级设置内部页；null = 默认单页。 */
  tab: SettingsTab | null;
  /** 设置页分区：默认页只认 `more`；高级页只认六分区之一。 */
  section: string | null;
  /** 仅 hist：`hist?session=<id>` 直达并选中某一场（FT-106 菜单「本场已保存 · 查看」）。 */
  session: number | null;
  /** 设置二级页（票 32）：`settings/sub/<id>`；非 null 时左栏照常显示，内容区给「返回设置」。 */
  subpage: SettingsSubpageId | null;
  /**
   * `home?focus=<target>`（spec/ipc/09 定位参数，F-P2-10 / 票 A4）或
   * `settings/sub/models?focus=<models-listen|models-speak|models-helper>`（票 08 深链）。
   * 主窗口滚到该行/组并短暂高亮（≈2 秒）；未识别的值只导航、不滚动、不报错。
   */
  focus: string | null;
}

const isAdvSection = (s: string): s is AdvSection => (ADV_SECTIONS as readonly string[]).includes(s);
const isAdvPage = (s: string): boolean => s === 'adv' || s === 'advanced';

const route = (page: MainPageId, over: Partial<MainRoute> = {}): MainRoute => ({
  page,
  sub: null,
  tab: null,
  section: null,
  session: null,
  subpage: null,
  focus: null,
  ...over,
});

/** 旧高级分区 → 最接近的有效页。分区已不在新页里，但不让深链 404。 */
function legacyAdvTarget(section: string): MainRoute {
  if (isAdvSection(section)) return route('settings', { tab: 'adv', section });
  switch (section) {
    case 'hotkeys':
    case 'temp':
    case 'phrase':
      return route('settings', { tab: 'adv', section: 'keys' });
    case 'content':
    case 'look':
    case 'position':
    case 'speakers':
      return route('settings', { tab: 'adv', section: 'subtitle' });
    case 'cloud':
      return route('settings', { tab: 'adv', section: 'link-cloud' });
    case 'auto':
      // 旧「能力与设备」分区已并入本机服务（票 24）。
      return route('settings', { tab: 'adv', section: 'local' });
    case 'more':
      return route('settings', { section: 'more' });
    case 'about':
      return route('settings', { subpage: 'about' });
    case 'devices':
      return route('settings', { section: 'more' });
    case 'capability':
    case 'diagnostics':
    case 'downloads':
      // 能力清单与模型下载都在设备状态页（主窗口 §4.8 / §2.2）；不在设置里另开页。
      return route('home');
    default:
      // 其余旧分区（隐私 / 备份 / 会议检测 / 卸载 / 用量等）源层不做，回默认设置页。
      return route('settings');
  }
}

/** 旧 14 子页 → 最接近的有效页。 */
function legacySubTarget(sub: string): MainRoute {
  switch (sub) {
    case 'terms':
    case 'phrases':
    case 'mic-guide':
    case 'about':
      return route('settings', { subpage: sub as SettingsSubpageId });
    case 'scenes':
      // 票 25：旧「管理场景…」落点 `settings/scenes` 归一到新二级页，菜单不再把用户丢回设置首屏。
      return route('settings', { subpage: 'scenes' });
    case 'hotwords':
      return route('settings', { subpage: 'terms' });
    case 'overlay':
    case 'speakers':
      return route('settings', { tab: 'adv', section: 'subtitle' });
    case 'hotkeys':
      return route('settings', { tab: 'adv', section: 'keys' });
    case 'voice':
      // 声音选择在首页 / 面板设备组（主窗口 §4.6.2），设置页不再保留声音页。
      return route('home');
    case 'models':
      // 票 08：模型页是二级页；旧 `settings/models` 深链不再回首页。
      return route('settings', { subpage: 'models' });
    case 'diagnostics':
      return route('home');
    case 'auto':
      return route('settings', { tab: 'adv', section: 'local' });
    default:
      // ai / usage / history / uninstall：内容已收口（源层不做或已迁移），回默认设置页。
      return route('settings');
  }
}

/** 载荷是路由字符串（后端事件 / `location.hash`），也兼容 `{window, route}` 对象（QuickOpen）。带/不带 `#/` 均可。 */
export function parseRoute(payload: unknown): MainRoute | null {
  let raw =
    typeof payload === 'string'
      ? payload
      : payload && typeof payload === 'object' && typeof (payload as { route?: unknown }).route === 'string'
        ? (payload as { route: string }).route
        : '';
  raw = raw.trim().replace(/^#?\/?/, '');
  const q = raw.indexOf('?');
  const query = q >= 0 ? raw.slice(q + 1) : '';
  const path = (q >= 0 ? raw.slice(0, q) : raw).replace(/\/+$/, '');
  const params = new URLSearchParams(query);
  const rawSession = params.get('session');
  const session = rawSession && /^\d+$/.test(rawSession) ? Number(rawSession) : null;
  const rawFocus = (params.get('focus') ?? '').trim();
  const focus = rawFocus !== '' ? rawFocus : null;
  const seg = path.split('/');
  const head = seg[0] ?? '';
  if (head === 'home' || head === 'meeting') {
    // `focus` 只解析不校验（未识别的值由主窗口忽略，仍完成导航）；空串按未给处理。
    return seg.length === 1 ? route('home', { focus }) : null;
  }
  if (head === 'hist' || head === 'history' || head === 'minutes') {
    const rest = head === 'minutes' ? 'minutes' : (seg[1] ?? '');
    if (seg.length > 2 || (head === 'minutes' && seg.length > 1)) return null;
    if (rest === 'minutes') return route('hist', { sub: 'minutes' });
    return rest === '' ? route('hist', { session }) : null;
  }
  if (head === 'status' || head === 'prep') return seg.length === 1 ? route('home') : null;
  if (head === 'settings') {
    const second = seg[1];
    if (second === undefined) {
      // 默认设置页的可寻址锚点：`more`（二级页返回原位置）；`link-cloud` 是云端「去设置」的外对深链；
      // `lang-pack` 是字幕横幅「下载语言包」的深链（票 19 PACK：打开纯本地配置并定位语言包行）。
      const section = params.get('section');
      if (section === 'link-cloud') return route('settings', { tab: 'adv', section: 'link-cloud' });
      return route('settings', { section: section === 'more' || section === 'lang-pack' ? section : null });
    }
    // 设置二级页 `settings/sub/<terms|phrases|mic-guide|about>`；`focus` 让落点高亮同一行（票 21）。
    if (second === 'sub') {
      const id = seg[2];
      if (seg.length === 3 && id === 'shortcuts') return route('settings', { tab: 'adv', section: 'keys' });
      if (seg.length === 3 && id && isSettingsSubpage(id)) return route('settings', { subpage: id, focus });
      return null;
    }
    // 高级设置内部页：`settings/adv[/<section>]`；后端旧落点 `settings/advanced` 同一页。
    if (isAdvPage(second)) {
      const section = seg.slice(2).join('/');
      if (section === '') return route('settings', { tab: 'adv' });
      return legacyAdvTarget(section);
    }
    // 旧标签深链：快捷键 / 字幕归到高级设置对应分区（票 16）。
    if (second === 'keys') return route('settings', { tab: 'adv', section: 'keys' });
    if (second === 'subtitle') return route('settings', { tab: 'adv', section: 'subtitle' });
    // 旧「翻译与语言」标签整页收口；其中热词小节仍在术语表二级页里有等价入口。
    if (second === 'translate') return seg[2] === 'hotwords' ? route('settings', { subpage: 'terms' }) : route('settings');
    if (second === 'speak') return route('settings');
    if (second === 'voice') return route('home');
    // 旧 14 子页（`settings/<子页>`）：归一到最接近的有效页。
    if (seg.length === 2 && (SUBPAGES as readonly string[]).includes(second)) return legacySubTarget(second);
  }
  return null;
}

/** 路由 → 规范字符串（不带 `#/`）。 */
export function routeString(r: MainRoute): string {
  if (r.page === 'hist') {
    if (r.sub === 'minutes') return 'hist/minutes';
    return r.session !== null ? `hist?session=${r.session}` : 'hist';
  }
  if (r.page === 'settings') {
    if (r.subpage) return `settings/sub/${r.subpage}${r.focus ? `?focus=${encodeURIComponent(r.focus)}` : ''}`;
    if (r.tab === 'adv') return r.section ? `settings/adv/${r.section}` : 'settings/adv';
    return r.section === 'more' || r.section === 'lang-pack' ? `settings?section=${r.section}` : 'settings';
  }
  return r.focus ? `home?focus=${encodeURIComponent(r.focus)}` : 'home';
}

export const routeHash = (r: MainRoute): string => `#/${routeString(r)}`;

/** 主窗口导航：写 `location.hash`（`replace` = 标签切换，不堆历史）。已在该 hash 时不重复写，由调用方直接渲染。 */
export function navigateHash(r: MainRoute, replace = false): void {
  const h = routeHash(r);
  if (typeof location === 'undefined' || location.hash === h) return;
  if (replace) location.replace(h);
  else location.hash = h;
}

/** 当前 `location.hash` 解析；无 hash 或无法识别 = 首页。 */
export function currentRoute(): MainRoute {
  return (typeof location !== 'undefined' ? parseRoute(location.hash) : null) ?? route('home');
}
