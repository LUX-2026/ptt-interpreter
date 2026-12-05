// 设备组「中文声音 / 英文声音」两槽的列表数据与纯逻辑（N-1155 / 票 08）。
//
// 候选只来自后端 `models_status` 的 `voice_slots`（`purpose=tts` + 语言匹配 + 本机可运行 +
// 在计划内或已可用/随包）；前端不再写死模型 id，也不自己判断候选。名单与名称逐字来自契约：
// 中文默认 `女声 · 快`（melo）、`中文男声 · 沉稳`（Kokoro 82）、`温柔女声`（25）、`磁性女声`（46）；
// 英文默认 `男声 · 中低音`（VCTK p259）、`男声 · 低沉`（p330）、`男声 · 中音`（p254）、
// `女声 · 快`（melo）、`英文女声`（Kokoro 0）。Kokoro 音色名唯一真源仍是
// spec/audio-pipeline/kokoro-voices.json。
import voicesSpec from '../../../../../spec/audio-pipeline/kokoro-voices.json';

/** 试听可指定的出声来源（`voice_preview.engine`）。 */
export type VoiceEngine = 'melo' | 'vctk' | 'kokoro' | 'system';

/** 声音槽 id（与后端 `models.preferences` 的键一致）。 */
export type VoiceSlotId = 'tts_zh' | 'tts_en';

/** 列表项：一个能说某门语言的声音。 */
export interface VoiceItem {
  /** 稳定 key：`<模型 id>:<音色 key>`；选中态与列表 key 都用它。 */
  key: string;
  /** 直接展示的名字（逐字来自契约）。 */
  name: string;
  engine: VoiceEngine;
  /** VCTK 的 `pNNN` 数字串或 Kokoro 音色 id；melo 无。 */
  voice?: string;
  /** 该声音来自哪个模型（清单 id，来自后端行）。 */
  model: string;
}

interface FeaturedVoiceSpec {
  id: number;
  name: string;
  note: string;
}

const spec = voicesSpec as {
  featured: FeaturedVoiceSpec[];
  defaults?: { zh?: number; en?: number };
  voice_count?: number;
};
const featuredById = new Map(spec.featured.map((v) => [String(v.id), v]));

/** Kokoro 音色总数（0–102）。 */
export const KOKORO_VOICE_COUNT = spec.voice_count ?? 103;

// ───────────── 引擎音色目录（与模型 id 无关） ─────────────

type CatalogVoice = Omit<VoiceItem, 'model'>;

/** 中文声音目录（默认收起）：推荐 + 精选，全部能说中文。 */
export const ZH_VOICES: readonly CatalogVoice[] = [
  { key: 'melo', name: '女声 · 快', engine: 'melo' },
  kokoroItem(82, '中文男声 · 沉稳'),
  kokoroItem(25, '温柔女声'),
  kokoroItem(46, '磁性女声'),
];

/** 英文声音目录（默认收起）：推荐 + 精选，全部能说英文。 */
export const EN_VOICES: readonly CatalogVoice[] = [
  vctkItem(259, '男声 · 中低音'),
  vctkItem(330, '男声 · 低沉'),
  vctkItem(254, '男声 · 中音'),
  { key: 'melo', name: '女声 · 快', engine: 'melo' },
  kokoroItem(0, '英文女声'),
];

function kokoroItem(id: number, name?: string): CatalogVoice {
  const idStr = String(id);
  return {
    key: `kokoro-${idStr}`,
    name: name ?? featuredById.get(idStr)?.name ?? kokoroMechanicalName(id),
    engine: 'kokoro',
    voice: idStr,
  };
}

function vctkItem(sid: number, name?: string): CatalogVoice {
  return {
    key: `vctk-${sid}`,
    name: name ?? `男声 · p${sid}`,
    engine: 'vctk',
    voice: String(sid),
  };
}

/** 机械名（非精选 Kokoro 音色）：与既有目录口径一致（英文 0–2、中文女声 3–57、中文男声 58–102）。 */
export function kokoroMechanicalName(id: number): string {
  if (id <= 2) return `英文女声 ${id + 1}`;
  if (id <= 57) return `中文女声 ${id - 3 + 1}`;
  return `中文男声 ${id - 58 + 1}`;
}

/** VCTK 13 个男声里剔掉可懂度差的 p257 后的已验证男声（N-1126 / SELECTABLE-VOICES.md §3）。 */
const VCTK_VERIFIED_MALES: readonly number[] = [
  259, 254, 330, 227, 232, 252, 267, 270, 286, 287, 313, 326,
];

