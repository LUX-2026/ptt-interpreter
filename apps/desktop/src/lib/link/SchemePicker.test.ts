// 双同传方案选择（ADR-0020 / 票 05，批 D）：按方向写入、云端口永不置灰 + 原因 + 去配置、首次告知卡、成本一行。
import { cleanup, fireEvent, render, screen, within } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { CloudStatusDto } from '$lib/bindings';
import SchemePicker from './SchemePicker.svelte';

afterEach(cleanup);

const status = (over: Partial<CloudStatusDto> = {}): CloudStatusDto => ({
  gemini: { available: true, reason: null },
  doubao: { available: false, reason: 'key_missing' },
  ...over,
});

const noConsent = { gemini: false, doubao: false };

function picker(over: Record<string, unknown> = {}) {
  const onScheme = vi.fn();
  const onProvider = vi.fn();
  const onMode = vi.fn();
  const onConfirm = vi.fn();
  const onConfigure = vi.fn();
  const r = render(SchemePicker, {
    direction: 'listen',
    scheme: 'local',
    provider: 'gemini',
    mode: 'translate',
    consented: noConsent,
    anyCloudActive: false,
    status: status(),
    onScheme,
    onProvider,
    onMode,
    onConfirm,
    onConfigure,
    ...over,
  });
  return { ...r, onScheme, onProvider, onMode, onConfirm, onConfigure };
}

describe('本地态收起云端噪音', () => {
  it('两个方向都本地时，服务商 / 模式 / 原因整段不渲染', () => {
    picker();
    expect(screen.queryByTestId('scheme-listen-provider')).toBeNull();
    expect(screen.queryByTestId('scheme-listen-mode')).toBeNull();
    expect(screen.queryByTestId('scheme-listen-reason')).toBeNull();
  });

  it('任方向云端后即时出现服务商 / 模式', () => {
    picker({ anyCloudActive: true, scheme: 'cloud', consented: { gemini: true, doubao: false } });
    expect(screen.getByTestId('scheme-listen-provider')).toBeInTheDocument();
    expect(screen.getByTestId('scheme-listen-mode')).toBeInTheDocument();
  });
});

describe('票 14：后果句只看本方向 scheme', () => {
  it('纯本地：文字路由即使配了云端，也只写「在这台 Mac 上翻译，不联网」', () => {
    picker({
      scheme: 'local',
      config: {
        llm: {
          tasks: { translate: { mode: 'cloud', primary: 'openai' } },
          backends: { openai: { kind: 'openai_compat' } },
        },
      },
    });
    expect(screen.getByTestId('scheme-listen-consequence')).toHaveTextContent(
      '在这台 Mac 上翻译，不联网',
    );
  });

  it('云端文字：文字路由可能出网时写「文字发给云端翻译，音频不出本机」', () => {
    picker({
      scheme: 'text',
      config: {
        llm: {
          tasks: { translate: { mode: 'cloud', primary: 'openai' } },
          backends: { openai: { kind: 'openai_compat' } },
        },
      },
    });
    expect(screen.getByTestId('scheme-listen-consequence')).toHaveTextContent(
      '文字发给云端翻译，音频不出本机',
    );
  });

  it('云端文字但文字路由只走本机：仍写「在这台 Mac 上翻译，不联网」', () => {
    picker({
      scheme: 'text',
      config: {
        llm: {
          tasks: { translate: { mode: 'local', primary: 'ollama' } },
          backends: { ollama: { kind: 'ollama' } },
        },
      },
    });
    expect(screen.getByTestId('scheme-listen-consequence')).toHaveTextContent(
      '在这台 Mac 上翻译，不联网',
    );
  });
});

