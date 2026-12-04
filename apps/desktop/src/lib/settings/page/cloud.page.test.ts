// 票 08：设置页「云端实时」组——能力矩阵、词表投影上限、认证状态、会话锁定都随真实配置源变化。
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import SettingsShell from '../SettingsShell.svelte';
import { SEARCH_INDEX } from '../search';
import type { ConfigView } from '../types';
import { CLOUD_RANGES } from './cloud.ranges';
import { GEMINI_LIVE_MODEL, GEMINI_TRANSLATE_MODEL } from './cloud.models';
import zh from '$lib/i18n/zh-CN.json';

afterEach(cleanup);

const cfg = (over: Record<string, unknown> = {}): ConfigView => ({
  lang: { mine: 'zh', peer: 'en', per_sentence: false },
  llm: { tasks: { translate: { primary: 'deepseek' } }, backends: {} },
  speak: { mode: 'off', confirm: true },
  hotkeys: {},
  voice: {},
  perf: {},
  devices: {},
  hotwords: {
    peer: [
      { term: 'Zephyr', target: 'Zephyr', misheard: ['zefir'], on: true },
      { term: '理赔', target: 'claim', on: true },
    ],
    mine: [],
  },
  background: { fixed: '保险理赔会议' },
  link: { listen: { scheme: 'local' }, speak: { scheme: 'local' }, cloud: { provider: 'gemini', gemini: { mode: 'translate', auth: 'adc' } } },
  ...over,
});

function setPath(src: ConfigView, path: string, value: unknown): ConfigView {
  const out = structuredClone(src) as Record<string, unknown>;
  const keys = path.split('.');
  let cur: Record<string, unknown> = out;
  for (const k of keys.slice(0, -1)) {
    const next = cur[k];
    if (!next || typeof next !== 'object') cur[k] = {};
    cur = cur[k] as Record<string, unknown>;
  }
  cur[keys[keys.length - 1]!] = value;
  return out;
}

/** 模拟真实写→读：set_config 成功返回一份新配置，外壳以它刷新视图。 */
function mkPatch(base: ConfigView) {
  let cur = base;
  const fn = vi.fn(async (path: string, value: unknown) => {
    cur = setPath(cur, path, value);
    return cur;
  });
  return fn;
}

const renderPage = (over: ConfigView, extra: Record<string, unknown> = {}) => {
  const onPatch = mkPatch(over);
  // D3：云端技术项已下沉到高级设置云端分区；本组测试从该分区进入。
  const utils = render(SettingsShell, { props: { config: over, languages: [], onPatch, tab: 'adv', section: 'link-cloud', ...extra } });
  return { ...utils, onPatch };
};

