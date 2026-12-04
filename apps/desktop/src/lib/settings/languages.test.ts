import { describe, expect, it } from 'vitest';
import { LANG_OPTIONS, LANG_OPTIONS_ALL } from './languages';

// 构建期把仓库里的 spec/languages.json 当文本读进来（不依赖 node 类型）。
const files = import.meta.glob('../../../../../spec/languages.json', { query: '?raw', import: 'default', eager: true }) as Record<
  string,
  string
>;

describe('语言下拉数据', () => {
  it('与 spec/languages.json 里已启用的语言一致（新增语言只改 spec 与此镜像）', () => {
    const text = Object.values(files)[0];
    expect(text).toBeTruthy();
    const spec = JSON.parse(text ?? '{}') as { languages: { code: string; name_native: string; enabled: boolean; verified: boolean }[] };
    const enabled = spec.languages.filter((l) => l.enabled).map((l) => ({ code: l.code, name: l.name_native }));
    expect(LANG_OPTIONS.map((l) => ({ code: l.code, name: l.name }))).toEqual(enabled);
  });

  it('N-603：全量镜像带 enabled/verified，未验证语言也在（下拉里禁选并写原因）', () => {
    const text = Object.values(files)[0];
    const spec = JSON.parse(text ?? '{}') as { languages: { code: string; name_native: string; enabled: boolean; verified: boolean }[] };
    const all = spec.languages.map((l) => ({ code: l.code, name: l.name_native, enabled: l.enabled, verified: l.verified }));
    expect(LANG_OPTIONS_ALL).toEqual(all);
  });
});
