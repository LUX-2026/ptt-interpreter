// 体检卡（V2-9b）：07 §D5 表驱动映射、三处承载同一 store/run_id、unverified 不出红、全停 rejected、运行中禁用重测、真实读数才显示电平。
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { tick } from 'svelte';
import '@testing-library/jest-dom/vitest';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(async () => null) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}), emit: vi.fn(), once: vi.fn(), emitTo: vi.fn() }));

import zh from '$lib/i18n/zh-CN.json';
import { t } from '$lib/i18n';
import SelfTestCard from './SelfTestCard.svelte';
import { SelfTestStore } from './store.svelte';
import { ISSUES, deriveView, issueView, parseAction } from './logic';
import { tauriSelfTestActions } from './actions';
import { invoke } from '@tauri-apps/api/core';
import { fakeSelfTest, issue, result } from './testkit';
import { platform } from '$lib/stores/platform.svelte';

const D5_IDS = [
  'perm_mic', 'perm_sys', 'need_restart_app', 'bh_missing', 'bh_restart', 'loop_broken', 'mic_silent', 'out_is_bh',
  'models_broken', 'net_down', 'key_invalid', 'muted', 'stopped', 'listen_paused', 'quota_out',
];
// 07 §D5 每行的 stage 与 primary.action（测试里独立抄一遍，防表被改坏）
const D5: Record<string, [string, string]> = {
  perm_mic: ['mic', 'open_settings:microphone'],
  perm_sys: ['listen', 'open_settings:screen_audio'],
  need_restart_app: ['listen', 'none'],
  bh_missing: ['out', 'driver_install'],
  bh_restart: ['out', 'driver_recheck'],
  loop_broken: ['out', 'driver_repair'],
  mic_silent: ['mic', 'open_route:settings/adv/devices'],
  out_is_bh: ['out', 'open_settings:sound_output'],
  models_broken: ['asr_tr', 'models_repair'],
  net_down: ['asr_tr', 'selftest_retry'],
  key_invalid: ['asr_tr', 'open_route:settings/translate'],
  muted: ['', 'unmute'],
  stopped: ['', 'resume_and_test'],
  listen_paused: ['listen', 'listen_resume'],
  quota_out: ['asr_tr', 'open_route:settings/translate'],
};

beforeEach(() => vi.useRealTimers());
afterEach(cleanup);

function setup(opts: Parameters<typeof fakeSelfTest>[0] = {}, mode: 'prep' | 'diag' | 'wizard' = 'prep', auto?: 'now' | 'if_stale' | 'wizard' | 'never') {
  const k = fakeSelfTest(opts);
  const store = new SelfTestStore(k.api);
  const navigate = vi.fn();
  const r = render(SelfTestCard, { mode, store, actions: k.actions, navigate, entry: auto ? { auto } : undefined });
  return { ...k, store, navigate, r };
}
const view = () => screen.getByTestId('selftest-card').getAttribute('data-view');

