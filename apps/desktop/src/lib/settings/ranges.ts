// 设置页数值输入的合法区间（N-1283，承接票 81）：数据来自 `./ranges.generated.json`，
// 由 `scripts/gen-settings-ranges.py` 从 `spec/config.schema.json` 生成、`check-contracts.sh` 校验一致。
// 组件不手抄数字；`ranges.test.ts` 另读 schema 断言来源。
// 例外：`subtitle.bar.font` 在 schema 里没有 minimum/maximum（只有默认 18），生成表没有它，调用点保持原值。
import ranges from './ranges.generated.json';

export interface NumRange {
  minimum: number;
  maximum: number;
}

/** 高级页·专家项的数值区间。 */
export const ADV_RANGES = {
  idleUnloadMin: ranges.perf.idle_unload_min,
  jitterBufferMs: ranges.audio.jitter_buffer_ms,
  audioCacheMb: ranges.privacy.audio_cache_mb,
  audioRetentionHours: ranges.privacy.audio_retention_hours,
  logMaxMb: ranges.privacy.log_max_mb,
  logKeepDays: ranges.privacy.log_keep_days,
} as const satisfies Record<string, NumRange>;

/** 声音页的数值区间（发音量、追句上限）。 */
export const VOICE_RANGES = {
  targetDbfs: ranges.audio.target_dbfs,
  catchupMaxRate: ranges.voice.catchup.max_rate,
} as const satisfies Record<string, NumRange>;

/** 字幕页的数值区间（自定义字号、原文小字、每行字数）。 */
export const SUBTITLE_RANGES = {
  fontSize: ranges.subtitle.font_size,
  fontSizeRaw: ranges.subtitle.font_size_raw,
  maxCpl: ranges.subtitle.max_cpl,
} as const satisfies Record<string, NumRange>;

/** 翻译页的数值区间。 */
export const TRANSLATE_RANGES = {
  ctxTurns: ranges.llm.tasks.translate.ctx_turns,
  ctxMaxChars: ranges.llm.tasks.translate.ctx_max_chars,
} as const satisfies Record<string, NumRange>;
