// U5 的纯逻辑：模型（取消占位/编辑保护/不确定标志）、说话人称呼、发言阶段、外观（降低透明度）、设置读写。
import { describe, expect, it, vi } from 'vitest';
import { appearance, worstCaseContrast, RAW_RGB, TRANS_RGB } from './appearance';
import { DEFAULT_OVERLAY_CFG, parseOverlayCfg } from './config';
import { SubtitleModel } from './model';
import { OverlaySettings } from './settings.svelte';
import { lockSpeakerNumbers, speakerColor, speakerName, speakerNumbers, speakerSpoken, speakerText, type SpeakerLine } from './speaker';
import { recordingSeconds, speakStage, undoRemaining } from './speakflow';
import { OverlayStore } from './store.svelte';

const fin = (id: string, translated: string | null, over: Record<string, unknown> = {}) => ({
  id,
  chain: 'listen' as const,
  speaker: 'spk0',
  raw: 'hello',
  translated,
  ...over,
});

describe('SubtitleModel：cancelDraft / 编辑保护 / 不确定标志', () => {
  it('cancelDraft：旁听留「没听清」一行、发言撤行；已定稿忽略，迟到草稿不回退（WB-3）', () => {
    const m = new SubtitleModel({ ...DEFAULT_OVERLAY_CFG, maxLines: 4 });
    m.draft({ id: 'a', chain: 'listen', speaker: '' }, 0);
    m.draft({ id: 's', chain: 'speak', speaker: '' }, 0);
    m.final(fin('b', '你好'), 1);
    expect(m.view(2).rows.map((r) => r.id)).toEqual(['a', 's', 'b']);
    m.cancelDraft('a', 'listen', 3);
    m.cancelDraft('s', 'speak', 3);
    m.cancelDraft('b', 'listen', 3);
    const rows = m.view(3).rows;
    expect(rows.map((r) => r.id)).toEqual(['a', 'b']);
    expect(rows[0]).toMatchObject({ unrecognized: true, asr: 'none', stage: 'final' });
    expect(rows[1]).toMatchObject({ unrecognized: false, stage: 'final' });
    // 之后同 id 的迟到草稿不回退「没听清」（识别已明确为空）
    m.draft({ id: 'a', chain: 'listen', speaker: '' }, 4);
    expect(m.view(5).rows[0]).toMatchObject({ id: 'a', unrecognized: true });
  });

  it('不确定标志随草稿与定稿进入行视图；editable 只给“旁听 + 已定稿 + 有译文”', () => {
    const m = new SubtitleModel({ ...DEFAULT_OVERLAY_CFG, maxLines: 4 });
    m.draft({ id: 'd', chain: 'listen', speaker: 'spk1', uncertain: true, raw: 'x' }, 0);
    m.final(fin('f', '译文', { uncertain: true }), 1);
    m.final(fin('p', null), 2);
    m.final({ id: 's', chain: 'speak', speaker: 'me', raw: 'hi', translated: '嗨' }, 3);
    const rows = m.view(4).rows;
    const by = (id: string) => rows.find((r) => r.id === id);
    expect(by('d')).toMatchObject({ uncertain: true, editable: false });
    expect(by('f')).toMatchObject({ uncertain: true, editable: true, fullTrans: '译文' });
    expect(by('p')?.editable).toBe(false);
    expect(by('s')?.editable).toBe(false);
  });

  it('编辑中的行不让位、整窗不淡出不清屏；结束编辑后恢复；edit 打铅笔', () => {
    const cfg = { ...DEFAULT_OVERLAY_CFG, maxLines: 2, clearAfterS: 20, autoFade: true };
    const m = new SubtitleModel(cfg);
    m.final(fin('a', '一'), 0);
    m.final(fin('b', '二'), 0);
    m.final(fin('c', '三'), 0); // 排队
    m.beginEdit('a', 0);
    expect(m.view(60_000).rows.map((r) => r.id)).toEqual(['a', 'b']); // a 不让位
    expect(m.view(60_000).idle).toBe('live');
    m.edit('a', '改后', 60_000);
    m.endEdit(60_000);
    expect(m.view(60_000).rows.find((r) => r.id === 'a')).toMatchObject({ edited: true, fullTrans: '改后' });
    expect(m.view(100_000).idle).toBe('cleared'); // 结束后恢复正常的清屏
  });
});

