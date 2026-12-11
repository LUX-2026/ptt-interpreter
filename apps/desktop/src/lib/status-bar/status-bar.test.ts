// 票 24：主窗口全局状态条——优先级逐条、一条结论 + 「还有 N 项」、共享次级事实、检查未跑完、聚焦第一处问题行。
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import '@testing-library/jest-dom/vitest';
import { checkItem } from '$lib/selftest/testkit';
import { deriveStatusBar, dotColor, focusProblemRow, type StatusBarState } from './conclusion';
import StatusBar from './StatusBar.svelte';

afterEach(() => {
  cleanup();
  document.body.innerHTML = '';
});

const restricted = () => checkItem('auth.microphone', { state: 'fail', reason: 'denied' });
const restrictedMic = () => checkItem('env.mic_path', { state: 'fail', reason: 'no_frames' });
const translate = () => checkItem('env.translate', { state: 'fail', reason: 'key_invalid' });
const permission = () => checkItem('auth.system_audio', { state: 'need_you', reason: 'not_determined' });
const setup = () => checkItem('setup.translate', { state: 'need_you', reason: 'unset', fix: { label: '去设置', action: 'open_route:settings/translate' } });
const ok = () => checkItem('env.capture_path', { state: 'pass', reason: 'loopback_ok', proof: 'probe' });

