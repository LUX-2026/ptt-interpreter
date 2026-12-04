// 热词页的真实服务：读写 `hotwords.*` 配置（get_config/set_config）、整体替换某方向（hotwords_set）、
// 一键加词（hotword_add）、拼音预览（hotword_pinyin）。方向对应：对方说=peer=旁听链路，我说=mine=发言链路。
import { commands, type ChainTag } from '$lib/bindings';
import { unwrap } from '$lib/ipc';
import { realSettingsServices } from '$lib/settings/services';
import type { Hotword, HotwordSide, PinyinPreview } from './types';

export interface HotwordData {
  peer: Hotword[];
  mine: Hotword[];
  enabled: boolean;
  pinyin: boolean;
}

export interface HotwordServices {
  load(): Promise<HotwordData>;
  setList(side: HotwordSide, list: Hotword[]): Promise<void>;
  toggle(key: 'enabled' | 'pinyin', value: boolean): Promise<void>;
  add(term: string, side: HotwordSide): Promise<void>;
  pinyin(term: string): Promise<PinyinPreview>;
}

export const chainOf = (side: HotwordSide): ChainTag => (side === 'peer' ? 'listen' : 'speak');

/** 从配置里取热词；缺字段按默认（空表、启用、拼音开）。 */
export function readHotwords(cfg: unknown): HotwordData {
  const h = ((cfg as { hotwords?: Record<string, unknown> } | null)?.hotwords ?? {}) as Record<string, unknown>;
  const list = (v: unknown): Hotword[] => (Array.isArray(v) ? (v as Hotword[]) : []);
  return { peer: list(h.peer), mine: list(h.mine), enabled: h.enabled !== false, pinyin: h.pinyin !== false };
}

export const realHotwordServices: HotwordServices = {
  load: async () => readHotwords(await realSettingsServices.loadConfig()),
  setList: async (side, list) => {
    unwrap(await commands.hotwordsSet(chainOf(side), list));
  },
  toggle: async (key, value) => {
    await realSettingsServices.patch(`hotwords.${key}`, value);
  },
  add: async (term, side) => {
    unwrap(await commands.hotwordAdd(term, null, side));
  },
  pinyin: async (term) => unwrap(await commands.hotwordPinyin(term)),
};
