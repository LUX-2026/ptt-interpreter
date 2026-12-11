import { describe, expect, it } from 'vitest';
import { deriveTopStatus, switchesFitWhenWide, topbarStatusSqueezed, topStatusTone, type TopStatusInput } from './topbar';

const base: TopStatusInput = {
  runEnabled: true,
  listenOn: false,
  recordOn: false,
  translateBroken: false,
  restricted: false,
};

describe('字幕窗顶栏状态位（GD-3 / UX-7）', () => {
  it('没有任何额外事实时，只显示唯一的常驻位「没在听 / 在听」', () => {
    expect(deriveTopStatus(base)).toEqual([{ kind: 'listen', text: '没在听' }]);
    expect(deriveTopStatus({ ...base, listenOn: true })).toEqual([{ kind: 'listen', text: '在听' }]);
  });

  it('记录中：多一个最小记录指示，且同屏最多两项', () => {
    const slots = deriveTopStatus({ ...base, listenOn: true, recordOn: true });
    expect(slots).toHaveLength(2);
    expect(slots[0]).toEqual({ kind: 'record', text: '● 记录中' });
    expect(slots[1]).toEqual({ kind: 'listen', text: '在听' });
  });

  it('优先级：能不能用 > 在不在记 > 在不在听（翻译断了压过记录中）', () => {
    const slots = deriveTopStatus({ ...base, listenOn: true, recordOn: true, translateBroken: true });
    expect(slots).toHaveLength(2);
    expect(slots[0]).toEqual({ kind: 'unusable', text: '翻译服务好像断了' });
    expect(slots[1]).toEqual({ kind: 'listen', text: '在听' });
    expect(slots.some((s) => s.kind === 'record')).toBe(false);
  });

  it('受限压过记录中；受限只在明确不能用时出现', () => {
    const slots = deriveTopStatus({ ...base, recordOn: true, restricted: true });
    expect(slots).toEqual([
      { kind: 'unusable', text: '受限' },
      { kind: 'listen', text: '没在听' },
    ]);
    expect(deriveTopStatus({ ...base, recordOn: true }).some((s) => s.text.includes('受限'))).toBe(false);
  });

  it('L2-09 / N-1098：受限时即使旁听事实为开，常驻位也必须是「没在听」，且受限不被翻译健康挤掉', () => {
    expect(deriveTopStatus({ ...base, listenOn: true, restricted: true })).toEqual([
      { kind: 'unusable', text: '受限' },
      { kind: 'listen', text: '没在听' },
    ]);
    expect(deriveTopStatus({ ...base, listenOn: true, restricted: true, translateBroken: true })).toEqual([
      { kind: 'unusable', text: '受限' },
      { kind: 'listen', text: '没在听' },
    ]);
  });

  it('运行总闸关掉 = 没在听，且不再报记录中 / 受限等额外事实', () => {
    const slots = deriveTopStatus({ ...base, runEnabled: false, listenOn: true, recordOn: true, restricted: true });
    expect(slots).toEqual([{ kind: 'listen', text: '没在听' }]);
  });

  // AUD-4 / 契约 v7 §4：新 fact kind「只收麦克风」，排在翻译健康之后、记录之前；与受限互斥。
  it('AUD-4：麦克风兜底出「只收麦克风」，仍在听；与受限互斥，不同时出现', () => {
    const slots = deriveTopStatus({ ...base, listenOn: true, micOnly: true, recordOn: true });
    expect(slots).toEqual([
      { kind: 'mic_only', text: '只收麦克风' },
      { kind: 'listen', text: '在听' },
    ]);
    expect(slots.some((s) => s.kind === 'unusable')).toBe(false);

    // 互斥：受限为真时 micOnly 被压掉（调用方也保证二者不同时传入）。
    const both = deriveTopStatus({ ...base, listenOn: true, micOnly: true, restricted: true });
    expect(both).toEqual([
      { kind: 'unusable', text: '受限' },
      { kind: 'listen', text: '没在听' },
    ]);
    expect(both.some((s) => s.kind === 'mic_only')).toBe(false);
  });

  it('AUD-5：翻译健康压过「只收麦克风」，但麦克风兜底不置受限', () => {
    expect(
      deriveTopStatus({ ...base, listenOn: true, micOnly: true, translateBroken: true })[0],
    ).toEqual({ kind: 'unusable', text: '翻译服务好像断了' });
    expect(topStatusTone({ ...base, listenOn: true, micOnly: true })).toBe('warn');
  });

  it('顶栏不出现完整七态词，也不出现属于说话条的「原声 →」', () => {
    const inputs: TopStatusInput[] = [
      base,
      { ...base, listenOn: true },
      { ...base, recordOn: true },
      { ...base, translateBroken: true },
      { ...base, restricted: true },
      { ...base, runEnabled: false },
    ];
    const texts = inputs.flatMap((i) => deriveTopStatus(i).map((s) => s.text));
    const seven = ['待命', '翻译中', '原声 ↔', '未运行'];
    for (const w of seven) expect(texts.some((t) => t.includes(w))).toBe(false);
    expect(texts.some((t) => t.includes('原声 →'))).toBe(false);
  });
});

describe('顶栏状态点（票 13 · A · Console）', () => {
  // 状态点只映射既有事实，不产生第二份状态：在听 = 听色，受限 = 危险，翻译断了 = 警告，其余 = 中性。
  it('在听且无问题时是听色；没在听 / 运行关着是中性', () => {
    expect(topStatusTone(base)).toBe('mute');
    expect(topStatusTone({ ...base, listenOn: true })).toBe('on');
    expect(topStatusTone({ ...base, listenOn: true, runEnabled: false })).toBe('mute');
  });

  it('问题优先级与文字一致：受限压过翻译健康和在听', () => {
    expect(topStatusTone({ ...base, listenOn: true, restricted: true })).toBe('bad');
    expect(topStatusTone({ ...base, listenOn: true, translateBroken: true })).toBe('warn');
    expect(topStatusTone({ ...base, listenOn: true, restricted: true, translateBroken: true })).toBe('bad');
  });
});

describe('顶栏窄窗判定（字幕窗 §4 / 验收 8，票 13 修复）', () => {
  // 720 宽、四个消费者全开时状态文字比可见宽更长；必须收起四开关，不能把「在听」截成「在听 · 翻译…」。
  it('状态文字被挤扁才收起四开关；1px 内不算挤扁（避免亚像素抖动）', () => {
    expect(topbarStatusSqueezed(74, 82)).toBe(true);
    expect(topbarStatusSqueezed(82, 82)).toBe(false);
    expect(topbarStatusSqueezed(82, 83)).toBe(false);
  });

  it('换回四开关：多出的宽度不超过当前空白才恢复宽态，并留 6px 余量', () => {
    const fit = { overflowButtonWidth: 25, switchesWidth: 324, spacerWidth: 331 };
    expect(switchesFitWhenWide(fit)).toBe(true);
    expect(switchesFitWhenWide({ ...fit, spacerWidth: 290 })).toBe(false);
    // 多出 299px：空白 ≥ 305（299 + 6）才放得下。
    expect(switchesFitWhenWide({ ...fit, spacerWidth: 305 })).toBe(true);
    expect(switchesFitWhenWide({ ...fit, spacerWidth: 304 })).toBe(false);
  });
});
