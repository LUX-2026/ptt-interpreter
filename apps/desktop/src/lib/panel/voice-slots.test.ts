// N-1155 / 票 08：两槽声音列表的纯逻辑（引擎目录、计划候选、写入与下载态映射）。
// 候选与在用只认后端 `models_status` 的 `voice_slots` / `in_use_slots`，前端不再写死模型 id。
import { describe, expect, it } from 'vitest';
import {
  allEnVoices,
  allZhVoices,
  blockedRows,
  candidateRows,
  currentVoiceId,
  EN_VOICES,
  enableableRows,
  expandedVoiceList,
  fullVoiceList,
  inUseRow,
  kokoroState,
  kokoroVoiceId,
  needsKokoro,
  preferenceArgs,
  previewArgs,
  rowReady,
  slotId,
  voiceItemsFor,
  voiceList,
  voicePatch,
  ZH_VOICES,
  type VoiceItem,
  type VoiceModelRow,
} from './voice-slots';

const cfg = (voice: Record<string, unknown>) => ({ voice });

const row = (over: Partial<VoiceModelRow> = {}): VoiceModelRow => ({
  id: 'tts_melo',
  name: 'Melo TTS',
  status: 'ready',
  size_bytes: 100,
  engine: 'melo',
  languages: ['zh', 'en'],
  voice_slots: ['tts_zh', 'tts_en'],
  in_use_slots: [],
  runnable: true,
  job: null,
  ...over,
});

/** 目录项补上模型来源，供 `previewArgs` / `voicePatch` 使用。 */
const item = (v: { key: string; name: string; engine: VoiceItem['engine']; voice?: string }, model = 'tts_melo'): VoiceItem => ({
  ...v,
  model,
  key: `${model}:${v.key}`,
});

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

describe('计划候选（票 08：不写死模型 id）', () => {
  it('槽 id 与 `models.preferences` 一致', () => {
    expect(slotId('zh')).toBe('tts_zh');
    expect(slotId('en')).toBe('tts_en');
  });

  it('候选只认后端 `voice_slots`：候选外引擎不进列表', () => {
    const rows = [
      row({ id: 'tts_melo', voice_slots: ['tts_zh', 'tts_en'] }),
      row({ id: 'tts_vctk', engine: 'vctk', languages: ['en'], voice_slots: ['tts_en'] }),
      row({ id: 'tts_fixed', engine: 'kokoro', voice_slots: [] }),
    ];
    expect(candidateRows(rows, 'zh').map((r) => r.id)).toEqual(['tts_melo']);
    expect(candidateRows(rows, 'en').map((r) => r.id)).toEqual(['tts_melo', 'tts_vctk']);
  });

  it('在用行来自后端 `in_use_slots`，没有就是 null（系统声音）', () => {
    const rows = [
      row({ id: 'tts_melo', in_use_slots: [] }),
      row({ id: 'tts_vctk', engine: 'vctk', languages: ['en'], voice_slots: ['tts_en'], in_use_slots: ['tts_en'] }),
    ];
    expect(inUseRow(rows, 'zh')).toBeNull();
    expect(inUseRow(rows, 'en')?.id).toBe('tts_vctk');
  });

  it('可运行但不在候选内的模型 → 启用本地声音；下载中/缺失也算', () => {
    const rows = [
      row({ id: 'tts_melo', voice_slots: ['tts_zh'] }),
      row({ id: 'tts_fixed', engine: 'kokoro', status: 'missing', voice_slots: [] }),
      row({ id: 'tts_vctk', engine: 'vctk', languages: ['en'], voice_slots: [] }),
    ];
    expect(enableableRows(rows, 'zh').map((r) => r.id)).toEqual(['tts_fixed']);
    expect(enableableRows(rows, 'en').map((r) => r.id)).toEqual(['tts_melo', 'tts_fixed', 'tts_vctk']);
  });

  it('本机不可运行（runnable=false）不进候选也不可启用，只留原因', () => {
    const rows = [row({ id: 'tts_fixed', engine: 'kokoro', runnable: false, voice_slots: [], languages: ['zh'] })];
    expect(candidateRows(rows, 'zh')).toEqual([]);
    expect(enableableRows(rows, 'zh')).toEqual([]);
    expect(blockedRows(rows, 'zh').map((r) => r.id)).toEqual(['tts_fixed']);
    expect(blockedRows(rows, 'en')).toEqual([]);
  });

  it('候选项由模型行 × 引擎目录生成，key 带模型 id 防串', () => {
    const items = voiceItemsFor(row({ id: 'tts_fixed', engine: 'kokoro' }), 'zh', false);
    expect(items.map((i) => i.name)).toEqual(['中文男声 · 沉稳', '温柔女声', '磁性女声']);
    expect(items[0]).toMatchObject({ key: 'tts_fixed:kokoro-82', model: 'tts_fixed', engine: 'kokoro', voice: '82' });
    expect(voiceItemsFor(row(), 'zh', false).map((i) => i.key)).toEqual(['tts_melo:melo']);
    expect(voiceItemsFor(row({ id: 'tts_melo', engine: 'melo' }), 'zh', true).map((i) => i.key)).toEqual(['tts_melo:melo']);
  });

  it('展开后 Kokoro 候选给全量，VCTK 候选给全部已验证男声', () => {
    expect(voiceItemsFor(row({ id: 'tts_fixed', engine: 'kokoro' }), 'zh', true)).toHaveLength(100);
    expect(voiceItemsFor(row({ id: 'tts_vctk', engine: 'vctk' }), 'en', true)).toHaveLength(12);
  });

  it('只有 status=ready 才算就绪', () => {
    expect(rowReady(row({ status: 'ready' }))).toBe(true);
    expect(rowReady(row({ status: 'corrupt' }))).toBe(false);
    expect(rowReady(row({ status: 'missing' }))).toBe(false);
    expect(rowReady(null)).toBe(false);
    expect(rowReady(undefined)).toBe(false);
  });
});