// 票 29 P1-2：本机主 + 云端备且允许兜底时，文字失败会出网；首页与面板必须同一句，不能一边「不联网」一边「文字上云」。
describe('票 29：文字出网承诺首页 / 面板同一句', () => {
  const routeConfig = (neverCloud?: boolean) => ({
    llm: {
      tasks: { translate: { mode: 'primary_fallback', primary: 'ollama', fallback: 'openai' } },
      backends: { ollama: { kind: 'ollama' }, openai: { kind: 'openai_compat' } },
      ...(neverCloud === undefined ? {} : { never_cloud_fallback: neverCloud }),
    },
  });

  it('本机主 + 云端备允许兜底：首页与面板都写「文字发给云端翻译」', () => {
    picker({ scheme: 'text', config: routeConfig() });
    expect(screen.getByTestId('scheme-listen-consequence')).toHaveTextContent('文字发给云端翻译，音频不出本机');
    cleanup();
    picker({ compact: true, scheme: 'text', config: routeConfig() });
    expect(screen.getByTestId('scheme-listen-consequence')).toHaveTextContent('文字发给云端翻译，音频不出本机');
  });

  it('never_cloud_fallback=true：首页与面板都写「不联网」', () => {
    picker({ scheme: 'text', config: routeConfig(true) });
    expect(screen.getByTestId('scheme-listen-consequence')).toHaveTextContent('在这台 Mac 上翻译，不联网');
    cleanup();
    picker({ compact: true, scheme: 'text', config: routeConfig(true) });
    expect(screen.getByTestId('scheme-listen-consequence')).toHaveTextContent('在这台 Mac 上翻译，不联网');
  });

  it('系统翻译：不出网；云端 primary：文字上云', () => {
    picker({
      scheme: 'text',
      config: {
        llm: {
          tasks: { translate: { mode: 'cloud', primary: 'system_mt' } },
          backends: { system_mt: { kind: 'system_mt' } },
        },
      },
    });
    expect(screen.getByTestId('scheme-listen-consequence')).toHaveTextContent('在这台 Mac 上翻译，不联网');
    cleanup();
    picker({
      scheme: 'text',
      config: {
        llm: {
          tasks: { translate: { mode: 'cloud', primary: 'openai' } },
          backends: { openai: { kind: 'openai_compat' } },
        },
      },
    });
    expect(screen.getByTestId('scheme-listen-consequence')).toHaveTextContent('文字发给云端翻译，音频不出本机');
  });
});

// 票 13：cloud_status 读取中 / 读失败 / 超时 = unknown，不是「可用」也不是「未配置」。
describe('票 13：云端状态 unknown', () => {
  function fullProps(over: Record<string, unknown> = {}) {
    return {
      direction: 'listen' as const,
      scheme: 'local' as const,
      provider: 'gemini' as const,
      mode: 'translate',
      consented: noConsent,
      anyCloudActive: false,
      status: status(),
      onScheme: vi.fn(),
      onProvider: vi.fn(),
      onMode: vi.fn(),
      onConfirm: vi.fn(),
      onConfigure: vi.fn(),
      ...over,
    };
  }

  it('读不到：点云端口不写配置，显示「暂时无法确认云端是否可用」+ 重试，不出「未配置 / 去配置」', async () => {
    const onRetryStatus = vi.fn();
    const onScheme = vi.fn();
    const onConfigure = vi.fn();
    render(SchemePicker, { props: fullProps({ status: null, onRetryStatus, onScheme, onConfigure }) });
    await fireEvent.click(screen.getByTestId('segmented-cloud'));
    expect(onScheme).not.toHaveBeenCalled();
    expect(screen.queryByTestId('scheme-listen-unconfigured')).toBeNull();
    expect(screen.queryByTestId('scheme-listen-reason')).toBeNull();
    expect(screen.queryByTestId('scheme-listen-configure')).toBeNull();
    const unknown = screen.getByTestId('scheme-listen-unknown');
    expect(unknown).toHaveTextContent('暂时无法确认云端是否可用');
    await fireEvent.click(screen.getByTestId('scheme-listen-retry-status'));
    expect(onRetryStatus).toHaveBeenCalledTimes(1);
  });

  it('重试成功回真实态：同一实例拿到状态后 unknown 消失、云端可选', async () => {
    const onScheme = vi.fn();
    const consented = { gemini: true, doubao: false };
    const r = render(SchemePicker, {
      props: fullProps({ status: null, consented, onScheme }),
    });
    await fireEvent.click(screen.getByTestId('segmented-cloud'));
    expect(screen.getByTestId('scheme-listen-unknown')).toBeInTheDocument();
    await r.rerender(fullProps({ status: status(), consented, onScheme }));
    expect(screen.queryByTestId('scheme-listen-unknown')).toBeNull();
    await fireEvent.click(screen.getByTestId('segmented-cloud'));
    expect(onScheme).toHaveBeenCalledWith('cloud');
  });

  it('云端已在用时状态读不到：也显示 unknown，不显示「未配置」', () => {
    render(SchemePicker, {
      props: fullProps({ status: null, scheme: 'cloud', anyCloudActive: true, consented: { gemini: true, doubao: false } }),
    });
    expect(screen.getByTestId('scheme-listen-unknown')).toBeInTheDocument();
    expect(screen.queryByTestId('scheme-listen-unconfigured')).toBeNull();
  });
});

