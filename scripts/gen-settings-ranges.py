#!/usr/bin/env python3
"""从 spec/config.schema.json 生成前端数值输入的合法区间表（票 81，幂等）。
用法：python3 scripts/gen-settings-ranges.py [--check]
  无参数  重写 apps/desktop/src/lib/settings/ranges.generated.json
  --check 只检查：文件与 schema 不一致则退出 1（check-contracts.sh 调用；下一步：重跑本脚本不带参数）
只收同时有数值 minimum 与 maximum 的标量叶子（如 link.cloud.keepalive_ms）；输出按 schema 嵌套，
叶子为 {"minimum": .., "maximum": ..}。组件经 ranges.generated.json 取区间，不手抄数字。
用 .json：check-contract-drift 只扫 .rs/.ts/.svelte，否则 schema 里每个键名都会被当成“前端读者/写入方”。
"""
import json, os, sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SCHEMA = os.path.join(ROOT, 'spec/config.schema.json')
OUT = os.path.join(ROOT, 'apps/desktop/src/lib/settings/ranges.generated.json')


def walk(node):
    out = {}
    for key, sub in node.get('properties', {}).items():
        if 'properties' in sub:
            child = walk(sub)
            if child:
                out[key] = child
        elif isinstance(sub.get('minimum'), (int, float)) and isinstance(sub.get('maximum'), (int, float)):
            out[key] = {'minimum': sub['minimum'], 'maximum': sub['maximum']}
    return out


def render():
    tree = walk(json.load(open(SCHEMA, encoding='utf-8')))
    return json.dumps(tree, ensure_ascii=False, indent=2, sort_keys=True) + '\n'


text = render()
if '--check' in sys.argv:
    cur = open(OUT, encoding='utf-8').read() if os.path.exists(OUT) else ''
    if cur != text:
        print('FAIL: ranges.generated.json 与 spec/config.schema.json 不一致；下一步：python3 scripts/gen-settings-ranges.py')
        sys.exit(1)
else:
    open(OUT, 'w', encoding='utf-8').write(text)
