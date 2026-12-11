import { afterEach, describe, expect, it } from 'vitest';
import { SUBPAGES } from '$lib/settings/types';
import { ADV_SECTIONS, SETTINGS_TABS, currentRoute, navigateHash, parseRoute, routeHash, routeString } from './navigation';

const R = (page: string, over: Record<string, unknown> = {}) => ({ page, sub: null, tab: null, section: null, session: null, subpage: null, focus: null, ...over });

afterEach(() => {
  location.hash = '';
});

describe('主窗口路由解析（07 §C-19 / G21）', () => {
  it('新路由全集（票 16 / 票 24：settings 只有默认单页 / 高级六分区 / 四个二级页）', () => {
    expect(parseRoute('home')).toEqual(R('home'));
    expect(parseRoute('hist')).toEqual(R('hist'));
    expect(parseRoute('hist/minutes')).toEqual(R('hist', { sub: 'minutes' }));
    // 票 24：独立体检页删除；旧 status / prep 深链一律归一到设备状态（home），旧后端落点不报错
    expect(parseRoute('status')).toEqual(R('home'));
    expect(parseRoute('status?selftest=run')).toEqual(R('home'));
    expect(parseRoute('prep')).toEqual(R('home'));
    expect(parseRoute('prep?selftest=run')).toEqual(R('home'));
    expect(parseRoute('settings')).toEqual(R('settings'));
    expect(SETTINGS_TABS).toEqual(['adv']);
    expect(parseRoute('settings/adv')).toEqual(R('settings', { tab: 'adv' }));
    for (const section of ADV_SECTIONS) {
      expect(parseRoute(`settings/adv/${section}`)).toEqual(R('settings', { tab: 'adv', section }));
    }
    // 票 32：二级页与返回「更多」组的锚点；票 25：常用方案（场景/预设）也挂二级页；票 16：快捷键只在高级设置 · 快捷键分区。
    for (const id of ['terms', 'phrases', 'models', 'mic-guide', 'about', 'scenes']) {
      expect(parseRoute(`settings/sub/${id}`)).toEqual(R('settings', { subpage: id }));
    }
    // 票 08：声音槽「去下载」深链定位模型页分组并高亮。
    expect(parseRoute('settings/sub/models?focus=models-speak')).toEqual(
      R('settings', { subpage: 'models', focus: 'models-speak' }),
    );
    expect(parseRoute('settings/sub/shortcuts')).toEqual(R('settings', { tab: 'adv', section: 'keys' }));
    expect(parseRoute('settings?section=more')).toEqual(R('settings', { section: 'more' }));
    // 票 19：PACK 横幅「下载语言包」直达默认设置页的语言包弹框。
    expect(parseRoute('settings?section=lang-pack')).toEqual(R('settings', { section: 'lang-pack' }));
    // 票 22 / 票 16：云端组的可寻址锚点（首页「去配置」/ 字幕窗「去填写 Key」）归一到高级设置云端分区。
    expect(parseRoute('settings?section=link-cloud')).toEqual(R('settings', { tab: 'adv', section: 'link-cloud' }));
    expect(parseRoute('settings/sub/nope')).toBeNull();
  });

  it('带/不带 #/ 都能解析（location.hash 与 quick://open 同一套）', () => {
    expect(parseRoute('#/prep?selftest=run')).toEqual(R('home'));
    expect(parseRoute('#/settings/keys')).toEqual(R('settings', { tab: 'adv', section: 'keys' }));
    expect(parseRoute('/home')).toEqual(R('home'));
  });

  it('旧 status / prep 的查询串不再产生独立页或自测入口', () => {
    expect(parseRoute('status?selftest=nope&x=1')).toEqual(R('home'));
    expect(parseRoute('status?x=1&selftest=run')).toEqual(R('home'));
    expect(parseRoute('home?selftest=run')).toEqual(R('home'));
  });

  it('定位参数 focus（spec/ipc/09 / 票 A4）：home 携带原值；空串按未给；其余查询串忽略', () => {
    expect(parseRoute('home?focus=listen_source')).toEqual(R('home', { focus: 'listen_source' }));
    expect(parseRoute('home?focus=mic&x=1')).toEqual(R('home', { focus: 'mic' }));
    expect(parseRoute('home?focus=')).toEqual(R('home'));
    expect(parseRoute('home?focus=nope')).toEqual(R('home', { focus: 'nope' }));
    expect(parseRoute('hist?focus=mic')).toEqual(R('hist'));
  });

  it('旧值兼容：meeting→home、history→hist、history/minutes|minutes→hist/minutes', () => {
    expect(parseRoute('meeting')).toEqual(R('home'));
    expect(parseRoute('history')).toEqual(R('hist'));
    expect(parseRoute('history/minutes')).toEqual(R('hist', { sub: 'minutes' }));
    expect(parseRoute('minutes')).toEqual(R('hist', { sub: 'minutes' }));
  });

  it('旧标签深链：keys / subtitle 归到高级分区，translate / speak 回默认单页，voice 回设备状态', () => {
    expect(parseRoute('settings/keys')).toEqual(R('settings', { tab: 'adv', section: 'keys' }));
    expect(parseRoute('settings/subtitle')).toEqual(R('settings', { tab: 'adv', section: 'subtitle' }));
    expect(parseRoute('settings/translate')).toEqual(R('settings'));
    expect(parseRoute('settings/speak')).toEqual(R('settings'));
    expect(parseRoute('settings/voice')).toEqual(R('home'));
  });

  it('旧高级分区：云端 / 本机 / 热键 / 字幕外观各有归一处；体检 / 模型等回设备状态', () => {
    expect(parseRoute('settings/adv/cloud')).toEqual(R('settings', { tab: 'adv', section: 'link-cloud' }));
    expect(parseRoute('settings/adv/auto')).toEqual(R('settings', { tab: 'adv', section: 'local' }));
    expect(parseRoute('settings/adv/hotkeys')).toEqual(R('settings', { tab: 'adv', section: 'keys' }));
    expect(parseRoute('settings/adv/look')).toEqual(R('settings', { tab: 'adv', section: 'subtitle' }));
    expect(parseRoute('settings/adv/speakers')).toEqual(R('settings', { tab: 'adv', section: 'subtitle' }));
    expect(parseRoute('settings/adv/more')).toEqual(R('settings', { section: 'more' }));
    expect(parseRoute('settings/adv/about')).toEqual(R('settings', { subpage: 'about' }));
    expect(parseRoute('settings/adv/devices')).toEqual(R('settings', { section: 'more' }));
    for (const old of ['capability', 'diagnostics', 'downloads']) {
      expect(parseRoute(`settings/adv/${old}`), old).toEqual(R('home'));
    }
    // 源层不做的旧分区（隐私 / 备份 / 会议检测 / 卸载 / 用量 / 场景…）回默认设置页，不 404。
    for (const old of ['privacy', 'backup', 'meeting', 'uninstall', 'usage', 'scenes']) {
      expect(parseRoute(`settings/adv/${old}`), old).toEqual(R('settings'));
    }
    // 后端旧落点 `settings/advanced` 与 `settings/adv` 同一页。
    expect(parseRoute('settings/advanced')).toEqual(R('settings', { tab: 'adv' }));
  });

  it('旧 14 子页落到最接近的有效页（不 404）', () => {
    const expectMap: Record<(typeof SUBPAGES)[number], ReturnType<typeof R>> = {
      ai: R('settings'),
      scenes: R('settings', { subpage: 'scenes' }),
      voice: R('home'),
      overlay: R('settings', { tab: 'adv', section: 'subtitle' }),
      hotkeys: R('settings', { tab: 'adv', section: 'keys' }),
      hotwords: R('settings', { subpage: 'terms' }),
      phrases: R('settings', { subpage: 'phrases' }),
      history: R('settings'),
      models: R('settings', { subpage: 'models' }),
      speakers: R('settings', { tab: 'adv', section: 'subtitle' }),
      diagnostics: R('home'),
      auto: R('settings', { tab: 'adv', section: 'local' }),
      usage: R('settings'),
      uninstall: R('settings'),
    };
    for (const sub of SUBPAGES) {
      expect(parseRoute(`settings/${sub}`), sub).toEqual(expectMap[sub]);
    }
  });

  it('兼容 QuickOpen 对象形状（样例 quick_open.json）', () => {
    expect(parseRoute({ window: 'main', route: 'settings/scenes' })).toEqual(R('settings', { subpage: 'scenes' }));
    expect(parseRoute({ window: 'main', route: 'settings/keys' })).toEqual(R('settings', { tab: 'adv', section: 'keys' }));
  });

  it('未知或非法载荷返回 null（调用方只打开主窗口，不报错）', () => {
    for (const bad of ['settings/nope', '', 'diag', 'foo', 'home/x', 'hist/foo', 'prep/x', 'status/x', 42, null, undefined, {}]) {
      expect(parseRoute(bad)).toBeNull();
    }
  });

  it('routeString 与 parseRoute 往返一致（只写 canonical）', () => {
    for (const s of [
      'home',
      'home?focus=listen_source',
      'hist',
      'hist?session=7',
      'hist/minutes',
      'settings',
      'settings/adv',
      'settings/adv/link-cloud',
      'settings/adv/keys',
      'settings/adv/subtitle',
      'settings/sub/terms',
      'settings/sub/phrases',
      'settings/sub/models',
      'settings/sub/models?focus=models-speak',
      'settings/sub/mic-guide',
      'settings/sub/about',
      'settings/sub/scenes',
      'settings?section=more',
      'settings?section=lang-pack',
    ]) {
      const r = parseRoute(s);
      expect(r && routeString(r), s).toBe(s);
    }
  });
});

describe('location.hash 路由机制', () => {
  it('navigateHash 写 hash，currentRoute 读回；无 hash / 无法识别 = 首页', () => {
    expect(currentRoute().page).toBe('home');
    navigateHash(parseRoute('prep?selftest=run')!);
    expect(location.hash).toBe('#/home');
    expect(currentRoute()).toEqual(R('home'));
    location.hash = '#/whatever';
    expect(currentRoute().page).toBe('home');
  });

  it('routeHash 写 canonical（旧 keys 深链变高级设置）；同一 hash 不重复写（不堆历史）', () => {
    const r = parseRoute('settings/keys')!;
    expect(routeHash(r)).toBe('#/settings/adv/keys');
    navigateHash(r);
    const len = history.length;
    navigateHash(r);
    expect(history.length).toBe(len);
  });
});