describe('07 §D5 映射表（表驱动）', () => {
  it('16 个 id 全在、顺序与动作与 07 一致', () => {
    expect(Object.keys(ISSUES)).toEqual(D5_IDS);
    for (const id of D5_IDS) {
      const row = ISSUES[id]!;
      expect(row.action, id).toBe(D5[id]![1]);
      // 文案键必须真实存在（05 §5b）
      expect((zh as Record<string, string>)[row.issue], `${id} issue`).toBeTruthy();
      expect((zh as Record<string, string>)[row.where], `${id} where`).toBeTruthy();
      if (row.btn) expect((zh as Record<string, string>)[row.btn], `${id} btn`).toBeTruthy();
    }
    expect(ISSUES['need_restart_app']!.btn).toBeNull(); // 只有文字指引（D58⑧）
  });

  it('文案以前端按 id 查的为准，不用后端 title/label', () => {
    const v = issueView({ id: 'perm_mic', stage: 'mic', title: '后端兜底标题', where: null, primary: { label: '后端兜底按钮', action: 'none' } });
    expect(v.problem).toBe('麦克风权限被关掉了');
    expect(v.btn).toBe('打开系统设置');
    expect(v.action).toEqual({ kind: 'open_settings', target: 'microphone' });
  });

  it('未知 id 只兜底显示后端给的，不发明文案', () => {
    const v = issueView({ id: 'translate_unset', stage: 'asr_tr', title: '翻译服务还没设置', where: '设置 → 翻译与语言', primary: { label: '去设置', action: 'open_route:settings/translate' } });
    expect(v.known).toBe(false);
    expect(v.problem).toBe('翻译服务还没设置');
    expect(v.action).toEqual({ kind: 'open_route', route: 'settings/translate' });
  });

  it('sound_output 有后端入口（N-290）：显示主按钮，动作为 open_sound', () => {
    const v = issueView(issue('out_is_bh', 'out', 'open_settings:sound_output'));
    expect(v.btn).not.toBeNull();
    expect(v.action.kind).toBe('open_sound');
  });

  it('parseAction 覆盖 07 取值集合', () => {
    expect(parseAction('speak_mode_set:off')).toEqual({ kind: 'speak_off' });
    expect(parseAction('open_route:settings/translate')).toEqual({ kind: 'open_route', route: 'settings/translate' });
    expect(parseAction('open_settings:sound_output')).toEqual({ kind: 'open_sound' });
    expect(parseAction('open_settings:sound_input')).toEqual({ kind: 'open_sound_input' });
    expect(parseAction('什么都不是')).toEqual({ kind: 'none' });
  });

  it('声音出口按输入/输出各走各的页（票 03）', async () => {
    const run = tauriSelfTestActions().run;
    vi.mocked(invoke).mockClear();
    await run({ kind: 'open_sound_input' });
    expect(invoke).toHaveBeenCalledWith('perms_open_settings', { kind: 'sound_input' });
    vi.mocked(invoke).mockClear();
    await run({ kind: 'open_sound' });
    expect(invoke).toHaveBeenCalledWith('perms_open_settings', { kind: 'sound_output' });
  });
});

describe('结论视图推导', () => {
  const base = { running: false, rejected: null, stages: {} };
  it('verdict/issues/unverified/fixes → 态', () => {
    expect(deriveView({ ...base, result: null })).toBe('none');
    expect(deriveView({ ...base, result: result() })).toBe('ok');
    expect(deriveView({ ...base, result: result({ fixes: [{ id: 'listen_resume', message: 'x' }] }) })).toBe('fixed');
    expect(deriveView({ ...base, result: result({ unverified: ['out'] }) })).toBe('unverified');
    expect(deriveView({ ...base, result: result({ verdict: 'step', issues: [issue('muted', '')] }) })).toBe('step');
    expect(deriveView({ ...base, result: result({ verdict: 'fail' }) })).toBe('fail');
    expect(deriveView({ ...base, rejected: 'stopped', result: result() })).toBe('stopped');
    expect(deriveView({ ...base, running: true, result: result() })).toBe('running');
  });
  it('verdict=ok 但本轮某阶段收尾为 warn（未设置/准备中）→ 不得是绿色通过', () => {
    const stages = { asr_tr: { state: 'warn', level_dbfs: null, vmic: null } };
    expect(deriveView({ ...base, result: result(), stages })).toBe('unverified');
  });
});

