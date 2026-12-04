// 票 81 / 批 D：云端高级数值的合法区间必须取自 spec/config.schema.json（生成 ranges.generated.json），
// 不是组件里手抄的数字。批 D 撤回 idle_ms / max_reconnects，只保留 keepalive_ms。
// 读仓库根文件的写法同 hotkeys.settings.test.ts（Vite 根之外；前端无 @types/node，动态 import）。
import { describe, expect, it } from 'vitest';
import { CLOUD_RANGES, type NumRange } from './cloud.ranges';

interface NodeFs {
  readFileSync(p: URL, enc: 'utf8'): string;
}
const nodeFs = (await import(/* @vite-ignore */ 'node:fs'.slice(0))) as unknown as NodeFs;

interface SchemaNode {
  properties?: Record<string, SchemaNode>;
  minimum?: number;
  maximum?: number;
}

const here = import.meta.url; // 不直接写 new URL(x, import.meta.url)：Vite 会把它当静态资源去解析
const schema = JSON.parse(nodeFs.readFileSync(new URL('../../../../../../spec/config.schema.json', here), 'utf8')) as SchemaNode;

function schemaNode(path: string): SchemaNode {
  let cur: SchemaNode = schema;
  for (const key of path.split('.')) {
    const next = cur.properties?.[key];
    if (!next) throw new Error(`schema 缺少 ${path}`);
    cur = next;
  }
  return cur;
}

const CASES: ReadonlyArray<[string, NumRange]> = [
  ['link.cloud.keepalive_ms', CLOUD_RANGES.keepalive],
];

describe('云端高级数值区间（票 81 / 批 D）', () => {
  it.each(CASES)('%s 的 min/max 与 schema 一致', (path, got) => {
    const node = schemaNode(path);
    expect(got).toEqual({ minimum: node.minimum, maximum: node.maximum });
  });

  it('撤回的死配置已不在 schema：idle_ms / max_reconnects', () => {
    expect(() => schemaNode('link.cloud.idle_ms')).toThrow();
    expect(() => schemaNode('link.cloud.max_reconnects')).toThrow();
  });
});
