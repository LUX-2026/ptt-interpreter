// 演示配置：从 spec/config.schema.json 的 default 递归生成（真源只有 schema，不在前端另抄一份）。
import schemaRaw from '../../../../../spec/config.schema.json?raw';

type Node = {
  $ref?: string;
  default?: unknown;
  type?: string | string[];
  properties?: Record<string, Node>;
  enum?: unknown[];
};

export function buildConfig(): Record<string, unknown> {
  const root = JSON.parse(schemaRaw) as Node & { $defs?: Record<string, Node> };
  const resolve = (n: Node): Node => {
    if (n.$ref?.startsWith('#/$defs/')) return root.$defs?.[n.$ref.slice(8)] ?? n;
    return n;
  };
  const gen = (raw: Node): unknown => {
    const n = resolve(raw);
    if (n.default !== undefined) return structuredClone(n.default);
    if (n.properties) {
      const o: Record<string, unknown> = {};
      for (const [k, v] of Object.entries(n.properties)) {
        const x = gen(v);
        if (x !== undefined) o[k] = x;
      }
      return o;
    }
    return undefined;
  };
  return gen(root) as Record<string, unknown>;
}
