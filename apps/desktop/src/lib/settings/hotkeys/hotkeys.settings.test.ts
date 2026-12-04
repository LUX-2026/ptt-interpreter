import zh from '$lib/i18n/zh-CN.json';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import HotkeysPage from './HotkeysPage.svelte';
import HotkeysPanel from './HotkeysPanel.svelte';
import {
  defaultSpec,
  effectiveValues,
  hotkeyLabel,
  isDefault,
  issueText,
  issuesFor,
  parseConflictError,
  reasonText,
  saveFailureText,
  tryAssign,
  verdict,
} from './logic';
import {
  checkHotkeyConfig,
  codeToKey,
  displayHotkey,
  formatHotkey,
  GLOBAL_HOTKEYS,
  keycaps,
  liveModifiers,
  parseHotkey,
  recordCombo,
  sameSpec,
  spokenHotkey,
} from './rules';
import { MACOS_HOTKEY_RULES } from './macos-rules.fixture';
import { genericHotkeyRules, setHotkeyRules } from './rules-state.svelte';
import { narrowIssue, type HotkeyServices } from './services';
import { EDITABLE_HOTKEYS, HOTKEY_DEFAULTS, HOTKEY_GROUPS, type HotkeyIssue } from './types';

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  // 个别用例会切到“无平台规则”或重新注入 caps；每个用例后回到 macOS 快照。
  setHotkeyRules(MACOS_HOTKEY_RULES);
});

// 防漂移测试要读仓库根下的 Rust 源码与 spec；这些在 Vite 根目录之外（?raw/静态 import 会被拒），
// 而前端没有 @types/node，所以在测试里用动态 import 取 node:fs（只在 vitest 的 Node 进程里运行）。
interface NodeFs {
  readFileSync(p: URL, enc: 'utf8'): string;
}
const nodeFs = (await import(/* @vite-ignore */ 'node:fs'.slice(0))) as unknown as NodeFs;
const here = import.meta.url; // 不直接写 new URL(x, import.meta.url)：Vite 会把它当静态资源去解析
const repoFile = (rel: string) => nodeFs.readFileSync(new URL('../../../../../../' + rel, here), 'utf8');
const hotkeyLogicRs = repoFile('crates/platform/src/hotkey_logic.rs');
const meetingUxRs = repoFile('apps/desktop/src-tauri/src/meeting_ux.rs');
const schema = JSON.parse(repoFile('spec/config.schema.json')) as {
  properties: { hotkeys: { properties: Record<string, { default: string }> } };
};

type Mods = Partial<Record<'ctrlKey' | 'altKey' | 'shiftKey' | 'metaKey', boolean>>;
const ev = (code: string, mods: Mods = {}) => ({
  code,
  ctrlKey: false,
  altKey: false,
  shiftKey: false,
  metaKey: false,
  ...mods,
});
const CA: Mods = { ctrlKey: true, altKey: true };

const err = (s: string) => {
  const r = parseHotkey(s);
  return r.ok ? null : r.error;
};

