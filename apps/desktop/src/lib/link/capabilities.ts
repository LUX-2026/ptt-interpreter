// 云端服务能力矩阵（票 08）：一张表驱动设置页全部「服务商 · 模式」能力显示。
// 新增 provider / 模式只改 CAPABILITY_MATRIX 一处（Record 强制每格齐全）+ 一条测试。
// 事实来源：git 历史 §4.4 / §7 / §9；
// evidence 区分「实测 / 待实测 / 文档声称未实测」，不把文档声称冒充实测。

export type Provider = 'gemini' | 'doubao';
export type CloudDirection = 'listen' | 'speak';
export type CapabilityId =
  | 'voice'
  | 'dual_subtitles'
  | 'glossary'
  | 'background'
  | 'speaker'
  | 'reconnect'
  | 'voice_quality';
/** 结果类型：支持 / 不支持 / 自建 / 会漂移 / 仅文本 / 零样本复刻。具体文案在 UI 层按 key 取。 */
export type CapabilityState = 'yes' | 'no' | 'custom' | 'drift' | 'text_only' | 'clone';
export type Evidence = 'measured' | 'pending' | 'documented';

export interface CapabilityCell {
  state: CapabilityState;
  /** 补充事实（可选，i18n key）。 */
  noteKey?: string;
}

export interface ProviderModeRow {
  provider: Provider;
  mode: string;
  /** 行名的 i18n key（「Gemini · 翻译」等）。 */
  labelKey: string;
  evidence: Evidence;
  caps: Record<CapabilityId, CapabilityCell>;
}

/** 列顺序固定；UILabel 由 UI 按 id 取。 */
export const CAPABILITY_COLUMNS: readonly CapabilityId[] = [
  'voice',
  'dual_subtitles',
  'glossary',
  'background',
  'speaker',
  'reconnect',
  'voice_quality',
];

const yes: CapabilityCell = { state: 'yes' };
const no: CapabilityCell = { state: 'no' };

/**
 * 单一真源。每行必须填满 CAPABILITY_COLUMNS（Record 类型保证），
 * 因此「不支持的项」不会因漏写而留空——那是编译期错误。
 */
export const CAPABILITY_MATRIX: readonly ProviderModeRow[] = [
  {
    provider: 'gemini',
    mode: 'translate',
    labelKey: 'cap.row.gemini.translate',
    evidence: 'measured',
    caps: {
      voice: yes,
      dual_subtitles: yes,
      glossary: no,
      background: no,
      speaker: no,
      reconnect: { state: 'custom', noteKey: 'cap.note.reconnect.self' },
      voice_quality: { state: 'drift', noteKey: 'cap.note.voice.drift' },
    },
  },
  {
    provider: 'gemini',
    mode: 'live',
    labelKey: 'cap.row.gemini.live',
    evidence: 'pending',
    caps: {
      voice: yes,
      dual_subtitles: yes,
      glossary: { state: 'yes', noteKey: 'cap.note.glossary.live' },
      background: yes,
      speaker: no,
      reconnect: { state: 'custom', noteKey: 'cap.note.reconnect.self' },
      voice_quality: { state: 'drift', noteKey: 'cap.note.voice.drift' },
    },
  },
  {
    provider: 'doubao',
    mode: 's2s',
    labelKey: 'cap.row.doubao.s2s',
    evidence: 'documented',
    caps: {
      voice: yes,
      dual_subtitles: yes,
      glossary: { state: 'yes', noteKey: 'cap.note.glossary.doubao' },
      background: no,
      speaker: yes,
      reconnect: no,
      voice_quality: { state: 'clone', noteKey: 'cap.note.voice.clone' },
    },
  },
  {
    provider: 'doubao',
    mode: 's2t',
    labelKey: 'cap.row.doubao.s2t',
    evidence: 'documented',
    caps: {
      voice: { state: 'text_only' },
      dual_subtitles: yes,
      glossary: { state: 'yes', noteKey: 'cap.note.glossary.doubao' },
      background: no,
      speaker: yes,
      reconnect: no,
      voice_quality: no,
    },
  },
];

export function capabilityRows(): readonly ProviderModeRow[] {
  return CAPABILITY_MATRIX;
}

/**
 * 方向接线状态（票 22）：该方向的云端链路是否已在本版本接通，是方案标识「是否已在用云端」的判据真源。
 * 旁听方向已接通；发言方向由 15b 接通（独立反向会话 + 译音进虚拟麦）。
 */
export const CLOUD_DIRECTION_WIRED: Record<CloudDirection, boolean> = {
  listen: true,
  speak: true,
};

export function directionWired(direction: CloudDirection): boolean {
  return CLOUD_DIRECTION_WIRED[direction];
}

/** 当前 provider/mode 的行；找不到时回退到该 provider 第一行（不返回 undefined 让 UI 崩）。 */
export function capabilitiesFor(provider: Provider, mode: string): ProviderModeRow {
  return (
    CAPABILITY_MATRIX.find((r) => r.provider === provider && r.mode === mode) ??
    CAPABILITY_MATRIX.find((r) => r.provider === provider) ??
    CAPABILITY_MATRIX[0]!
  );
}

/** 能力单元格的文案 key；每一种 state 都有对应文案（防止界面出现空白格）。 */
export function capabilityStateKey(state: CapabilityState): string {
  const map: Record<CapabilityState, string> = {
    yes: 'cap.state.yes',
    no: 'cap.state.no',
    custom: 'cap.state.custom',
    drift: 'cap.state.drift',
    text_only: 'cap.state.text_only',
    clone: 'cap.state.clone',
  };
  return map[state];
}

export function evidenceKey(evidence: Evidence): string {
  const map: Record<Evidence, string> = {
    measured: 'cap.evidence.measured',
    pending: 'cap.evidence.pending',
    documented: 'cap.evidence.documented',
  };
  return map[evidence];
}
