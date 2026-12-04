// N-1155：两槽声音列表的纯逻辑（名单、语言过滤、选中→配置、下载态映射）。
import { describe, expect, it } from 'vitest';
import {
  allEnVoices,
  allZhVoices,
  actualVoiceName,
  EN_VOICES,
  expandedVoiceList,
  fullVoiceList,
  kokoroState,
  kokoroVoiceId,
  MODEL_IDS,
  modelIdFor,
  needsKokoro,
  previewArgs,
  resolveSlotEngine,
  rowReady,
  selectedVoiceKey,
  slotConfigPatch,
  voiceList,
  voiceReadiness,
  ZH_VOICES,
} from './voice-slots';

const cfg = (voice: Record<string, unknown>) => ({ voice });

describe('声音列表 · 语言过滤', () => {
  it('中文默认列表逐字对契约：女声 · 快 / 中文男声 · 沉稳 / 温柔女声 / 磁性女声', () => {
    expect(ZH_VOICES.map((v) => v.name)).toEqual(['女声 · 快', '中文男声 · 沉稳', '温柔女声', '磁性女声']);
    expect(ZH_VOICES.map((v) => v.key)).toEqual(['melo', 'kokoro-82', 'kokoro-25', 'kokoro-46']);
  });

  it('英文默认列表逐字对契约：三个 VCTK 男声 + melo 女声 · 快 + 英文女声', () => {
    expect(EN_VOICES.map((v) => v.name)).toEqual([
      '男声 · 中低音',
      '男声 · 低沉',
      '男声 · 中音',
      '女声 · 快',
      '英文女声',
    ]);
    expect(EN_VOICES.map((v) => v.key)).toEqual(['vctk-259', 'vctk-330', 'vctk-254', 'melo', 'kokoro-0']);
  });

  it('VCTK 不出现在中文列表（VCTK 不能说中文）', () => {
    expect([...ZH_VOICES, ...expandedVoiceList('zh')].some((v) => v.engine === 'vctk')).toBe(false);
  });

  it('英文 Kokoro（0–2）不出现在中文列表；中文 Kokoro（82/25/46）不出现在英文列表', () => {
    const zhKeys = [...voiceList('zh'), ...expandedVoiceList('zh')].map((v) => v.key);
    expect(zhKeys).not.toContain('kokoro-0');
    expect(zhKeys).not.toContain('kokoro-1');
    expect(zhKeys).not.toContain('kokoro-2');

    const enKeys = [...voiceList('en'), ...expandedVoiceList('en')].map((v) => v.key);
    for (const key of ['kokoro-82', 'kokoro-25', 'kokoro-46']) expect(enKeys).not.toContain(key);
  });

  it('展开全部中文 = 100 个 Kokoro（3–102）；英文 = 3 个 Kokoro + 12 个已验证 VCTK 男声（含默认 5 项）', () => {
    expect(allZhVoices()).toHaveLength(100);
    expect(allEnVoices().filter((v) => v.engine === 'kokoro')).toHaveLength(3);
    expect(allEnVoices().filter((v) => v.engine === 'vctk')).toHaveLength(12);
    expect(fullVoiceList('en')).toHaveLength(16);
    expect(fullVoiceList('zh')).toHaveLength(101);
    expect(fullVoiceList('zh').slice(0, 4).map((v) => v.key)).toEqual(['melo', 'kokoro-82', 'kokoro-25', 'kokoro-46']);
    expect(fullVoiceList('en').slice(0, 5).map((v) => v.key)).toEqual(['vctk-259', 'vctk-330', 'vctk-254', 'melo', 'kokoro-0']);
  });

  it('Kokoro 项带 `kokoro` 标记（行尾要显示下载态），VCTK / melo 不带', () => {
    for (const v of voiceList('zh')) expect(needsKokoro(v)).toBe(v.engine === 'kokoro');
    expect(needsKokoro(EN_VOICES[0]!)).toBe(false);
  });
});

