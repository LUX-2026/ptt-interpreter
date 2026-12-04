// 主状态呈现（ux-principles §3）：形状 + 文字 + 颜色三重编码，同时只显示优先级最高的一个。
import type { PhaseDto } from './bindings';
import type { MessageKey } from './i18n';

export type Tone = 'neutral' | 'listen' | 'speak' | 'bad';

export interface PrimaryStatus {
  id: string;
  /** 形状字符（装饰，aria-hidden；含义由文字承担）。 */
  glyph: string;
  tone: Tone;
  labelKey: MessageKey;
}

/** speak 链路优先于 listen（我在说话时用户最需要知道）。 */
export function primaryStatus(listen: PhaseDto, speak: PhaseDto): PrimaryStatus {
  switch (speak) {
    case 'capturing':
    case 'locked':
      return { id: 'recording', glyph: '■●', tone: 'speak', labelKey: 'status.recording' };
    case 'recognizing':
      return { id: 'speak_recognizing', glyph: '■…', tone: 'speak', labelKey: 'status.recognizing' };
    case 'translating':
      return { id: 'speak_translating', glyph: '■…', tone: 'speak', labelKey: 'status.translating' };
    case 'await_confirm':
      return { id: 'await_confirm', glyph: '■?', tone: 'speak', labelKey: 'status.await_confirm' };
    case 'synthesizing':
      return { id: 'speak_synthesizing', glyph: '■…', tone: 'speak', labelKey: 'status.synthesizing' };
    case 'holding':
      return { id: 'holding', glyph: '■▮', tone: 'speak', labelKey: 'status.holding' };
    case 'outputting':
      return { id: 'speaking', glyph: '■)))', tone: 'speak', labelKey: 'status.speaking' };
    case 'idle':
      break;
    default:
      // 未知 speak 值：按空闲处理，不当作任何 speak 状态，也不影响 listen 判定
      break;
  }
  switch (listen) {
    case 'idle':
      return { id: 'idle', glyph: '○', tone: 'neutral', labelKey: 'status.idle' };
    case 'recognizing':
      return { id: 'listen_recognizing', glyph: '●·', tone: 'listen', labelKey: 'status.recognizing' };
    case 'translating':
      return { id: 'listen_translating', glyph: '●…', tone: 'listen', labelKey: 'status.translating' };
    case 'synthesizing':
    case 'outputting':
      return { id: 'listen_speaking', glyph: '●)))', tone: 'listen', labelKey: 'status.synthesizing' };
    default:
      return { id: 'listening', glyph: '●', tone: 'listen', labelKey: 'status.listening' };
  }
}
