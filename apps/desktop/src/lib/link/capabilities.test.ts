// 票 08：能力矩阵单一真源。新增 provider/模式只改 CAPABILITY_MATRIX，本文件守护每格齐全且可显示。
import { describe, expect, it } from 'vitest';
import {
  CAPABILITY_COLUMNS,
  CAPABILITY_MATRIX,
  capabilityRows,
  capabilityStateKey,
  capabilitiesFor,
  evidenceKey,
  type CapabilityState,
} from './capabilities';

describe('能力矩阵', () => {
  it('四行覆盖三类服务商·模式，顺序稳定', () => {
    expect(CAPABILITY_MATRIX.map((r) => `${r.provider}:${r.mode}`)).toEqual([
      'gemini:translate',
      'gemini:live',
      'doubao:s2s',
      'doubao:s2t',
    ]);
    expect(capabilityRows()).toBe(CAPABILITY_MATRIX);
  });

  it('每一行都填满七列，且状态都有可显示文案（不留空）', () => {
    for (const row of CAPABILITY_MATRIX) {
      for (const col of CAPABILITY_COLUMNS) {
        const cell = row.caps[col];
        expect(cell, `${row.provider}/${row.mode}/${col}`).toBeTruthy();
        expect(capabilityStateKey(cell.state), `${row.provider}/${row.mode}/${col}`).toMatch(/^cap\.state\./);
      }
      expect(evidenceKey(row.evidence)).toMatch(/^cap\.evidence\./);
    }
  });

  it('实测与文档声称分开：translate 实测、live 待实测、豆包文档声称', () => {
    const ev = (p: string, m: string) => CAPABILITY_MATRIX.find((r) => r.provider === p && r.mode === m)!.evidence;
    expect(ev('gemini', 'translate')).toBe('measured');
    expect(ev('gemini', 'live')).toBe('pending');
    expect(ev('doubao', 's2s')).toBe('documented');
    expect(ev('doubao', 's2t')).toBe('documented');
  });

  it('关键事实：Gemini translate 无热词/无说话人；豆包 s2t 仅文本；豆包无重连', () => {
    const t = capabilitiesFor('gemini', 'translate');
    expect(t.caps.glossary.state).toBe('no');
    expect(t.caps.speaker.state).toBe('no');
    // path-review-1201/09：豆包运行时 project_corpus 没有会议背景字段可投递 → 矩阵不得标「支持」。
    expect(capabilitiesFor('doubao', 's2s').caps.background.state).toBe('no');
    expect(capabilitiesFor('doubao', 's2t').caps.background.state).toBe('no');
    expect(capabilitiesFor('gemini', 'live').caps.background.state).toBe('yes');
    const s2t = capabilitiesFor('doubao', 's2t');
    expect(s2t.caps.voice.state).toBe('text_only');
    expect(s2t.caps.reconnect.state).toBe('no');
    const s2s = capabilitiesFor('doubao', 's2s');
    expect(s2s.caps.voice_quality.state).toBe('clone');
  });

  it('不支持的状态显式是 no，而不是缺字段或空串', () => {
    const states = new Set<CapabilityState>(CAPABILITY_MATRIX.flatMap((r) => CAPABILITY_COLUMNS.map((c) => r.caps[c].state)));
    expect(states.has('no')).toBe(true);
    // 每个 state 都能映射到文案；新增 state 却忘加映射会在这里红。
    for (const s of states) expect(capabilityStateKey(s)).not.toBe('');
  });
});