describe('设置页 · 云端实时', () => {
  it('能力矩阵按服务商·模式分行，不支持的项写「不支持」', () => {
    renderPage(cfg());
    const matrix = screen.getByTestId('capability-matrix');
    expect(within(matrix).getByTestId('cap-row-gemini-translate')).toBeInTheDocument();
    expect(within(matrix).getByTestId('cap-row-doubao-s2t')).toBeInTheDocument();
    const row = within(matrix).getByTestId('cap-row-gemini-translate');
    const noCells = row.querySelectorAll('td[data-cap-state="no"]');
    expect(noCells.length).toBe(3); // 热词 / 会话背景 / 说话人
  });

  it('真实写 provider → 读回新配置：投影从「不支持」变成 200 条，矩阵高亮跟着换', async () => {
    const { onPatch } = renderPage(cfg());
    expect(screen.getByTestId('glossary-proj-summary')).toHaveTextContent('当前服务商不支持术语');

    await fireEvent.change(screen.getByTestId('set-cloud-provider-select'), { target: { value: 'doubao' } });

    await waitFor(() => expect(onPatch).toHaveBeenCalledWith('link.cloud.provider', 'doubao', 'set-cloud-provider'));
    await waitFor(() => expect(screen.getByTestId('glossary-proj-summary')).toHaveTextContent('两个方向合计：将投递 2/200 条'));
    expect(screen.queryByTestId('glossary-ignored')).toBeNull();
    // 豆包运行时没有会议背景字段可投递：预览不得再显示「已投递」，能力矩阵同批标「不支持」+ 来源。
    expect(screen.getByTestId('glossary-background')).toHaveTextContent(zh['glossary.col.background']);
    expect(screen.getByTestId('glossary-background')).not.toHaveTextContent('保险理赔会议');
    expect(screen.getByTestId('glossary-background-unsupported')).toHaveTextContent(
      zh['glossary.proj.background_unsupported'],
    );
    expect(screen.getByTestId('glossary-background-source')).toHaveAttribute('data-evidence', 'documented');
    const doubaoRow = screen.getByTestId('cap-row-doubao-s2s');
    expect(doubaoRow.querySelector('td[data-cap="background"]')).toHaveAttribute('data-cap-state', 'no');
    expect(screen.getByTestId('cap-row-doubao-s2s')).toHaveAttribute('data-highlight', 'true');
    expect(screen.getByTestId('cap-row-gemini-translate')).toHaveAttribute('data-highlight', 'false');
  });

  it('缺目标译名的行必须显式列出「不会发送」+ 原因，并给「去补译名」入口', async () => {
    const onNavigate = vi.fn();
    renderPage(
      cfg({
        hotwords: {
          peer: [
            { term: '有译名', target: 'ok', on: true },
            { term: '只有词', target: '', on: true },
          ],
          mine: [],
        },
      }),
      { onNavigate },
    );
    expect(screen.getByTestId('glossary-proj-summary')).toHaveTextContent('当前服务商不支持术语');
    expect(screen.getAllByTestId(/glossary-ignored-reason-/)[0]).toHaveAttribute('data-reason', 'unsupported');

    // 切到豆包后：只有词的行因缺译名被忽略，原因逐行可见。
    await fireEvent.change(screen.getByTestId('set-cloud-provider-select'), { target: { value: 'doubao' } });
    await waitFor(() => expect(screen.getByTestId('glossary-proj-summary')).toHaveTextContent('两个方向合计：将投递 1/200 条'));
    expect(screen.getByTestId('glossary-ignored-reason-0')).toHaveAttribute('data-reason', 'missing_translation');
    expect(screen.getByTestId('glossary-ignored-reason-0')).toHaveTextContent('缺目标译名');
    expect(screen.getByTestId('glossary-proj-hint')).toHaveTextContent('缺目标译名的行不会发送');
    await fireEvent.click(screen.getByTestId('glossary-fix-translation'));
    expect(onNavigate).toHaveBeenCalledWith('settings/sub/terms');
  });

  it('ADC 未登录显示「未登录」并给可复制的重新登录命令', () => {
    renderPage(cfg(), { cloudStatus: { gemini: { available: false, reason: 'adc_missing' }, doubao: { available: false, reason: 'key_missing' } } });
    expect(screen.getByTestId('set-cloud-auth-state')).toHaveTextContent('未登录');
    expect(screen.getByTestId('set-cloud-adc-command')).toHaveTextContent('gcloud auth application-default login');
  });

  it('会话中链路类热切：服务商可改，说明下一句生效', () => {
    renderPage(cfg(), { sessionRunning: true });
    expect(screen.getByTestId('settings-cloud-lock')).toHaveTextContent('会话进行中，切换在下一句生效');
    expect(screen.getByTestId('set-cloud-provider-select')).not.toBeDisabled();
    expect(screen.getByTestId('applies-set-cloud-provider')).toHaveTextContent('下一句生效');
  });

  it('非会话也标注生效时机：云端行常驻「下一句生效」', () => {
    renderPage(cfg());
    expect(screen.queryByTestId('settings-cloud-lock')).toBeNull();
    expect(screen.getByTestId('applies-set-cloud-provider')).toHaveTextContent('下一句生效');
    expect(screen.getByTestId('applies-set-cloud-auth')).toHaveTextContent('下一句生效');
  });

  it('豆包 App Key 永不回显：已保存只显示「已保存」，不出现真实值输入框', () => {
    renderPage(
      cfg({
        link: {
          listen: { scheme: 'local' },
          speak: { scheme: 'local' },
          cloud: { provider: 'doubao', gemini: { mode: 'translate' }, doubao: { mode: 's2s', app_key: 'secret-app-key' } },
        },
      }),
    );
    expect(screen.getByTestId('set-cloud-doubao-appkey-saved')).toHaveTextContent('已保存');
    const input = screen.queryByTestId('set-cloud-doubao-appkey-input') as HTMLInputElement | null;
    expect(input?.value ?? '').toBe('');
    expect(document.querySelector('input[value="secret-app-key"]')).toBeNull();
  });

  it('搜索「豆包」能定位到云端与能力矩阵', async () => {
    // 票 16：搜索框只在默认设置页；命中高级设置条目时切到高级页（由上层写路由）。
    const onNavigate = vi.fn();
    render(SettingsShell, { props: { config: cfg(), languages: [], onPatch: mkPatch(cfg()), onNavigate } });
    const input = screen.getByTestId('settings-search-input');
    (input as HTMLInputElement).value = '豆包';
    await fireEvent.input(input);
    const hit = await screen.findByTestId('settings-search-hit-capability-matrix');
    expect(hit).toBeInTheDocument();
    await fireEvent.click(hit);
    expect(onNavigate).toHaveBeenCalledWith('settings/adv');
  });

  it('搜索索引每一项都能落到可见 DOM（无死链）：简单页逐条点开，高级页逐条展开分区', async () => {
    // 简单页条目：在默认设置页里逐条点开。
    {
      const onNavigate = vi.fn();
      const simple = render(SettingsShell, { props: { config: cfg(), languages: [], onPatch: mkPatch(cfg()), onNavigate } });
      const input = screen.getByTestId('settings-search-input') as HTMLInputElement;
      for (const entry of SEARCH_INDEX.filter((e) => e.tab === 'simple')) {
        input.value = entry.label;
        await fireEvent.input(input);
        if (entry.route) {
          const routeHit = await screen.findByTestId(`settings-search-hit-route-${entry.label}`);
          await fireEvent.click(routeHit);
          expect(onNavigate, entry.label).toHaveBeenCalledWith(entry.route);
          onNavigate.mockClear();
          continue;
        }
        const hit = await screen.findByTestId(`settings-search-hit-${entry.target}`);
        await fireEvent.click(hit);
        await waitFor(() => expect(screen.getByTestId(entry.target!), entry.label).toBeVisible());
      }
      simple.unmount();
    }
    // D3 / 票 16：云端条目落在高级设置云端分区；分区与分区内的折叠逐层展开后，目标必须真实存在。
    // 豆包专属行由搜索命中时先切服务商（SettingsSearch 组件测试覆盖），这里用当前 Gemini 配置验证其余条目。
    {
      renderPage(cfg());
      for (const entry of SEARCH_INDEX.filter((e) => e.tab === 'adv' && e.target && !e.route && e.provider !== 'doubao')) {
        for (const key of entry.expandChain ?? (entry.expand ? [entry.expand] : [])) {
          const sec = await screen.findByTestId(key);
          const summary = sec.querySelector<HTMLElement>('summary');
          if (summary && !sec.querySelector('details[open]')) await fireEvent.click(summary);
        }
        await waitFor(() => expect(screen.getByTestId(entry.target!), entry.label).toBeVisible(), { timeout: 3000 });
      }
    }
  });
});