describe('结论优先级（受限 > 翻译断了 > 还差一步 > 正在检查 > 可以开会了）', () => {
  it('逐条：每一类单独出现时结论正确', () => {
    expect(deriveStatusBar({ checking: false, items: [restricted()] })).toMatchObject({ level: 'restricted', text: '受限', action: 'fix' });
    expect(deriveStatusBar({ checking: false, items: [restrictedMic()] })).toMatchObject({ level: 'restricted', text: '受限', action: 'fix' });
    expect(deriveStatusBar({ checking: false, items: [translate()] })).toMatchObject({ level: 'translate_down', text: '翻译断了', action: 'fix' });
    expect(deriveStatusBar({ checking: false, items: [permission()] })).toMatchObject({
      level: 'permission_unknown',
      text: '还差一步 · 去确认权限',
      action: 'recheck',
    });
    expect(deriveStatusBar({ checking: false, items: [setup()] })).toMatchObject({ level: 'setup_incomplete', text: '还差一步', action: 'fix' });
    expect(deriveStatusBar({ checking: false, items: [ok()] })).toMatchObject({ level: 'ready', text: '可以开会了', action: null });
  });

  it('同时存在时只取最严重的一条：受限 > 翻译断了 > 权限无法确认 > 还差一步', () => {
    const all = [setup(), permission(), translate(), restricted()];
    expect(deriveStatusBar({ checking: false, items: all }).level).toBe('restricted');
    expect(deriveStatusBar({ checking: false, items: [setup(), permission(), translate()] }).level).toBe('translate_down');
    expect(deriveStatusBar({ checking: false, items: [setup(), permission()] }).level).toBe('permission_unknown');
    expect(deriveStatusBar({ checking: false, items: [setup()] }).level).toBe('setup_incomplete');
  });

  it('N-1298：纯云端实时的实时三态为 in_use，旧 no_key/unset 项不再压成还差一步', async () => {
    const { deriveTranslateRealtime } = await import('$lib/settings/ai/logic');
    const config = {
      link: { listen: { scheme: 'cloud' }, speak: { scheme: 'cloud' } },
      llm: { backends: { deepseek: { kind: 'openai_compat', base_url: 'https://api.deepseek.com/v1/', model: 'deepseek-chat', api_key: '' } }, tasks: { translate: { mode: 'cloud', primary: 'deepseek' } } },
    };
    const items = [
      ok(),
      checkItem('env.translate', { state: 'na', reason: 'no_key' }),
      setup(),
    ];
    const rt = deriveTranslateRealtime(config, items);
    expect(rt).toEqual({ kind: 'in_use', text: '云端实时 · 不需要本地翻译服务' });
    expect(deriveStatusBar({ checking: false, items, translateKind: rt?.kind })).toMatchObject({
      level: 'ready',
      text: '可以开会了',
      action: null,
    });
  });

  it('同级别时按检查项展示顺序取第一处问题行', () => {
    const a = checkItem('setup.lang_pair', { state: 'need_you', reason: 'same_language' });
    const b = checkItem('setup.hotkeys', { state: 'need_you', reason: 'conflict' });
    expect(deriveStatusBar({ checking: false, items: [a, b] }).firstProblemId).toBe('setup.lang_pair');
  });

  it('虚拟麦未装：唯一缺口写「还差一步 · 只差会前装麦克风」，不是「受限」', () => {
    const vmic = checkItem('env.vmic_driver', { state: 'fail', reason: 'driver_missing' });
    const s = deriveStatusBar({ checking: false, items: [ok(), vmic] });
    expect(s.level).toBe('setup_incomplete');
    expect(s.text).toBe('还差一步 · 只差会前装麦克风');
    expect(s.text).not.toContain('受限');
    expect(s.action).toBe('fix');
    expect(s.firstProblemId).toBe('vmic');
  });

  it('虚拟麦不是唯一缺口：仍按普通「还差一步」，不冒充「只差」', () => {
    const vmic = checkItem('env.vmic_driver', { state: 'fail', reason: 'driver_missing' });
    const s = deriveStatusBar({ checking: false, items: [setup(), vmic] });
    expect(s.text).toBe('还差一步');
  });

  it('权限「无法确认」不升级为受限，也不置灰（动作是再检查）', () => {
    const s = deriveStatusBar({ checking: false, items: [permission()] });
    expect(s.level).not.toBe('restricted');
    expect(s.action).toBe('recheck');
    expect(s.text).not.toContain('受限');
  });

  it('检查未跑完只显示「正在检查」，绝不提前显示「可以开会了」', () => {
    const s = deriveStatusBar({ checking: true, items: [ok()] });
    expect(s.level).toBe('checking');
    expect(s.text).toBe('正在检查');
    expect(s.action).toBeNull();
    expect(s.text).not.toBe('可以开会了');
  });

  it('没有检查项时回退到旧 issues；用户运行态（静音/全停）不算问题', () => {
    const issue = (id: string) => ({ id, stage: 'mic', title: id, where: null, primary: { label: 'x', action: 'none' } });
    expect(deriveStatusBar({ checking: false, items: [], issues: [issue('key_invalid')] }).level).toBe('translate_down');
    expect(deriveStatusBar({ checking: false, items: [], issues: [issue('muted'), issue('stopped')] }).level).toBe('ready');
  });

  it('实时配置兜底（P2-1）：旧 pass 清空 Key 降为还差一步，旧 no_key 重填 Key 解除卡死且不动其它项', () => {
    const passItems = [
      ok(),
      checkItem('env.translate', { state: 'pass', reason: 'reachable', proof: 'probe' }),
      checkItem('setup.translate', { state: 'pass', reason: 'set' }),
    ];
    expect(deriveStatusBar({ checking: false, items: passItems, translateKind: 'missing_key' })).toMatchObject({
      level: 'setup_incomplete',
      text: '还差一步',
      action: 'fix',
      extraCount: 0,
      firstProblemId: 'translate',
    });
    expect(deriveStatusBar({ checking: false, items: passItems, translateKind: 'unusable' })).toMatchObject({
      level: 'translate_down',
      text: '翻译断了',
      action: 'fix',
      extraCount: 0,
      firstProblemId: 'translate',
    });
    expect(deriveStatusBar({ checking: false, items: passItems, translateKind: null }).level).toBe('ready');

    const noKeyItems = [
      ok(),
      checkItem('env.translate', { state: 'na', reason: 'no_key' }),
      setup(),
    ];
    expect(deriveStatusBar({ checking: false, items: noKeyItems, translateKind: 'in_use' })).toMatchObject({
      level: 'ready',
      text: '可以开会了',
      action: null,
      extraCount: 0,
    });

    const vmic = checkItem('env.vmic_driver', { state: 'fail', reason: 'driver_missing' });
    expect(deriveStatusBar({ checking: false, items: [vmic, ...noKeyItems], translateKind: 'in_use' })).toMatchObject({
      level: 'setup_incomplete',
      text: '还差一步 · 只差会前装麦克风',
      firstProblemId: 'vmic',
      extraCount: 0,
    });
  });
});

describe('多个问题：一条结论 + 「还有 N 项」', () => {
  it('三项问题只显示最严重一条，行尾「还有 2 项」', () => {
    const items = [setup(), restricted(), translate()];
    const s = deriveStatusBar({ checking: false, items });
    expect(s.level).toBe('restricted');
    expect(s.extraCount).toBe(2);
  });

  it('只有一条问题时不显示「还有 N 项」', () => {
    expect(deriveStatusBar({ checking: false, items: [translate()] }).extraCount).toBe(0);
  });

  it('共享屏幕不进入「还有 N 项」', () => {
    const s = deriveStatusBar({ checking: false, items: [restricted(), translate()], sharing: true });
    expect(s.extraCount).toBe(1);
    expect(s.sharingText).toBe('共享中 · 字幕先不显示，听和译照常');
  });
});

