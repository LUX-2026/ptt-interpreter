// 首次引导 4 步的纯逻辑（票 35）：四步常量、四项地基与 done 判定、N/4 进度、续走；
// 以及沿用的权限/BlackHole/Key 判定。
import { describe, expect, it } from 'vitest';
import {
  clampStepNo,
  completionView,
  deniedPerms,
  doneStepsAfterFinish,
  finishVerdict,
  foundationCompletion,
  keyFailReason,
  keyStateOf,
  localActionLabelKey,
  localGapOf,
  localGuideKey,
  localProbeView,
  mapLegacyOnboardingStep,
  modelBlock,
  normalizeKeyInput,
  permFoundation,
  permFollowUp,
  reachedStep,
  realtimeCredentialProblem,
  realtimeReady,
  translateReady,
  vmicView,
  WIZARD_STEP_IDS,
  WIZARD_TOTAL_STEPS,
} from './flow';
import { focusables, nextFocusIndex } from './focusTrap';
import { needsReauthHint } from './perms';

describe('四步骨架（票 35）', () => {
  it('只有 4 步：欢迎 → 权限 → 翻译服务 → 语言对', () => {
    expect(WIZARD_TOTAL_STEPS).toBe(4);
    expect(WIZARD_STEP_IDS).toEqual(['welcome', 'permissions', 'translate', 'language_pair']);
  });

  it('落盘值缺省/非法 = 第 1 步；合法 1..4 原样', () => {
    expect(clampStepNo(undefined)).toBe(1);
    expect(clampStepNo(0)).toBe(1);
    expect(clampStepNo(5)).toBe(1);
    expect(clampStepNo(9)).toBe(1);
    expect(clampStepNo(1)).toBe(1);
    expect(clampStepNo(2)).toBe(2);
    expect(clampStepNo(3)).toBe(3);
    expect(clampStepNo(4)).toBe(4);
  });

  it('旧 V1 步骤号映射表仍可读（与 Rust 同表）', () => {
    expect([1, 2, 3, 4].map(mapLegacyOnboardingStep)).toEqual([4, 1, 2, 3]);
    expect(mapLegacyOnboardingStep(5)).toBeNull();
  });
});

describe('四项地基与 done / done-degraded（WA-1 / WA-3 / G13）', () => {
  const all = { systemAudio: true, microphone: true, translate: true, models: true };

  it('四项全通即 done；虚拟麦未装不参与判定', () => {
    expect(foundationCompletion(all, false)).toEqual({ done: true, missing: [], resume: 4 });
    expect(foundationCompletion(all, true)).toEqual(foundationCompletion(all, false));
  });

  it('至少一项未通 = done-degraded，不写完成标记', () => {
    for (const key of ['systemAudio', 'microphone', 'translate', 'models'] as const) {
      const c = foundationCompletion({ ...all, [key]: false }, true);
      expect(c.done).toBe(false);
      expect(c.missing).toHaveLength(1);
    }
  });

  it('续走：第一个未满足的地基所在步（翻译→3，其余→2）；全通→4', () => {
    expect(foundationCompletion({ ...all, systemAudio: false }, false).resume).toBe(2);
    expect(foundationCompletion({ ...all, microphone: false }, false).resume).toBe(2);
    expect(foundationCompletion({ ...all, models: false }, false).resume).toBe(2);
    expect(foundationCompletion({ ...all, translate: false }, false).resume).toBe(3);
  });

  it('权限地基：granted / not_applicable 算通', () => {
    const perms = [
      { kind: 'system_audio' as const, state: 'granted' as const },
      { kind: 'microphone' as const, state: 'not_applicable' as const },
    ];
    expect(permFoundation(perms, 'system_audio')).toBe(true);
    expect(permFoundation(perms, 'microphone')).toBe(true);
    expect(permFoundation([], 'microphone')).toBe(false);
  });

  it('「已走 N/4」按实际到达步数，越界收敛到 1..4', () => {
    expect(reachedStep(1)).toBe(1);
    expect(reachedStep(3)).toBe(3);
    expect(reachedStep(4)).toBe(4);
    expect(reachedStep(0)).toBe(1);
    expect(reachedStep(9)).toBe(4);
    expect(reachedStep(Number.NaN)).toBe(1);
  });
});