/** 展开全部中文音色：Kokoro 3–102（100 个中文音色），精选用契约名，其余机械名。 */
export function allZhVoices(): CatalogVoice[] {
  const out: CatalogVoice[] = [];
  for (let id = 3; id < KOKORO_VOICE_COUNT; id += 1) out.push(kokoroItem(id));
  return out;
}

/** 展开全部英文音色：Kokoro 3 个精选（0–2）+ VCTK 其余已验证男声。 */
export function allEnVoices(): CatalogVoice[] {
  const kokoro = [kokoroItem(0), kokoroItem(1), kokoroItem(2)];
  const vctk = VCTK_VERIFIED_MALES.map((sid) =>
    vctkItem(sid, sid === 259 ? '男声 · 中低音' : sid === 330 ? '男声 · 低沉' : sid === 254 ? '男声 · 中音' : undefined),
  );
  return [...kokoro, ...vctk];
}

/** 某语言的默认目录。 */
export function voiceList(lang: 'zh' | 'en'): readonly CatalogVoice[] {
  return lang === 'zh' ? ZH_VOICES : EN_VOICES;
}

/** 某语言的「展开全部」目录。 */
export function expandedVoiceList(lang: 'zh' | 'en'): readonly CatalogVoice[] {
  return lang === 'zh' ? allZhVoices() : allEnVoices();
}

/** 全量（默认 + 展开）用于查名字，去重保序。 */
export function fullVoiceList(lang: 'zh' | 'en'): CatalogVoice[] {
  const seen = new Set<string>();
  const out: CatalogVoice[] = [];
  for (const v of [...voiceList(lang), ...expandedVoiceList(lang)]) {
    if (seen.has(v.key)) continue;
    seen.add(v.key);
    out.push(v);
  }
  return out;
}

// ───────────── 计划驱动的候选（票 08） ─────────────

/** 后端 `models_status` 行里本模块用到的字段（其余字段原样保留）。 */
export interface VoiceModelRow {
  id: string;
  name?: string;
  status: string;
  size_bytes?: number | null;
  engine?: string | null;
  languages?: readonly string[];
  voice_slots?: readonly string[];
  in_use_slots?: readonly string[];
  runnable?: boolean;
  job?: { state: string; done_bytes: number | null; total_bytes: number | null } | null;
}

export const slotId = (lang: 'zh' | 'en'): VoiceSlotId => (lang === 'zh' ? 'tts_zh' : 'tts_en');

/** 该语言槽的候选模型（只认后端 `voice_slots`）。 */
export function candidateRows(rows: readonly VoiceModelRow[], lang: 'zh' | 'en'): VoiceModelRow[] {
  const slot = slotId(lang);
  return rows.filter((r) => r.voice_slots?.includes(slot));
}

/** 当前实际在用的模型行（后端 `in_use_slots`）。 */
export function inUseRow(rows: readonly VoiceModelRow[], lang: 'zh' | 'en'): VoiceModelRow | null {
  const slot = slotId(lang);
  return rows.find((r) => r.in_use_slots?.includes(slot)) ?? null;
}

/** 能说该语言、本机可运行、但还不是候选的模型：显示「启用本地声音」。 */
export function enableableRows(rows: readonly VoiceModelRow[], lang: 'zh' | 'en'): VoiceModelRow[] {
  const slot = slotId(lang);
  return rows.filter(
    (r) =>
      !!r.engine &&
      r.languages?.includes(lang) === true &&
      r.runnable !== false &&
      !r.voice_slots?.includes(slot),
  );
}

/** 能说该语言但本机不能运行的模型：只给原因，不提供下载。 */
export function blockedRows(rows: readonly VoiceModelRow[], lang: 'zh' | 'en'): VoiceModelRow[] {
  return rows.filter(
    (r) => !!r.engine && r.languages?.includes(lang) === true && r.runnable === false,
  );
}

/** 某模型在某语言下可选的音色项（引擎目录 × 模型 id）。 */
export function voiceItemsFor(
  row: VoiceModelRow,
  lang: 'zh' | 'en',
  expanded: boolean,
): VoiceItem[] {
  // 「展开全部」是默认目录的超集：melo 只在默认目录里，展开后仍要能选到。
  const catalog = expanded ? fullVoiceList(lang) : voiceList(lang);
  return catalog
    .filter((v) => v.engine === row.engine)
    .map((v) => ({ ...v, key: `${row.id}:${v.key}`, model: row.id }));
}

/** 某模型的下载态（沿用 `models_status` 的 job）。 */
export function rowReady(row: VoiceModelRow | null | undefined): boolean {
  return row?.status === 'ready';
}

export type KokoroState =
  | { kind: 'downloaded' }
  | { kind: 'download' }
  | { kind: 'downloading'; percent: number }
  | { kind: 'failed' };