describe('卡：进入策略（#/prep）', () => {
  it('今天没结果 → 自动开始', async () => {
    const s = setup();
    await waitFor(() => expect(s.api.start).toHaveBeenCalledWith('manual'));
    await waitFor(() => expect(view()).toBe('running'));
  });
  it('今天已有结果 → 只显示结果，不开始', async () => {
    const s = setup({ last: result() });
    await waitFor(() => expect(view()).toBe('ok'));
    expect(s.api.start).not.toHaveBeenCalled();
    expect(screen.getByTestId('selftest-title')).toHaveTextContent('体检通过');
  });
  it('昨天的结果 → 视为没有，自动开始', async () => {
    const s = setup({ last: result({ at: Date.now() - 36 * 3600_000 }) });
    await waitFor(() => expect(s.api.start).toHaveBeenCalled());
  });
  it('?selftest=run → 即使今天有结果也立即开始', async () => {
    const s = setup({ last: result() }, 'prep', 'now');
    await waitFor(() => expect(s.api.start).toHaveBeenCalledWith('manual'));
  });
  it('已在运行 → 加入同一 run_id，不重复 start', async () => {
    const k = fakeSelfTest({ start: async () => ({ run_id: 'RUN-A', joined: true, rejected: null }) });
    const store = new SelfTestStore(k.api);
    render(SelfTestCard, { mode: 'prep', store, actions: k.actions });
    await waitFor(() => expect(view()).toBe('running'));
    k.emit.progress('RUN-A', 'mic', 'running');
    await tick();
    expect(screen.getByTestId('selftest-card').getAttribute('data-run-id')).toBe('RUN-A');
    expect(k.api.start).toHaveBeenCalledTimes(1);
  });
  it('diag 模式不自动开始；有手动按钮', async () => {
    const s = setup({}, 'diag');
    await waitFor(() => expect(view()).toBe('none'));
    expect(s.api.start).not.toHaveBeenCalled();
    await fireEvent.click(screen.getByTestId('selftest-start'));
    expect(s.api.start).toHaveBeenCalledWith('manual');
  });
  it('wizard 模式首次自动运行（trigger=wizard），带「约 15 秒」说明', async () => {
    const s = setup({}, 'wizard');
    await waitFor(() => expect(s.api.start).toHaveBeenCalledWith('wizard'));
    await waitFor(() => expect(screen.getByTestId('selftest-wizard-hint')).toHaveTextContent('约 15 秒'));
  });
});

describe('运行中：真实读数', () => {
  it('① 有真实 level_dbfs 才显示电平条+数字；没有则整条不渲染', async () => {
    const s = setup();
    await waitFor(() => expect(view()).toBe('running'));
    s.emit.progress('run-1', 'mic', 'running');
    await tick();
    expect(screen.queryByTestId('level-meter')).toBeNull();
    s.emit.progress('run-1', 'mic', 'running', { level_dbfs: -62 });
    await tick();
    expect(screen.getByTestId('level-readout')).toHaveTextContent('底噪 -62 dBFS');
  });
  it('② 永不画电平条，只给写端读数；写回调停摆/设备不在线时不说“正常”', async () => {
    const s = setup();
    await waitFor(() => expect(view()).toBe('running'));
    s.emit.progress('run-1', 'mic', 'ok');
    s.emit.progress('run-1', 'out', 'running', { detail: { device: null, rate_hz: null, perm: null, ms: null, vmic: { cb_age_ms: 20, underruns: 0, dropped: 0, is_alive: true } } });
    await tick();
    expect(screen.queryByTestId('level-meter')).toBeNull();
    expect(screen.getByTestId('selftest-live-out')).toHaveTextContent('写回调正常 · 欠载 0 次');
    s.emit.progress('run-1', 'out', 'running', { detail: { device: null, rate_hz: null, perm: null, ms: null, vmic: { cb_age_ms: 900, underruns: 0, dropped: 0, is_alive: true } } });
    await tick();
    expect(screen.queryByTestId('selftest-live-out')).toBeNull();
  });
  it('运行中禁用重测、不显示取消；reduced-motion：转圈只用 motion-safe 类', async () => {
    setup();
    await waitFor(() => expect(view()).toBe('running'));
    expect(screen.getByTestId('selftest-rerun')).toBeDisabled();
    expect(screen.queryByText('取消')).toBeNull();
    const icon = screen.getByTestId('selftest-icon').innerHTML;
    expect(icon).toContain('motion-safe:animate-spin');
    expect(icon.replace(/motion-safe:animate-spin/g, '')).not.toMatch(/animate-spin/);
  });
  it('运行中说明按阶段变化（k/5）', async () => {
    const s = setup();
    await waitFor(() => expect(view()).toBe('running'));
    s.emit.progress('run-1', 'mic', 'ok');
    s.emit.progress('run-1', 'out', 'running');
    await tick();
    expect(screen.getByTestId('selftest-desc')).toHaveTextContent('正在体检：送出给会议（2/5）');
  });
});

