// 听源（ADR-0023 / 票 A4）：只读派生、写入 patch、发言互斥判据与错误出口落点。
// 首页与面板共用这组判据，这里锁住「显示 = 配置真值」与「不回落系统默认输入」。
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import '@testing-library/jest-dom/vitest';
import ListenSource from './ListenSource.svelte';
import {
  INPUT_DEVICE_FOCUS,
  INPUT_DEVICE_ROUTE,
  LISTEN_SOURCE_FOCUS,
  LISTEN_SOURCE_ROUTE,
  SPEAK_FOCUS,
  SPEAK_ROUTE,
  asListenSource,
  focusInputDeviceRow,
  focusListenSourceRow,
  focusSpeakRow,
  listenSourcePatch,
  onlySystemLeg,
  readListenSource,
  roomMicAvailable,
  roomMicPatch,
  speakBlockedByListenSource,
} from './source';

const DEVICES = [
  { name: 'AirPods 麦克风', uid: 'u-i1' },
  { name: 'MacBook 麦克风', uid: 'u-i2' },
];

afterEach(cleanup);

describe('读配置（显示 = 配置真值）', () => {
  it('缺省 / 非法值一律按 system；room_mic 空串按未选', () => {
    expect(readListenSource(null)).toEqual({ source: 'system', roomMic: null });
    expect(readListenSource({})).toEqual({ source: 'system', roomMic: null });
    expect(readListenSource({ link: { listen: { source: 'nope', room_mic: '   ' } } })).toEqual({
      source: 'system',
      roomMic: null,
    });
    expect(asListenSource('room')).toBe('room');
    expect(asListenSource('both')).toBe('both');
    expect(asListenSource(undefined)).toBe('system');
  });

  it('读 room / both 与已选房间麦 UID（原值，不做名称映射）', () => {
    expect(readListenSource({ link: { listen: { source: 'room', room_mic: 'u-i2' } } })).toEqual({
      source: 'room',
      roomMic: 'u-i2',
    });
    expect(readListenSource({ link: { listen: { source: 'both' } } })).toEqual({
      source: 'both',
      roomMic: null,
    });
  });
});

describe('写 patch（只写自己那一个键）', () => {
  it('听源与房间麦分别写；房间麦 null = 清除（不回落默认输入）', () => {
    expect(listenSourcePatch('both')).toEqual({ link: { listen: { source: 'both' } } });
    expect(roomMicPatch('u-i1')).toEqual({ link: { listen: { room_mic: 'u-i1' } } });
    expect(roomMicPatch(null)).toEqual({ link: { listen: { room_mic: null } } });
  });
});

describe('发言互斥与 both 降级判据', () => {
  it('room / both 下发言整组不可用；system 可用', () => {
    expect(speakBlockedByListenSource('system')).toBe(false);
    expect(speakBlockedByListenSource('room')).toBe(true);
    expect(speakBlockedByListenSource('both')).toBe(true);
  });

  it('房间麦可用性只看 UID 是否仍在设备清单；未选 / 失效都算不可用', () => {
    expect(roomMicAvailable(null, DEVICES)).toBe(false);
    expect(roomMicAvailable('u-i9', DEVICES)).toBe(false);
    expect(roomMicAvailable('u-i2', DEVICES)).toBe(true);
    expect(roomMicAvailable('u-i2', [])).toBe(false);
    expect(roomMicAvailable('u-i2', null)).toBe(false);
  });

  it('只有 both + 房间腿失效才写「只听电脑声音」；room 失效是整条旁听问题，不降级成这一句', () => {
    expect(onlySystemLeg('both', null, DEVICES)).toBe(true);
    expect(onlySystemLeg('both', 'u-gone', DEVICES)).toBe(true);
    expect(onlySystemLeg('both', 'u-i1', DEVICES)).toBe(false);
    expect(onlySystemLeg('room', null, DEVICES)).toBe(false);
    expect(onlySystemLeg('system', null, DEVICES)).toBe(false);
  });

  it('N-1293：both + 运行时房间腿失效（room_leg=failed）即使 UID 仍在清单也写「只听电脑声音」；room 不适用', () => {
    expect(onlySystemLeg('both', 'u-i1', DEVICES, true)).toBe(true);
    expect(onlySystemLeg('both', 'u-i1', DEVICES, false)).toBe(false);
    expect(onlySystemLeg('room', 'u-i1', DEVICES, true)).toBe(false);
    expect(onlySystemLeg('system', 'u-i1', DEVICES, true)).toBe(false);
  });
});