describe('云端未配置', () => {
  it('云端口永不置灰；点它不写配置，就地写原因与「去配置」', async () => {
    const { onScheme, onConfigure } = picker({
      status: status({ gemini: { available: false, reason: 'adc_missing' } }),
    });
    const cloud = screen.getByTestId('segmented-cloud');
    expect(cloud).not.toBeDisabled();
    await fireEvent.click(cloud);
    expect(onScheme).not.toHaveBeenCalled();
    expect(screen.getByTestId('scheme-listen-unconfigured').textContent).toBe('未配置');
    expect(screen.getByTestId('scheme-listen-reason').textContent).toContain('未登录 ADC / 未填 Key');
    await fireEvent.click(screen.getByTestId('scheme-listen-configure'));
    expect(onConfigure).toHaveBeenCalledTimes(1);
  });

  it('豆包无 Key 只写「还没填 Key」，不出现「推荐」或质量对比', () => {
    picker({ provider: 'doubao', mode: 's2s', anyCloudActive: true });
    const select = screen.getByTestId('scheme-listen-provider') as HTMLSelectElement;
    expect(select.textContent).toContain('还没填 Key');
    expect(screen.getByTestId('scheme-listen-reason').textContent).toContain('还没填 Key');
    expect(screen.getByTestId('scheme-listen').textContent).not.toContain('推荐');
  });

  it('未接通时如实写「当前版本还没接通」，不给配置出口', () => {
    picker({
      provider: 'doubao',
      anyCloudActive: true,
      status: status({ doubao: { available: false, reason: 'not_wired' } }),
    });
    expect(screen.getByTestId('scheme-listen-reason').textContent).toContain('当前版本还没接通');
    expect(screen.queryByTestId('scheme-listen-configure')).toBeNull();
  });

  it('语言对不合法：原因指路「语言与翻译」，不给「去配置」', () => {
    picker({
      provider: 'doubao',
      anyCloudActive: true,
      status: status({ doubao: { available: false, reason: 'lang_invalid' } }),
    });
    expect(screen.getByTestId('scheme-listen-reason').textContent).toContain('语言对不支持');
    expect(screen.queryByTestId('scheme-listen-configure')).toBeNull();
  });

  it('区域不支持：原因与「去配置」都出现', () => {
    picker({
      anyCloudActive: true,
      status: status({ gemini: { available: false, reason: 'location_unsupported' } }),
    });
    expect(screen.getByTestId('scheme-listen-reason').textContent).toContain('区域只支持 global');
    expect(screen.getByTestId('scheme-listen-configure')).toBeInTheDocument();
  });
});