describe('共享屏幕是次级事实：不改结论、不加动作', () => {
  it('可以开会了 + 共享中：结论仍是「可以开会了」，下方多一句共享事实', () => {
    const s = deriveStatusBar({ checking: false, items: [ok()], sharing: true });
    expect(s.level).toBe('ready');
    expect(s.text).toBe('可以开会了');
    expect(s.action).toBeNull();
    expect(s.sharingText).toBe('共享中 · 字幕先不显示，听和译照常');
  });

  it('「受限」+ 共享中：结论仍是「受限」，动作仍是去修', () => {
    const s = deriveStatusBar({ checking: false, items: [restricted()], sharing: true });
    expect(s.level).toBe('restricted');
    expect(s.action).toBe('fix');
  });
});

describe('「去修」聚焦第一处问题行', () => {
  it('按 id 找到对应行并聚焦；找不到 id 时落到第一行', () => {
    document.body.innerHTML = `
      <button data-status-row="setup.translate">翻译服务</button>
      <button data-status-row="auth.microphone">权限</button>`;
    expect(focusProblemRow('auth.microphone')).toBe(true);
    expect(document.activeElement?.getAttribute('data-status-row')).toBe('auth.microphone');
    expect(focusProblemRow(null)).toBe(true);
    expect(document.activeElement?.getAttribute('data-status-row')).toBe('setup.translate');
  });

  it('页面还没有问题行时返回 false（不抛错）', () => {
    expect(focusProblemRow('auth.microphone')).toBe(false);
  });
});

