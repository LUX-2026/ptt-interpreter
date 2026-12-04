// 票 03：云端 Gemini 内置推荐的单一真源——翻译模型名必须与 Rust `DEFAULT_TRANSLATE_MODEL` 同值；
// `live` 模式「留空」禁用；当前已保存的非内置值补进候选。读 Rust 文件的方式同 layout-constants.test.ts。
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import zh from '$lib/i18n/zh-CN.json';
import { GEMINI_LIVE_MODEL, GEMINI_TRANSLATE_MODEL, geminiModelChoices } from './cloud.models';

const RUST = join(process.cwd(), '../../crates/link/src/protocol.rs');

describe('云端 Gemini 模型内置推荐', () => {
  it('翻译专用模型与 Rust DEFAULT_TRANSLATE_MODEL 同值（漂移断言）', () => {
    const src = readFileSync(RUST, 'utf8');
    const m = src.match(/pub const DEFAULT_TRANSLATE_MODEL: &str = "([^"]+)";/);
    expect(m?.[1], 'protocol.rs 缺少 DEFAULT_TRANSLATE_MODEL').toBeTruthy();
    expect(GEMINI_TRANSLATE_MODEL).toBe(m![1]);
  });

  it('候选：默认留空 + 两项内置推荐；translate 可选留空，live 禁用并给原因', () => {
    const translate = geminiModelChoices('translate', '');
    expect(translate.map((c) => c.value)).toEqual(['', GEMINI_TRANSLATE_MODEL, GEMINI_LIVE_MODEL]);
    expect(translate.map((c) => c.builtin)).toEqual([false, true, true]);
    expect(translate[0]).toMatchObject({ disabled: false, reasonKey: null });

    const live = geminiModelChoices('live', '');
    expect(live.map((c) => c.value)).toEqual(['', GEMINI_TRANSLATE_MODEL, GEMINI_LIVE_MODEL]);
    expect(live[0]).toMatchObject({ disabled: true, reasonKey: 'scheme.reason.model' });
  });

  it('当前已保存的非内置值补进候选；空值与内置值不重复', () => {
    expect(geminiModelChoices('translate', 'my-model').map((c) => c.value)).toEqual([
      '',
      GEMINI_TRANSLATE_MODEL,
      GEMINI_LIVE_MODEL,
      'my-model',
    ]);
    expect(geminiModelChoices('translate', ` ${GEMINI_LIVE_MODEL} `).map((c) => c.value)).toEqual([
      '',
      GEMINI_TRANSLATE_MODEL,
      GEMINI_LIVE_MODEL,
    ]);
    expect(geminiModelChoices('translate', '  ').map((c) => c.value)).toEqual([
      '',
      GEMINI_TRANSLATE_MODEL,
      GEMINI_LIVE_MODEL,
    ]);
  });

  it('候选文案与内置说明都已在 zh-CN 登记（界面不写裸串）', () => {
    for (const c of geminiModelChoices('translate', '')) {
      if (c.labelKey) expect(zh[c.labelKey], c.labelKey).toBeTruthy();
    }
    expect(zh['settings.cloud.model.builtin_hint']).toBeTruthy();
    expect(zh['scheme.reason.model']).toBeTruthy();
  });
});
