import { describe, expect, it } from 'vitest';
import {
  deviceLabel,
  deviceValue,
  isFocused,
  needsInstall,
  pickVerdict,
  restartOf,
  selectedDevice,
  showConfirmCard,
  stateDetailKey,
  stateTitleKey,
  stateTone,
  targetIsPhysical,
  type VmicStatus,
} from './logic';

const dto = (over: Partial<VmicStatus> = {}): VmicStatus => ({
  state: 'not_installed',
  display_name: 'BlackHole 2ch',
  device_id: null,
  device_name: null,
  target_uid: '',
  target_name: 'BlackHole 2ch',
  acknowledged: false,
  confirmation_pending: false,
  selected_target_missing: false,
  read_only: false,
  devices: [],
  suggestions: [],
  steps: [],
  needs_admin: false,
  official_url: null,
  restarts: [],
  ...over,
});

const bh = { id: 'bh', uid: 'bh-uid', name: 'BlackHole 2ch', transport: 'virtual', known_virtual: true };
const lb = { id: 'lb', uid: 'lb-uid', name: 'Loopback Audio', transport: 'virtual', known_virtual: true };
const spk = { id: 'spk', uid: 'spk-uid', name: 'MacBook Pro Speakers', transport: 'built_in', known_virtual: false };

describe('虚拟麦共用映射（工单 21）', () => {
  it('四态 → 色调/标题/说明，读失败不是未安装', () => {
    expect(stateTone('ready')).toBe('ok');
    expect(stateTone('not_installed')).toBe('warn');
    expect(stateTone('driver_on_disk_not_visible')).toBe('warn');
    expect(stateTone('read_failed')).toBe('unknown');
    expect(stateTitleKey('read_failed')).toBe('vmic.state.read_failed');
    expect(stateDetailKey('not_installed')).toBe('vmic.state.not_installed_why');
    expect(needsInstall('driver_on_disk_not_visible')).toBe(true);
    expect(needsInstall('read_failed')).toBe(false);
  });

  it('目标解析：uid 优先，名称兜底，供高亮同一行', () => {
    const s = dto({ target_uid: 'lb-uid', target_name: 'Loopback Audio', devices: [bh, lb] });
    expect(selectedDevice(s)?.uid).toBe('lb-uid');
    const byName = dto({ target_uid: '', target_name: 'BlackHole 2ch', devices: [bh, spk] });
    expect(selectedDevice(byName)?.uid).toBe('bh-uid');
  });

  it('配置指向物理输出：判为外放风险，界面给警告而不是当成虚拟麦', () => {
    expect(targetIsPhysical(dto({ target_uid: 'spk-uid', target_name: 'MacBook Pro Speakers', devices: [spk] }))).toBe(true);
    expect(targetIsPhysical(dto({ target_uid: 'bh-uid', target_name: 'BlackHole 2ch', devices: [bh] }))).toBe(false);
    expect(targetIsPhysical(dto({ target_uid: 'gone', target_name: 'Gone', devices: [bh] }))).toBe(false);
  });

  it('设备选项：已知虚拟麦标「虚拟」，物理输出不标', () => {
    expect(deviceLabel(bh, '虚拟')).toBe('BlackHole 2ch · 虚拟');
    expect(deviceLabel(spk, '虚拟')).toBe('MacBook Pro Speakers');
    expect(deviceValue(bh)).toBe('bh-uid');
  });

  it('选择判定：物理输出拦截，其他虚拟麦可立即用', () => {
    const s = dto({ devices: [bh, lb, spk] });
    expect(pickVerdict(s, 'spk-uid')?.kind).toBe('physical');
    expect(pickVerdict(s, 'lb-uid')?.kind).toBe('accepted');
    expect(pickVerdict(s, 'missing')).toBeNull();
  });

  it('确认卡只在可用且未确认时出现；三种重启按 kind 取', () => {
    expect(showConfirmCard(dto({ state: 'ready', confirmation_pending: true }))).toBe(true);
    expect(showConfirmCard(dto({ state: 'ready', confirmation_pending: false }))).toBe(false);
    expect(showConfirmCard(null)).toBe(false);
    const s = dto({
      restarts: [
        { kind: 'app', command: null, app_can_execute: true },
        { kind: 'audio_service', command: 'sudo killall coreaudiod', app_can_execute: false },
        { kind: 'computer', command: null, app_can_execute: false },
      ],
    });
    expect(restartOf(s, 'audio_service')?.command).toBe('sudo killall coreaudiod');
    expect(restartOf(s, 'computer')?.app_can_execute).toBe(false);
  });

  it('深链 focus=vmic 命中本块，其它值不命中', () => {
    const s = dto({ target_uid: 'bh-uid' });
    expect(isFocused('vmic', s)).toBe(true);
    expect(isFocused('BH-UID', s)).toBe(true);
    expect(isFocused('perm', s)).toBe(false);
    expect(isFocused(null, s)).toBe(false);
  });
});
