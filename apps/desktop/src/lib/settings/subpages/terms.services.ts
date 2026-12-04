// 术语表页的真实 IPC（票 33）：glossary_* 命令，写命令即改即存。
import { commands } from '$lib/bindings';
import { unwrap } from '$lib/ipc';
import type { GlossaryDirection, GlossaryTable } from './terms';

export interface TermsServices {
  list(): Promise<GlossaryTable[]>;
  create(name: string, direction: GlossaryDirection): Promise<GlossaryTable>;
  rename(id: string, name: string): Promise<GlossaryTable>;
  setEnabled(id: string, on: boolean): Promise<GlossaryTable>;
  addWord(id: string, word: string): Promise<GlossaryTable>;
  updateWord(id: string, oldWord: string, newWord: string): Promise<GlossaryTable>;
  setWord(
    id: string,
    word: string,
    target: string,
    misheard: string[],
    on: boolean,
  ): Promise<GlossaryTable>;
  removeWord(id: string, word: string): Promise<GlossaryTable>;
  remove(id: string): Promise<void>;
}

export const realTermsServices: TermsServices = {
  list: async () => {
    // 生成绑定承诺数组；无效返回（如测试里的通用 invoke 桩）按空表处理，不让页面崩。
    const rows = unwrap(await commands.glossaryList());
    return Array.isArray(rows) ? (rows as GlossaryTable[]) : [];
  },
  create: async (name, direction) =>
    unwrap(await commands.glossaryCreate(name, direction)) as GlossaryTable,
  rename: async (id, name) => unwrap(await commands.glossaryRename(id, name)) as GlossaryTable,
  setEnabled: async (id, on) => unwrap(await commands.glossarySetEnabled(id, on)) as GlossaryTable,
  addWord: async (id, word) => unwrap(await commands.glossaryAddWord(id, word)) as GlossaryTable,
  updateWord: async (id, oldWord, newWord) =>
    unwrap(await commands.glossaryUpdateWord(id, oldWord, newWord)) as GlossaryTable,
  setWord: async (id, word, target, misheard, on) =>
    unwrap(await commands.glossarySetWord(id, word, target, misheard, on)) as GlossaryTable,
  removeWord: async (id, word) =>
    unwrap(await commands.glossaryRemoveWord(id, word)) as GlossaryTable,
  remove: async (id) => {
    unwrap(await commands.glossaryDelete(id));
  },
};