describe('settings 热键规则（镜像 hotkey_logic.rs）', () => {
  it('写法变体规范化', () => {
    const r = parseHotkey('shift+cmd+ctrl+a');
    expect(r.ok && formatHotkey(r.combo)).toBe('Ctrl+Shift+Cmd+A');
    expect(displayHotkey('⌃⌥x')).toBe('⌃⌥X');
    // 设置首屏/会议页速查/后端菜单显示同一个键位（Enter 与 Return 是同一个键）
    expect(displayHotkey('Ctrl+Alt+Enter')).toBe('⌃⌥Return');
    expect(displayHotkey('Ctrl+Alt+Return')).toBe('⌃⌥Return');
    const f = parseHotkey('f5');
    expect(f.ok && f.combo.key).toBe('F5');
    expect(parseHotkey('F13').ok).toBe(true);
    expect(sameSpec('Ctrl+Alt+Return', 'Control+Option+Enter')).toBe(true);
  });

  it('不合法写法：与 Rust parse_rejects 同一组用例', () => {
    expect(err('  ')).toBe('empty');
    expect(err('Ctrl+Alt')).toBe('no_key');
    expect(err('Ctrl+A+B')).toBe('multiple_keys');
    expect(err('X')).toBe('no_modifier');
    expect(err('Shift+X')).toBe('shift_only');
    expect(err('Ctrl+Foo')).toBe('unknown_key');
    expect(err('Ctrl+F99')).toBe('unknown_key');
  });

  it('仅 Option / Option+Shift 一律拒绝（含 F 键），加上 Ctrl 或 Cmd 才行（同 Rust parse_rejects_option_only_and_option_shift）', () => {
    expect(err('Alt+X')).toBe('option_only');
    expect(err('Option+Shift+X')).toBe('option_only');
    expect(err('⌥F5')).toBe('option_only');
    expect(err('Alt+Space')).toBe('option_only');
    expect(err('Ctrl+Alt+X')).toBeNull();
    expect(err('Cmd+Alt+X')).toBeNull();
    expect(err('Shift+F5')).toBeNull();
    expect(err('F5')).toBeNull();
    expect(checkHotkeyConfig({ panic: 'Alt+X' })).toContainEqual({ key: 'panic', kind: 'invalid', detail: 'option_only' });
  });

  it('平台规则来自 platform_caps：无规则时退回纯文字、不拦保留键、不拒绝仅 Option', () => {
    setHotkeyRules(genericHotkeyRules());
    // 同一组合的显示随规则变：无符号平台用文字名与 '+'。
    expect(displayHotkey('Ctrl+Alt+Enter')).toBe('Ctrl+Alt+Enter');
    expect(keycaps('Ctrl+Alt+Up')).toEqual(['Ctrl', 'Alt', 'Up']);
    expect(spokenHotkey('Ctrl+Alt+Enter')).toBe('Ctrl Alt Enter');
    expect(err('Alt+X')).toBeNull();
    expect(checkHotkeyConfig({ panic: 'Cmd+Shift+A' })).toEqual([]);
    // 切回 macOS 规则后立即恢复符号、Return 标签、仅 Option 拒绝与保留键。
    setHotkeyRules(MACOS_HOTKEY_RULES);
    expect(displayHotkey('Ctrl+Alt+Enter')).toBe('⌃⌥Return');
    expect(err('Alt+X')).toBe('option_only');
    expect(checkHotkeyConfig({ panic: 'Cmd+Shift+A' })).toContainEqual({
      key: 'panic',
      kind: 'reserved',
      detail: 'Zoom 静音/取消静音',
    });
  });

  it('平台的 hotkey_rules 经 get_platform_caps 写入活动规则', async () => {
    const { platform } = await import('$lib/stores/platform.svelte');
    setHotkeyRules(null);
    expect(displayHotkey('Ctrl+Alt+Enter')).toBe('Ctrl+Alt+Enter');
    await platform.load(async () => ({
      status: 'ok',
      data: { platform: 'macos', hotkey_rules: MACOS_HOTKEY_RULES } as never,
    }));
    expect(displayHotkey('Ctrl+Alt+Enter')).toBe('⌃⌥Return');
  });

  it('默认键位两两不冲突，且都是合法的', () => {
    expect(checkHotkeyConfig({})).toEqual([]);
    expect(checkHotkeyConfig(HOTKEY_DEFAULTS)).toEqual([]);
  });

  it('应用内重复双方各报一次；撞会议软件/系统保留键；无修饰键', () => {
    const dup = checkHotkeyConfig({ panic: 'Ctrl+Alt+Y' });
    expect(dup).toContainEqual({ key: 'panic', kind: 'app', detail: 'confirm_send' });
    expect(dup).toContainEqual({ key: 'confirm_send', kind: 'app', detail: 'panic' });
    const z = checkHotkeyConfig({ panic: 'Cmd+Shift+A' });
    expect(z.some((i) => i.key === 'panic' && i.kind === 'reserved' && i.detail.includes('Zoom'))).toBe(true);
    expect(checkHotkeyConfig({ panic: 'X' })).toContainEqual({ key: 'panic', kind: 'invalid', detail: 'no_modifier' });
    // 撞固定的快捷短语键位 ⌃⌥1；撞新增的 scene_next / cancel 默认键
    expect(checkHotkeyConfig({ panic: 'Ctrl+Alt+1' })).toContainEqual({ key: 'panic', kind: 'app', detail: 'phrase_1' });
    expect(checkHotkeyConfig({ panic: 'Ctrl+Alt+G' })).toContainEqual({ key: 'panic', kind: 'app', detail: 'scene_next' });
    expect(checkHotkeyConfig({ panic: 'Ctrl+Alt+C' })).toContainEqual({ key: 'panic', kind: 'app', detail: 'cancel' });
  });

  it('常用方案热键 scene_<id> 参与冲突检测（空串=未绑定，不计）', () => {
    expect(checkHotkeyConfig({ scene_a: '' })).toEqual([]);
    expect(checkHotkeyConfig({ scene_a: 'Ctrl+Alt+X' })).toContainEqual({ key: 'scene_a', kind: 'app', detail: 'panic' });
    expect(checkHotkeyConfig({ scene_a: 'Alt+K' })).toContainEqual({ key: 'scene_a', kind: 'invalid', detail: 'option_only' });
    // scene_next 是 hotkeys.scene_next，不是常用方案行
    expect(checkHotkeyConfig({ scene_next: 'Ctrl+Alt+K' })).toEqual([]);
  });

  it('保留键表与全局键清单与 Rust 源码逐条一致（防漂移）', () => {
    const section = (src: string, start: string) => {
      const from = src.indexOf(start);
      expect(from, `找不到 ${start}`).toBeGreaterThan(-1);
      return src.slice(from, src.indexOf('];', from));
    };
    // 默认值允许空串（`hotkeys.mute` 是唯一未设置态），所以第二段用 `*`。
    const pairs = (text: string) => [...text.matchAll(/\("([^"]+)",\s*"([^"]*)"\)/g)].map((m) => [m[1], m[2]]);
    expect(pairs(section(hotkeyLogicRs, 'pub const RESERVED_HOTKEYS'))).toEqual(
      MACOS_HOTKEY_RULES.reserved.map((r) => [r.spec, r.why]),
    );
    expect(pairs(section(meetingUxRs, 'const GLOBAL_HOTKEYS'))).toEqual(GLOBAL_HOTKEYS.map((p) => [...p]));
  });

  it('option_only 规则与 Rust 一致（防漂移）：判定条件与稳定标签都在源码里', () => {
    expect(hotkeyLogicRs).toContain('c.alt && !c.ctrl && !c.cmd');
    expect(hotkeyLogicRs).toContain('SpecError::OptionOnly');
    expect(meetingUxRs).toContain('SpecError::OptionOnly => "option_only"');
  });

  it('默认键位与 spec/config.schema.json、Rust 清单一致（含 scene_next=⌃⌥G、cancel=⌃⌥C）', () => {
    const props = schema.properties.hotkeys.properties;
    for (const name of EDITABLE_HOTKEYS) {
      expect(props[name]?.default, name).toBe(HOTKEY_DEFAULTS[name]);
      expect(GLOBAL_HOTKEYS.some(([n, d]) => n === name && d === HOTKEY_DEFAULTS[name]), name).toBe(true);
    }
    expect(HOTKEY_DEFAULTS.scene_next).toBe('Ctrl+Alt+G');
    expect(HOTKEY_DEFAULTS.cancel).toBe('Ctrl+Alt+C');
    // 分组覆盖所有可编辑键，且不重不漏
    const grouped = [...HOTKEY_GROUPS.essential, ...HOTKEY_GROUPS.scenes, ...HOTKEY_GROUPS.advanced];
    expect([...grouped].sort()).toEqual([...EDITABLE_HOTKEYS].sort());
    // N-1179：顶部说明「只需记 3 个」必须与「会中必备」条目数一致；取消本次发言属常用层，不占必备组。
    expect(HOTKEY_GROUPS.essential).toEqual(['hold', 'panic', 'toggle_overlay']);
    expect(HOTKEY_GROUPS.advanced).toContain('cancel');
    expect(zh['settings.keys.intro']).toContain(`${HOTKEY_GROUPS.essential.length} 个`);
    expect(zh['settings.keys.intro']).toContain('菜单栏');
  });

  it('静音键：空串=未设置、不参与冲突；设了键位就与其他热键一样受冲突检测（N-376）', () => {
    expect(HOTKEY_DEFAULTS.mute).toBe('');
    expect(checkHotkeyConfig({})).toEqual([]);
    expect(checkHotkeyConfig({ mute: '' })).toEqual([]);
    expect(checkHotkeyConfig({ mute: 'Ctrl+Alt+T' })).toContainEqual({
      key: 'mute',
      kind: 'app',
      detail: 'toggle',
    });
  });
});