describe('设置页 · 云端可配性（批 D）', () => {
  /** 只换 link 段的配置构造：方案 / 服务商 / 凭据按用例给。 */
  function linkCfg(link: Record<string, unknown>): ConfigView {
    return cfg({ link });
  }

  it('票 27：模式 desc 是每个模式一句的对照，不再只列名字', async () => {
    renderPage(
      linkCfg({
        listen: { scheme: 'local' },
        speak: { scheme: 'local' },
        cloud: { provider: 'gemini', gemini: { mode: 'translate', auth: 'adc' } },
      }),
    );
    await fireEvent.click(screen.getByTestId('set-cloud-advanced-summary'));
    const row = await screen.findByTestId('set-cloud-mode');
    expect(row).toHaveTextContent('翻译专用，稳定；不支持术语与会议背景');
    expect(row).toHaveTextContent('Live 通用模式，可注入术语与会议背景；质量与延迟评估中');
    expect(row).toHaveTextContent('语音直接译成另一语言的声音，保留说话人音色');
    expect(row).toHaveTextContent('只出译文文字，不出声音');
  });

  it('live 模式：模型行常驻，空值行内写「通用模式需要填写模型」，填写即写盘', async () => {
    const { onPatch } = renderPage(
      linkCfg({
        listen: { scheme: 'local' },
        speak: { scheme: 'local' },
        cloud: { provider: 'gemini', gemini: { mode: 'live', auth: 'adc', model: '' } },
      }),
    );
    expect(screen.getByTestId('set-cloud-model')).toBeInTheDocument();
    expect(screen.getByTestId('set-cloud-model-missing')).toHaveTextContent('通用模式需要填写模型');
    const input = screen.getByTestId('set-cloud-model-input') as HTMLInputElement;
    await fireEvent.input(input, { target: { value: 'gemini-2.5-flash' } });
    await fireEvent.blur(input);
    await waitFor(() => expect(onPatch).toHaveBeenCalledWith('link.cloud.gemini.model', 'gemini-2.5-flash', 'set-cloud-model'));
  });

  it('translate 模式：模型留空不报缺，说明写明用默认模型', () => {
    renderPage(
      linkCfg({
        listen: { scheme: 'local' },
        speak: { scheme: 'local' },
        cloud: { provider: 'gemini', gemini: { mode: 'translate', auth: 'adc', model: '' } },
      }),
    );
    expect(screen.queryByTestId('set-cloud-model-missing')).toBeNull();
    expect(screen.getByTestId('set-cloud-model').textContent).toContain('留空时「翻译」模式用默认模型');
  });

  it('区域是单选项：旧值显示「不支持」且不可再选，选回 global 即修复', async () => {
    const { onPatch } = renderPage(
      linkCfg({
        listen: { scheme: 'local' },
        speak: { scheme: 'local' },
        cloud: { provider: 'gemini', gemini: { mode: 'translate', auth: 'adc', location: 'us-central1' } },
      }),
    );
    const select = screen.getByTestId('set-cloud-location-select') as HTMLSelectElement;
    const options = Array.from(select.options);
    expect(options.map((o) => o.value)).toEqual(['global', 'us-central1']);
    expect(options[1]?.textContent).toBe('us-central1（不支持）');
    expect(options[1]?.disabled).toBe(true);
    await fireEvent.change(select, { target: { value: 'global' } });
    await waitFor(() => expect(onPatch).toHaveBeenCalledWith('link.cloud.gemini.location', 'global', 'set-cloud-location'));
  });

  it('豆包三行凭据并列：API Key / App Key / Access Key 都有入口，显式保存、永不回显', async () => {
    const { onPatch } = renderPage(
      linkCfg({
        listen: { scheme: 'local' },
        speak: { scheme: 'local' },
        cloud: { provider: 'doubao', doubao: { mode: 's2s' } },
      }),
    );
    for (const id of ['set-cloud-doubao-key', 'set-cloud-doubao-appkey', 'set-cloud-doubao-accesskey']) {
      expect(screen.getByTestId(id)).toBeInTheDocument();
      expect(screen.getByTestId(`${id}-missing`)).toHaveTextContent('还没填 Key');
    }
    const input = screen.getByTestId('set-cloud-doubao-accesskey-input') as HTMLInputElement;
    await fireEvent.input(input, { target: { value: 'secret-access' } });
    // 票 08：失焦不保存。
    await fireEvent.blur(input);
    expect(onPatch).not.toHaveBeenCalled();
    await fireEvent.click(screen.getByTestId('set-cloud-doubao-accesskey-save'));
    await waitFor(() =>
      expect(onPatch).toHaveBeenCalledWith('link.cloud.doubao.access_key', 'secret-access', 'set-cloud-doubao-accesskey'),
    );
    expect(screen.queryByDisplayValue('secret-access')).toBeNull();
  });

  it('票 08：编辑已保存凭据后点「取消」丢弃草稿，失焦也不写', async () => {
    const { onPatch } = renderPage(
      linkCfg({
        listen: { scheme: 'local' },
        speak: { scheme: 'local' },
        cloud: { provider: 'doubao', doubao: { mode: 's2s', access_key: 'saved-key' } },
      }),
    );
    await fireEvent.click(screen.getByTestId('set-cloud-doubao-accesskey-edit'));
    const input = screen.getByTestId('set-cloud-doubao-accesskey-input') as HTMLInputElement;
    await fireEvent.input(input, { target: { value: 'discard-me' } });
    await fireEvent.blur(input);
    expect(onPatch).not.toHaveBeenCalled();
    await fireEvent.click(screen.getByTestId('set-cloud-doubao-accesskey-cancel'));
    expect(onPatch).not.toHaveBeenCalled();
    expect(screen.queryByTestId('set-cloud-doubao-accesskey-input')).toBeNull();
  });

  it('票 08：Gemini Key 失焦不写；点取消丢弃草稿、恢复掩码', async () => {
    const { onPatch } = renderPage(
      cfg({
        link: {
          listen: { scheme: 'local' },
          speak: { scheme: 'local' },
          cloud: { provider: 'gemini', gemini: { mode: 'translate', auth: 'api_key', api_key: '********', project: 'p' } },
        },
      }),
    );
    await fireEvent.click(screen.getByTestId('set-cloud-key-edit'));
    const input = screen.getByTestId('set-cloud-key-input') as HTMLInputElement;
    await fireEvent.input(input, { target: { value: 'discard-me' } });
    await fireEvent.blur(input);
    expect(onPatch).not.toHaveBeenCalled();
    await fireEvent.click(screen.getByTestId('set-cloud-key-cancel'));
    expect(onPatch).not.toHaveBeenCalled();
    expect(screen.getByTestId('set-cloud-key-mask')).toBeInTheDocument();
  });

  it('豆包音色：留空 = 复刻说话人，固定音色只有女声 / 男声两项；选中即写', async () => {
    const { onPatch } = renderPage(
      linkCfg({
        listen: { scheme: 'local' },
        speak: { scheme: 'local' },
        cloud: { provider: 'doubao', doubao: { mode: 's2s', voice: '' } },
      }),
    );
    const select = screen.getByTestId('set-cloud-voice-select') as HTMLSelectElement;
    expect(Array.from(select.options).map((o) => o.textContent)).toEqual(['复刻说话人的音色', '女声', '男声']);
    await fireEvent.change(select, { target: { value: 'zh_female_vv_uranus_bigtts' } });
    await waitFor(() =>
      expect(onPatch).toHaveBeenCalledWith('link.cloud.doubao.voice', 'zh_female_vv_uranus_bigtts', 'set-cloud-voice'),
    );
  });

  it('断线时改用本地：常驻开关，会话中也可改（热更例外）', async () => {
    const { onPatch } = renderPage(cfg(), { sessionRunning: true });
    const sw = screen.getByTestId('set-cloud-fallback-switch');
    expect(sw).not.toBeDisabled();
    await fireEvent.click(sw);
    await waitFor(() => expect(onPatch).toHaveBeenCalledWith('link.cloud.fallback_local', false, 'set-cloud-fallback'));
  });

  it('切服务商：任一方向云端且未同意时先出告知卡；确认先记账后写 provider', async () => {
    const { onPatch } = renderPage(
      linkCfg({
        listen: { scheme: 'cloud' },
        speak: { scheme: 'local' },
        cloud: { provider: 'gemini', consent: { gemini: true, doubao: false }, gemini: { mode: 'translate', auth: 'adc' } },
      }),
    );
    const select = screen.getByTestId('set-cloud-provider-select') as HTMLSelectElement;
    await fireEvent.change(select, { target: { value: 'doubao' } });
    expect(select.value).toBe('gemini');
    expect(onPatch).not.toHaveBeenCalledWith('link.cloud.provider', 'doubao', 'set-cloud-provider');
    const card = screen.getByTestId('set-cloud-consent');
    expect(card.textContent).toContain('会议音频将发送给 豆包');
    expect(screen.getByTestId('set-cloud-consent-cancel').textContent).toBe('取消');

    await fireEvent.click(screen.getByTestId('set-cloud-consent-confirm'));
    await waitFor(() => expect(onPatch).toHaveBeenCalledWith('link.cloud.provider', 'doubao', 'set-cloud-provider'));
    const calls = onPatch.mock.calls.map((c) => [c[0], c[1]]);
    const consentAt = calls.findIndex(([p]) => p === 'link.cloud.consent.doubao');
    const providerAt = calls.findIndex(([p]) => p === 'link.cloud.provider');
    expect(consentAt).toBeGreaterThanOrEqual(0);
    expect(providerAt).toBeGreaterThan(consentAt);
  });

  it('常驻授权：已选云端但未记账时服务商行常驻告知卡，确认 = 补记账', async () => {
    const { onPatch } = renderPage(
      linkCfg({
        listen: { scheme: 'cloud' },
        speak: { scheme: 'local' },
        cloud: { provider: 'gemini', consent: { gemini: false, doubao: false }, gemini: { mode: 'translate', auth: 'adc' } },
      }),
    );
    const card = screen.getByTestId('set-cloud-consent');
    expect(card.textContent).toContain('云端实时已经选了，但还没确认告知，云端不会开始。');
    await fireEvent.click(screen.getByTestId('set-cloud-consent-confirm'));
    await waitFor(() => expect(onPatch).toHaveBeenCalledWith('link.cloud.consent.gemini', true, 'set-cloud-provider'));
  });

  it('常驻授权「改用本地」：已选云端的方向一起写回本地', async () => {
    const { onPatch } = renderPage(
      linkCfg({
        listen: { scheme: 'cloud' },
        speak: { scheme: 'cloud' },
        cloud: { provider: 'gemini', consent: { gemini: false, doubao: false }, gemini: { mode: 'translate', auth: 'adc' } },
      }),
    );
    await fireEvent.click(screen.getByTestId('set-cloud-consent-cancel'));
    await waitFor(() => expect(onPatch).toHaveBeenCalledWith('link.listen.scheme', 'local', 'set-cloud-provider'));
    await waitFor(() => expect(onPatch).toHaveBeenCalledWith('link.speak.scheme', 'local', 'set-cloud-provider'));
  });

  it('搜索切服务商也被闸门拦下：不写 provider，展开云端分区并就地显示告知卡', async () => {
    const base = linkCfg({
      listen: { scheme: 'cloud' },
      speak: { scheme: 'local' },
      cloud: { provider: 'gemini', consent: { gemini: true, doubao: false }, gemini: { mode: 'translate', auth: 'adc' } },
    });
    const onPatch = mkPatch(base);
    function navigate() {
      // 票 16：搜索框在默认设置页；命中高级条目时上层切到高级页（云端分区默认折叠）。
      void utils.rerender({ config: base, languages: [], onPatch, tab: 'adv', onNavigate: navigate });
    }
    const utils = render(SettingsShell, { props: { config: base, languages: [], onPatch, onNavigate: navigate } });
    const input = screen.getByTestId('settings-search-input') as HTMLInputElement;
    input.value = '豆包 Access Key';
    await fireEvent.input(input);
    const hit = await screen.findByTestId('settings-search-hit-set-cloud-doubao-accesskey');
    await fireEvent.click(hit);
    await waitFor(() => expect(screen.getByTestId('set-cloud-consent')).toBeInTheDocument());
    expect(onPatch).not.toHaveBeenCalledWith('link.cloud.provider', 'doubao', 'set-cloud-provider');
    expect(screen.getByTestId('set-cloud-provider-select')).toHaveValue('gemini');
  });
});