/** `models_status` 行 → 下载/就绪行尾状态（对任意 TTS 模型通用；名字保留 Kokoro 兼容）。 */
export function kokoroState(row: VoiceModelRow | null | undefined): KokoroState {
  if (!row) return { kind: 'download' };
  if (row.status === 'ready') return { kind: 'downloaded' };
  const job = row.job;
  if (!job) return { kind: 'download' };
  if (job.state === 'failed') return { kind: 'failed' };
  if (job.state === 'cancelled') return { kind: 'download' };
  if (job.state === 'queued') return { kind: 'downloading', percent: 0 };
  const total = job.total_bytes ?? 0;
  const done = job.done_bytes ?? 0;
  const percent =
    job.state === 'verifying'
      ? 99
      : total > 0
        ? Math.min(99, Math.max(0, Math.round((done / total) * 100)))
        : 0;
  return { kind: 'downloading', percent };
}

// ───────────── 配置解析（音色 id 与写入 patch） ─────────────

type ConfigLike = Record<string, unknown> | null | undefined;

function str(cfg: ConfigLike, key: string): string | undefined {
  const voice = cfg && typeof cfg === 'object' ? (cfg['voice'] as Record<string, unknown> | undefined) : undefined;
  const v = voice?.[key];
  return typeof v === 'string' ? v : undefined;
}

function num(cfg: ConfigLike, key: string): number | undefined {
  const voice = cfg && typeof cfg === 'object' ? (cfg['voice'] as Record<string, unknown> | undefined) : undefined;
  const v = voice?.[key];
  return typeof v === 'number' && Number.isFinite(v) ? v : undefined;
}

function validKokoroId(v: string | undefined): string | null {
  const raw = (v ?? '').trim();
  if (!/^\d+$/.test(raw)) return null;
  const n = Number(raw);
  return n >= 0 && n < KOKORO_VOICE_COUNT ? String(n) : null;
}

/** 某槽实际使用的 Kokoro 音色 id：槽键 → `voice.fixed_voice` → zh 82 / en 0。 */
export function kokoroVoiceId(cfg: ConfigLike, lang: 'zh' | 'en'): string {
  const slot = validKokoroId(str(cfg, lang === 'zh' ? 'zh_kokoro_voice' : 'en_kokoro_voice'));
  if (slot !== null) return slot;
  const legacy = validKokoroId(str(cfg, 'fixed_voice'));
  if (legacy !== null) return legacy;
  return lang === 'zh' ? '82' : '0';
}

export function vctkSid(cfg: ConfigLike): number {
  const n = num(cfg, 'vctk_sid');
  return n !== undefined && Number.isInteger(n) && n >= 0 && n <= 999 ? n : 259;
}

/** 某引擎当前配置的音色 id；melo/system 无。 */
export function currentVoiceId(cfg: ConfigLike, lang: 'zh' | 'en', engine: string): string | null {
  if (engine === 'kokoro') return kokoroVoiceId(cfg, lang);
  if (engine === 'vctk') return String(vctkSid(cfg));
  return null;
}

/** 选中项写入配置的 patch（中文槽写 zh_*，英文槽写 en_*；两槽互不覆盖）。 */
export function voicePatch(lang: 'zh' | 'en', item: VoiceItem): Record<string, unknown> {
  const engineKey = lang === 'zh' ? 'zh_engine' : 'en_engine';
  if (item.engine === 'kokoro') {
    const voiceKey = lang === 'zh' ? 'zh_kokoro_voice' : 'en_kokoro_voice';
    return { voice: { [engineKey]: 'kokoro', [voiceKey]: item.voice ?? (lang === 'zh' ? '82' : '0') } };
  }
  if (item.engine === 'vctk') {
    return { voice: { [engineKey]: 'vctk', vctk_sid: Number(item.voice ?? '259') } };
  }
  return { voice: { [engineKey]: item.engine } };
}

/** `models_set_preference` 的参数。 */
export function preferenceArgs(lang: 'zh' | 'en', row: VoiceModelRow): { slot: VoiceSlotId; model: string } {
  return { slot: slotId(lang), model: row.id };
}

/** 试听参数（`voice_preview`）：只带该项的来源与音色。 */
export function previewArgs(lang: 'zh' | 'en', item: VoiceItem): {
  lang: 'zh' | 'en';
  engine: VoiceEngine;
  voice: string | null;
} {
  return { lang, engine: item.engine, voice: item.voice ?? null };
}

/** 列表项是否指向 Kokoro（行尾要显示下载态）。 */
export function needsKokoro(item: { engine: VoiceItem['engine'] }): boolean {
  return item.engine === 'kokoro';
}