describe('settings 热键录入', () => {
  it('只按修饰键继续等；单独 Esc 取消；字母用物理键位', () => {
    expect(recordCombo(ev('ControlLeft', { ctrlKey: true }))).toEqual({ kind: 'pending' });
    expect(recordCombo(ev('Escape'))).toEqual({ kind: 'cancel' });
    // Option+K 在 macOS 上 key 会是特殊字符，必须按 code 取 K
    expect(recordCombo(ev('KeyK', CA))).toEqual({ kind: 'combo', spec: 'Ctrl+Alt+K' });
    expect(recordCombo(ev('Enter', CA))).toEqual({ kind: 'combo', spec: 'Ctrl+Alt+Enter' });
    expect(recordCombo(ev('Escape', { metaKey: true }))).toEqual({ kind: 'combo', spec: 'Cmd+Esc' });
    expect(recordCombo(ev('F5'))).toEqual({ kind: 'combo', spec: 'F5' });
    expect(recordCombo(ev('Digit1', { ctrlKey: true }))).toEqual({ kind: 'combo', spec: 'Ctrl+1' });
    expect(recordCombo(ev('MediaPlayPause'))).toEqual({ kind: 'unsupported' });
    expect(codeToKey('ArrowUp')).toBe('Up');
  });

  it('单独 Delete / Backspace = 清除；带修饰键的 Delete 是普通组合', () => {
    expect(recordCombo(ev('Delete'))).toEqual({ kind: 'clear' });
    expect(recordCombo(ev('Backspace'))).toEqual({ kind: 'clear' });
    expect(recordCombo(ev('Backspace', CA))).toEqual({ kind: 'combo', spec: 'Ctrl+Alt+Backspace' });
  });

  it('录入后的规格能被 parseHotkey 接受', () => {
    const r = recordCombo(ev('Space', CA));
    expect(r.kind === 'combo' && parseHotkey(r.spec).ok).toBe(true);
  });

  it('实时修饰键：按 ⌃⌥⇧⌘ 顺序；只用 Option / 只用 Shift 立即给出原因', () => {
    expect(liveModifiers({ ctrlKey: true, altKey: true, shiftKey: true, metaKey: true })).toEqual({ glyphs: '⌃⌥⇧⌘', warn: null });
    expect(liveModifiers({ ctrlKey: false, altKey: true, shiftKey: true, metaKey: false })).toEqual({ glyphs: '⌥⇧', warn: 'option_only' });
    expect(liveModifiers({ ctrlKey: false, altKey: false, shiftKey: true, metaKey: false }).warn).toBe('shift_only');
    expect(liveModifiers({ ctrlKey: true, altKey: true, shiftKey: false, metaKey: false }).warn).toBeNull();
  });

  it('读屏全称与键帽', () => {
    expect(spokenHotkey('Ctrl+Alt+G')).toBe('Control Option G');
    expect(spokenHotkey('Cmd+Shift+Up')).toBe('Shift Command Up Arrow');
    expect(spokenHotkey('Ctrl+Alt+Return')).toBe('Control Option Return');
    expect(spokenHotkey('nope')).toBe('');
    expect(keycaps('Ctrl+Alt+Return')).toEqual(['⌃', '⌥', 'Return']);
    expect(keycaps('')).toEqual([]);
    expect(keycaps('Alt+X')).toEqual(['⌥', 'X']); // 旧的仅 Option 键也能原样显示
  });
});