describe('两方向独立与首次告知', () => {
  it('compact 面板选本地只回写本方向（不改共用文字翻译）', async () => {
    const { onScheme } = picker({ compact: true, scheme: 'cloud', provider: 'gemini', consented: { gemini: true, doubao: false } });
    await fireEvent.click(screen.getByTestId('segmented-local'));
    expect(onScheme).toHaveBeenCalledWith('local');
    expect(onScheme).toHaveBeenCalledTimes(1);
  });

  it('首次选云端先出告知卡，确认前不写 scheme', async () => {
    const { onScheme, onConfirm } = picker();
    await fireEvent.click(screen.getByTestId('segmented-cloud'));
    expect(onScheme).not.toHaveBeenCalled();
    expect(screen.getByTestId('scheme-listen-consent')).toBeTruthy();
    expect(screen.getByTestId('scheme-listen-consent').textContent).toContain('会议音频将发送给 Gemini');
    await fireEvent.click(screen.getByTestId('scheme-listen-consent-confirm'));
    expect(onConfirm).toHaveBeenCalledWith('gemini', 'cloud');
  });

  it('改用本地 = 取消本次选择，不写任何配置，选中项仍是本地', async () => {
    const { onScheme, onConfirm } = picker();
    await fireEvent.click(screen.getByTestId('segmented-cloud'));
    await fireEvent.click(screen.getByTestId('scheme-listen-consent-cancel'));
    expect(screen.queryByTestId('scheme-listen-consent')).toBeNull();
    expect(onScheme).not.toHaveBeenCalled();
    expect(onConfirm).not.toHaveBeenCalled();
    // 确认前不能把「云端」乐观选中。
    expect(screen.getByTestId('segmented-local').getAttribute('data-state')).toBe('on');
    expect(screen.getByTestId('segmented-cloud').getAttribute('data-state')).toBe('off');
  });

  it('已告知过的服务商直接切云端，不再弹卡', async () => {
    const { onScheme } = picker({ consented: { gemini: true, doubao: false } });
    await fireEvent.click(screen.getByTestId('segmented-cloud'));
    expect(onScheme).toHaveBeenCalledWith('cloud');
    expect(screen.queryByTestId('scheme-listen-consent')).toBeNull();
  });

  it('云端在跑时换到未告知的服务商 = 重新告知；下拉回退，确认后只写 provider', async () => {
    const { onProvider, onConfirm } = picker({ scheme: 'cloud', consented: { gemini: true, doubao: false }, anyCloudActive: true });
    const select = screen.getByTestId('scheme-listen-provider') as HTMLSelectElement;
    await fireEvent.change(select, { target: { value: 'doubao' } });
    expect(onProvider).not.toHaveBeenCalled();
    expect(select.value).toBe('gemini');
    expect(screen.getByTestId('scheme-listen-consent').textContent).toContain('会议音频将发送给 豆包');
    // 音色克隆告知只对豆包出现（票 15a），且取消按钮是「取消」（不改方案）。
    expect(screen.getByTestId('scheme-listen-consent-voice').textContent).toContain('语音克隆');
    expect(screen.getByTestId('scheme-listen-consent-cancel').textContent).toBe('取消');
    await fireEvent.click(screen.getByTestId('scheme-listen-consent-confirm'));
    expect(onConfirm).toHaveBeenCalledWith('doubao', null);
  });

  it('已选固定音色或字幕模式时，告知卡不再写音色克隆', async () => {
    const { onConfirm } = picker({
      scheme: 'cloud',
      provider: 'gemini',
      consented: { gemini: true, doubao: false },
      anyCloudActive: true,
      config: { link: { cloud: { doubao: { mode: 's2s', voice: 'zh_female_vv_uranus_bigtts' } } } },
    });
    await fireEvent.change(screen.getByTestId('scheme-listen-provider') as HTMLSelectElement, { target: { value: 'doubao' } });
    await fireEvent.click(screen.getByTestId('scheme-listen-consent-confirm'));
    expect(onConfirm).toHaveBeenCalledWith('doubao', null);
    expect(screen.queryByTestId('scheme-listen-consent-voice')).toBeNull();
  });

  it('Gemini 的告知卡不出现音色克隆说明', async () => {
    picker();
    await fireEvent.click(screen.getByTestId('segmented-cloud'));
    expect(screen.getByTestId('scheme-listen-consent').textContent).toContain('会议音频将发送给 Gemini');
    expect(screen.queryByTestId('scheme-listen-consent-voice')).toBeNull();
  });

  it('配置已是云端但未记账：常驻告知卡，确认补记账 / 改用本地写回本地', async () => {
    const { onConfirm, onScheme } = picker({ scheme: 'cloud', provider: 'gemini' });
    const card = screen.getByTestId('scheme-listen-consent');
    expect(card.textContent).toContain('云端实时已经选了，但还没确认告知，云端不会开始。');
    await fireEvent.click(screen.getByTestId('scheme-listen-consent-confirm'));
    expect(onConfirm).toHaveBeenCalledWith('gemini', null);
    await fireEvent.click(screen.getByTestId('scheme-listen-consent-cancel'));
    expect(onScheme).toHaveBeenCalledWith('local');
  });

  it('两个方向都本地时没有服务商行；点不可用云端展开后换服务商不弹卡（没有音频外发）', async () => {
    const { onProvider } = picker({ status: status({ gemini: { available: false, reason: 'adc_missing' }, doubao: { available: true, reason: null } }) });
    await fireEvent.click(screen.getByTestId('segmented-cloud'));
    await fireEvent.change(screen.getByTestId('scheme-listen-provider') as HTMLSelectElement, { target: { value: 'doubao' } });
    expect(onProvider).toHaveBeenCalledWith('doubao');
  });
});

