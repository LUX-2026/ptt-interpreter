#!/usr/bin/env python3
"""从 spec/config.schema.json 生成前端“恢复默认值 / 已改标记”用的默认值表（N-837B，幂等）。
用法：python3 scripts/gen-settings-defaults.py [--check]
  无参数  重写 apps/desktop/src/lib/settings/defaults.generated.json
  --check 只检查：文件与 schema 不一致则退出 1（check-contracts.sh 调用；下一步：重跑本脚本不带参数）
只收标量叶子默认值（boolean/number/string/null）；数组/对象默认值不收。输出是按 schema 嵌套的 JSON 树（用 .json：check-contract-drift 只扫 .rs/.ts/.svelte，否则 schema 里每个键名都会被当成“前端读者/写入方”）；
前端 defaultsScope.svelte.ts 把它压平成点号路径表。
"""
import json, os, sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SCHEMA = os.path.join(ROOT, 'spec/config.schema.json')
OUT = os.path.join(ROOT, 'apps/desktop/src/lib/settings/defaults.generated.json')


def walk(node):
    out = {}
    for key, sub in node.get('properties', {}).items():
        if 'properties' in sub:
            child = walk(sub)
            if child:
                out[key] = child
        elif 'default' in sub and not isinstance(sub['default'], (list, dict)):
            out[key] = sub['default']
    return out


def render():
    tree = walk(json.load(open(SCHEMA, encoding='utf-8')))
    return json.dumps(tree, ensure_ascii=False, indent=2, sort_keys=True) + '\n'


text = render()
if '--check' in sys.argv:
    cur = open(OUT, encoding='utf-8').read() if os.path.exists(OUT) else ''
    if cur != text:
        print('FAIL: defaults.generated.json 与 spec/config.schema.json 不一致；下一步：python3 scripts/gen-settings-defaults.py')
        sys.exit(1)
else:
    open(OUT, 'w', encoding='utf-8').write(text)
