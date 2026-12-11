// N-1283：设置页数值框的合法区间必须取自 spec/config.schema.json（生成 ranges.generated.json），
// 不是组件里手抄的数字。这里直接读 schema，逐项断言生成表与 schema 一致（同 cloud.ranges.test.ts）。
// 读仓库根文件的写法同 hotkeys.settings.test.ts（Vite 根之外；前端无 @types/node，动态 import）。
import { describe, expect, it } from 'vitest';
import { ADV_RANGES, SUBTITLE_RANGES, TRANSLATE_RANGES, VOICE_RANGES, type NumRange } from './ranges';
import { FONT_SIZE_MAX, FONT_SIZE_MIN, deriveContextChars } from './logic';

interface NodeFs {
  readFileSync(p: URL, enc: 'utf8'): string;
}
const nodeFs = (await import(/* @vite-ignore */ 'node:fs'.slice(0))) as unknown as NodeFs;

interface SchemaNode {
  properties?: Record<string, SchemaNode>;
  minimum?: number;
  maximum?: number;
}

const here = import.meta.url; // 不直接写 new URL(x, import.meta.url)：Vite 会把它当静态资源去解析
const schema = JSON.parse(nodeFs.readFileSync(new URL('../../../../../spec/config.schema.json', here), 'utf8')) as SchemaNode;

function schemaNode(path: string): SchemaNode {
  let cur: SchemaNode = schema;
  for (const key of path.split('.')) {
    const next = cur.properties?.[key];
    if (!next) throw new Error(`schema 缺少 ${path}`);
    cur = next;
  }
  return cur;
}

const CASES: ReadonlyArray<[string, NumRange]> = [
  ['perf.idle_unload_min', ADV_RANGES.idleUnloadMin],
  ['audio.jitter_buffer_ms', ADV_RANGES.jitterBufferMs],
  ['privacy.audio_cache_mb', ADV_RANGES.audioCacheMb],
  ['privacy.audio_retention_hours', ADV_RANGES.audioRetentionHours],
  ['privacy.log_max_mb', ADV_RANGES.logMaxMb],
  ['privacy.log_keep_days', ADV_RANGES.logKeepDays],
  ['audio.target_dbfs', VOICE_RANGES.targetDbfs],
  ['voice.catchup.max_rate', VOICE_RANGES.catchupMaxRate],
  ['subtitle.font_size', SUBTITLE_RANGES.fontSize],
  ['subtitle.font_size_raw', SUBTITLE_RANGES.fontSizeRaw],
  ['subtitle.max_cpl', SUBTITLE_RANGES.maxCpl],
  ['llm.tasks.translate.ctx_turns', TRANSLATE_RANGES.ctxTurns],
  ['llm.tasks.translate.ctx_max_chars', TRANSLATE_RANGES.ctxMaxChars],
];

describe('设置页数值区间（N-1283）', () => {
  it.each(CASES)('%s 的 min/max 与 schema 一致', (path, got) => {
    const node = schemaNode(path);
    expect(got).toEqual({ minimum: node.minimum, maximum: node.maximum });
  });

  it('字幕大小夹取常量与 schema 同源（clampFontSize 不另抄一份）', () => {
    expect({ minimum: FONT_SIZE_MIN, maximum: FONT_SIZE_MAX }).toEqual(SUBTITLE_RANGES.fontSize);
  });

  it('自动字符预算 = 轮数×150，钳到 schema 的 100–4000（与 Rust derive_context_chars 同规则）', () => {
    expect(deriveContextChars(0)).toBe(TRANSLATE_RANGES.ctxMaxChars.minimum);
    expect(deriveContextChars(1)).toBe(150);
    expect(deriveContextChars(5)).toBe(750);
    expect(deriveContextChars(8)).toBe(1200);
    expect(deriveContextChars(20)).toBe(3000);
    expect(deriveContextChars(99)).toBe(TRANSLATE_RANGES.ctxMaxChars.maximum);
  });
});