describe('第 2 步：权限与 BlackHole', () => {
  it('被拒的单列出来', () => {
    expect(deniedPerms([{ kind: 'microphone', state: 'denied' }, { kind: 'system_audio', state: 'needs_system_settings' }])).toEqual([
      'microphone',
      'system_audio',
    ]);
  });

  it('BlackHole 8 相位映射（A-WIZ-05）：只有 ready/ready_to_test/loopback_failed 算已检测到', () => {
    const detected = (p: Parameters<typeof vmicView>[0]) => vmicView(p).detected;
    expect(detected('ready')).toBe(true);
    expect(detected('ready_to_test')).toBe(true);
    expect(detected('loopback_failed')).toBe(true);
    expect(detected('explain')).toBe(false);
    expect(detected('waiting_device')).toBe(false);
    expect(detected('device_missing')).toBe(false);
    expect(detected('reboot_required')).toBe(false);
    expect(detected('install_failed')).toBe(false);
    expect(vmicView('explain').action).toBe('install');
    expect(vmicView('device_missing').action).toBe('repair');
    expect(vmicView('reboot_required').action).toBe('recheck');
    expect(vmicView('install_failed').action).toBe('retry');
    expect(vmicView('waiting_device').action).toBeNull();
    expect(vmicView('ready').action).toBeNull();
  });

  it('安装中覆盖阶段显示（不改后端阶段）', () => {
    expect(vmicView('explain', { installing: true }).titleKey).toBe('wizard.vmic.installing');
  });
});

describe('第 2 步：翻译与 Key', () => {
  it('规整粘贴内容：去空白/换行/引号/Bearer 前缀', () => {
    expect(normalizeKeyInput('  "sk-abc 123\n"  ')).toBe('sk-abc123');
    expect(normalizeKeyInput('Bearer sk-xyz')).toBe('sk-xyz');
  });

  it('Key 三阶段：空 / 验证中 / 通过 / 三类失败', () => {
    expect(keyStateOf({ key: '', busy: false, verified: null })).toEqual({ kind: 'empty' });
    expect(keyStateOf({ key: 'sk-1', busy: false, verified: null })).toEqual({ kind: 'typing' });
    expect(keyStateOf({ key: 'sk-1', busy: true, verified: null })).toEqual({ kind: 'busy' });
    expect(keyStateOf({ key: 'sk-1', busy: false, verified: true })).toEqual({ kind: 'ok' });
    expect(keyStateOf({ key: 'sk-1', busy: false, verified: false, reason: 'auth' })).toEqual({ kind: 'fail', reason: 'auth' });
  });

  it('失败原因归类：连得上之前失败=连不上；鉴权=被拒绝；通过鉴权但译文为空=翻译为空', () => {
    expect(keyFailReason({ stage: 'connect', ok: false, translated_nonempty: false })).toBe('connect');
    expect(keyFailReason({ stage: 'auth', ok: false, translated_nonempty: false })).toBe('auth');
    expect(keyFailReason({ stage: 'translate', ok: true, translated_nonempty: false })).toBe('empty_result');
  });

  it('下一步：选本地/稍后再填直接可过；选云端必须已验证；选系统翻译必须语言包已装（两向合并态）', () => {
    expect(translateReady('later', false)).toBe(true);
    expect(translateReady('local', false)).toBe(true);
    expect(translateReady('cloud', false)).toBe(false);
    expect(translateReady('cloud', true)).toBe(true);
    expect(translateReady('system_mt', false, false)).toBe(false);
    expect(translateReady('system_mt', false, true)).toBe(true);
    expect(translateReady('realtime', false, false, false)).toBe(false);
    expect(translateReady('realtime', false, false, true)).toBe(true);
    expect(translateReady(null, true)).toBe(false);
  });
});