describe('服务商内模式与成本', () => {
  it('Gemini 两模式各带一句差异（票 27：补「什么时候选」）', () => {
    picker({ anyCloudActive: true, scheme: 'cloud', consented: { gemini: true, doubao: false } });
    expect(screen.getByTestId('scheme-listen-mode-note').textContent).toBe(
      '翻译专用，稳定；不支持术语与会议背景',
    );
  });

  it('豆包 s2s / s2t 文案与服务商内模式行（票 27：补「什么时候选」）', async () => {
    const { onMode } = picker({ provider: 'doubao', mode: 's2s', anyCloudActive: true });
    expect(screen.getByTestId('scheme-listen-mode-note').textContent).toBe(
      '语音直接译成另一语言的声音，保留说话人音色',
    );
    await fireEvent.click(screen.getByTestId('segmented-s2t'));
    expect(onMode).toHaveBeenCalledWith('s2t');
  });

  it('成本行只在方案=云端时出现，不拦截、不弹二次确认', () => {
    picker({ scheme: 'cloud', consented: { gemini: true, doubao: false } });
    expect(screen.getByTestId('scheme-listen-cost').textContent).toBe('按音频时长计费，费用由你的账号承担');
    expect(screen.queryByTestId('scheme-listen-consent')).toBeNull();
  });

  it('方案=本地时不常驻成本行', () => {
    picker();
    expect(screen.queryByTestId('scheme-listen-cost')).toBeNull();
  });

  it('服务商 / 模式标明两方向共用（全局键）', () => {
    picker({ anyCloudActive: true, scheme: 'cloud', consented: { gemini: true, doubao: false } });
    expect(screen.getByTestId('scheme-listen').textContent).toContain('服务商 · 两方向共用');
    expect(screen.getByTestId('scheme-listen').textContent).toContain('模式 · 两方向共用');
  });

  it('会话进行中：三个控件仍可切换（票 10 热切），服务商每个 option 均未禁用，说明下一句生效', () => {
    picker({
      anyCloudActive: true,
      scheme: 'cloud',
      consented: { gemini: true, doubao: false },
      status: status({ gemini: { available: true, reason: null }, doubao: { available: true, reason: null } }),
      sessionRunning: true,
    });
    const provider = screen.getByTestId('scheme-listen-provider');
    expect(provider).not.toBeDisabled();
    // 评审 P1-5：旧测试只看 select 外壳，option 被 sessionRunning 禁用仍绿——逐 option 断言。
    const options = within(provider).getAllByRole('option');
    expect(options.map((o) => o.getAttribute('value'))).toEqual(['gemini', 'doubao']);
    for (const option of options) expect(option).not.toBeDisabled();
    expect(screen.getByTestId('segmented-local')).not.toBeDisabled();
    expect(screen.getByTestId('segmented-cloud')).not.toBeDisabled();
    expect(screen.getByTestId('segmented-translate')).not.toBeDisabled();
    expect(screen.getByTestId('scheme-listen-session-lock').textContent).toBe('会话进行中，切换在下一句生效');
    // 会话中的说明先于非会话常驻说明出现，不重复两条。
    expect(screen.queryByTestId('scheme-listen-restart-note')).toBeNull();
  });

  it('服务商不可用时仍逐 option 禁用（保留原来的不可用条件）', () => {
    picker({
      anyCloudActive: true,
      scheme: 'cloud',
      consented: { gemini: true, doubao: false },
      status: status({ gemini: { available: true, reason: null }, doubao: { available: false, reason: 'key_missing' } }),
      sessionRunning: false,
    });
    const options = within(screen.getByTestId('scheme-listen-provider')).getAllByRole('option');
    expect(options.find((o) => o.getAttribute('value') === 'gemini')).not.toBeDisabled();
    expect(options.find((o) => o.getAttribute('value') === 'doubao')).toBeDisabled();
  });

  it('会话不在进行中：不显示锁定说明', () => {
    picker({ anyCloudActive: true, scheme: 'cloud', consented: { gemini: true, doubao: false } });
    expect(screen.queryByTestId('scheme-listen-session-lock')).toBeNull();
  });

  it('方案=云端且非会话：常驻「即时生效」说明；本地不显示', () => {
    picker({ scheme: 'cloud', consented: { gemini: true, doubao: false } });
    expect(screen.getByTestId('scheme-listen-restart-note').textContent).toBe(
      '切换即时生效，无需重开应用',
    );
    cleanup();
    picker();
    expect(screen.queryByTestId('scheme-listen-restart-note')).toBeNull();
  });

  // 票 05：首页按住说话时，按下试说卡会让会话状态行从无到有；固定占位保证该行插入/移除不改变高度。
  it('固定占位：本地且非会话时留出与锁定说明同字体同行的空行；会话开始后占同一行', () => {
    picker();
    expect(screen.queryByTestId('scheme-listen-lock-slot')).toBeNull();
    cleanup();
    picker({ reserveLockLine: true });
    const slot = screen.getByTestId('scheme-listen-lock-slot');
    expect(slot.textContent).toBe(' ');
    expect(slot.getAttribute('aria-hidden')).toBe('true');
    cleanup();
    picker({ reserveLockLine: true, sessionRunning: true });
    expect(screen.queryByTestId('scheme-listen-lock-slot')).toBeNull();
    expect(screen.getByTestId('scheme-listen-session-lock').textContent).toBe('会话进行中，切换在下一句生效');
  });
});