describe('两槽 · 解析与写入（互不覆盖）', () => {
  it('空配置按语言取默认来源：中文 melo、英文 vctk', () => {
    expect(resolveSlotEngine(cfg({}), 'zh')).toBe('melo');
    expect(resolveSlotEngine(cfg({}), 'en')).toBe('vctk');
    expect(selectedVoiceKey(cfg({}), 'zh')).toBe('melo');
    expect(selectedVoiceKey(cfg({}), 'en')).toBe('vctk-259');
  });

  it('槽键优先，其次全局 engine；vctk 配到中文槽按 system 显示', () => {
    expect(resolveSlotEngine(cfg({ engine: 'vctk', zh_engine: 'melo' }), 'zh')).toBe('melo');
    expect(resolveSlotEngine(cfg({ engine: 'kokoro' }), 'en')).toBe('kokoro');
    expect(resolveSlotEngine(cfg({ zh_engine: 'vctk' }), 'zh')).toBe('system');
  });

  it('Kokoro 音色 id 走槽键 → fixed_voice → 语言默认（zh 82 / en 0）', () => {
    expect(kokoroVoiceId(cfg({ zh_kokoro_voice: '46' }), 'zh')).toBe('46');
    expect(kokoroVoiceId(cfg({ fixed_voice: '25' }), 'zh')).toBe('25');
    expect(kokoroVoiceId(cfg({}), 'zh')).toBe('82');
    expect(kokoroVoiceId(cfg({}), 'en')).toBe('0');
  });

  it('中文槽只写 zh_*；英文 Kokoro 只写 en_engine + en_kokoro_voice', () => {
    expect(slotConfigPatch('zh', ZH_VOICES[3]!)).toEqual({
      voice: { zh_engine: 'kokoro', zh_kokoro_voice: '46' },
    });
    expect(slotConfigPatch('zh', ZH_VOICES[0]!)).toEqual({ voice: { zh_engine: 'melo' } });
    expect(slotConfigPatch('en', EN_VOICES[0]!)).toEqual({ voice: { en_engine: 'vctk', vctk_sid: 259 } });
    expect(slotConfigPatch('en', EN_VOICES[4]!)).toEqual({
      voice: { en_engine: 'kokoro', en_kokoro_voice: '0' },
    });
  });

  it('写入任一槽不动另一槽（patch 里没有对方的键）', () => {
    const zhPatch = slotConfigPatch('zh', ZH_VOICES[1]!);
    expect(zhPatch.voice).not.toHaveProperty('en_engine');
    expect(zhPatch.voice).not.toHaveProperty('vctk_sid');
    const enPatch = slotConfigPatch('en', EN_VOICES[1]!);
    expect(enPatch.voice).not.toHaveProperty('zh_engine');
    expect(enPatch.voice).not.toHaveProperty('zh_kokoro_voice');
  });

  it('Kokoro 未下载时行上如实显示系统声音，不改写选择；下载后恢复本名', () => {
    const c = cfg({ zh_engine: 'kokoro', zh_kokoro_voice: '46' });
    expect(actualVoiceName(c, 'zh', false)).toBeNull();
    expect(actualVoiceName(c, 'zh', true)).toBe('磁性女声');
    expect(selectedVoiceKey(c, 'zh')).toBe('kokoro-46');
  });

  it('来源失效（vctk 配中文槽）显示系统声音，且不改写用户的槽键', () => {
    const c = cfg({ zh_engine: 'vctk' });
    expect(actualVoiceName(c, 'zh', true)).toBeNull();
    expect((c.voice as Record<string, unknown>).zh_engine).toBe('vctk');
  });

  it('票 08：模型状态未知（null）不冒充可用', () => {
    const melo = cfg({ zh_engine: 'melo' });
    expect(actualVoiceName(melo, 'zh', { melo: null, vctk: null, kokoro: false })).toBeNull();
  });

  it('必需模型缺失/损坏时同样如实显示系统声音（不只 Kokoro）', () => {
    const melo = cfg({ zh_engine: 'melo' });
    expect(actualVoiceName(melo, 'zh', { melo: true, vctk: true, kokoro: true })).toBe('女声 · 快');
    expect(actualVoiceName(melo, 'zh', { melo: false, vctk: true, kokoro: true })).toBeNull();

    const vctk = cfg({ en_engine: 'vctk', vctk_sid: 259 });
    expect(actualVoiceName(vctk, 'en', { melo: true, vctk: true, kokoro: true })).toBe('男声 · 中低音');
    expect(actualVoiceName(vctk, 'en', { melo: true, vctk: false, kokoro: true })).toBeNull();
  });

  it('模型 id ↔ 来源映射与就绪态：只有 status=ready 才算就绪', () => {
    expect(MODEL_IDS).toEqual({ kokoro: 'tts_fixed', melo: 'tts_melo', vctk: 'tts_vctk' });
    expect(modelIdFor('melo')).toBe('tts_melo');
    expect(modelIdFor('vctk')).toBe('tts_vctk');
    expect(modelIdFor('kokoro')).toBe('tts_fixed');
    expect(modelIdFor('system')).toBeNull();
    expect(rowReady({ status: 'ready', job: null })).toBe(true);
    expect(rowReady({ status: 'corrupt', job: null })).toBe(false);
    expect(rowReady(null)).toBe(false);
    expect(
      voiceReadiness({
        tts_melo: { status: 'ready', job: null },
        tts_vctk: { status: 'missing', job: null },
        tts_fixed: { status: 'corrupt', job: null },
      }),
    ).toEqual({ melo: true, vctk: false, kokoro: false });
    expect(voiceReadiness({})).toEqual({ melo: false, vctk: false, kokoro: false });
  });

  it('试听参数只带该项来源与音色', () => {
    expect(previewArgs('zh', ZH_VOICES[1]!)).toEqual({ lang: 'zh', engine: 'kokoro', voice: '82' });
    expect(previewArgs('en', EN_VOICES[0]!)).toEqual({ lang: 'en', engine: 'vctk', voice: '259' });
    expect(previewArgs('zh', ZH_VOICES[0]!)).toEqual({ lang: 'zh', engine: 'melo', voice: null });
  });
});