describe('云端同传凭据判定（票 03）', () => {
  const base = {
    provider: 'gemini' as const,
    auth: 'adc' as const,
    project: 'proj-1',
    keys: { geminiKey: '', doubaoApiKey: '', doubaoAppKey: '', doubaoAccessKey: '' },
    saved: { gemini: false, doubaoApi: false, doubaoApp: false, doubaoAccess: false },
    adc: 'logged_in' as const,
  };

  it('Gemini ADC：项目 + 已登录才算齐全；未登录 / 缺项目都标缺口', () => {
    expect(realtimeCredentialProblem(base)).toBeNull();
    expect(realtimeCredentialProblem({ ...base, adc: 'logged_out' })).toBe('adc');
    expect(realtimeCredentialProblem({ ...base, adc: 'unknown' })).toBe('adc');
    expect(realtimeCredentialProblem({ ...base, project: '  ' })).toBe('project');
  });

  it('Gemini API Key：新填或已保存的非空 Key 均可；空 Key 标缺口', () => {
    const keyed = { ...base, auth: 'api_key' as const };
    expect(realtimeCredentialProblem({ ...keyed, keys: { ...keyed.keys, geminiKey: 'AIza-x' } })).toBeNull();
    expect(realtimeCredentialProblem({ ...keyed, saved: { ...keyed.saved, gemini: true } })).toBeNull();
    expect(realtimeCredentialProblem(keyed)).toBe('key');
  });

  it('豆包：API Key，或 App Key + Access Key 成对；半对不算', () => {
    const doubao = { ...base, provider: 'doubao' as const };
    expect(realtimeCredentialProblem({ ...doubao, keys: { ...doubao.keys, doubaoApiKey: 'k' } })).toBeNull();
    expect(
      realtimeCredentialProblem({ ...doubao, keys: { ...doubao.keys, doubaoAppKey: 'a', doubaoAccessKey: 'b' } }),
    ).toBeNull();
    expect(realtimeCredentialProblem({ ...doubao, keys: { ...doubao.keys, doubaoAppKey: 'a' } })).toBe('key');
    expect(realtimeCredentialProblem(doubao)).toBe('key');
  });

  it('凭据齐全但未确认告知 → 不能进入下一步', () => {
    expect(realtimeReady(base, true)).toBe(true);
    expect(realtimeReady(base, false)).toBe(false);
  });
});

describe('完成页四分支（票 37，WA-9 / WA-10 / WA-12）', () => {
  it('四项全通 + 虚拟麦已装：可以开会了，无缺失行、无能力行、无装机建议', () => {
    expect(completionView({ missing: [], vmicInstalled: true })).toEqual({
      ready: true,
      rows: [],
      vmicHint: false,
      vmicSuggestion: false,
      reinstallModels: false,
      systemAudioRestart: false,
      translateProvider: null,
      localGap: null,
      localKind: null,
      localModel: null,
      trial: 'ready',
    });
  });

  it('当前翻译事实：传入服务商名则原样带回；稍后再填 / 没配置为 null', () => {
    expect(completionView({ missing: [], vmicInstalled: true, translateProviderName: 'DeepSeek' }).translateProvider).toBe('DeepSeek');
    expect(completionView({ missing: ['translate'], vmicInstalled: true }).translateProvider).toBeNull();
  });

  it('四项全通、仅虚拟麦未装：主结论仍是全通；有能力提示行 + 会前建议（配就地入口）', () => {
    const v = completionView({ missing: [], vmicInstalled: false });
    expect(v.ready).toBe(true);
    expect(v.rows).toEqual([]);
    expect(v.vmicHint).toBe(true);
    expect(v.vmicSuggestion).toBe(true);
  });

  it('任意地基缺失：还差一步，按固定顺序只列缺失项；虚拟麦未装只加能力行、不出会前建议', () => {
    const v = completionView({ missing: ['models', 'system_audio'], vmicInstalled: false });
    expect(v.ready).toBe(false);
    expect(v.rows).toEqual(['system_audio', 'models']);
    expect(v.vmicHint).toBe(true);
    expect(v.vmicSuggestion).toBe(false);
  });

  it('地基缺失 + 虚拟麦已装：无能力行、无建议', () => {
    const v = completionView({ missing: ['translate'], vmicInstalled: true });
    expect(v).toMatchObject({ ready: false, rows: ['translate'], vmicHint: false, vmicSuggestion: false });
  });

  it('模型清单读不出来（损坏到无法识别）：只有该行走重新安装分支', () => {
    expect(completionView({ missing: ['models'], vmicInstalled: true, modelsUnreadable: true }).reinstallModels).toBe(true);
    expect(completionView({ missing: ['models'], vmicInstalled: true, modelsUnreadable: false }).reinstallModels).toBe(false);
    expect(completionView({ missing: ['system_audio'], vmicInstalled: true, modelsUnreadable: true }).reinstallModels).toBe(false);
  });

  it('试一试（票 22）：只看说话相关地基；系统声音缺失不影响，多缺口按麦克风 → 翻译 → 组件取第一个出口', () => {
    expect(completionView({ missing: [], vmicInstalled: true }).trial).toBe('ready');
    expect(completionView({ missing: ['system_audio'], vmicInstalled: true }).trial).toBe('ready');
    expect(completionView({ missing: ['microphone'], vmicInstalled: true }).trial).toBe('need_microphone');
    expect(completionView({ missing: ['translate'], vmicInstalled: true }).trial).toBe('need_translate');
    expect(completionView({ missing: ['models'], vmicInstalled: true }).trial).toBe('need_models');
    expect(completionView({ missing: ['models', 'translate', 'microphone'], vmicInstalled: true }).trial).toBe('need_microphone');
    expect(completionView({ missing: ['models', 'translate'], vmicInstalled: true }).trial).toBe('need_translate');
  });
});