describe('结果态', () => {
  it('通过：标题+D54 灰字+会议软件一处设置块（只一次）+重新体检', async () => {
    setup({ last: result() });
    await waitFor(() => expect(view()).toBe('ok'));
    expect(screen.getByTestId('selftest-speak-proof')).toBeInTheDocument();
    expect(screen.getAllByTestId('selftest-ext')).toHaveLength(1);
    expect(screen.getByTestId('selftest-rerun')).toBeEnabled();
  });
  it('已自动处理：fixes 计数与文案（≤3 条列出，多于 3 折叠）', async () => {
    setup({ last: result({ fixes: [{ id: 'listen_resume', message: '' }, { id: 'models_repair', message: '' }] }) });
    await waitFor(() => expect(view()).toBe('fixed'));
    expect(screen.getByTestId('selftest-fixed')).toHaveTextContent('已自动处理：旁听已自动继续；语音模型已自动重新下载');
    cleanup();
    setup({ last: result({ fixes: ['a', 'b', 'c', 'd', 'e'].map((m) => ({ id: 'x', message: m })) }) });
    await waitFor(() => expect(screen.getByTestId('selftest-fixed')).toHaveTextContent('等 2 处'));
  });
  it('无法确认(unverified)：不出红、不出“位置/主按钮”、文字指引、同一句收尾，不得出现“通过/没发现异常”', async () => {
    setup({ last: result({ unverified: ['out'] }) });
    await waitFor(() => expect(view()).toBe('unverified'));
    const card = screen.getByTestId('selftest-card');
    expect(screen.getByTestId('selftest-title')).toHaveTextContent('没发现故障，但有一项无法确认');
    expect(screen.getByTestId('selftest-unverified-out')).toHaveTextContent('不一定是故障');
    expect(screen.getByTestId('selftest-unverified-tail')).toHaveTextContent('无法确认不等于有问题');
    expect(screen.queryByTestId('selftest-where')).toBeNull();
    expect(screen.queryByTestId('selftest-primary')).toBeNull();
    expect(card.textContent).not.toMatch(/没发现异常|体检通过/);
    expect(screen.getByTestId('stage-out').className).toContain('unverified');
    expect(screen.getByTestId('stage-out').className).not.toContain('fail');
    expect(screen.getByTestId('selftest-icon').getAttribute('style')).toContain('var(--warn)');
    expect(screen.getByTestId('selftest-icon').getAttribute('style')).not.toContain('var(--bad)');
  });
  it('失败(fail)：不写“位置”、唯一主按钮[再测一次]+导出诊断包链接', async () => {
    const s = setup({ last: result({ verdict: 'fail' }) });
    await waitFor(() => expect(view()).toBe('fail'));
    expect(screen.queryByTestId('selftest-where')).toBeNull();
    expect(screen.getByTestId('selftest-primary')).toHaveTextContent('再测一次');
    await fireEvent.click(screen.getByTestId('selftest-export'));
    await waitFor(() => expect(s.actions.exportDiagnostics).toHaveBeenCalled());
    // 导出后：完整路径、保存位置、[在访达中显示]、[复制路径] 都必须明确可见
    expect(await screen.findByTestId('selftest-export-path')).toHaveTextContent('/Users/x/Downloads/同传箱诊断包-v0.1.0-20261106-100000.zip');
    expect(screen.getByTestId('selftest-export-done')).toHaveTextContent('“下载”文件夹');
    expect(screen.getByTestId('selftest-export-next')).toHaveTextContent('已在访达中为你选中');
    await fireEvent.click(screen.getByTestId('selftest-export-reveal'));
    await waitFor(() => expect(s.actions.revealDiagnostics).toHaveBeenCalledWith('/Users/x/Downloads/同传箱诊断包-v0.1.0-20261106-100000.zip'));
    expect(screen.getByTestId('selftest-export-copy-path')).toBeInTheDocument();
  });
  it('导出失败：显示白话原因，不泄露错误码', async () => {
    const s = setup({ last: result({ verdict: 'fail' }) });
    await waitFor(() => expect(view()).toBe('fail'));
    s.actions.exportDiagnostics.mockRejectedValueOnce({ user_message: 'E_INTERNAL 写入失败' });
    await fireEvent.click(screen.getByTestId('selftest-export'));
    const box = await screen.findByTestId('selftest-export-error');
    expect(box.textContent).not.toMatch(/E_/);
  });
  it('每一步都有：测了什么 / 依据 / 原因 / 要不要你配合 / 一键动作；顶部是 发生了什么→为什么→要做什么', async () => {
    const s = setup({ last: result({ verdict: 'fail', issues: [issue('perm_mic', 'mic')] }) });
    const stage = (stage: string, state: string, over: Record<string, unknown> = {}) => ({
      stage,
      name: `N-${stage}`,
      tested: `测-${stage}`,
      evidence: [`依据-${stage}`],
      state,
      verdict: state === 'bad' ? '没通过' : state === 'unverified' ? '无法确认' : '通过',
      reason: `原因-${stage}`,
      need_user: `需要你配合-${stage}`,
      action: null,
      ...over,
    });
    s.actions.explain.mockResolvedValue({
      headline: { state: 'bad', what: '“声音进入”这一步没通过。', why: '麦克风权限被拒绝', todo: '请点“打开系统设置”授权' },
      last_at: 1,
      items: [],
      stages: [
        stage('mic', 'bad', { action: { label: '打开系统设置', action: 'open_settings:microphone' } }),
        stage('out', 'ok'),
        stage('listen', 'unverified'),
        stage('asr_tr', 'ok'),
        stage('bench', 'ok'),
      ],
    });
    await waitFor(() => expect(view()).toBe('fail'));
    await waitFor(() => expect(screen.getByTestId('selftest-headline')).toBeInTheDocument());
    expect(screen.getByTestId('selftest-headline-what')).toHaveTextContent('“声音进入”这一步没通过');
    expect(screen.getByTestId('selftest-headline-why')).toHaveTextContent('麦克风权限被拒绝');
    expect(screen.getByTestId('selftest-headline-todo')).toHaveTextContent('请点“打开系统设置”授权');
    expect(screen.getByTestId('selftest-evidence-mic')).toHaveTextContent('依据-mic');
    expect(screen.getByTestId('selftest-reason-mic')).toHaveTextContent('原因-mic');
    expect(screen.getByTestId('selftest-need-mic')).toHaveTextContent('需要你配合-mic');
    expect(screen.getByTestId('selftest-verdict-listen')).toHaveTextContent('无法确认');
    await fireEvent.click(screen.getByTestId('selftest-action-mic'));
    await waitFor(() => expect(s.actions.run).toHaveBeenCalledWith({ kind: 'open_settings', target: 'microphone' }));
    const text = screen.getByTestId('selftest-card').textContent ?? '';
    for (const vague of ['需要留意', '已跳过', '还差一步']) expect(text).not.toContain(vague);
  });
  it('没完成：多处 → 「这之后还有 N 处」，只有一个主按钮', async () => {
    setup({ last: result({ verdict: 'step', issues: [issue('perm_mic', 'mic'), issue('bh_missing', 'out')] }) });
    await waitFor(() => expect(view()).toBe('step'));
    expect(screen.getByTestId('selftest-title')).toHaveTextContent('没完成：麦克风权限被关掉了');
    expect(screen.getByTestId('selftest-more')).toHaveTextContent('这之后还有 1 处');
    expect(screen.getAllByTestId('selftest-primary')).toHaveLength(1);
  });
});