describe('Kokoro 下载态映射', () => {
  it('ready → 已下载；无行 → 去下载', () => {
    expect(kokoroState({ status: 'ready', job: null })).toEqual({ kind: 'downloaded' });
    expect(kokoroState(null)).toEqual({ kind: 'download' });
  });

  it('running 按字节算百分比（封顶 99）；verifying 99；queued 0', () => {
    expect(kokoroState({ status: 'missing', job: { state: 'running', done_bytes: 50, total_bytes: 200 } })).toEqual({
      kind: 'downloading',
      percent: 25,
    });
    expect(kokoroState({ status: 'missing', job: { state: 'running', done_bytes: 999, total_bytes: 100 } })).toEqual({
      kind: 'downloading',
      percent: 99,
    });
    expect(kokoroState({ status: 'missing', job: { state: 'verifying', done_bytes: 0, total_bytes: 0 } })).toEqual({
      kind: 'downloading',
      percent: 99,
    });
    expect(kokoroState({ status: 'missing', job: { state: 'queued', done_bytes: 0, total_bytes: 0 } })).toEqual({
      kind: 'downloading',
      percent: 0,
    });
  });

  it('failed → 下载失败 · 重试；cancelled → 去下载', () => {
    expect(kokoroState({ status: 'missing', job: { state: 'failed', done_bytes: 1, total_bytes: 2 } })).toEqual({
      kind: 'failed',
    });
    expect(kokoroState({ status: 'missing', job: { state: 'cancelled', done_bytes: 1, total_bytes: 2 } })).toEqual({
      kind: 'download',
    });
  });
});