// 票 18：结论 → 状态点颜色只有一份映射（conclusion.ts），状态条与快捷面板运行组共用。
describe('状态点颜色映射（票 18）', () => {
  const src = (file: string) => readFileSync(resolve(process.cwd(), file), 'utf8');

  it('级别 → 令牌：sharing 用 --accent（不再是 ok 绿），其余按 §2.3 语义色', () => {
    expect(dotColor('sharing')).toBe('var(--accent)');
    expect(dotColor('ready')).toBe('var(--state-ok)');
    expect(dotColor('restricted')).toBe('var(--state-limited)');
    expect(dotColor('checking')).toBe('var(--state-unknown)');
    for (const level of ['setup_incomplete', 'permission_unknown', 'translate_down'] as const) {
      expect(dotColor(level)).toBe('var(--state-warn)');
    }
  });

  it('状态条与运行组都读同一映射，组件里不再各写一套 data-level 颜色规则', () => {
    const bar = src('src/lib/status-bar/StatusBar.svelte');
    const panel = src('src/lib/panel/RunGroup.svelte');
    expect(bar).toContain('dotColor(state.level)');
    expect(panel).toContain('dotColor(state.conclusion.level)');
    expect(bar).not.toMatch(/\.dot\[data-level=/);
    expect(panel).not.toMatch(/\.conclusion-dot\[data-level=/);
  });
});

describe('StatusBar 组件', () => {
  const state = (over: Partial<StatusBarState> = {}): StatusBarState => ({
    level: 'restricted',
    text: '受限',
    action: 'fix',
    extraCount: 0,
    firstProblemId: 'auth.microphone',
    sharingText: null,
    ...over,
  });

  it('结论 + 唯一动作「去修」；点击带第一处问题行 id', async () => {
    const onFix = vi.fn();
    render(StatusBar, { state: state(), onFix });
    expect(screen.getByTestId('status-bar-text')).toHaveTextContent('受限');
    expect(screen.getAllByRole('button')).toHaveLength(1);
    await fireEvent.click(screen.getByTestId('status-bar-fix'));
    expect(onFix).toHaveBeenCalledWith('auth.microphone');
  });

  it('「去修 / 还有 N 项」外观仍是文字，命中区补到 ≥28×28（bar-link）', () => {
    render(StatusBar, { state: state({ extraCount: 2 }), onFix: vi.fn() });
    for (const testid of ['status-bar-fix', 'status-bar-extra']) {
      expect(screen.getByTestId(testid).className).toContain('bar-link');
    }
    const css = readFileSync(resolve(process.cwd(), 'src/lib/status-bar/StatusBar.svelte'), 'utf8');
    const body = css.match(/\.bar-link\s*\{([^}]*)\}/)![1]!;
    expect(body).toMatch(/display:\s*inline-flex/);
    expect(body).toMatch(/align-items:\s*center/);
    expect(body).toMatch(/min-width:\s*28px/);
    expect(body).toMatch(/min-height:\s*28px/);
  });

  // 票 20：设备状态页受限时「去修」是主动作，「全部重测」降为次级文字动作（主次不再倒挂）。
  it('受限 + 设备状态页：「去修」为描边主按钮，「全部重测」为文字动作', async () => {
    const onFix = vi.fn();
    const run = vi.fn();
    render(StatusBar, { state: state(), onFix, retestAll: { run } });
    const fix = screen.getByTestId('status-bar-fix');
    expect(fix.className).toContain('border-[var(--line-strong)]');
    expect(fix.className).toContain('h-7');
    const retest = screen.getByTestId('status-bar-retest-all');
    expect(retest.className).toContain('bar-link');
    await fireEvent.click(fix);
    expect(onFix).toHaveBeenCalledWith('auth.microphone');
    await fireEvent.click(retest);
    expect(run).toHaveBeenCalled();
  });

  it('正常 + 设备状态页：「全部重测」仍是页面级描边按钮（不是文字动作）', () => {
    render(StatusBar, {
      state: state({ level: 'ready', text: '可以开会了', action: null, firstProblemId: null }),
      retestAll: { run: vi.fn() },
    });
    const retest = screen.getByTestId('status-bar-retest-all');
    expect(retest.className).toContain('border-[var(--line-strong)]');
    expect(retest.className).not.toContain('bar-link');
  });

  it('「还有 N 项」显示在结论行尾，点它进设备状态页', async () => {
    const onFix = vi.fn();
    render(StatusBar, { state: state({ extraCount: 2 }), onFix });
    const extra = screen.getByTestId('status-bar-extra');
    expect(extra).toHaveTextContent('还有 2 项');
    await fireEvent.click(extra);
    expect(onFix).toHaveBeenCalledWith('auth.microphone');
  });

  it('「去修」也能按行内别名（data-status-row-item）找到聚合行', () => {
    document.body.innerHTML = `
      <div tabindex="-1" data-status-row="permission" data-status-row-item="auth.microphone auth.system_audio"></div>
      <div tabindex="-1" data-status-row="mic" data-status-row-item="env.mic_path"></div>`;
    expect(focusProblemRow('auth.system_audio')).toBe(true);
    expect(document.activeElement?.getAttribute('data-status-row')).toBe('permission');
  });

  it('权限无法确认：唯一动作是「再检查」，没有「去修」', async () => {
    const onRecheck = vi.fn();
    render(StatusBar, {
      state: state({ level: 'permission_unknown', text: '还差一步 · 去确认权限', action: 'recheck', firstProblemId: 'auth.system_audio' }),
      onRecheck,
    });
    expect(screen.queryByTestId('status-bar-fix')).toBeNull();
    await fireEvent.click(screen.getByTestId('status-bar-recheck'));
    expect(onRecheck).toHaveBeenCalledTimes(1);
  });

  it('共享事实显示在结论下方，不改结论、不新增动作', () => {
    render(StatusBar, { state: state({ level: 'ready', text: '可以开会了', action: null, sharingText: '共享中 · 字幕先不显示，听和译照常' }) });
    expect(screen.getByTestId('status-bar-text')).toHaveTextContent('可以开会了');
    expect(screen.getByTestId('status-bar-sharing')).toHaveTextContent('共享中 · 字幕先不显示，听和译照常');
    expect(screen.queryAllByRole('button')).toHaveLength(0);
  });
});

// M5（产品设计判出的真缺陷）：运行组折进「更多」后，首屏摘要行不再含运行态，关过运行重启仍说「可以开会了」。
describe('运行关时首屏摘要行说实话（M5）', () => {
  it('运行开：摘要行保持现状文案', () => {
    expect(deriveStatusBar({ checking: false, items: [ok()], runOff: false }).text).toBe('可以开会了');
  });

  it('运行关：摘要行带「已停止」，级别仍是 ready', () => {
    const s = deriveStatusBar({ checking: false, items: [ok()], runOff: true });
    expect(s.level).toBe('ready');
    expect(s.text).toContain('已停止');
  });

  it('只作用于 ready：受限 / 正在检查 / 翻译断了在 runOff 下逐字不变', () => {
    expect(deriveStatusBar({ checking: false, items: [restricted()], runOff: true }).text).toBe('受限');
    expect(deriveStatusBar({ checking: true, items: null, runOff: true }).text).toBe('正在检查');
    expect(deriveStatusBar({ checking: false, items: [translate()], runOff: true }).text).toBe('翻译断了');
  });

  it('摘要行在首屏：不在任何 <details> 折叠块内', () => {
    const s = deriveStatusBar({ checking: false, items: [ok()], runOff: true });
    render(StatusBar, { state: s });
    const text = screen.getByTestId('status-bar-text');
    expect(text.closest('details')).toBeNull();
    expect(text).toHaveTextContent('已停止');
  });
});