describe('两槽 · 音色解析与写入（互不覆盖）', () => {
  it('Kokoro 音色 id 走槽键 → fixed_voice → 语言默认（zh 82 / en 0）', () => {
    expect(kokoroVoiceId(cfg({ zh_kokoro_voice: '46' }), 'zh')).toBe('46');
    expect(kokoroVoiceId(cfg({ fixed_voice: '25' }), 'zh')).toBe('25');
    expect(kokoroVoiceId(cfg({}), 'zh')).toBe('82');
    expect(kokoroVoiceId(cfg({}), 'en')).toBe('0');
  });

  it('当前音色只按引擎取；melo / system 无音色 id', () => {
    expect(currentVoiceId(cfg({ zh_kokoro_voice: '46' }), 'zh', 'kokoro')).toBe('46');
    expect(currentVoiceId(cfg({ vctk_sid: 330 }), 'en', 'vctk')).toBe('330');
    expect(currentVoiceId(cfg({}), 'zh', 'melo')).toBeNull();
    expect(currentVoiceId(cfg({}), 'zh', 'system')).toBeNull();
  });

  it('中文槽只写 zh_*；英文 Kokoro 只写 en_engine + en_kokoro_voice', () => {
    expect(voicePatch('zh', item(ZH_VOICES[3]!, 'tts_fixed'))).toEqual({
      voice: { zh_engine: 'kokoro', zh_kokoro_voice: '46' },
    });
    expect(voicePatch('zh', item(ZH_VOICES[0]!))).toEqual({ voice: { zh_engine: 'melo' } });
    expect(voicePatch('en', item(EN_VOICES[0]!, 'tts_vctk'))).toEqual({ voice: { en_engine: 'vctk', vctk_sid: 259 } });
    expect(voicePatch('en', item(EN_VOICES[4]!, 'tts_fixed'))).toEqual({
      voice: { en_engine: 'kokoro', en_kokoro_voice: '0' },
    });
  });

  it('写入任一槽不动另一槽（patch 里没有对方的键）', () => {
    const zhPatch = voicePatch('zh', item(ZH_VOICES[1]!, 'tts_fixed'));
    expect(zhPatch.voice).not.toHaveProperty('en_engine');
    expect(zhPatch.voice).not.toHaveProperty('vctk_sid');
    const enPatch = voicePatch('en', item(EN_VOICES[1]!, 'tts_vctk'));
    expect(enPatch.voice).not.toHaveProperty('zh_engine');
    expect(enPatch.voice).not.toHaveProperty('zh_kokoro_voice');
  });

  it('偏好参数同一条 `models_set_preference`，槽与模型都来自选中行', () => {
    expect(preferenceArgs('zh', row({ id: 'tts_melo' }))).toEqual({ slot: 'tts_zh', model: 'tts_melo' });
    expect(preferenceArgs('en', row({ id: 'tts_vctk' }))).toEqual({ slot: 'tts_en', model: 'tts_vctk' });
  });

  it('试听参数只带该项来源与音色', () => {
    expect(previewArgs('zh', item(ZH_VOICES[1]!, 'tts_fixed'))).toEqual({ lang: 'zh', engine: 'kokoro', voice: '82' });
    expect(previewArgs('en', item(EN_VOICES[0]!, 'tts_vctk'))).toEqual({ lang: 'en', engine: 'vctk', voice: '259' });
    expect(previewArgs('zh', item(ZH_VOICES[0]!))).toEqual({ lang: 'zh', engine: 'melo', voice: null });
  });
});

describe('下载态映射', () => {
  it('ready → 已下载；无行 → 去下载', () => {
    expect(kokoroState(row({ status: 'ready' }))).toEqual({ kind: 'downloaded' });
    expect(kokoroState(null)).toEqual({ kind: 'download' });
  });

  it('running 按字节算百分比（封顶 99）；verifying 99；queued 0', () => {
    expect(kokoroState(row({ status: 'missing', job: { state: 'running', done_bytes: 50, total_bytes: 200 } }))).toEqual({
      kind: 'downloading',
      percent: 25,
    });
    expect(kokoroState(row({ status: 'missing', job: { state: 'running', done_bytes: 999, total_bytes: 100 } }))).toEqual({
      kind: 'downloading',
      percent: 99,
    });
    expect(kokoroState(row({ status: 'missing', job: { state: 'verifying', done_bytes: 0, total_bytes: 0 } }))).toEqual({
      kind: 'downloading',
      percent: 99,
    });
    expect(kokoroState(row({ status: 'missing', job: { state: 'queued', done_bytes: 0, total_bytes: 0 } }))).toEqual({
      kind: 'downloading',
      percent: 0,
    });
  });

  it('failed → 下载失败 · 重试；cancelled → 去下载', () => {
    expect(kokoroState(row({ status: 'missing', job: { state: 'failed', done_bytes: 1, total_bytes: 2 } }))).toEqual({
      kind: 'failed',
    });
    expect(kokoroState(row({ status: 'missing', job: { state: 'cancelled', done_bytes: 1, total_bytes: 2 } }))).toEqual({
      kind: 'download',
    });
  });
});