describe('settings 热键逻辑', () => {
  it('冲突/不合法 → 一句白话，不含错误码', () => {
    expect(issueText({ key: 'panic', kind: 'app', detail: 'confirm_send' })).toBe('已被『确认面板：发送』使用。');
    expect(issueText({ key: 'panic', kind: 'reserved', detail: 'Spotlight' })).toBe('与系统快捷键『Spotlight』冲突，换一个。');
    expect(issueText({ key: 'panic', kind: 'invalid', detail: 'no_modifier' })).toContain('Control');
    expect(issueText({ key: 'panic', kind: 'invalid', detail: 'option_only' })).toBe(zh['settings.hotkeys.invalid.option_only']);
    expect(issueText({ key: 'panic', kind: 'app', detail: 'phrase_3' })).toContain('快捷短语 3');
    expect(issueText({ key: 'panic', kind: 'app', detail: 'scene_next' })).toContain('切到下一个常用方案');
    expect(issueText({ key: 'panic', kind: 'app', detail: 'cancel' })).toContain('取消本次发言');
  });

  it('常用方案键名用常用方案名称', () => {
    expect(hotkeyLabel('scene_a', [{ id: 'a', name: '访谈', hotkey: '' }])).toBe('常用方案「访谈」');
    expect(hotkeyLabel('scene_zzz')).toBe(zh['settings.hotkeys.name.unknown']);
  });

  it('tryAssign：有问题不写入，没问题通过；effectiveValues 补默认值', () => {
    expect(tryAssign({}, 'panic', 'Ctrl+Alt+K')).toEqual({ ok: true, spec: 'Ctrl+Alt+K' });
    const bad = tryAssign({}, 'panic', 'Ctrl+Alt+Y');
    expect(bad.ok).toBe(false);
    expect(effectiveValues({ panic: 'Ctrl+Alt+K' }).hold).toBe('Ctrl+Alt+Return');
    expect(issuesFor({ panic: 'Ctrl+Alt+Y' }, 'panic').length).toBeGreaterThan(0);
    expect(defaultSpec('scene_a')).toBe('');
    expect(isDefault({ scene_a: '' }, 'scene_a')).toBe(true);
    expect(isDefault({ scene_a: 'Ctrl+Alt+K' }, 'scene_a')).toBe(false);
  });

  it('E_HOTKEY_CONFLICT detail=hotkey:<键名>:<原因> 解析与白话', () => {
    const e = (detail: string) => ({ dto: { code: 'E_HOTKEY_CONFLICT', detail } });
    expect(parseConflictError(e('hotkey:panic:option_only'))).toEqual({ key: 'panic', reason: 'option_only' });
    expect(parseConflictError(e('hotkey:scene_a:app'))).toEqual({ key: 'scene_a', reason: 'app' });
    expect(parseConflictError(e('hotkey:cancel:register_failed'))).toEqual({ key: 'cancel', reason: 'register_failed' });
    // 异步事件路径没有原因
    expect(parseConflictError(e('hotkey:scene_next'))).toEqual({ key: 'scene_next', reason: null });
    expect(parseConflictError({ dto: { code: 'E_INTERNAL', detail: 'hotkey:panic:app' } })).toBeNull();
    expect(parseConflictError(new Error('x'))).toBeNull();
    expect(reasonText('option_only')).toBe(zh['settings.hotkeys.invalid.option_only']);
    expect(reasonText('app')).toContain('已被另一个快捷键使用');
    expect(reasonText('reserved')).toContain('保留');
    expect(reasonText('invalid')).toContain('写法不对');
    expect(reasonText('register_failed')).toContain('可能被其他应用占用');
    expect(reasonText('refused')).toBe(reasonText('register_failed'));
    expect(reasonText(null)).toContain('没能保存');
    expect(saveFailureText(e('hotkey:panic:reserved'))).toBe(reasonText('reserved'));
  });

  it('verdict：后端 hotkeys_check 为准（与本地镜像不一致时听后端）；后端不可用才退回本地', async () => {
    // 本地认为撞 Spotlight，后端说没问题 → 以后端为准
    expect(await verdict({}, 'panic', 'Cmd+Space', async () => [])).toEqual([]);
    // 本地认为没问题，后端说撞了 → 以后端为准；只取这个键自己那一侧
    const backend: HotkeyIssue[] = [
      { key: 'panic', kind: 'reserved', detail: 'Foo' },
      { key: 'other', kind: 'app', detail: 'panic' },
    ];
    expect(await verdict({}, 'panic', 'Ctrl+Alt+K', async () => backend)).toEqual([backend[0]]);
    // 后端抛错（未就绪）→ 本地规则
    const down = async () => {
      throw new Error('x');
    };
    expect((await verdict({}, 'panic', 'Alt+K', down)).length).toBe(1);
    expect(await verdict({}, 'panic', 'Ctrl+Alt+K')).toEqual([]);
  });

  it('narrowIssue：bindings 宽类型 → 收窄类型', () => {
    expect(narrowIssue({ key: 'a', kind: 'invalid', detail: 'option_only' })).toEqual({ key: 'a', kind: 'invalid', detail: 'option_only' });
    expect(narrowIssue({ key: 'a', kind: 'invalid', detail: '???' })).toEqual({ key: 'a', kind: 'invalid', detail: 'unknown_key' });
    expect(narrowIssue({ key: 'a', kind: 'app', detail: 'panic' })).toEqual({ key: 'a', kind: 'app', detail: 'panic' });
    expect(narrowIssue({ key: 'a', kind: 'reserved', detail: 'Spotlight' })).toEqual({ key: 'a', kind: 'reserved', detail: 'Spotlight' });
  });
});

