// 设备组「中文声音 / 英文声音」两槽的列表数据与纯逻辑（N-1155，契约见
// docs/design/DESIGN.md §2.5「中文声音列表 / 英文声音列表 / Kokoro 是可选下载 / 来源失效的显示」，
// docs/design/DESIGN.md §4.1「声音列表」）。**两槽互不覆盖**：只列能说该语言的声音。
//
// 名单与名称逐字来自契约：中文默认 `女声 · 快`（melo）、`中文男声 · 沉稳`（Kokoro 82）、
// `温柔女声`（Kokoro 25）、`磁性女声`（Kokoro 46）；英文默认 `男声 · 中低音`（VCTK p259）、
// `男声 · 低沉`（p330）、`男声 · 中音`（p254）、`女声 · 快`（melo）、`英文女声`（Kokoro 0）。
// Kokoro 音色的名字/说明唯一真源仍是 spec/audio-pipeline/kokoro-voices.json（本文件不另造）。
import voicesSpec from '../../../../../spec/audio-pipeline/kokoro-voices.json';

/** 试听可指定的出声来源（`voice_preview.engine`）。 */
export type VoiceEngine = 'melo' | 'vctk' | 'kokoro' | 'system';

/** 列表项：一个能说某门语言的声音。 */
export interface VoiceItem {
  /** 稳定 key：`melo` / `vctk-259` / `kokoro-82`；选中态与列表 key 都用它。 */
  key: string;
  /** 直接展示的名字（逐字来自契约）。 */
  name: string;
  engine: VoiceEngine;
  /** VCTK 的 `pNNN` 数字串或 Kokoro 音色 id；melo 无。 */
  voice?: string;
  /** 指向可选下载的 Kokoro 模型。 */
  kokoro?: boolean;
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

// ───────────── 列表数据 ─────────────

/** 中文声音列表（默认收起）：推荐 + 精选，全部能说中文。 */
export const ZH_VOICES: readonly VoiceItem[] = [
  { key: 'melo', name: '女声 · 快', engine: 'melo' },
  kokoroItem(82, '中文男声 · 沉稳'),
  kokoroItem(25, '温柔女声'),
  kokoroItem(46, '磁性女声'),
];

/** 英文声音列表（默认收起）：推荐 + 精选，全部能说英文。 */
export const EN_VOICES: readonly VoiceItem[] = [
  vctkItem(259, '男声 · 中低音'),
  vctkItem(330, '男声 · 低沉'),
  vctkItem(254, '男声 · 中音'),
  { key: 'melo', name: '女声 · 快', engine: 'melo' },
  kokoroItem(0, '英文女声'),
];

function kokoroItem(id: number, name?: string): VoiceItem {
  const idStr = String(id);
  return {
    key: `kokoro-${idStr}`,
    name: name ?? featuredById.get(idStr)?.name ?? kokoroMechanicalName(id),
    engine: 'kokoro',
    voice: idStr,
    kokoro: true,
  };
}

function vctkItem(sid: number, name?: string): VoiceItem {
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
export function allZhVoices(): VoiceItem[] {
  const out: VoiceItem[] = [];
  for (let id = 3; id < KOKORO_VOICE_COUNT; id += 1) out.push(kokoroItem(id));
  return out;
}

/** 展开全部英文音色：Kokoro 3 个精选（0–2）+ VCTK 其余已验证男声。 */
export function allEnVoices(): VoiceItem[] {
  const kokoro = [kokoroItem(0), kokoroItem(1), kokoroItem(2)];
  const vctk = VCTK_VERIFIED_MALES.map((sid) =>
    vctkItem(sid, sid === 259 ? '男声 · 中低音' : sid === 330 ? '男声 · 低沉' : sid === 254 ? '男声 · 中音' : undefined),
  );
  return [...kokoro, ...vctk];
}

/** 某语言的默认列表。 */
export function voiceList(lang: 'zh' | 'en'): readonly VoiceItem[] {
  return lang === 'zh' ? ZH_VOICES : EN_VOICES;
}

/** 某语言的「展开全部」列表。 */
export function expandedVoiceList(lang: 'zh' | 'en'): VoiceItem[] {
  return lang === 'zh' ? allZhVoices() : allEnVoices();
}

/** 全量（默认 + 展开）用于查名字，去重保序。 */
export function fullVoiceList(lang: 'zh' | 'en'): VoiceItem[] {
  const seen = new Set<string>();
  const out: VoiceItem[] = [];
  for (const v of [...voiceList(lang), ...expandedVoiceList(lang)]) {
    if (seen.has(v.key)) continue;
    seen.add(v.key);
    out.push(v);
  }
  return out;
}

// ───────────── 配置解析（与 Rust engine::hub::VoiceConfig 同口径） ─────────────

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

const AUTO = 'auto';

function normSource(v: string | undefined): VoiceEngine | 'auto' {
  return v === 'melo' || v === 'vctk' || v === 'kokoro' || v === 'system' ? v : 'auto';
}

function mainLang(tag: string): string {
  return tag.split(/[-_]/)[0]?.toLowerCase() ?? '';
}

/** 某槽当前解析出的实际来源（vctk 不读中文 → system；ja/ko/yue 不在此 UI 范围）。 */
export function resolveSlotEngine(cfg: ConfigLike, lang: 'zh' | 'en'): VoiceEngine {
  const slot = normSource(str(cfg, lang === 'zh' ? 'zh_engine' : 'en_engine'));
  const global = normSource(str(cfg, 'engine'));
  let chosen: VoiceEngine;
  if (slot !== AUTO) chosen = slot;
  else if (global !== AUTO) chosen = global;
  else chosen = lang === 'zh' ? 'melo' : 'vctk';
  if (chosen === 'vctk' && lang === 'zh') return 'system';
  return chosen;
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

function vctkSid(cfg: ConfigLike): number {
  const n = num(cfg, 'vctk_sid');
  return n !== undefined && Number.isInteger(n) && n >= 0 && n <= 999 ? n : 259;
}

/** 当前选中项的 key；解析为 system 时返回 `system`（列表里没有 system 项）。 */
export function selectedVoiceKey(cfg: ConfigLike, lang: 'zh' | 'en'): string {
  switch (resolveSlotEngine(cfg, lang)) {
    case 'melo':
      return 'melo';
    case 'vctk':
      return `vctk-${vctkSid(cfg)}`;
    case 'kokoro':
      return `kokoro-${kokoroVoiceId(cfg, lang)}`;
    case 'system':
      return 'system';
  }
}

/** 某 key 对应的声音名（查全量目录；找不到给机械名，system 由调用方换文案）。 */
export function voiceNameForKey(lang: 'zh' | 'en', key: string): string | null {
  const found = fullVoiceList(lang).find((v) => v.key === key);
  if (found) return found.name;
  const vctk = /^vctk-(\d+)$/.exec(key);
  if (vctk) return `男声 · p${vctk[1] ?? ''}`;
  const kokoro = /^kokoro-(\d+)$/.exec(key);
  if (kokoro) {
    const id = kokoro[1] ?? '0';
    return featuredById.get(id)?.name ?? kokoroMechanicalName(Number(id));
  }
  return null;
}

/**
 * 行上显示的「实际在用的声音名」：选中来源缺模型（Kokoro 未下载 / 必需模型缺失或损坏）时
 * 如实显示系统声音（不改写用户选择）；返回 `null` 表示行上是 `system` 文案（调用方取 `voice.slot.system`）。
 */
/** 本地来源就绪态：`null` = 模型状态还没读到 / 读失败，不能按「可用」显示（票 08）。 */
export type VoiceReadiness = { melo: boolean | null; vctk: boolean | null; kokoro: boolean };

/** 兼容旧调用：布尔 = 所有本地来源同一状态。 */
export function actualVoiceName(
  cfg: ConfigLike,
  lang: 'zh' | 'en',
  ready: VoiceReadiness | boolean,
): string | null {
  const engine = resolveSlotEngine(cfg, lang);
  if (engine === 'system') return null;
  // 只有真实 ready 才算可用；`null`（状态未知/读失败）不冒充就绪。
  const isReady = typeof ready === 'boolean' ? ready : ready[engine] === true;
  if (!isReady) return null;
  return voiceNameForKey(lang, selectedVoiceKey(cfg, lang));
}

/** 选中项写入配置的 patch（中文槽写 zh_*，英文槽写 en_*；两槽互不覆盖）。 */
export function slotConfigPatch(lang: 'zh' | 'en', item: VoiceItem): Record<string, unknown> {
  if (lang === 'zh') {
    if (item.engine === 'kokoro') {
      return { voice: { zh_engine: 'kokoro', zh_kokoro_voice: item.voice ?? '82' } };
    }
    return { voice: { zh_engine: item.engine === 'vctk' ? 'melo' : item.engine } };
  }
  if (item.engine === 'vctk') {
    return { voice: { en_engine: 'vctk', vctk_sid: Number(item.voice ?? '259') } };
  }
  if (item.engine === 'kokoro') {
    return { voice: { en_engine: 'kokoro', en_kokoro_voice: item.voice ?? '0' } };
  }
  return { voice: { en_engine: item.engine } };
}

/** 试听参数（`voice_preview`）：只带该项的来源与音色。 */
export function previewArgs(lang: 'zh' | 'en', item: VoiceItem): {
  lang: 'zh' | 'en';
  engine: VoiceEngine;
  voice: string | null;
} {
  return { lang, engine: item.engine, voice: item.voice ?? null };
}

// ───────────── 模型就绪态 ─────────────

export interface ModelRowLike {
  status: string;
  job: { state: string; done_bytes: number | null; total_bytes: number | null } | null;
}

/** 本地声音模型在清单里的 id（下载态与就绪态都按它查）。 */
export const MODEL_IDS = {
  kokoro: 'tts_fixed',
  melo: 'tts_melo',
  vctk: 'tts_vctk',
} as const;

/** 某来源对应的模型 id（system 无模型）。 */
export function modelIdFor(engine: VoiceEngine): string | null {
  switch (engine) {
    case 'kokoro':
      return MODEL_IDS.kokoro;
    case 'melo':
      return MODEL_IDS.melo;
    case 'vctk':
      return MODEL_IDS.vctk;
    case 'system':
      return null;
  }
}

/** 模型行是否已就绪（与后端 `ModelStatusDto` 的 `ready` 同口径）。 */
export function rowReady(row: ModelRowLike | null | undefined): boolean {
  return row?.status === 'ready';
}

/** 从 `models_status` 行（按模型 id 索引）得出三个本地来源的就绪态。 */
export function voiceReadiness(rows: Partial<Record<string, ModelRowLike>> | null | undefined): VoiceReadiness {
  return {
    kokoro: rowReady(rows?.[MODEL_IDS.kokoro]),
    melo: rowReady(rows?.[MODEL_IDS.melo]),
    vctk: rowReady(rows?.[MODEL_IDS.vctk]),
  };
}

export type KokoroState =
  | { kind: 'downloaded' }
  | { kind: 'download' }
  | { kind: 'downloading'; percent: number }
  | { kind: 'failed' };

/** `models_status` 的 `tts_fixed` 行 → Kokoro 行尾状态。 */
export function kokoroState(row: ModelRowLike | null | undefined): KokoroState {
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

/** 列表项是否指向 Kokoro（行尾要显示下载态）。 */
export function needsKokoro(item: VoiceItem): boolean {
  return item.kokoro === true;
}

export { mainLang };
