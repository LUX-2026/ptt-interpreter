import zh from '$lib/i18n/zh-CN.json';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { AppErrorDto } from '$lib/bindings';
import { QuickController } from './controller.svelte';
import { errorCategory, errorNotice, errorText } from './errors';
import { ERROR_TTL_MS, QuickStateStore } from './state.svelte';
import { fakeQuick } from './testkit';
import type { TrayState } from './types';
import trayMeeting from '../../../../../tests/fixtures/quick/tray_state.meeting.json';

const dto = (code: string, user_message: string, over: Partial<AppErrorDto> = {}): AppErrorDto => ({
  code,
  user_message,
  buttons: [],
  retryable: false,
  detail: null,
  ...over,
});

beforeEach(() => vi.useFakeTimers());
afterEach(() => vi.useRealTimers());

describe('错误事件 → 原因 + 下一步', () => {
  it('按类别给按钮：缺模型→设置/模型；设备与权限→向导；AI→设置/AI；其余→设置/诊断（导出诊断包）', () => {
    expect(errorNotice(dto('E_MODEL_MISSING', '语音模型不完整')).buttons[0]).toEqual({
      labelKey: 'quick.err.btn.models',
      action: { type: 'open', route: 'settings/models' },
    });
    for (const c of ['E_NO_INPUT_DEVICE', 'E_DEVICE_LOST', 'E_DRIVER_ABSENT', 'E_PERM_MIC', 'E_DEVICE_FORMAT_UNSUPPORTED']) {
      expect(errorNotice(dto(c, '设备问题')).buttons[0]?.action).toEqual({ type: 'wizard' });
    }
    // 不支持的输入格式：后端白话原样显示（不泄露错误码）。
    expect(errorText(dto('E_DEVICE_FORMAT_UNSUPPORTED', '这台设备的输入格式暂不支持'))).toBe('这台设备的输入格式暂不支持');
    expect(errorNotice(dto('E_TR_AUTH', 'Key 不对')).buttons[0]?.action).toEqual({ type: 'open', route: 'settings/ai' });
    expect(errorNotice(dto('E_DB', '存不进去')).buttons[0]?.action).toEqual({ type: 'open', route: 'settings/diagnostics' });
    expect(errorCategory('E_WHATEVER')).toBe('other');
    // 至多 2 个按钮：下一步 + 知道了
    expect(errorNotice(dto('E_DB', 'x')).buttons.map((b) => b.labelKey)).toEqual(['quick.err.btn.diag', 'quick.err.btn.dismiss']);
  });

  it('确认快捷键被占用：说真实键位与动作，按钮去设置·快捷键，不落通用诊断（票 01）', () => {
    const hotkeys = { confirm_send: '⌃⌥Y', confirm_discard: '⌃⌥N', confirm_retranslate: '⌃⌥R' };
    const send = errorNotice(dto('E_HOTKEY_CONFLICT', '该快捷键已被占用，换一个', { detail: 'hotkey:confirm_send:register_failed' }), 'global', hotkeys);
    expect(send.text).toBe('⌃⌥Y 被占用：请点『发送』，或去设置改键');
    expect(send.buttons.map((b) => [b.labelKey, b.action])).toEqual([
      ['quick.err.btn.keys', { type: 'open', route: 'settings/keys' }],
      ['quick.err.btn.dismiss', { type: 'dismiss' }],
    ]);
    expect(
      errorNotice(dto('E_HOTKEY_CONFLICT', 'x', { detail: 'hotkey:confirm_discard:register_failed' }), 'global', hotkeys).text,
    ).toBe('⌃⌥N 被占用：请点『放弃』，或去设置改键');
    expect(
      errorNotice(dto('E_HOTKEY_CONFLICT', 'x', { detail: 'hotkey:confirm_retranslate:register_failed' }), 'global', hotkeys).text,
    ).toBe('⌃⌥R 被占用：请用面板按钮，或去设置改键');
    // 键位还没送到（或未设置）：不编造键位，但出口仍是改键。
    expect(errorNotice(dto('E_HOTKEY_CONFLICT', 'x', { detail: 'hotkey:confirm_send' }), 'global', {}).text).toBe(
      zh['quick.err.confirm_key_busy_nokey'],
    );
    // 其他热键的冲突仍走通用分类，不劫持。
    expect(errorNotice(dto('E_HOTKEY_CONFLICT', 'x', { detail: 'hotkey:phrase_2' }), 'global', hotkeys).buttons[0]?.action).toEqual({
      type: 'open',
      route: 'settings/diagnostics',
    });
  });

  it('自动切换默认输入还原失败：按钮「重新选择」落在输入设备行（home?focus=input_device），不走向导', () => {
    expect(errorCategory('E_AUTO_DEFAULT_RESTORE')).not.toBe('device');
    expect(errorNotice(dto('E_AUTO_DEFAULT_RESTORE', '没能还原原来的默认输入设备')).buttons.map((b) => [b.labelKey, b.action])).toEqual([
      ['quick.err.btn.reselect', { type: 'open', route: 'home?focus=input_device' }],
      ['quick.err.btn.dismiss', { type: 'dismiss' }],
    ]);
  });

  it('同室收音三个错误码：出口落在听源行（home?focus=listen_source），按钮逐字按 spec/errors.md', () => {
    expect(errorNotice(dto('E_LISTEN_ROOM_UNSET', '还没选房间麦克风，同室收音没法开始')).buttons.map((b) => [b.labelKey, b.action])).toEqual([
      ['quick.err.btn.device_status', { type: 'open', route: 'home?focus=listen_source' }],
      ['quick.err.btn.dismiss', { type: 'dismiss' }],
    ]);
    expect(
      errorNotice(dto('E_LISTEN_ROOM_LOST', '房间麦克风不在了，同室收音已停（没有自动换设备）')).buttons.map((b) => [b.labelKey, b.action]),
    ).toEqual([
      ['quick.health.btn.recheck', { type: 'run', id: 'cmd.listen.recheck' }],
      ['quick.err.btn.reselect', { type: 'open', route: 'home?focus=listen_source' }],
    ]);
    expect(errorNotice(dto('E_LISTEN_ROOM_PERM', '没有麦克风权限，听不到房间里的声音')).buttons.map((b) => [b.labelKey, b.action])).toEqual([
      ['quick.health.btn.open_settings', { type: 'perm', kind: 'microphone' }],
      ['quick.err.btn.dismiss', { type: 'dismiss' }],
    ]);
    // 白话原样透传，不落通用「出错了」。
    expect(errorNotice(dto('E_LISTEN_ROOM_UNSET', '还没选房间麦克风，同室收音没法开始')).text).toBe('还没选房间麦克风，同室收音没法开始');
  });

  it('系统翻译三码：白话原样显示，按钮按 spec 给出路（下载语言包 / 换翻译方式）（票 19）', () => {
    // PACK：语言包未下载 → 「下载语言包」；直达设置页并打开纯本地配置弹框、定位语言包行（票 19 出口）。
    const pack = errorNotice(dto('E_TR_SYSMT_PACK', '系统翻译的语言包还没下载，字幕先显示原文'));
    expect(pack.text).toBe('系统翻译的语言包还没下载，字幕先显示原文');
    expect(pack.buttons.map((b) => [b.labelKey, b.action])).toEqual([
      ['settings.ai.sysmt.download', { type: 'open', route: 'settings?section=lang-pack' }],
      ['quick.err.btn.dismiss', { type: 'dismiss' }],
    ]);
    // UNSUPPORTED：不支持该语言对/系统版本 → 「换翻译方式」。
    const unsupported = errorNotice(dto('E_TR_SYSMT_UNSUPPORTED', '这台电脑不支持系统翻译'));
    expect(unsupported.text).toBe('这台电脑不支持系统翻译');
    expect(unsupported.buttons.map((b) => [b.labelKey, b.action])).toEqual([
      ['settings.ai.sysmt.switch_provider', { type: 'open', route: 'settings' }],
      ['quick.err.btn.dismiss', { type: 'dismiss' }],
    ]);
    // UNAVAILABLE：helper 不可用（重试耗尽）→ 「换翻译方式」；失败句由核心队列自动补译，无独立重试命令。
    const unavailable = errorNotice(dto('E_TR_SYSMT_UNAVAILABLE', '系统翻译没能启动，字幕先显示原文'));
    expect(unavailable.text).toBe('系统翻译没能启动，字幕先显示原文');
    expect(unavailable.buttons.map((b) => [b.labelKey, b.action])).toEqual([
      ['settings.ai.sysmt.switch_provider', { type: 'open', route: 'settings' }],
      ['quick.err.btn.dismiss', { type: 'dismiss' }],
    ]);
    // 不再落通用「导出诊断包」（对这三个码是死胡同）。
    for (const n of [pack, unsupported, unavailable]) {
      expect(n.buttons.some((b) => b.labelKey === 'quick.err.btn.diag')).toBe(false);
    }
  });

  it('文案：用后端白话；含错误码或空则退成通用句（不泄露 E_ 码）', () => {
    expect(errorText(dto('E_MODEL_MISSING', '语音模型不完整'))).toBe('语音模型不完整');
    expect(errorText(dto('E_X', ''))).toBe(zh['quick.err.generic']);
    expect(errorText(dto('E_X', '失败 E_MODEL_MISSING'))).toBe(zh['quick.err.generic']);
  });

  it('E_TR_RATE 终态兜底按链路取专句：发言不承诺自动重试，旁听写稍后补齐（票 18）', () => {
    expect(errorText(dto('E_TR_RATE', ''), 'speak')).toBe(zh['quick.err.tr_rate.speak']);
    expect(errorText(dto('E_TR_RATE', '限流 E_TR_RATE'), 'listen')).toBe(zh['quick.err.tr_rate.listen']);
    expect(errorText(dto('E_TR_RATE', ''), 'global')).toBe(zh['quick.err.generic']);
    expect(zh['quick.err.tr_rate.speak']).not.toContain('自动重试');
    expect(zh['quick.err.tr_rate.listen']).toContain('补齐');
    const s = new QuickStateStore();
    s.onError({ dto: dto('E_TR_RATE', ''), chain: 'speak' });
    expect(s.notice?.text).toBe(zh['quick.err.tr_rate.speak']);
  });
});

