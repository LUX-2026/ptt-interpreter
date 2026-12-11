// 一步互换“我的语言/对方的语言”（N-200）：读当前配置，再用通用 set_config 的一次合并补丁同时写两项（不新增命令）。
// 提示文案/日志里不带用户原文；这里只读写语言代码。
//
// 票 08：所有入口（设置 / 首页 / 快捷面板 / 字幕窗）共用这里的语义——
// 「自动识别」只由 `lang.per_sentence=true` 表示，`lang.peer` 永远保持真实语言码，
// 选具体语言或对调都会清掉 `lang.per_sentence`。旧配置里可能残留 `peer='auto'`（面板 / 旧引导写入），
// 读到它同样按自动识别处理，并在下一次写入时归一回真实语言码。
import { commands } from '$lib/bindings';
import { unwrap } from '$lib/ipc';

export type LangPatch = { lang: { mine?: string; peer?: string; per_sentence?: boolean } };

/** 真实对方语言码：`auto` 不是语言码（旧配置残留），回落到 schema 默认 `en`。 */
export function peerLangCode(peerBase: string | null | undefined): string {
  return typeof peerBase === 'string' && peerBase !== '' && peerBase !== 'auto' ? peerBase : 'en';
}

/** 显示用对方语言：自动识别（per_sentence 或旧 peer='auto'）显示 `auto`。 */
export function peerDisplay(perSentence: boolean, peerBase: string | null | undefined): string {
  return perSentence || peerBase === 'auto' ? 'auto' : (peerBase ?? 'en');
}

/**
 * 「对方说」改值 → 一次合并补丁：
 * - 自动识别：只写 `per_sentence=true`；旧值 `peer='auto'` 时补回真实语言码；
 * - 具体语言：写 `peer` 并清 `per_sentence`。
 */
export function peerLangPatch(value: string, peerBase: string | null | undefined): LangPatch {
  if (value === 'auto') {
    if (peerBase === undefined || peerBase === null || peerBase === '' || peerBase === 'auto') {
      return { lang: { peer: peerLangCode(peerBase), per_sentence: true } };
    }
    return { lang: { per_sentence: true } };
  }
  return { lang: { peer: value, per_sentence: false } };
}

/** 对调：互换两侧真实语言码，并清掉逐句判方向（否则首页/字幕窗的对调看起来变了但不生效）。 */
export function swapLangPatch(mine: string, peerBase: string | null | undefined): LangPatch {
  return { lang: { mine: peerLangCode(peerBase), peer: mine, per_sentence: false } };
}

export async function swapLangs(): Promise<void> {
  const cfg = unwrap(await commands.getConfig()) as {
    lang?: { mine?: unknown; peer?: unknown; per_sentence?: unknown };
  } | null;
  const mine = cfg?.lang?.mine;
  const peer = cfg?.lang?.peer;
  if (typeof mine !== 'string' || typeof peer !== 'string') throw new Error('lang config missing');
  unwrap(await commands.setConfig(swapLangPatch(mine, peer) as never));
}

/** 译文与原文（去掉全部空白后）相同，且含至少 3 个字母/汉字：多半是语言设反或翻译没起作用。 */
export function isSameText(raw: string, translated: string): boolean {
  const norm = (s: string) => s.replace(/\s+/gu, '');
  const a = norm(raw);
  if (a === '' || a !== norm(translated)) return false;
  return (a.match(/\p{L}/gu) ?? []).length >= 3;
}
