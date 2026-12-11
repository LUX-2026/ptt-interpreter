// 设置首屏语言下拉的数据：已启用语言（spec/languages.json 中 enabled=true 的 code + name_native）。
// 前端读不到仓库里的 spec 文件（打包后不存在），所以在此镜像一份；`languages.test.ts` 比对 spec，漂移即测试失败。
import type { LangOption } from './types';

/** 可用语言：语音页、纪要页等只关心“能选哪些”。 */
export const LANG_OPTIONS: LangOption[] = [
  { code: 'zh', name: '中文', enabled: true, verified: true },
  { code: 'en', name: 'English', enabled: true, verified: true },
];

/** 全量语言（含未启用/未验证）：设置页语言下拉要能看见它们但禁选，并写明原因（N-603）。 */
export const LANG_OPTIONS_ALL: LangOption[] = [
  ...LANG_OPTIONS,
  { code: 'ja', name: '日本語', enabled: false, verified: false },
  { code: 'ko', name: '한국어', enabled: false, verified: false },
  { code: 'yue', name: '粤语', enabled: false, verified: false },
];

/** 能选 = 已启用且已验证；缺省字段（测试替身只给 code/name）按可用处理。 */
export const langEnabled = (l: LangOption): boolean => l.enabled !== false && l.verified !== false;