describe('07 §D5：每个 id → 文案 → 主按钮 → 命令（表驱动）', () => {
  for (const id of D5_IDS) {
    const [stage, action] = D5[id]!;
    it(`${id}`, async () => {
      const row = ISSUES[id]!;
      const s = setup({ last: result({ verdict: 'step', issues: [issue(id, stage, action)] }) });
      await waitFor(() => expect(view()).toBe('step'));
      expect(screen.getByTestId('selftest-title')).toHaveTextContent(/^没完成：/);
      if (!row.btn) {
        expect(screen.queryByTestId('selftest-primary')).toBeNull();
        return;
      }
      const btn = screen.getByTestId('selftest-primary');
      expect(btn).toHaveTextContent(t(row.btn));
      await fireEvent.click(btn);
      if (id === 'stopped') {
        await waitFor(() => expect(s.actions.panicResume).toHaveBeenCalled());
        await waitFor(() => expect(s.api.start).toHaveBeenCalledWith('resume'));
      } else {
        await waitFor(() => expect(s.actions.run).toHaveBeenCalledWith(parseAction(action)));
      }
    });
  }

  it('改变状态的动作做完自动再测；仅“打开设置/去设置页”不再测', async () => {
    const s = setup({ last: result({ verdict: 'step', issues: [issue('muted', '')] }) });
    await waitFor(() => expect(view()).toBe('step'));
    await fireEvent.click(screen.getByTestId('selftest-primary'));
    await waitFor(() => expect(s.api.start).toHaveBeenCalledWith('manual'));
    cleanup();
    const s2 = setup({ last: result({ verdict: 'step', issues: [issue('perm_mic', 'mic')] }) });
    await waitFor(() => expect(view()).toBe('step'));
    await fireEvent.click(screen.getByTestId('selftest-primary'));
    await waitFor(() => expect(s2.actions.run).toHaveBeenCalled());
    expect(s2.api.start).not.toHaveBeenCalled();
  });

  it('点修复后：处理中——禁用主按钮，直到新结果前不回到绿色', async () => {
    let release: (() => void) | null = null;
    const s = setup({ last: result({ verdict: 'step', issues: [issue('bh_missing', 'out')] }) });
    s.actions.run.mockImplementation(() => new Promise<void>((r) => (release = r)));
    await waitFor(() => expect(view()).toBe('step'));
    await fireEvent.click(screen.getByTestId('selftest-primary'));
    await waitFor(() => expect(screen.getByTestId('selftest-busy')).toBeInTheDocument());
    expect(screen.getByTestId('selftest-primary')).toBeDisabled();
    expect(view()).toBe('step');
    release!();
    await waitFor(() => expect(view()).toBe('running'));
    s.emit.done({ run_id: 'run-1' });
    await waitFor(() => expect(view()).toBe('ok'));
  });

  it('key_invalid 次级办法只放折叠「其他办法」里：speak_mode_set:off', async () => {
    const s = setup({ last: result({ verdict: 'step', issues: [issue('key_invalid', 'asr_tr')] }) });
    await waitFor(() => expect(view()).toBe('step'));
    expect(screen.getAllByTestId('selftest-primary')).toHaveLength(1);
    await fireEvent.click(screen.getByTestId('selftest-alt-btn'));
    await waitFor(() => expect(s.actions.run).toHaveBeenCalledWith({ kind: 'speak_off' }));
  });
});