describe('错误出口落点（home?focus=listen_source）', () => {
  const row = () => {
    const el = document.createElement('div');
    el.dataset.listenSourceRow = '';
    const select = document.createElement('select');
    select.dataset.testid = 'listen-source-select';
    el.append(select);
    document.body.append(el);
    return el;
  };

  beforeEach(() => vi.useFakeTimers());
  afterEach(() => {
    vi.useRealTimers();
    document.body.innerHTML = '';
  });

  it('路由常量与 spec/ipc/09 一致', () => {
    expect(LISTEN_SOURCE_FOCUS).toBe('listen_source');
    expect(LISTEN_SOURCE_ROUTE).toBe('home?focus=listen_source');
    expect(INPUT_DEVICE_FOCUS).toBe('input_device');
    expect(INPUT_DEVICE_ROUTE).toBe('home?focus=input_device');
  });

  it('滚到听源行、聚焦听源下拉并短暂高亮（≈2 秒后还原）', () => {
    const el = row();
    expect(focusListenSourceRow('listen_source', document)).toBe(true);
    expect(el.dataset.flash).toBe('1');
    expect(document.activeElement).toBe(el.querySelector('select'));
    vi.advanceTimersByTime(1999);
    expect(el.dataset.flash).toBe('1');
    vi.advanceTimersByTime(2);
    expect(el.dataset.flash).toBeUndefined();
  });

  it('未识别的 focus 不滚动、不报错；目标行不存在时返回 false', () => {
    expect(focusListenSourceRow('mic', document)).toBe(false);
    expect(focusListenSourceRow(null, document)).toBe(false);
    expect(focusListenSourceRow('listen_source', document)).toBe(false);
  });

  it('输入设备行（E_AUTO_DEFAULT_RESTORE 的「重新选择」）：滚到行、聚焦输入设备下拉并短暂高亮', () => {
    const el = document.createElement('div');
    el.dataset.deviceInputRow = '';
    const select = document.createElement('select');
    select.dataset.testid = 'device-input-select';
    el.append(select);
    document.body.append(el);
    expect(focusInputDeviceRow('input_device', document)).toBe(true);
    expect(el.dataset.flash).toBe('1');
    expect(document.activeElement).toBe(select);
    vi.advanceTimersByTime(2001);
    expect(el.dataset.flash).toBeUndefined();
    expect(focusInputDeviceRow('listen_source', document)).toBe(false);
    expect(focusInputDeviceRow('input_device', document)).toBe(true);
  });
});

