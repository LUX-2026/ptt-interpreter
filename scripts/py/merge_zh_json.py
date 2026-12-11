#!/usr/bin/env python3
"""用法: python3 scripts/py/merge_zh_json.py <zh-CN.json 路径>
合并冲突后的 i18n 扁平 JSON（`{` + 每行一个 "键": "值",）机械收尾（供冲突收尾流程调用）：
  · 去掉 git 冲突标记（<<<<<<< / ||||||| 基线段 / ======= / >>>>>>>），保留两侧的行；
  · 逐行解析 "键": 值，重复键：值相同直接去重；值不同保留后出现的（theirs）并在 stderr 报告；
  · 重新生成合法 JSON（2 空格缩进、行尾逗号补齐/去掉），用 json.loads 校验，失败则不写文件、退出 1。
只处理“每行一个键值对”的扁平文件；遇到解析不了的行（嵌套/多行值）不写文件并退出 1（需人工处理）。
退出码：0 成功（含无标记且已合法时幂等不变）；1 失败（文件未改动）；2 用法错误。
"""
import json
import re
import sys

LINE = re.compile(r'^\s*("(?:[^"\\]|\\.)*")\s*:\s*(.*?)\s*,?\s*$')


def main() -> int:
    if len(sys.argv) != 2:
        sys.stderr.write(__doc__)
        return 2
    path = sys.argv[1]
    with open(path, encoding='utf-8') as f:
        text = f.read()
    entries = {}  # 键原文（带引号）-> 值原文；dict 保持首次出现顺序
    in_base = False
    reported = []
    for raw in text.split('\n'):
        if raw.startswith('<<<<<<< ') or raw.startswith('>>>>>>> '):
            in_base = False
            continue
        if raw.startswith('||||||| '):
            in_base = True
            continue
        if raw == '=======':
            in_base = False
            continue
        if in_base:
            continue
        s = raw.strip()
        if s in ('', '{', '}'):
            continue
        m = LINE.match(raw)
        if not m:
            sys.stderr.write('无法按“每行一个键值对”解析，需人工处理：' + raw[:120] + '\n')
            return 1
        k, v = m.group(1), m.group(2)
        if k in entries and entries[k] != v:
            reported.append(k)
        entries[k] = v
    body = ',\n'.join('  %s: %s' % (k, v) for k, v in entries.items())
    out = '{\n' + body + '\n}\n'
    try:
        json.loads(out)
    except ValueError as e:
        sys.stderr.write('合并结果不是合法 JSON（%s），未写文件，需人工处理\n' % e)
        return 1
    with open(path, 'w', encoding='utf-8') as f:
        f.write(out)
    for k in reported:
        sys.stderr.write('重复键且值不同，已保留后出现的值（请确认）：%s\n' % k)
    print('zh-CN.json：%d 个键，合法 JSON' % len(entries))
    return 0


if __name__ == '__main__':
    sys.exit(main())