describe('设置页 · 云端高级数值（票 81 / 批 D）', () => {
  function cloudCfg(over: Record<string, unknown> = {}): ConfigView {
    return cfg({
      link: {
        listen: { scheme: 'local' },
        speak: { scheme: 'local' },
        cloud: {
          provider: 'gemini',
          keepalive_ms: 5000,
          gemini: { mode: 'translate', auth: 'adc' },
          ...over,
        },
      },
    });
  }

  async function openAdvanced(over: Record<string, unknown> = {}) {
    const utils = renderPage(cloudCfg(over));
    await fireEvent.click(screen.getByTestId('set-cloud-advanced-summary'));
    return utils;
  }

  it('保活间隔越界：保留输入、行内给 schema 范围、配置不变（不夹取）', async () => {
    const { onPatch } = await openAdvanced();
    const input = (await screen.findByTestId('set-cloud-keepalive-input')) as HTMLInputElement;
    const { minimum, maximum } = CLOUD_RANGES.keepalive;
    expect(input.value).toBe('5000');

    const tooBig = String(maximum + 1);
    await fireEvent.change(input, { target: { value: tooBig } });
    expect(onPatch).not.toHaveBeenCalledWith('link.cloud.keepalive_ms', expect.anything(), 'set-cloud-keepalive');
    expect(input.value).toBe(tooBig);
    expect(screen.getByTestId('set-cloud-keepalive-input-error')).toHaveTextContent(`范围 ${minimum}–${maximum}`);

    const tooSmall = String(minimum - 1);
    await fireEvent.change(input, { target: { value: tooSmall } });
    expect(onPatch).not.toHaveBeenCalledWith('link.cloud.keepalive_ms', expect.anything(), 'set-cloud-keepalive');
    expect(input.value).toBe(tooSmall);
    expect(screen.getByTestId('set-cloud-keepalive-input-error')).toHaveTextContent(`范围 ${minimum}–${maximum}`);
  });

  it('保活留空 = 15 秒（写 null，不报错）；合法边界值按原值写入', async () => {
    const { onPatch } = await openAdvanced();
    const keepalive = (await screen.findByTestId('set-cloud-keepalive-input')) as HTMLInputElement;
    await fireEvent.change(keepalive, { target: { value: '' } });
    expect(onPatch).toHaveBeenCalledWith('link.cloud.keepalive_ms', null, 'set-cloud-keepalive');
    expect(screen.queryByTestId('set-cloud-keepalive-input-error')).toBeNull();

    await fireEvent.change(keepalive, { target: { value: String(CLOUD_RANGES.keepalive.minimum) } });
    expect(onPatch).toHaveBeenCalledWith('link.cloud.keepalive_ms', CLOUD_RANGES.keepalive.minimum, 'set-cloud-keepalive');
    await fireEvent.change(keepalive, { target: { value: String(CLOUD_RANGES.keepalive.maximum) } });
    expect(onPatch).toHaveBeenCalledWith('link.cloud.keepalive_ms', CLOUD_RANGES.keepalive.maximum, 'set-cloud-keepalive');
  });

  it('死配置撤回：空闲判定 / 重连上限两行不再出现（显示 = 真值）', async () => {
    await openAdvanced();
    expect(screen.queryByTestId('set-cloud-idle')).toBeNull();
    expect(screen.queryByTestId('set-cloud-reconnects')).toBeNull();
    expect(screen.queryByTestId('set-cloud-idle-input')).toBeNull();
    expect(screen.queryByTestId('set-cloud-reconnects-input')).toBeNull();
  });

  it('保活只在 Gemini 下渲染（豆包无心跳）', async () => {
    const { unmount } = await openAdvanced();
    expect(await screen.findByTestId('set-cloud-keepalive')).toBeInTheDocument();
    unmount();
    renderPage(
      cfg({
        link: {
          listen: { scheme: 'local' },
          speak: { scheme: 'local' },
          cloud: { provider: 'doubao', doubao: { mode: 's2s' } },
        },
      }),
    );
    await fireEvent.click(screen.getByTestId('set-cloud-advanced-summary'));
    expect(screen.queryByTestId('set-cloud-keepalive')).toBeNull();
  });
});