describe('OverlayStore：perf / 追赶 / 撤回窗口 / 读屏出口', () => {
  it('追赶倍速抖动不提示（≤1.05 视为原速）；perf 兜底白话与 12 秒 TTL；撤回窗口过期自清', () => {
    let now = 0;
    const s = new OverlayStore({ clock: () => now });
    s.setCatchup(1.04);
    expect(s.catchupRate).toBeNull();
    s.setCatchup(1.26);
    expect(s.catchupRate).toBe(1.3);
    s.setPerf('unknown_kind', '  ');
    expect(s.perf?.text).toContain('系统有点忙');
    s.setPerf('unknown_kind', null);
    expect(s.perf?.text).toContain('系统有点忙');
    s.undoWindow = { at: 0, ms: 1200 };
    now = 1000;
    s.tick();
    expect(s.perf).not.toBeNull();
    expect(s.undoWindow).not.toBeNull();
    now = 13_000;
    s.tick();
    expect(s.perf).toBeNull();
    expect(s.undoWindow).toBeNull();
  });

  it('读屏出口只收旁听定稿句，称呼用读屏版（不确定换白话）；非数字 id 也能去重', () => {
    const s = new OverlayStore({ clock: () => 0 });
    const got: { uttId: number; speaker?: string; translated?: string }[] = [];
    s.announce = (ev) => got.push(ev);
    s.final(fin('12', '你好', { uncertain: true }));
    s.final({ id: 'x', chain: 'listen', speaker: 'spk1', raw: 'hi', translated: '嗨' });
    s.final({ id: 'y', chain: 'listen', speaker: 'spk1', raw: 'yo', translated: '哟' });
    s.final({ id: '13', chain: 'speak', speaker: 'me', raw: 'me', translated: '我' });
    expect(got.map((g) => g.speaker)).toEqual(['对方（说话人不太确定）', '对方', '对方']);
    expect(got[0]?.uttId).toBe(12);
    expect(new Set(got.map((g) => g.uttId)).size).toBe(3);
  });
});