describe('本机 AI 探测三态与完成页缺口（2026-11-25）', () => {
  it('可用：ready + 当前模型；其余三态各自给唯一动作', () => {
    expect(localProbeView({ state: 'ready', models: [{ name: 'qwen3:4b' }] })).toEqual({
      state: 'ready',
      ready: true,
      model: 'qwen3:4b',
      action: null,
    });
    expect(localProbeView({ state: 'not_installed', models: [] })).toMatchObject({ ready: false, action: 'install' });
    expect(localProbeView({ state: 'not_running', models: [] })).toMatchObject({ ready: false, action: 'start' });
    expect(localProbeView({ state: 'no_model', models: [] })).toMatchObject({ ready: false, action: 'download_model' });
    // 不认识的状态 / 没有结果一律按未知（可重检），不冒充可用。
    expect(localProbeView({ state: 'weird' })).toMatchObject({ state: 'unknown', ready: false, action: 'recheck' });
    expect(localProbeView(null)).toMatchObject({ state: 'unknown', ready: false, action: 'recheck' });
  });

  it('动作与说明键按后端区分；加载中等只给重新检测', () => {
    expect(localActionLabelKey('install')).toBe('wizard.tr.local.action.install');
    expect(localActionLabelKey('start')).toBe('wizard.tr.local.action.start');
    expect(localActionLabelKey('download_model')).toBe('wizard.tr.local.action.download_model');
    expect(localActionLabelKey('wait')).toBe('wizard.tr.local.action.recheck');
    expect(localGuideKey('ollama', 'install')).toBe('local.guide.install.ollama');
    expect(localGuideKey('lmstudio', 'download_model')).toBe('local.guide.model.lmstudio');
    expect(localGuideKey('ollama', 'recheck')).toBeNull();
  });

  it('完成页：本机 AI 未就绪才带具体缺口；可用 / 云端不带', () => {
    expect(localGapOf(localProbeView({ state: 'not_installed' }))).toBe('not_installed');
    expect(localGapOf(localProbeView({ state: 'ready', models: [{ name: 'm' }] }))).toBeNull();
    expect(localGapOf(null)).toBe('unknown');
    const v = completionView({
      missing: ['translate'],
      vmicInstalled: true,
      localGap: 'no_model',
      localKind: 'lmstudio',
    });
    expect(v).toMatchObject({ ready: false, rows: ['translate'], localGap: 'no_model', localKind: 'lmstudio' });
    // 翻译不缺失时，本地缺口不进入完成页。
    expect(completionView({ missing: [], vmicInstalled: true, localGap: 'not_installed' }).localGap).toBeNull();
  });
});