describe('全停', () => {
  it('selftest_start 返回 rejected:stopped → 如实说明 + [恢复并体检]（不显示通过/失败）', async () => {
    const s = setup({ start: async () => ({ run_id: null, joined: null, rejected: 'stopped' }) });
    await waitFor(() => expect(view()).toBe('stopped'));
    expect(screen.getByTestId('selftest-title')).toHaveTextContent('现在是全停状态：恢复后才能体检');
    await fireEvent.click(screen.getByTestId('selftest-primary'));
    await waitFor(() => expect(s.actions.panicResume).toHaveBeenCalled());
    await waitFor(() => expect(s.api.start).toHaveBeenCalledWith('resume'));
  });
});

describe('三处承载共用一个 store、同一个 run_id', () => {
  it('prep + diag + wizard 同时挂载：只 start 一次，三张卡同步同一 run_id 与结论', async () => {
    const k = fakeSelfTest();
    const store = new SelfTestStore(k.api);
    render(SelfTestCard, { mode: 'prep', store, actions: k.actions, entry: { auto: 'never' } });
    render(SelfTestCard, { mode: 'diag', store, actions: k.actions, entry: { auto: 'never' } });
    render(SelfTestCard, { mode: 'wizard', store, actions: k.actions, entry: { auto: 'wizard' } });
    await waitFor(() => expect(k.api.start).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(screen.getAllByTestId('selftest-card').every((c) => c.getAttribute('data-view') === 'running')).toBe(true));
    k.emit.progress('run-1', 'mic', 'running');
    await tick();
    const ids = screen.getAllByTestId('selftest-card').map((c) => c.getAttribute('data-run-id'));
    expect(ids).toEqual(['run-1', 'run-1', 'run-1']);
    k.emit.done({ run_id: 'run-1' });
    await waitFor(() => expect(screen.getAllByTestId('selftest-card').every((c) => c.getAttribute('data-view') === 'ok')).toBe(true));
  });

  it('别处/自动触发起的运行：事件到达即加入；迟到的旧 run 事件被忽略', async () => {
    const k = fakeSelfTest({ last: result() });
    const store = new SelfTestStore(k.api);
    render(SelfTestCard, { mode: 'diag', store, actions: k.actions });
    await waitFor(() => expect(view()).toBe('ok'));
    k.emit.progress('auto-1', 'mic', 'running');
    await waitFor(() => expect(view()).toBe('running'));
    k.emit.done({ run_id: 'auto-1', verdict: 'step', issues: [issue('muted', '')] });
    await waitFor(() => expect(view()).toBe('step'));
    k.emit.progress('auto-1', 'listen', 'running'); // 迟到
    await tick();
    expect(view()).toBe('step');
    expect(k.api.start).not.toHaveBeenCalled();
  });
});