describe('settings 热键页面', () => {
  async function press(name: string, code: string, mods: Mods = {}) {
    const field = screen.getByTestId(`hk-field-${name}`);
    await fireEvent.keyDown(field, { code, ...mods });
  }
  async function record(name: string, code: string, mods: Mods = {}) {
    const field = screen.getByTestId(`hk-field-${name}`);
    await fireEvent.click(field);
    await press(name, code, mods);
  }
  const keysOf = (name: string) => screen.getByTestId(`hk-field-${name}`).textContent?.replace(/\s+/g, '') ?? '';

  it('默认状态：三组 + 默认键位；常用方案热键行跟随用户常用方案', () => {
    render(HotkeysPage, { values: {}, scenes: [{ id: 'a', name: '访谈', hotkey: 'Ctrl+Alt+K' }] });
    expect(screen.getByText(zh['settings.hotkeys.group.essential'])).toBeInTheDocument();
    expect(screen.getByText(zh['settings.hotkeys.group.scenes'])).toBeInTheDocument();
    expect(screen.getByText(zh['settings.hotkeys.group.advanced'])).toBeInTheDocument();
    expect(keysOf('hold')).toBe('⌃⌥Return');
    expect(keysOf('scene_next')).toBe('⌃⌥G');
    expect(keysOf('cancel')).toBe('⌃⌥C');
    expect(keysOf('scene_a')).toBe('⌃⌥K');
    expect(screen.getByTestId('hk-row-scene_a')).toHaveTextContent('常用方案「访谈」');
    expect(screen.queryByTestId('hk-test-panic')).toBeNull(); // 未传 onTest 不显示 [测试]
    expect(screen.queryByTestId('hk-undo')).toBeNull();
  });

  it('读屏：按钮名称含动作名与全称（Control Option G）', () => {
    render(HotkeysPage, { values: {} });
    expect(screen.getByTestId('hk-field-scene_next')).toHaveAttribute('aria-label', expect.stringContaining('Control Option G'));
    expect(screen.getByTestId('hk-field-scene_next')).toHaveAttribute('aria-label', expect.stringContaining('切到下一个常用方案'));
  });

  it('录入一个可用组合 → 回调保存并显示新键位与“已保存”', async () => {
    const onChange = vi.fn().mockResolvedValue(undefined);
    render(HotkeysPage, { values: {}, onChange });
    await record('panic', 'KeyK', CA);
    await waitFor(() => expect(onChange).toHaveBeenCalledWith({ panic: 'Ctrl+Alt+K' }));
    await waitFor(() => expect(keysOf('panic')).toBe('⌃⌥K'));
    expect(screen.queryByTestId('hk-issue-panic')).toBeNull();
    expect(screen.getByTestId('hk-saved-panic')).toHaveTextContent('已保存');
  });

  it('录入中显示提示与实时修饰键；只用 Option 立刻给出原因，松开后继续等', async () => {
    render(HotkeysPage, { values: {}, onChange: vi.fn() });
    const field = screen.getByTestId('hk-field-panic');
    await fireEvent.click(field);
    expect(field).toHaveTextContent(zh['settings.hotkeys.recording']);
    expect(screen.getByTestId('hk-field-panic-hint')).toHaveTextContent('按下新的快捷键 · Esc 取消 · Delete 恢复默认');
    await fireEvent.keyDown(field, { code: 'AltLeft', altKey: true });
    expect(screen.getByTestId('hk-field-panic-hint')).toHaveTextContent(zh['settings.hotkeys.invalid.option_only']);
    expect(field).toHaveTextContent('⌥');
    await fireEvent.keyUp(field, { code: 'AltLeft' });
    expect(screen.getByTestId('hk-field-panic-hint')).toHaveTextContent('Delete 恢复默认');
  });

  it('只用 Option 的组合被拒：显示原因，不保存，旧键保留，[换一个] 同屏', async () => {
    const onChange = vi.fn();
    render(HotkeysPage, { values: {}, onChange });
    await record('panic', 'KeyK', { altKey: true });
    expect(screen.getByTestId('hk-issue-panic')).toHaveTextContent('只用 Option 的组合在新版 Mac 上会被系统拒绝');
    expect(screen.getByTestId('hk-retry-panic')).toHaveTextContent('换一个');
    expect(onChange).not.toHaveBeenCalled();
    expect(keysOf('panic')).toBe('⌃⌥X');
  });

  it('撞应用内其他键 → 红字提示，不保存；[换一个] 重新进入录入', async () => {
    const onChange = vi.fn();
    render(HotkeysPage, { values: {}, onChange });
    await record('panic', 'KeyY', CA);
    expect(screen.getByTestId('hk-issue-panic')).toHaveTextContent('已被『确认面板：发送』使用。');
    expect(onChange).not.toHaveBeenCalled();
    expect(keysOf('panic')).toBe('⌃⌥X');
    expect(screen.getByTestId('hk-summary')).toBeInTheDocument();
    await fireEvent.click(screen.getByTestId('hk-retry-panic'));
    expect(screen.getByTestId('hk-field-panic')).toHaveTextContent(zh['settings.hotkeys.recording']);
    expect(screen.queryByTestId('hk-issue-panic')).toBeNull();
  });

  it('撞 scene_next / cancel 新键位同样被拦', async () => {
    render(HotkeysPage, { values: {}, onChange: vi.fn() });
    await record('panic', 'KeyG', CA);
    expect(screen.getByTestId('hk-issue-panic')).toHaveTextContent('切到下一个常用方案');
  });

  it('撞系统保留键 / 没有修饰键 → 提示换一个', async () => {
    const onChange = vi.fn();
    render(HotkeysPage, { values: {}, onChange });
    await record('toggle_overlay', 'Space', { metaKey: true });
    expect(screen.getByTestId('hk-issue-toggle_overlay')).toHaveTextContent('与系统快捷键『Spotlight』冲突，换一个。');
    await record('hold', 'KeyA', {});
    expect(screen.getByTestId('hk-issue-hold').textContent).toContain('Control');
    expect(onChange).not.toHaveBeenCalled();
  });

  it('保存前以后端 hotkeys_check 为准：后端说有冲突就按后端的白话显示；后端放行则以后端为准', async () => {
    const onChange = vi.fn().mockResolvedValue(undefined);
    const onCheck = vi
      .fn()
      .mockResolvedValueOnce([{ key: 'panic', kind: 'app', detail: 'scene_a' }])
      .mockResolvedValueOnce([]);
    render(HotkeysPage, { values: {}, scenes: [{ id: 'a', name: '访谈', hotkey: '' }], onChange, onCheck });
    await record('panic', 'KeyK', CA);
    expect(onCheck).toHaveBeenCalledWith({ panic: 'Ctrl+Alt+K' });
    await waitFor(() => expect(screen.getByTestId('hk-issue-panic')).toHaveTextContent('已被『常用方案「访谈」』使用。'));
    expect(onChange).not.toHaveBeenCalled();
    // 本地镜像认为撞 Spotlight，后端放行 → 保存
    await record('toggle_overlay', 'Space', { metaKey: true });
    await waitFor(() => expect(onChange).toHaveBeenCalledWith({ toggle_overlay: 'Cmd+Space' }));
  });

  it('保存被后端拒绝（E_HOTKEY_CONFLICT）→ 保留旧键，白话原因 + 下一步', async () => {
    const onChange = vi.fn().mockRejectedValue({
      dto: { code: 'E_HOTKEY_CONFLICT', user_message: 'x', buttons: [], retryable: false, detail: 'hotkey:panic:register_failed' },
    });
    render(HotkeysPage, { values: {}, onChange });
    await record('panic', 'KeyK', CA);
    await waitFor(() => expect(screen.getByTestId('hk-issue-panic')).toHaveTextContent('系统没有接受这个快捷键'));
    expect(keysOf('panic')).toBe('⌃⌥X');
    expect(screen.getByTestId('hk-retry-panic')).toBeInTheDocument();
  });

  it('原因映射：scene_<id> / cancel / scene_next 也能挂到对应行', async () => {
    const onChange = vi.fn().mockRejectedValue({ dto: { code: 'E_HOTKEY_CONFLICT', detail: 'hotkey:scene_a:option_only' } });
    render(HotkeysPage, { values: {}, scenes: [{ id: 'a', name: '访谈', hotkey: '' }], onChange });
    // 本地放行但后端落盘时拒绝（模拟两边不一致）
    await record('scene_a', 'KeyK', CA);
    await waitFor(() => expect(screen.getByTestId('hk-issue-scene_a')).toHaveTextContent('只用 Option'));
    expect(keysOf('scene_a')).toBe('未设置');
  });

  it('未知错误走通用友好文案', async () => {
    const onChange = vi.fn().mockRejectedValue(new Error('boom'));
    render(HotkeysPage, { values: {}, onChange });
    await record('panic', 'KeyK', CA);
    await waitFor(() => expect(screen.getByTestId('hk-error')).toBeInTheDocument());
    expect(keysOf('panic')).toBe('⌃⌥X');
  });

  it('Esc 取消录入；未接线时提示“还没准备好”', async () => {
    render(HotkeysPage, { values: {} });
    await record('panic', 'Escape', {});
    expect(keysOf('panic')).toBe('⌃⌥X');
    await record('panic', 'KeyK', CA);
    expect(screen.getByTestId('hk-error')).toHaveTextContent(zh['common.not_ready']);
  });

  it('不支持的键（媒体键）→ 提示“这个键不能用作快捷键”', async () => {
    render(HotkeysPage, { values: {}, onChange: vi.fn() });
    await record('panic', 'MediaPlayPause', {});
    expect(screen.getByTestId('hk-issue-panic')).toHaveTextContent(zh['settings.hotkeys.invalid.unknown_key']);
  });

  it('上层传来新键位（预设/导入更新）后，本地缓存不再盖住新值', async () => {
    const onChange = vi.fn().mockResolvedValue(undefined);
    const { rerender } = render(HotkeysPage, { values: {}, onChange });
    await record('panic', 'KeyK', CA);
    await waitFor(() => expect(keysOf('panic')).toBe('⌃⌥K'));
    await rerender({ values: { panic: 'Ctrl+Alt+J' }, onChange });
    await waitFor(() => expect(keysOf('panic')).toBe('⌃⌥J'));
  });

  it('配置里本来就带冲突时直接标红', () => {
    render(HotkeysPage, { values: { panic: 'Ctrl+Alt+Y' } });
    expect(screen.getByTestId('hk-issue-panic')).toBeInTheDocument();
    expect(screen.getByTestId('hk-field-panic').className).toContain('--bad'); // 录入框描红（N-837B：行本身不再整行染红）
  });

  it('旧的仅 Option 键：显示“新版 Mac 上无效，请重新设置”+[重新设置]，点它进入录入', async () => {
    render(HotkeysPage, { values: { panic: 'Alt+X' }, onChange: vi.fn() });
    expect(screen.getByTestId('hk-issue-panic')).toHaveTextContent('这个快捷键在新版 Mac 上无效，请重新设置。');
    expect(keysOf('panic')).toBe('⌥X'); // 旧键原样显示，用户知道是哪个键失效
    const btn = screen.getByTestId('hk-retry-panic');
    expect(btn).toHaveTextContent('重新设置');
    await fireEvent.click(btn);
    expect(screen.getByTestId('hk-field-panic')).toHaveTextContent(zh['settings.hotkeys.recording']);
  });

  it('“高级”里有问题时自动展开', () => {
    render(HotkeysPage, { values: { replay: 'Alt+Z' } });
    expect(screen.getByTestId('hk-issue-replay')).toBeVisible();
  });

  it('录入期间暂停应用自己的全局热键，结束（提交/取消）即恢复', async () => {
    const onSuspend = vi.fn().mockResolvedValue(undefined);
    render(HotkeysPage, { values: {}, onChange: vi.fn().mockResolvedValue(undefined), onSuspend });
    await fireEvent.click(screen.getByTestId('hk-field-panic'));
    expect(onSuspend).toHaveBeenLastCalledWith(true);
    await press('panic', 'Escape');
    expect(onSuspend).toHaveBeenLastCalledWith(false);
    await fireEvent.click(screen.getByTestId('hk-field-panic'));
    await press('panic', 'KeyK', CA);
    expect(onSuspend).toHaveBeenLastCalledWith(false);
    expect(onSuspend).toHaveBeenCalledTimes(4);
  });

  it('暂停失败不影响录入', async () => {
    const onSuspend = vi.fn().mockRejectedValue(new Error('x'));
    const onChange = vi.fn().mockResolvedValue(undefined);
    render(HotkeysPage, { values: {}, onChange, onSuspend });
    await record('panic', 'KeyK', CA);
    await waitFor(() => expect(onChange).toHaveBeenCalled());
  });

  it('录入 6 秒没有任何按键 → 提示可能被应用自己的热键占用', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    render(HotkeysPage, { values: {}, onChange: vi.fn() });
    await fireEvent.click(screen.getByTestId('hk-field-panic'));
    expect(screen.getByTestId('hk-field-panic-hint')).not.toHaveTextContent('没有收到按键');
    await vi.advanceTimersByTimeAsync(6100);
    expect(screen.getByTestId('hk-field-panic-hint')).toHaveTextContent('没有收到按键');
  });

  it('[测试]：收到 ✓ / 没收到提示可能被安全键盘输入拦截', async () => {
    const onTest = vi.fn().mockResolvedValueOnce(true).mockResolvedValueOnce(false);
    render(HotkeysPage, { values: { panic: 'Ctrl+Alt+K' }, onTest });
    await fireEvent.click(screen.getByTestId('hk-test-panic'));
    await waitFor(() => expect(screen.getByTestId('hk-test-result-panic')).toHaveTextContent('✓ 收到了'));
    await fireEvent.click(screen.getByTestId('hk-test-panic'));
    await waitFor(() => expect(screen.getByTestId('hk-test-result-panic')).toHaveTextContent('安全键盘输入'));
    expect(screen.getByTestId('hk-test-result-panic')).toHaveTextContent('请换到普通窗口再试');
  });

  it('[恢复默认]：立即生效，10 秒内可撤销，超时后撤销条消失', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    const onChange = vi.fn().mockResolvedValue(undefined);
    render(HotkeysPage, { values: { panic: 'Ctrl+Alt+K' }, onChange });
    await fireEvent.click(screen.getByTestId('hk-reset-panic'));
    await vi.advanceTimersByTimeAsync(0);
    expect(onChange).toHaveBeenCalledWith({ panic: 'Ctrl+Alt+X' });
    expect(keysOf('panic')).toBe('⌃⌥X');
    expect(screen.getByTestId('hk-undo')).toHaveTextContent('已把「一键全停」恢复为默认');
    await vi.advanceTimersByTimeAsync(9000);
    expect(screen.getByTestId('hk-undo')).toBeInTheDocument();
    await vi.advanceTimersByTimeAsync(1500);
    expect(screen.queryByTestId('hk-undo')).toBeNull();
  });

  it('[撤销]：把键位改回去', async () => {
    const onChange = vi.fn().mockResolvedValue(undefined);
    render(HotkeysPage, { values: { panic: 'Ctrl+Alt+K' }, onChange });
    await fireEvent.click(screen.getByTestId('hk-reset-panic'));
    await waitFor(() => expect(screen.getByTestId('hk-undo-btn')).toBeInTheDocument());
    await fireEvent.click(screen.getByTestId('hk-undo-btn'));
    await waitFor(() => expect(onChange).toHaveBeenLastCalledWith({ panic: 'Ctrl+Alt+K' }));
    await waitFor(() => expect(keysOf('panic')).toBe('⌃⌥K'));
    expect(screen.queryByTestId('hk-undo')).toBeNull();
  });

  it('录入时单独按 Delete：普通行=恢复默认（可撤销）；常用方案行=取消绑定', async () => {
    const onChange = vi.fn().mockResolvedValue(undefined);
    render(HotkeysPage, {
      values: { panic: 'Ctrl+Alt+K' },
      scenes: [{ id: 'a', name: '访谈', hotkey: 'Ctrl+Alt+J' }],
      onChange,
    });
    await record('panic', 'Delete', {});
    await waitFor(() => expect(onChange).toHaveBeenCalledWith({ panic: 'Ctrl+Alt+X' }));
    await record('scene_a', 'Backspace', {});
    await waitFor(() => expect(onChange).toHaveBeenLastCalledWith({ scene_a: '' }));
    await waitFor(() => expect(keysOf('scene_a')).toBe('未设置'));
    expect(screen.getByTestId('hk-undo')).toHaveTextContent('已取消「常用方案「访谈」」的快捷键');
  });

  it('常用方案热键：录入走保存，撞别的键被拦', async () => {
    const onChange = vi.fn().mockResolvedValue(undefined);
    render(HotkeysPage, { values: {}, scenes: [{ id: 'a', name: '访谈', hotkey: '' }], onChange });
    await record('scene_a', 'KeyX', CA);
    expect(screen.getByTestId('hk-issue-scene_a')).toHaveTextContent('已被『一键全停』使用。');
    await record('scene_a', 'KeyJ', CA);
    await waitFor(() => expect(onChange).toHaveBeenCalledWith({ scene_a: 'Ctrl+Alt+J' }));
  });

  it('没有用户常用方案时给出引导', () => {
    render(HotkeysPage, { values: {}, scenes: [] });
    expect(screen.getByText(zh['settings.hotkeys.no_scenes'])).toBeInTheDocument();
  });

  it('[全部恢复默认]：先确认，一次批量写入，可撤销整批；没有改动时不可点', async () => {
    const onChange = vi.fn().mockResolvedValue(undefined);
    const { unmount } = render(HotkeysPage, { values: {}, onChange });
    expect(screen.getByTestId('hk-reset-all')).toBeDisabled();
    unmount();

    render(HotkeysPage, { values: { panic: 'Ctrl+Alt+K', hold: 'Ctrl+Alt+J' }, onChange });
    await fireEvent.click(screen.getByTestId('hk-reset-all'));
    expect(screen.getByTestId('hk-confirm-all')).toHaveTextContent('把 2 个已改动的快捷键恢复成默认');
    expect(onChange).not.toHaveBeenCalled();
    await fireEvent.click(screen.getByTestId('hk-confirm-no'));
    expect(screen.queryByTestId('hk-confirm-all')).toBeNull();
    await fireEvent.click(screen.getByTestId('hk-reset-all'));
    await fireEvent.click(screen.getByTestId('hk-confirm-yes'));
    await waitFor(() => expect(onChange).toHaveBeenCalledTimes(1));
    expect(onChange).toHaveBeenCalledWith({ hold: 'Ctrl+Alt+Return', panic: 'Ctrl+Alt+X' });
    expect(screen.getByTestId('hk-undo')).toHaveTextContent('已全部恢复为默认');
    await fireEvent.click(screen.getByTestId('hk-undo-btn'));
    await waitFor(() => expect(onChange).toHaveBeenLastCalledWith({ hold: 'Ctrl+Alt+J', panic: 'Ctrl+Alt+K' }));
  });

  it('[全部恢复默认] 也能清掉旧的仅 Option 键', async () => {
    const onChange = vi.fn().mockResolvedValue(undefined);
    render(HotkeysPage, { values: { panic: 'Alt+X' }, onChange });
    await fireEvent.click(screen.getByTestId('hk-reset-all'));
    await fireEvent.click(screen.getByTestId('hk-confirm-yes'));
    await waitFor(() => expect(onChange).toHaveBeenCalledWith({ panic: 'Ctrl+Alt+X' }));
  });
});