describe('QuickStateStore 接 error 事件', () => {
  it('error 事件优先于“听不到声音”提示；“知道了”先收错误，再次才忽略健康提示', () => {
    const s = new QuickStateStore();
    s.onListenHealth('perm_lost');
    expect(s.notice?.kind).toBe('perm_lost');
    s.onError({ dto: dto('E_MODEL_MISSING', '语音模型不完整'), chain: 'global' });
    expect(s.notice?.kind).toBe('error');
    s.dismissNotice();
    expect(s.notice?.kind).toBe('perm_lost');
    s.dismissNotice();
    expect(s.notice).toBeNull();
  });

  it('可重试的错误到期自动消失，不可重试的留着；旁听从没在听变成在听也清掉', () => {
    const s = new QuickStateStore();
    s.onError({ dto: dto('E_TR_TIMEOUT', '翻译超时', { retryable: true }), chain: 'global' });
    vi.advanceTimersByTime(ERROR_TTL_MS + 1);
    expect(s.notice).toBeNull();
    s.onError({ dto: dto('E_MODEL_MISSING', '语音模型不完整'), chain: 'global' });
    vi.advanceTimersByTime(ERROR_TTL_MS * 4);
    expect(s.notice?.kind).toBe('error');
    s.applyTray({ ...(trayMeeting as unknown as TrayState), listen: 'off', health: 'ok' });
    expect(s.notice?.kind).toBe('error'); // 仍没在听：保留
    s.applyTray({ ...(trayMeeting as unknown as TrayState), listen: 'on', health: 'ok' });
    expect(s.notice).toBeNull();
  });

  it('同一个坏键连续上报不重复刷屏，也不重置自动消失计时（票 01）', () => {
    const s = new QuickStateStore();
    s.applyTray({
      ...(trayMeeting as unknown as TrayState),
      health: 'ok',
      hotkeys: { ...(trayMeeting as unknown as TrayState).hotkeys, confirm_send: '⌃⌥Y' },
    });
    const same = {
      dto: dto('E_HOTKEY_CONFLICT', '该快捷键已被占用，换一个', { detail: 'hotkey:confirm_send:register_failed', retryable: true }),
      chain: 'global' as const,
    };
    s.onError(same);
    expect(s.notice?.text).toBe('⌃⌥Y 被占用：请点『发送』，或去设置改键');
    vi.advanceTimersByTime(ERROR_TTL_MS - 1000);
    s.onError(same);
    vi.advanceTimersByTime(2000);
    expect(s.notice).toBeNull();
  });

  it('控制器订阅 error 事件，按钮：[去修复模型] 导航到 settings/models；[导出诊断包] 到 settings/diagnostics；设备类开向导', async () => {
    const f = fakeQuick();
    const navigate = vi.fn();
    const c = new QuickController(f.api, f.events, { navigate });
    const off = await c.attach();
    f.emit.error(dto('E_MODEL_MISSING', '语音模型不完整'));
    expect(c.state.notice?.text).toBe('语音模型不完整');
    await c.healthAction(c.state.notice!.buttons[0]!.action);
    expect(navigate).toHaveBeenCalledWith('settings/models');
    f.emit.error(dto('E_NO_INPUT_DEVICE', '找不到可用的麦克风'));
    await c.healthAction(c.state.notice!.buttons[0]!.action);
    expect(f.api.openWizard).toHaveBeenCalledTimes(1);
    // 自动切换默认输入还原失败：不打开向导，导航到输入设备行。
    f.emit.error(dto('E_AUTO_DEFAULT_RESTORE', '没能还原原来的默认输入设备'));
    await c.healthAction(c.state.notice!.buttons[0]!.action);
    expect(f.api.openWizard).toHaveBeenCalledTimes(1);
    expect(navigate).toHaveBeenLastCalledWith('home?focus=input_device');
    await c.healthAction(c.state.notice!.buttons[1]!.action); // 知道了
    expect(c.state.notice).toBeNull();
    off();
  });

  it('系统翻译三码的横幅按钮可点：都导航到设置，给换方式/下载包的出路（票 19）', async () => {
    const f = fakeQuick();
    const navigate = vi.fn();
    const c = new QuickController(f.api, f.events, { navigate });
    const off = await c.attach();
    const cases = [
      // PACK 直接落到「纯本地配置」弹框的语言包行；另两码回设置页换方式。
      ['E_TR_SYSMT_PACK', '系统翻译的语言包还没下载，字幕先显示原文', 'settings?section=lang-pack'],
      ['E_TR_SYSMT_UNSUPPORTED', '这台电脑不支持系统翻译', 'settings'],
      ['E_TR_SYSMT_UNAVAILABLE', '系统翻译没能启动，字幕先显示原文', 'settings'],
    ] as const;
    for (const [code, msg, route] of cases) {
      f.emit.error(dto(code, msg));
      expect(c.state.notice?.text).toBe(msg);
      await c.healthAction(c.state.notice!.buttons[0]!.action);
      expect(navigate).toHaveBeenLastCalledWith(route);
    }
    off();
  });
});