describe('设置页 · 云端 Gemini 模型内置推荐（票 03）', () => {
  /** 只换 Gemini 模型相关字段：其余保持默认云端 Gemini 配置。 */
  function modelCfg(gemini: Record<string, unknown> = {}): ConfigView {
    return cfg({
      link: {
        listen: { scheme: 'local' },
        speak: { scheme: 'local' },
        cloud: { provider: 'gemini', gemini: { mode: 'translate', auth: 'adc', model: '', ...gemini } },
      },
    });
  }

  async function openModelPicker() {
    const row = screen.getByTestId('set-cloud-model');
    await fireEvent.click(within(row).getByTestId('model-pick'));
    await waitFor(() => expect(screen.getByTestId('model-list')).toBeInTheDocument());
  }

  it('translate：候选为默认留空 + 两项内置推荐（标注内置）；选内置写模型名、选留空写空串', async () => {
    const { onPatch } = renderPage(modelCfg());
    await openModelPicker();
    expect(screen.getByTestId('model-list-hint')).toHaveTextContent(zh['settings.cloud.model.builtin_hint']);
    const opts = screen.getAllByTestId('model-option');
    expect(opts.map((o) => o.getAttribute('data-model'))).toEqual(['', GEMINI_TRANSLATE_MODEL, GEMINI_LIVE_MODEL]);
    expect(opts.map((o) => o.getAttribute('data-builtin'))).toEqual(['false', 'true', 'true']);
    expect(opts[0]).toHaveTextContent(zh['settings.cloud.model.default']);
    expect(opts[1]).toHaveTextContent(zh['settings.cloud.model.builtin_translate']);
    expect(opts[2]).toHaveTextContent(zh['settings.cloud.model.builtin_live']);
    expect(opts[0]).not.toBeDisabled();

    await fireEvent.click(opts[2]!);
    await waitFor(() =>
      expect(onPatch).toHaveBeenCalledWith('link.cloud.gemini.model', GEMINI_LIVE_MODEL, 'set-cloud-model'),
    );
    await waitFor(() => expect(screen.queryByTestId('model-list')).toBeNull());
    expect((screen.getByTestId('set-cloud-model-input') as HTMLInputElement).value).toBe(GEMINI_LIVE_MODEL);

    await openModelPicker();
    await fireEvent.click(screen.getAllByTestId('model-option')[0]!);
    await waitFor(() => expect(onPatch).toHaveBeenCalledWith('link.cloud.gemini.model', '', 'set-cloud-model'));
  });

  it('live：「默认翻译模型（留空）」禁用并写原因；内置推荐仍可选', async () => {
    const { onPatch } = renderPage(modelCfg({ mode: 'live', model: '' }));
    await openModelPicker();
    const first = screen.getAllByTestId('model-option')[0]!;
    expect(first).toBeDisabled();
    expect(first).toHaveTextContent(zh['settings.cloud.model.default']);
    expect(within(first).getByTestId('model-option-reason')).toHaveTextContent(zh['scheme.reason.model']);

    await fireEvent.click(first);
    expect(onPatch).not.toHaveBeenCalledWith('link.cloud.gemini.model', '', 'set-cloud-model');

    await fireEvent.click(screen.getAllByTestId('model-option')[1]!);
    await waitFor(() =>
      expect(onPatch).toHaveBeenCalledWith('link.cloud.gemini.model', GEMINI_TRANSLATE_MODEL, 'set-cloud-model'),
    );
  });

  it('当前已保存的非内置值补进候选；手填不受影响、照常保存', async () => {
    const { onPatch } = renderPage(modelCfg({ model: 'my-private-model' }));
    await openModelPicker();
    const opts = screen.getAllByTestId('model-option');
    expect(opts).toHaveLength(4);
    expect(opts[3]).toHaveAttribute('data-model', 'my-private-model');
    expect(opts[3]).toHaveTextContent('my-private-model');

    await fireEvent.keyDown(screen.getByTestId('popover'), { key: 'Escape' });
    await waitFor(() => expect(screen.queryByTestId('model-list')).toBeNull());
    const input = screen.getByTestId('set-cloud-model-input') as HTMLInputElement;
    expect(input.value).toBe('my-private-model');
    await fireEvent.input(input, { target: { value: 'typed-model' } });
    await fireEvent.blur(input);
    await waitFor(() =>
      expect(onPatch).toHaveBeenCalledWith('link.cloud.gemini.model', 'typed-model', 'set-cloud-model'),
    );
  });

  it('选中保存失败：输入框回显真值，壳给既有错误提示', async () => {
    const onPatch = vi.fn(async () => {
      throw new Error('boom');
    });
    render(SettingsShell, { props: { config: modelCfg({ model: 'keep-me' }), languages: [], onPatch, tab: 'adv', section: 'link-cloud' } });
    await openModelPicker();
    await fireEvent.click(screen.getAllByTestId('model-option')[1]!);
    await waitFor(() => expect(screen.getByTestId('settings-message')).toBeInTheDocument());
    expect((screen.getByTestId('set-cloud-model-input') as HTMLInputElement).value).toBe('keep-me');
  });
});

// 票 20：云端高级分区（L4-04r）的行尾动作恢复描边次级按钮，命中区 ≥28。
describe('票 20：行尾动作恢复描边次级按钮', () => {
  const expectOutline = (el: HTMLElement) => {
    expect(el.className).toContain('border-[var(--line-strong)]');
    expect(el.className).toContain('h-7');
  };

  it('API Key 的「更换」是描边次级按钮', () => {
    renderPage(
      cfg({
        link: {
          listen: { scheme: 'local' },
          speak: { scheme: 'local' },
          cloud: { provider: 'gemini', gemini: { mode: 'translate', auth: 'api_key', api_key: 'ai-secret' } },
        },
      }),
    );
    expectOutline(screen.getByTestId('set-cloud-key-edit'));
  });

  it('ADC 未登录时的「重新检查」是描边次级按钮', () => {
    renderPage(cfg(), { onRecheck: vi.fn() });
    expectOutline(screen.getByTestId('set-cloud-recheck'));
  });
});

