import zh from '$lib/i18n/zh-CN.json';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { IpcError } from '$lib/ipc';
import { QuickController } from '$lib/quick/controller.svelte';
import { fakeQuick } from '$lib/quick/testkit';
import { tick } from 'svelte';
import type { QuickReceipt, SceneDto, SceneList, TrayState } from '$lib/quick/types';
import trayMeeting from '../../../../../../tests/fixtures/quick/tray_state.meeting.json';
import sceneListFx from '../../../../../../tests/fixtures/quick/scene_list.json';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(async () => null) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}), emit: vi.fn(), once: vi.fn(), emitTo: vi.fn() }));

import ScenesPage from './ScenesPage.svelte';

const list = sceneListFx as unknown as SceneList;
const user = list.user[0]!;
const receipt: QuickReceipt = { op_id: 31, kind: 'scene_delete', label: '已删除', expires_ms: 10000 };
const ipcErr = (detail: string) => new IpcError({ code: 'E_INTERNAL', user_message: '后端文案', buttons: [], retryable: false, detail });

async function setup() {
  const f = fakeQuick({ scenes: list, config: { scene_on_start: 'last', subtitle: {} }, tray: trayMeeting as unknown as TrayState });
  const controller = new QuickController(f.api, f.events);
  render(ScenesPage, { controller });
  await waitFor(() => expect(screen.getByTestId(`scene-row-${user.id}`)).toBeTruthy());
  return { f, controller };
}
afterEach(cleanup);