describe('听源控件（首页 / 面板共用同一份渲染）', () => {
  const renderControl = (over: Record<string, unknown> = {}) =>
    render(ListenSource, {
      view: { source: 'system', roomMic: null },
      inputs: DEVICES,
      onSetSource: vi.fn(),
      onSetRoomMic: vi.fn(),
      ...over,
    });

  it('system：只有听源一行；三态选项逐字来自契约', () => {
    renderControl();
    const select = screen.getByTestId('listen-source-select') as HTMLSelectElement;
    expect(select.value).toBe('system');
    expect([...select.options].map((o) => o.textContent)).toEqual(['系统声音', '房间麦克风', '系统声音＋房间麦克风']);
    expect(screen.queryByTestId('listen-room-mic-row')).toBeNull();
  });

  it('切到 room：写 source；出现房间麦设备行，未选显示「还没选」', async () => {
    const onSetSource = vi.fn();
    renderControl({ onSetSource });
    await fireEvent.change(screen.getByTestId('listen-source-select'), { target: { value: 'room' } });
    expect(onSetSource).toHaveBeenCalledWith('room');
    // 受控：值由宿主配置驱动，改变回调后仍是 system，直到配置回流。
    expect(screen.queryByTestId('listen-room-mic-row')).toBeNull();
  });

  it('room：房间麦行按 UID 列设备，未选「还没选」，选设备写 UID', async () => {
    const onSetRoomMic = vi.fn();
    renderControl({ view: { source: 'room', roomMic: null }, onSetRoomMic });
    const mic = screen.getByTestId('listen-room-mic-select') as HTMLSelectElement;
    expect(mic.value).toBe('');
    expect([...mic.options].map((o) => o.textContent)).toEqual(['还没选', 'AirPods 麦克风', 'MacBook 麦克风']);
    await fireEvent.change(mic, { target: { value: 'u-i2' } });
    expect(onSetRoomMic).toHaveBeenCalledWith('u-i2');
    await fireEvent.change(mic, { target: { value: '' } });
    expect(onSetRoomMic).toHaveBeenLastCalledWith(null);
  });

  it('已选设备不在：仍显示该 UID，选项写「不可用」，不回落默认输入', () => {
    renderControl({ view: { source: 'room', roomMic: 'u-gone' } });
    const mic = screen.getByTestId('listen-room-mic-select') as HTMLSelectElement;
    expect(mic.value).toBe('u-gone');
    expect(mic.selectedOptions[0]?.textContent).toBe('不可用');
  });

  it('both + 房间麦没选：写「只听电脑声音」；选好就消失', () => {
    const { unmount } = renderControl({ view: { source: 'both', roomMic: null } });
    expect(screen.getByTestId('listen-source-only-system')).toHaveTextContent('只听电脑声音');
    unmount();
    renderControl({ view: { source: 'both', roomMic: 'u-i1' } });
    expect(screen.queryByTestId('listen-source-only-system')).toBeNull();
  });

  it('N-1293：both + 房间麦仍在清单但运行时失效（roomLegFailed）：同样写「只听电脑声音」；恢复 active 即消失', () => {
    const { unmount } = renderControl({ view: { source: 'both', roomMic: 'u-i1' }, roomLegFailed: true });
    expect(screen.getByTestId('listen-source-only-system')).toHaveTextContent('只听电脑声音');
    unmount();
    renderControl({ view: { source: 'both', roomMic: 'u-i1' }, roomLegFailed: false });
    expect(screen.queryByTestId('listen-source-only-system')).toBeNull();
  });

  it('disabled（运行关）：两个下拉都不可操作，但显示配置真值', () => {
    renderControl({ view: { source: 'both', roomMic: 'u-i1' }, disabled: true });
    expect(screen.getByTestId('listen-source-select')).toBeDisabled();
    expect(screen.getByTestId('listen-room-mic-select')).toBeDisabled();
    expect((screen.getByTestId('listen-source-select') as HTMLSelectElement).value).toBe('both');
  });
});

// 票 29 P2-5：引导完成页「打开主窗口试一试」落到首页说组，滚到发言方式行并聚焦试说卡按钮（没有试说卡时回落到方式单选）。
describe('引导试一试落点（home?focus=speak）', () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => {
    vi.useRealTimers();
    document.body.innerHTML = '';
  });

  it('路由常量', () => {
    expect(SPEAK_FOCUS).toBe('speak');
    expect(SPEAK_ROUTE).toBe('home?focus=speak');
  });

  it('滚到说组发言方式行；有试说卡时聚焦按住说话按钮，并短暂高亮', () => {
    const group = document.createElement('section');
    group.dataset.testid = 'group-speak';
    const row = document.createElement('div');
    row.dataset.testid = 'speak-mode-row';
    const seg = document.createElement('div');
    seg.dataset.testid = 'home-speak-mode';
    const radio = document.createElement('button');
    radio.setAttribute('role', 'radio');
    seg.append(radio);
    row.append(seg);
    const card = document.createElement('div');
    card.dataset.testid = 'home-try';
    const hold = document.createElement('button');
    hold.dataset.testid = 'home-try-hold';
    card.append(hold);
    group.append(row, card);
    document.body.append(group);

    expect(focusSpeakRow('speak', document)).toBe(true);
    expect(row.dataset.flash).toBe('1');
    expect(document.activeElement).toBe(hold);
    vi.advanceTimersByTime(2001);
    expect(row.dataset.flash).toBeUndefined();
  });

  it('没有试说卡（如自动发言方式）时聚焦方式单选，不报错', () => {
    const row = document.createElement('div');
    row.dataset.testid = 'speak-mode-row';
    const seg = document.createElement('div');
    seg.dataset.testid = 'home-speak-mode';
    const radio = document.createElement('button');
    radio.setAttribute('role', 'radio');
    seg.append(radio);
    row.append(seg);
    document.body.append(row);
    expect(focusSpeakRow('speak', document)).toBe(true);
    expect(document.activeElement).toBe(radio);
    expect(focusSpeakRow('listen_source', document)).toBe(false);
  });
});
