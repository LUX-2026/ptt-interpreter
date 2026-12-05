// V4 / U-20：模型行缺项时按真实 `models_status` DTO（带 role）归因到识别 / 合成 / 标点 / 说话人。
// 这里刻意使用后端生成的 `ModelRowDto` 形状（不是前端自造形状），保证字段契约与 bindings 同步。
import { describe, expect, it } from 'vitest';
import type { ModelRowDto } from '$lib/bindings';
import { checkItem } from '$lib/selftest/testkit';
import { deriveDeviceChecks, modelsFocusTarget } from './deviceChecks';

const m = (
  id: string,
  role: ModelRowDto['role'],
  status: ModelRowDto['status'] = 'ready',
  delivery: ModelRowDto['delivery'] = 'required',
): ModelRowDto => ({
  id,
  name: id,
  size_bytes: null,
  status,
  role,
  core: false,
  note: delivery === 'required' ? '必需：测试' : '可选：测试',
  delivery,
  source: 'installed',
  job: null,
});

function modelsRow(
  models: ModelRowDto[],
  reason = 'missing',
  state = 'fail',
) {
  const items = [checkItem('env.models', { state, reason })];
  return deriveDeviceChecks({ items, models }).find((r) => r.key === 'models')!;
}

describe('模型行缺项按 models_status.role 归因（V4 / U-20）', () => {
  it('缺合成/标点/说话人时显示对应组件名，顺序固定为 识别/合成/标点/说话人', () => {
    const r = modelsRow([
      m('vad', 'asr'),
      m('asr', 'asr'),
      m('punct', 'punct', 'missing'),
      m('spk_embed', 'speaker', 'corrupt'),
      m('tts_melo', 'tts', 'missing'),
      m('tts_vctk', 'tts'),
    ]);
    expect(r.state).toBe('needs');
    expect(r.conclusion).toBe('还缺模型');
    expect(r.components).toEqual(['合成', '标点', '说话人']);
  });

  it('同类多个模型缺失只显示一次组件名；other 不猜组件', () => {
    const r = modelsRow([
      m('vad', 'asr'),
      m('asr', 'asr'),
      m('tts_melo', 'tts', 'missing'),
      m('tts_vctk', 'tts', 'missing'),
      m('mystery', 'other', 'missing'),
    ]);
    expect(r.components).toEqual(['合成']);
  });

  it('缺识别模型时文案不变，仍显示「识别」', () => {
    const r = modelsRow([
      m('vad', 'asr', 'missing'),
      m('asr', 'asr', 'missing'),
      m('punct', 'punct'),
      m('spk_embed', 'speaker'),
      m('tts_melo', 'tts'),
      m('tts_vctk', 'tts'),
    ]);
    expect(r.conclusion).toBe('还缺模型');
    expect(r.components).toEqual(['识别']);
  });

  it('load_failed（识别引擎加载失败）仍只显示「识别」，不因其他缺项改文案', () => {
    const r = modelsRow(
      [m('asr', 'asr'), m('tts_melo', 'tts', 'missing')],
      'load_failed',
    );
    expect(r.conclusion).toBe('加载不起来');
    expect(r.components).toEqual(['识别']);
  });

  it('models_status 未加载或没有必需缺项时退回原口径「识别」', () => {
    expect(modelsRow([]).components).toEqual(['识别']);
    expect(modelsRow([m('vad', 'asr'), m('asr', 'asr')]).components).toEqual(['识别']);
  });

  it('只有可选模型缺失时不参与必需组件归因', () => {
    const r = modelsRow([
      m('vad', 'asr'),
      m('asr', 'asr'),
      m('tts_fixed', 'tts', 'missing', 'optional'),
    ]);
    expect(r.components).toEqual(['识别']);
  });

  it('「查看模型」深链按必需缺项落到说话/听懂/辅助组', () => {
    expect(modelsFocusTarget([m('vad', 'asr'), m('tts_melo', 'tts', 'missing')])).toBe('models-speak');
    expect(modelsFocusTarget([m('vad', 'asr', 'missing'), m('tts_melo', 'tts', 'missing')])).toBe('models-listen');
    expect(modelsFocusTarget([m('driver', 'other', 'missing')])).toBe('models-helper');
    expect(modelsFocusTarget([m('vad', 'asr'), m('tts_fixed', 'tts', 'missing', 'optional')])).toBe('models-listen');
    expect(modelsFocusTarget(null)).toBe('models-listen');
  });
});
