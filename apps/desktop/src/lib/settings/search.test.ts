// 票 08 / 票 16 / 票 24：设置搜索能定位中文界面词、英文词与服务商名；每个结果都必须有落地目标（无死链）。
// 索引只覆盖当前实际挂载的页面：默认单页 + 高级设置六分区（云端 / 本机 / 会话记忆 / 字幕与识别 / 快捷键 / 通用）。
import { describe, expect, it } from 'vitest';
import { SEARCH_INDEX, searchSettings } from './search';

const targets = (q: string) => searchSettings(q).map((e) => e.route ?? e.target);

describe('设置搜索', () => {
  it('服务商名直达：豆包 / Doubao / Gemini（云端技术项落在高级设置）', () => {
    expect(targets('豆包')).toContain('set-cloud-provider');
    expect(targets('豆包')).toContain('capability-matrix');
    expect(targets('Doubao')).toContain('glossary-projection');
    expect(targets('Gemini')).toContain('set-cloud-auth');
    for (const target of ['set-cloud-provider', 'capability-matrix', 'set-cloud-auth']) {
      const entry = SEARCH_INDEX.find((e) => e.target === target)!;
      expect(entry.tab, target).toBe('adv');
      expect(entry.expandChain, target).toContain('set-adv-link-cloud');
    }
  });

  it('中文界面词与英文词都能命中（字幕显示落高级设置 · 字幕外观分区）', () => {
    expect(targets('字号')).toContain('set-subtitle-font-size');
    expect(targets('subtitle')).toContain('set-subtitle-font-size');
    expect(targets('词表')).toContain('glossary-projection');
    expect(targets('api key')).toContain('set-lang-config-text');
    // 票 09：系统翻译兜底已移入弹框，搜索不再索引弹框内行，仍应落到承载它的配置入口。
    const fallbackHits = targets('兜底');
    expect(
      fallbackHits.includes('set-lang-config-local') || fallbackHits.includes('set-lang-config-text'),
    ).toBe(true);
    const entry = SEARCH_INDEX.find((e) => e.target === 'set-subtitle-font-size')!;
    expect(entry.tab).toBe('adv');
    expect(entry.expandChain).toContain('set-adv-subtitle');
  });

  it('「方案 / 本地 / 云端」都落到高级设置的云端分区（D3）', () => {
    for (const q of ['方案', '本地', '云端']) {
      expect(targets(q), q).toContain('set-cloud-provider');
    }
  });

  it('P2-5：同网络看字幕可被「同网络 / 字幕 / 扫码 / 手机 / 局域网」搜到（动态标题行显式登记）', () => {
    for (const q of ['同网络', '扫码', '手机', '局域网', 'lan', '打开同网络看字幕', '关闭同网络看字幕']) {
      expect(targets(q), q).toContain('set-more-lan');
    }
    const entry = SEARCH_INDEX.find((e) => e.target === 'set-more-lan')!;
    expect(entry.tab).toBe('simple');
  });

  it('空查询无结果；多词是 AND', () => {
    expect(searchSettings('   ')).toEqual([]);
    const r = searchSettings('Gemini 认证');
    expect(r.map((e) => e.target)).toContain('set-cloud-auth');
    expect(searchSettings('豆包 字号')).toEqual([]);
  });

  it('每条索引都有真实落地目标：target 与 route 恰有其一', () => {
    for (const e of SEARCH_INDEX) {
      const hasTarget = typeof e.target === 'string' && e.target !== '';
      const hasRoute = typeof e.route === 'string' && e.route !== '';
      expect(hasTarget !== hasRoute, e.label).toBe(true);
      expect(e.keywords.length, e.label).toBeGreaterThan(0);
    }
  });

  it('票 16 / 票 24：索引覆盖高级六分区，旧 6 标签里未挂载的控件不再给死链', () => {
    const find = (target: string) => SEARCH_INDEX.find((e) => e.target === target);
    const cases: Array<[string, 'simple' | 'adv']> = [
      ['set-lang-methods', 'simple'],
      ['set-lang-config-local', 'simple'],
      ['set-lang-config-text', 'simple'],
      ['set-lang-config-cloud', 'simple'],
      ['set-subtitle-bar-font', 'adv'],
      ['set-keys-temp-confirm_send', 'adv'],
    ];
    for (const [target, tab] of cases) {
      const e = find(target);
      expect(e, target).toBeDefined();
      expect(e?.tab, target).toBe(tab);
    }
    // 旧 translate / voice / adv 标签已不挂载；票 09 把语言配置移入弹框：这些行都不索引（点不到的东西不出现）。
    for (const target of [
      'set-voice-dbfs',
      'set-adv-jitter',
      'set-adv-capability',
      'set-lang-sysmt-status',
      'set-translate-mix',
      'set-translate-sysmt-fallback',
      'set-lang-key',
      'set-lang-provider',
    ]) {
      expect(find(target), target).toBeUndefined();
    }
  });

  it('票 24：高级六分区的新行都能搜到，并带正确的分区展开链；备份面板有入口', () => {
    const find = (target: string) => SEARCH_INDEX.find((e) => e.target === target);
    const cases: Array<[string, string]> = [
      ['set-adv-local-never-cloud', 'set-adv-local'],
      ['set-adv-local-memory', 'set-adv-local'],
      ['set-adv-memory-bg-fixed', 'set-adv-memory'],
      ['set-adv-memory-ctx', 'set-adv-memory'],
      ['set-adv-general-sleep', 'set-adv-general'],
      ['set-adv-subtitle-uncertain', 'set-adv-subtitle'],
    ];
    for (const [target, fold] of cases) {
      const e = find(target);
      expect(e, target).toBeDefined();
      expect(e?.tab, target).toBe('adv');
      expect(e?.expandChain, target).toContain(fold);
    }
    expect(targets('上下文')).toContain('set-adv-memory-ctx');
    const backup = find('backup-panel');
    expect(backup?.tab).toBe('adv');
    expect(backup?.expandChain).toContain('set-adv-general');
    expect(targets('备份')).toContain('backup-panel');
  });

  it('票 09：搜索「本机模型」只命中二级页入口，不索引页内行', () => {
    const hits = searchSettings('本机模型');
    const routes = hits.map((h) => h.route);
    expect(routes).toContain('settings/sub/models');
    expect(routes.filter((r) => r === 'settings/sub/models')).toHaveLength(1);
    expect(hits.every((h) => h.route === 'settings/sub/models')).toBe(true);
  });

  it('票 74：用自动生成的标题也能命中并带所在分区', () => {
    for (const target of ['set-lang-config-text', 'set-subtitle-bar-font', 'set-keys-temp-confirm_send']) {
      const entry = SEARCH_INDEX.find((e) => e.target === target)!;
      const hits = searchSettings(entry.label);
      expect(hits.some((h) => h.target === target && h.tab === entry.tab), `${target} / ${entry.label}`).toBe(true);
    }
  });
});