describe('场景管理页', () => {
  it('列出我的场景；内置四项只在预设条出现一次，不重复成第二张列表', async () => {
    await setup();
    const mine = screen.getByTestId(`scene-row-${user.id}`);
    expect(within(mine).getByText(user.name)).toBeTruthy();
    const bar = screen.getByTestId('preset-bar');
    for (const id of ['subtitle_only', 'listen_voice', 'careful', 'fast']) {
      expect(within(bar).getByTestId(`preset-${id}`)).toBeInTheDocument();
    }
    expect(screen.queryByTestId('scene-row-builtin.fast')).toBeNull();
  });

  it('套用走 quick_run scene.<id>（与菜单同一执行器）', async () => {
    const { f } = await setup();
    await fireEvent.click(within(screen.getByTestId(`scene-row-${user.id}`)).getByTestId('scene-apply'));
    expect(f.api.quickRun).toHaveBeenCalledWith(`scene.${user.id}`, undefined);
  });

  it('重命名：回车保存；重名时行内红字“已有同名场景”', async () => {
    const { f } = await setup();
    const row = screen.getByTestId(`scene-row-${user.id}`);
    await fireEvent.click(within(row).getByTestId('scene-rename'));
    const input = screen.getByTestId('scene-rename-input') as HTMLInputElement;
    await fireEvent.input(input, { target: { value: '客户周会' } });
    f.api.sceneUpdate.mockRejectedValueOnce(ipcErr('scene_name_taken'));
    await fireEvent.keyDown(input, { key: 'Enter' });
    await waitFor(() => expect(screen.getByTestId('scene-row-error').textContent).toBe(zh['settings.scenes.err.name_taken']));
    expect(f.api.sceneUpdate).toHaveBeenCalledWith(user.id, { name: '客户周会' });
    f.api.sceneUpdate.mockResolvedValueOnce({ ...user, name: '客户周会' } as SceneDto);
    await fireEvent.keyDown(screen.getByTestId('scene-rename-input'), { key: 'Enter' });
    await waitFor(() => expect(screen.queryByTestId('scene-rename-input')).toBeNull());
  });

  it('置顶写 pinned（取反）；失败时行内给白话', async () => {
    const { f } = await setup();
    const row = screen.getByTestId(`scene-row-${user.id}`);
    await fireEvent.click(within(row).getByTestId('scene-pin'));
    expect(f.api.sceneUpdate).toHaveBeenCalledWith(user.id, { pinned: false });
    f.api.sceneUpdate.mockRejectedValueOnce(ipcErr('boom'));
    await fireEvent.click(within(row).getByTestId('scene-pin'));
    await waitFor(() => expect(screen.getByTestId('scene-row-error').textContent).toBe('后端文案'));
  });

  async function recordHotkey(code: string, mods: Partial<KeyboardEventInit> = { ctrlKey: true, altKey: true }) {
    const field = screen.getByTestId(`scene-hotkey-${user.id}`);
    await fireEvent.click(field);
    await fireEvent.keyDown(field, { code, ...mods });
  }

  it('场景热键录入：录到的组合写 hotkey 字段（setHotkey 路径）', async () => {
    const { f } = await setup();
    f.api.sceneUpdate.mockResolvedValueOnce({ ...user, hotkey: 'Ctrl+Alt+K' } as SceneDto);
    await recordHotkey('KeyK');
    await waitFor(() => expect(f.api.sceneUpdate).toHaveBeenCalledWith(user.id, { hotkey: 'Ctrl+Alt+K' }));
  });

  it('场景热键冲突：显示具体原因（系统保留/已被占用），不是错误码，也不是笼统一句', async () => {
    const { f } = await setup();
    f.api.sceneUpdate.mockRejectedValueOnce(
      new IpcError({ code: 'E_HOTKEY_CONFLICT', user_message: 'x', buttons: [], retryable: false, detail: `hotkey:scene_${user.id}:reserved` }),
    );
    await recordHotkey('KeyQ', { metaKey: true });
    await waitFor(() => expect(screen.getByTestId('scene-row-error').textContent).toBe(zh['settings.hotkeys.reason.reserved']));
    expect(screen.getByTestId('scene-row-error').textContent).not.toContain('E_HOTKEY');
  });

  it('清除场景热键：写空串', async () => {
    const { f } = await setup();
    const field = screen.getByTestId(`scene-hotkey-${user.id}`);
    await fireEvent.click(field);
    f.api.sceneUpdate.mockResolvedValueOnce({ ...user, hotkey: null } as SceneDto);
    await fireEvent.keyDown(field, { code: 'Delete' });
    await waitFor(() => expect(f.api.sceneUpdate).toHaveBeenCalledWith(user.id, { hotkey: '' }));
  });

  it('tray_state 反复到达（场景没变）不会重读列表，也不会重置正在选的“会议开始时套用”', async () => {
    const { f, controller } = await setup();
    await controller.attach();
    const sel = screen.getByTestId('scene-on-start') as HTMLSelectElement;
    await waitFor(() => expect(sel.value).toBe('last'));
    await tick();
    await waitFor(() => expect(controller.state.tray).not.toBeNull()); // 首个快照带来场景名单，允许因此重读一次
    await tick();
    const before = f.api.sceneList.mock.calls.length;
    // 用户把下拉框改成别的值，但还没落盘
    await fireEvent.change(sel, { target: { value: user.id } });
    for (let i = 0; i < 4; i += 1) f.emit.tray({ ...(trayMeeting as unknown as TrayState), elapsed_s: i });
    await tick();
    expect(f.api.sceneList.mock.calls.length).toBe(before);
    expect(sel.value).toBe(user.id);
  });

  it('删除：调 scene_delete，反馈带 [撤销]（用后端回执），列表重读', async () => {
    const { f, controller } = await setup();
    f.api.sceneDelete.mockResolvedValue(receipt);
    await fireEvent.click(within(screen.getByTestId(`scene-row-${user.id}`)).getByTestId('scene-delete'));
    await waitFor(() => expect(controller.toasts.current?.text).toBe(`已删除「${user.name}」`));
    expect(controller.toasts.current?.actions.map((a) => a.label)).toEqual([zh['quick.toast.undo_btn']]);
    await controller.toasts.current!.actions[0]!.run();
    expect(f.api.quickUndo).toHaveBeenCalledWith(31);
    expect(f.api.sceneList.mock.calls.length).toBeGreaterThan(1);
  });

  it('另存为：自动命名可留空；成功后反馈带 [撤销]（撤销 = 删掉刚存的）', async () => {
    const { f, controller } = await setup();
    f.api.sceneSave.mockResolvedValue({ id: 'sNEW', name: '场景 1', builtin: false, values: null } as SceneDto);
    await fireEvent.click(screen.getByTestId('scene-save-btn'));
    await waitFor(() => expect(f.api.sceneSave).toHaveBeenCalledWith(null, null, null));
    await waitFor(() => expect(controller.toasts.current?.text).toBe('已存为「场景 1」'));
    await controller.toasts.current!.actions[0]!.run();
    expect(f.api.sceneDelete).toHaveBeenCalledWith('sNEW');
  });

  it('另存为：只勾部分分组；全不勾给提示；重名/满 12 个给白话', async () => {
    const { f } = await setup();
    await fireEvent.click(screen.getByTestId('scene-group-ai'));
    f.api.sceneSave.mockResolvedValue({ id: 'sN', name: 'x', builtin: false, values: null } as SceneDto);
    await fireEvent.input(screen.getByTestId('scene-save-name'), { target: { value: ' 面试 ' } });
    await fireEvent.click(screen.getByTestId('scene-save-btn'));
    await waitFor(() => expect(f.api.sceneSave).toHaveBeenCalledWith('面试', ['lang', 'io', 'voice', 'subtitle'], null));
    await waitFor(() => expect((screen.getByTestId('scene-save-btn') as HTMLButtonElement).disabled).toBe(false)); // 等这一次存完

    f.api.sceneSave.mockRejectedValueOnce(ipcErr('scene_name_taken'));
    await fireEvent.click(screen.getByTestId('scene-save-btn'));
    await waitFor(() => expect(screen.getByTestId('scene-save-error').textContent).toBe(zh['settings.scenes.err.name_taken']));
    f.api.sceneSave.mockRejectedValueOnce(ipcErr('scene_limit'));
    await fireEvent.click(screen.getByTestId('scene-save-btn'));
    await waitFor(() => expect(screen.getByTestId('scene-save-error').textContent).toBe(zh['settings.scenes.err.limit']));

    for (const g of ['lang', 'io', 'voice', 'subtitle']) await fireEvent.click(screen.getByTestId(`scene-group-${g}`));
    await fireEvent.click(screen.getByTestId('scene-group-ai'));
    await fireEvent.click(screen.getByTestId('scene-group-ai'));
    await fireEvent.click(screen.getByTestId('scene-save-btn'));
    await waitFor(() => expect(screen.getByTestId('scene-save-error').textContent).toBe(zh['settings.scenes.err.no_groups']));
  });

  it('“会议开始时套用”读 scene_on_start，改动写回', async () => {
    const { f } = await setup();
    const sel = screen.getByTestId('scene-on-start') as HTMLSelectElement;
    await waitFor(() => expect(sel.value).toBe('last'));
    await fireEvent.change(sel, { target: { value: user.id } });
    await waitFor(() => expect(f.api.setConfig).toHaveBeenCalledWith({ scene_on_start: user.id }));
    await fireEvent.change(sel, { target: { value: '' } });
    await waitFor(() => expect(f.api.setConfig).toHaveBeenLastCalledWith({ scene_on_start: '' }));
  });

  it('读不到列表：给 [重试]，不是空白', async () => {
    const f = fakeQuick({ scenes: undefined });
    const controller = new QuickController(f.api, f.events);
    render(ScenesPage, { controller });
    await waitFor(() => expect(screen.getByTestId('scenes-load-failed')).toBeTruthy());
    f.api.sceneList.mockResolvedValue(list);
    await fireEvent.click(screen.getByText(zh['settings.scenes.retry']));
    await waitFor(() => expect(screen.getByTestId(`scene-row-${user.id}`)).toBeTruthy());
  });

  it('没有自己的场景：空态说明怎么来', async () => {
    const f = fakeQuick({ scenes: { ...list, user: [] } });
    render(ScenesPage, { controller: new QuickController(f.api, f.events) });
    await waitFor(() => expect(screen.getByTestId('scenes-empty')).toBeTruthy());
  });

  it('内置常用方案条：配置来自 get_config，点胶囊经 apply_preset 写入并即时高亮', async () => {
    const f = fakeQuick({
      scenes: list,
      config: { scene_on_start: 'last', preset: 'careful', subtitle: {} },
      tray: trayMeeting as unknown as TrayState,
    });
    const controller = new QuickController(f.api, f.events);
    const applyPreset = vi.fn(async (id: string) => ({
      config: { preset: id },
      changes: [{ key: 'speak.confirm', before: true, after: false }],
    }));
    render(ScenesPage, { controller, presetServices: { applyPreset } });
    await waitFor(() => expect(screen.getByTestId('preset-bar')).toBeTruthy());
    await waitFor(() => expect(screen.getByTestId('preset-careful')).toHaveAttribute('aria-pressed', 'true'));
    await fireEvent.click(screen.getByTestId('preset-fast'));
    await waitFor(() => expect(applyPreset).toHaveBeenCalledWith('fast'));
    await waitFor(() => expect(screen.getByTestId('preset-fast')).toHaveAttribute('aria-pressed', 'true'));
    expect(screen.getByTestId('preset-toast')).toHaveTextContent('已切换到「快速发言」');
  });

  it('读不到配置：内置常用方案条禁用，不假装可切', async () => {
    const f = fakeQuick({ scenes: list, config: null });
    render(ScenesPage, { controller: new QuickController(f.api, f.events) });
    await waitFor(() => expect(screen.getByTestId('preset-bar')).toBeTruthy());
    expect(screen.getByTestId('preset-fast')).toBeDisabled();
  });
});