describe('第 3 步：末步结论（D61⑤）', () => {
  const base = { permsOk: true, modelReady: true, translateChosen: 'cloud' as const };
  it('全部就绪才是绿色可以旁听', () => {
    expect(finishVerdict(base)).toEqual({ kind: 'ready' });
    expect(finishVerdict({ ...base, translateChosen: 'local' })).toEqual({ kind: 'ready' });
  });
  it('模型未就绪 / 权限没开 / 翻译未设置 都是「还差一步」（模型优先，因为它决定旁听起不起得来）', () => {
    expect(finishVerdict({ ...base, modelReady: false, permsOk: false })).toEqual({ kind: 'todo', problem: 'model' });
    expect(finishVerdict({ ...base, permsOk: false })).toEqual({ kind: 'todo', problem: 'perms' });
    expect(finishVerdict({ ...base, translateChosen: 'later' })).toEqual({ kind: 'todo', problem: 'translate' });
    expect(finishVerdict({ ...base, translateChosen: null })).toEqual({ kind: 'todo', problem: 'translate' });
  });
  it('完成时只增不改 done_steps：旧值保留，新值并入去重；被“稍后”的项不记完成', () => {
    expect(doneStepsAfterFinish(['models', 'vmic'])).toEqual(['models', 'vmic', 'perms', 'ai']);
    expect(doneStepsAfterFinish(['perms'])).toEqual(['perms', 'ai']);
    expect(doneStepsAfterFinish([], ['perms'])).toEqual(['ai']);
  });
});

describe('授权后仍没生效（N-804）：提示移除再重新添加', () => {
  it('去过系统设置 + 回来复查过 + 仍未就绪才提示', () => {
    expect(needsReauthHint('not_determined', true, true)).toBe(true);
    expect(needsReauthHint('denied', true, true)).toBe(true);
    expect(needsReauthHint('granted', true, true)).toBe(false);
    expect(needsReauthHint('not_determined', false, true)).toBe(false);
    expect(needsReauthHint('not_determined', true, false)).toBe(false);
  });
});

describe('请求之后的走向（WA-4 / WA-5）', () => {
  it('麦克风请求后仍未授权 → 再试；已授权 → 完成；系统声音刚授权 → 重启', () => {
    expect(permFollowUp('microphone', 'not_determined', 'not_determined')).toBe('retry');
    expect(permFollowUp('microphone', 'granted', 'granted')).toBe('done');
    expect(permFollowUp('system_audio', 'not_determined', 'granted')).toBe('restart');
  });
});

describe('第 2 步模型块按包型分流（工单 07）', () => {
  const base = { pack: 'minimal' as const, coreReady: false };
  it('推荐包不出现组合选择/下载入口；成员不齐只报“安装包不完整”', () => {
    expect(modelBlock({ ...base, pack: 'recommended', incomplete: false })).toBe('hidden');
    expect(modelBlock({ ...base, pack: 'recommended', incomplete: true })).toBe('incomplete');
  });

  it('最小包未就绪才出现模型块：可选组合 → 下载中 → 失败 → 稍后', () => {
    expect(modelBlock(base)).toBe('choose');
    expect(modelBlock({ ...base, busy: true })).toBe('downloading');
    expect(modelBlock({ ...base, failed: 2 })).toBe('failed');
    expect(modelBlock({ ...base, later: true })).toBe('later');
    expect(modelBlock({ ...base, found: true })).toBe('found');
  });

  it('核心就绪即隐藏；坏包只给重新安装', () => {
    expect(modelBlock({ ...base, coreReady: true })).toBe('hidden');
    expect(modelBlock({ ...base, pack: 'broken' })).toBe('unreadable');
  });
});

describe('焦点陷阱的纯函数（D61④）', () => {
  it('Tab 在最后一个回到第一个，Shift+Tab 在第一个回到最后一个', () => {
    expect(nextFocusIndex(3, 2, false)).toBe(0);
    expect(nextFocusIndex(3, 0, true)).toBe(2);
    expect(nextFocusIndex(3, 0, false)).toBe(1);
    expect(nextFocusIndex(3, -1, false)).toBe(0);
    expect(nextFocusIndex(3, -1, true)).toBe(2);
    expect(nextFocusIndex(0, 0, false)).toBe(-1);
  });

  it('隐藏分支里的控件不进入循环', () => {
    const root = document.createElement('div');
    root.innerHTML = '<button id="a">a</button><div hidden><button id="b">b</button></div><button id="c">c</button>';
    expect(focusables(root).map((el) => el.id)).toEqual(['a', 'c']);
  });
});