describe('H6 / N-1134：e2e 构建跳过 if_stale 自动自测', () => {
  afterEach(() => platform.reset());

  it('e2e_no_selftest=true → 不发 start；false → 照常按“今天没结果”开始', async () => {
    const k = fakeSelfTest({ last: null });
    const store = new SelfTestStore(k.api);
    platform.caps = { e2e_no_selftest: true } as never;
    await store.enter('if_stale');
    expect(k.api.start).not.toHaveBeenCalled();
    // 明确入口不受影响（诊断卡“重新自测”走 now）。
    await store.enter('now');
    expect(k.api.start).toHaveBeenCalledWith('manual');
  });

  it('非 e2e（e2e_no_selftest=false）仍照常自动开始', async () => {
    const k = fakeSelfTest({ last: null });
    const store = new SelfTestStore(k.api);
    platform.caps = { e2e_no_selftest: false } as never;
    await store.enter('if_stale');
    expect(k.api.start).toHaveBeenCalledWith('manual');
  });
});

describe('复制名称（§4.7）', () => {
  it('点击后写剪贴板并变「已复制 ✓」', async () => {
    const writeText = vi.fn(async () => {});
    Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true });
    setup({ last: result() });
    await waitFor(() => expect(view()).toBe('ok'));
    await fireEvent.click(screen.getByTestId('selftest-copy'));
    expect(writeText).toHaveBeenCalledWith('BlackHole 2ch');
    await waitFor(() => expect(screen.getByTestId('selftest-copy')).toHaveTextContent('已复制 ✓'));
  });
});

// N-813：体检只读日志里的最近结论；“现在探测翻译”显式真发一句，成功给耗时、失败给原因。
describe('现在探测翻译（N-813）', () => {
  it('点按钮调 probeTranslate：成功显示毫秒，失败显示后端给的原因', async () => {
    const k = setup({ last: result() });
    await waitFor(() => expect(view()).toBe('ok'));
    await fireEvent.click(screen.getByTestId('selftest-translate-probe-btn'));
    expect(await screen.findByTestId('selftest-translate-probe-result')).toHaveTextContent('翻译通了（120 毫秒）。');
    expect(k.actions.probeTranslate).toHaveBeenCalledTimes(1);

    k.actions.probeTranslate.mockResolvedValueOnce({
      ok: false,
      ms: 0,
      sample: null,
      error: { code: 'E_TRANSLATE', user_message: '翻译接口没响应', buttons: [], retryable: true, detail: null },
    } as never);
    await fireEvent.click(screen.getByTestId('selftest-translate-probe-btn'));
    await waitFor(() => expect(screen.getByTestId('selftest-translate-probe-result')).toHaveTextContent('翻译没通：翻译接口没响应'));
  });
});