describe('settings 热键接线（HotkeysPanel）', () => {
  function fakeServices(over: Partial<HotkeyServices> = {}): HotkeyServices {
    return {
      load: vi.fn().mockResolvedValue({ values: { panic: 'Ctrl+Alt+K' }, scenes: [{ id: 'a', name: '访谈', hotkey: '' }] }),
      check: vi.fn().mockResolvedValue([]),
      apply: vi.fn().mockResolvedValue(undefined),
      test: vi.fn().mockResolvedValue(false),
      suspend: vi.fn().mockResolvedValue(undefined),
      ...over,
    } as HotkeyServices;
  }

  it('读取配置与常用方案后渲染；录入 → 先 check 再 apply，并重新读取', async () => {
    const services = fakeServices();
    render(HotkeysPanel, { services });
    await waitFor(() => expect(screen.getByTestId('hotkeys-page')).toBeInTheDocument());
    expect(screen.getByTestId('hk-field-panic')).toHaveTextContent('⌃⌥K');
    await fireEvent.click(screen.getByTestId('hk-field-hold'));
    await fireEvent.keyDown(screen.getByTestId('hk-field-hold'), { code: 'KeyH', ...CA });
    await waitFor(() => expect(services.apply).toHaveBeenCalledWith({ hold: 'Ctrl+Alt+H' }));
    expect(services.check).toHaveBeenCalledWith({ hold: 'Ctrl+Alt+H' });
    await waitFor(() => expect(services.load).toHaveBeenCalledTimes(2));
  });

  it('读取失败 → 白话提示 + 重试', async () => {
    const load = vi.fn().mockRejectedValueOnce(new Error('x')).mockResolvedValue({ values: {}, scenes: [] });
    render(HotkeysPanel, { services: fakeServices({ load }) });
    await waitFor(() => expect(screen.getByTestId('hotkeys-load-failed')).toBeInTheDocument());
    await fireEvent.click(screen.getByText(zh['settings.hotkeys.retry_load']));
    await waitFor(() => expect(screen.getByTestId('hotkeys-page')).toBeInTheDocument());
  });
});