describe('speaker.ts：称呼 / ? / 颜色', () => {
  it('达门槛的 spkN → 发言人 N；未达门槛 → 对方；unknown → 发言人 ?；me → 我；空串空；其它原样', () => {
    const nums = new Map([
      ['spk0', 1],
      ['spk5', 2],
    ]);
    expect(speakerName('spk0', nums)).toBe('发言人 1');
    expect(speakerName('spk5', nums)).toBe('发言人 2');
    expect(speakerName('spk27', nums)).toBe('对方');
    expect(speakerName('spk27')).toBe('对方');
    expect(speakerName('unknown')).toBe('发言人 ?');
    expect(speakerName('me')).toBe('我');
    expect(speakerName('')).toBe('');
    expect(speakerName('小王')).toBe('小王');
  });
  it('不确定加 ?（读屏版换白话）；没有称呼时不单独显示 ?', () => {
    const nums = new Map([['spk1', 2]]);
    expect(speakerText('spk1', true, nums)).toBe('发言人 2 ?');
    expect(speakerText('spk1', false, nums)).toBe('发言人 2');
    expect(speakerText('spk1', false)).toBe('对方');
    expect(speakerText('', true)).toBe('');
    expect(speakerSpoken('spk1', true, nums)).toBe('发言人 2（说话人不太确定）');
  });
  it('门槛边界：同一人 4 句不编号、第 5 句起编号；只有 1 人时始终不编号（保持对方）', () => {
    const line = (id: number, raw = '这一句够长了'): SpeakerLine => ({
      chain: 'listen',
      speaker: 'spk0',
      rawText: raw,
      stage: 'final',
    });
    expect(speakerNumbers([0, 1, 2, 3].map((i) => line(i))).size).toBe(0);
    const one = speakerNumbers([0, 1, 2, 3, 4].map((i) => line(i)));
    expect(one.size).toBe(0);
    // 第二人也要满 5 句才一起编号；编号按“达到门槛”的顺序，不按标签序号。
    const b = (): SpeakerLine => ({ chain: 'listen', speaker: 'spk1', rawText: '这也是一句够长', stage: 'final' });
    const four = [...[0, 1, 2, 3, 4].map((i) => line(i)), ...[0, 1, 2, 3].map(b)];
    expect(speakerNumbers(four).size).toBe(0);
    const five = [...four, b()];
    expect([...speakerNumbers(five).entries()]).toEqual([
      ['spk0', 1],
      ['spk1', 2],
    ]);
    // “Yeah.” / 短句不算有效句，不能拿它凑门槛。
    const short = [0, 1, 2, 3, 4].map((i) => line(i, '嗯'));
    expect(speakerNumbers(short).size).toBe(0);
  });
  it('已知声纹第一句就编号，且单独一人也可编号（Cicada SpeakerID.swift:257）', () => {
    const line = (speaker: string): SpeakerLine => ({ chain: 'listen', speaker, rawText: '这一句够长了', stage: 'final' });
    const oneKnown = new Set(['spk7']);
    expect([...speakerNumbers([line('spk7')], oneKnown).entries()]).toEqual([['spk7', 1]]);
    expect(speakerNumbers([line('spk7')]).size).toBe(0);
  });
  it('编号一旦出现不再变动：旧行被清后仍保留，后来者只能排新号', () => {
    const locked = new Map<string, number>();
    const next = { value: 1 };
    lockSpeakerNumbers(new Map([['spk0', 1], ['spk1', 2]]), locked, next);
    expect([...locked.entries()]).toEqual([['spk0', 1], ['spk1', 2]]);
    // 旧行被 prune 后本轮只有 spk2：不能重排成 1，也不能回收 1/2 号。
    lockSpeakerNumbers(new Map([['spk2', 1]]), locked, next);
    expect([...locked.entries()]).toEqual([['spk0', 1], ['spk1', 2], ['spk2', 3]]);
  });
  it('颜色只给有稳定标签的旁听人；样式为“只用字母”时不换色', () => {
    expect(speakerColor('spk0', 'color+letter')).toMatch(/^#/);
    expect(speakerColor('spk0', 'letter')).toBeNull();
    expect(speakerColor('unknown', 'color')).toBeNull();
    expect(speakerColor('', 'color')).toBeNull();
    expect(speakerColor('spk0', 'color')).not.toBe(speakerColor('spk1', 'color'));
  });
});

describe('speakflow：发言阶段', () => {
  it('阶段与按钮：录音/识别/翻译/合成可取消，撤回窗口可撤回，播放可停止，确认阶段无按钮，idle 不显示', () => {
    expect(speakStage('capturing')).toMatchObject({ id: 'recording', action: 'cancel', timed: true });
    expect(speakStage('locked')).toMatchObject({ id: 'recording' });
    expect(speakStage('recognizing')?.action).toBe('cancel');
    expect(speakStage('translating')?.action).toBe('cancel');
    expect(speakStage('synthesizing')?.action).toBe('cancel');
    expect(speakStage('await_confirm')?.action).toBeNull(); // 票 17：确认在说话条里，字幕窗不给按钮
    expect(speakStage('holding')).toMatchObject({ id: 'holding', action: 'undo' });
    expect(speakStage('outputting')).toMatchObject({ id: 'playing', action: 'stop' });
    expect(speakStage('idle')).toBeNull();
    expect(speakStage('bogus' as never)).toBeNull();
  });
  it('S1：麦克风还没出声音时显示“准备中”，计时不走、仍可取消', () => {
    expect(speakStage('capturing', false)).toMatchObject({ id: 'preparing', timed: false, action: 'cancel' });
  });
  it('计时与撤回剩余时间', () => {
    expect(recordingSeconds(null, 5000)).toBe('0.0');
    expect(recordingSeconds(1000, 4200)).toBe('3.2');
    expect(recordingSeconds(5000, 1000)).toBe('0.0');
    expect(undoRemaining(null, 0)).toBeNull();
    expect(undoRemaining({ at: 100, ms: 1200 }, 700)).toBe(600);
    expect(undoRemaining({ at: 100, ms: 1200 }, 5000)).toBe(0);
  });
});

describe('appearance：降低透明度（B342）', () => {
  it('降低透明度 → 底板全不透明、不模糊，最坏情形对比度 ≥ 全不透明；“无底板”是用户明确选择，仍保持透明', () => {
    const a = appearance(DEFAULT_OVERLAY_CFG, false, true);
    expect(a.opacity).toBe(1);
    expect(a.panelStyle).not.toContain('backdrop-filter');
    expect(worstCaseContrast(RAW_RGB, a.opacity)).toBeGreaterThanOrEqual(worstCaseContrast(RAW_RGB, 0.82));
    expect(worstCaseContrast(TRANS_RGB, a.opacity)).toBeGreaterThanOrEqual(7);
    expect(appearance({ ...DEFAULT_OVERLAY_CFG, bgMode: 'none' }, false, true).opacity).toBe(0);
    expect(parseOverlayCfg({ speaker_style: 'letter' }).speakerStyle).toBe('letter');
    expect(parseOverlayCfg({ speaker_style: 'bogus' }).speakerStyle).toBe('color+letter');
  });
});

describe('OverlaySettings：读 announce、写失败回滚（P3-v2-14-5）', () => {
  it('读到 ui.announce_subtitles；缺省为开', async () => {
    const api = { getConfig: vi.fn(async () => ({ subtitle: { show: 'trans' }, ui: { announce_subtitles: false } })), setConfig: vi.fn(async () => null) };
    const s = new OverlaySettings(api);
    expect(s.announce).toBe(true);
    await s.load();
    expect(s.announce).toBe(false);
    expect(s.cfg.show).toBe('trans');
  });

  it('写失败且盘上也读不到：回到写之前的值（不停在没保存成功的乐观值上）', async () => {
    const onError = vi.fn();
    let first = true;
    const api = {
      getConfig: vi.fn(async () => {
        if (first) {
          first = false;
          return { subtitle: { show: 'both', font_size: 20 } };
        }
        throw new Error('disk');
      }),
      setConfig: vi.fn(async () => {
        throw new Error('write failed');
      }),
    };
    const s = new OverlaySettings(api, onError);
    await s.load();
    await s.stepFont(1);
    expect(onError).toHaveBeenCalledTimes(1);
    expect(s.cfg.fontSize).toBe(20);
  });

  it('写失败但盘上读得到：以盘上为准', async () => {
    const api = {
      getConfig: vi.fn(async () => ({ subtitle: { show: 'both', font_size: 24 } })),
      setConfig: vi.fn(async () => {
        throw new Error('x');
      }),
    };
    const s = new OverlaySettings(api);
    await s.load();
    await s.stepFont(1);
    expect(s.cfg.fontSize).toBe(24);
  });
});