// 票 09 / 票 14：首页（非 compact）一级三选一；面板 compact 保持二选一。方式只看 scheme 三值。
describe('首页三选一 / 面板二选一', () => {
  const cloudText = {
    llm: {
      tasks: { translate: { mode: 'cloud', primary: 'openai' } },
      backends: { openai: { kind: 'openai_compat' } },
    },
  };

  it('首页按 scheme 选中云端文字，后果句同时看文字路由', () => {
    picker({ scheme: 'text', config: cloudText });
    expect(screen.getByTestId('segmented-local')).toBeInTheDocument();
    expect(screen.getByTestId('segmented-text')).toBeInTheDocument();
    expect(screen.getByTestId('segmented-cloud')).toBeInTheDocument();
    expect(screen.getByTestId('segmented-text').getAttribute('data-state')).toBe('on');
    expect(screen.getByTestId('scheme-listen-consequence').textContent).toBe('文字发给云端翻译，音频不出本机');
  });

  it('首页 scheme=local 时即使文字路由配了云端，也选中纯本地且写「不联网」', () => {
    picker({ scheme: 'local', config: cloudText });
    expect(screen.getByTestId('segmented-local').getAttribute('data-state')).toBe('on');
    expect(screen.getByTestId('segmented-text').getAttribute('data-state')).toBe('off');
    expect(screen.getByTestId('scheme-listen-consequence').textContent).toBe('在这台 Mac 上翻译，不联网');
  });

  it('点云端文字只写本方向 scheme=text，不改文字路由配置', async () => {
    const onScheme = vi.fn();
    picker({ scheme: 'local', onScheme });
    await fireEvent.click(screen.getByTestId('segmented-text'));
    expect(onScheme).toHaveBeenCalledWith('text');
  });

  it('从云端音到音点纯本地只写本方向 scheme=local', async () => {
    const onScheme = vi.fn();
    picker({ scheme: 'cloud', consented: { gemini: true, doubao: false }, onScheme });
    await fireEvent.click(screen.getByTestId('segmented-local'));
    expect(onScheme).toHaveBeenCalledWith('local');
  });

  it('compact 仍只有本地 / 云端实时，且只回写本方向 scheme', async () => {
    const onScheme = vi.fn();
    picker({
      compact: true,
      scheme: 'cloud',
      consented: { gemini: true, doubao: false },
      config: cloudText,
      onScheme,
    });
    expect(screen.queryByTestId('segmented-text')).toBeNull();
    await fireEvent.click(screen.getByTestId('segmented-local'));
    expect(onScheme).toHaveBeenCalledWith('local');
  });

  it('compact 纯本地：文字路由即使配了云端也只写「不联网」', () => {
    picker({ compact: true, scheme: 'local', config: cloudText });
    expect(screen.queryByTestId('segmented-text')).toBeNull();
    expect(screen.getByTestId('scheme-listen-consequence').textContent).toBe('在这台 Mac 上翻译，不联网');
  });

  it('compact 云端文字（scheme=text）：音频仍在本地，文字可能上云', () => {
    picker({ compact: true, scheme: 'text', config: cloudText });
    expect(screen.queryByTestId('segmented-text')).toBeNull();
    expect(screen.getByTestId('scheme-listen-consequence').textContent).toBe('文字发给云端翻译，音频不出本机');
  });
});

// 票 27：后果句不只出现在面板 compact 态；首页（非 compact）也必须常显，写清区别。
describe('后果句常显（票 27）', () => {
  it('首页 / 非 compact：本地也显示后果句', () => {
    picker();
    expect(screen.getByTestId('scheme-listen-consequence').textContent).toBe('在这台 Mac 上翻译，不联网');
  });

  it('首页 / 非 compact：云端后果句写「音频直接进云端」；成本仍由既有成本行承担', () => {
    picker({ scheme: 'cloud', consented: { gemini: true, doubao: false } });
    expect(screen.getByTestId('scheme-listen-consequence').textContent).toBe(
      '音频直接进云端，边说边译；需要网络',
    );
    expect(screen.getByTestId('scheme-listen-cost').textContent).toBe('按音频时长计费，费用由你的账号承担');
  });
});