describe('settings 热键文案表', () => {
  const entries = Object.entries(zh as Record<string, string>).filter(([k]) => k.startsWith('settings.hotkeys.'));
  it('每个可编辑键与固定短语键位都有名称；无错误码与术语表外词', () => {
    for (const n of [...EDITABLE_HOTKEYS, 'phrase_1', 'phrase_6']) expect(zh as Record<string, string>).toHaveProperty(`settings.hotkeys.name.${n}`);
    for (const [k, v] of entries) {
      expect(v, k).not.toMatch(/E_[A-Z0-9_]+/);
      expect(v, k).not.toMatch(/穿透|ON AIR|档位|熔断|后端|token/i);
    }
  });
  it('渲染出的页面文字同样干净（含冲突、旧键、录入态）', async () => {
    const { container } = render(HotkeysPage, { values: { panic: 'Ctrl+Alt+Y', replay: 'Alt+Z' } });
    await fireEvent.click(screen.getByTestId('hk-field-hold'));
    expect(container.textContent).not.toMatch(/E_[A-Z]|穿透|ON AIR|档位|熔断|后端|option_only|register_failed/);
  });
});

describe('settings 热键接线：部分保存后失败', () => {
  it('后面某项失败：重新读取刷新界面，并提示“已保存 N 项、第 M 项没成功：原因”', async () => {
    const { PartialApplyError } = await import('./services');
    const cause = { dto: { code: 'E_HOTKEY_CONFLICT', user_message: 'x', buttons: [], retryable: false, detail: 'hotkey:scene_a:register_failed' } };
    const services: HotkeyServices = {
      load: vi.fn().mockResolvedValue({ values: {}, autoOpenRun: false, scenes: [{ id: 'a', name: '访谈', hotkey: '' }] }),
      check: vi.fn().mockResolvedValue([]),
      apply: vi.fn().mockRejectedValue(new PartialApplyError(1, 2, 2, cause)),
      test: vi.fn().mockResolvedValue(false),
      suspend: vi.fn().mockResolvedValue(undefined),
      setAutoOpenRun: vi.fn().mockResolvedValue(undefined),
    };
    render(HotkeysPanel, { services });
    await waitFor(() => expect(screen.getByTestId('hotkeys-page')).toBeInTheDocument());
    await fireEvent.click(screen.getByTestId('hk-field-scene_a'));
    await fireEvent.keyDown(screen.getByTestId('hk-field-scene_a'), { code: 'KeyH', ...CA });
    await waitFor(() => expect(screen.getByTestId('hk-error')).toHaveTextContent('已保存 1 项，第 2 项没成功'));
    expect(screen.getByTestId('hk-error')).toHaveTextContent('系统没有接受这个快捷键');
    expect(services.load).toHaveBeenCalledTimes(2); // 失败后也重读，界面以实际落盘为准
  });
});
