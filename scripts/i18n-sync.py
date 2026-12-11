#!/usr/bin/env python3
"""用法: python3 scripts/i18n-sync.py --doc <文案表.md> [--check] [--used] [--zh 目标json路径] 键前缀或完整键…
把文案表（每键一行）里指定前缀/键的文案幂等地合并进 apps/desktop/src/lib/i18n/zh-CN.json。
  例: python3 scripts/i18n-sync.py --doc 文案表.md --used common. status. toast.   # 只灌代码里已引用的键
      python3 scripts/i18n-sync.py --doc 文案表.md --check status.                 # 只看会改什么，不写文件（有待灌项/冲突时退出 1）
规则:
  · 只解析文案表的「文案正文」各节（`### 0.`…`### 19.`）的数据行：| `键` | 中文原句 | 位置 | 对照 | 备注 |；「键冲突清单」不参与。
  · 对照列「沿用 `现键`（键名不同）」→ 直接用现键，不新增；链式别名解析到最终现键；「沿用」的现键若不存在则报错。
  · 目标键已存在且文案相同 → 无改动；已存在且文案不同 → 拒绝（退出 1），除非对照列写了「改文案 `该键`」或键在 OVERRIDE_OK 中。
  · --used：只灌入非测试源码（src/**/*.{ts,svelte}、src-tauri/src/**/*.rs）里以完整字符串被引用的键（动态前缀不算）。
  · 幂等：重复运行无改动；新键追加在文件末尾，既有键顺序与格式不变。
退出码: 0 成功（含无改动）；1 冲突/缺键/（--check 时）有待灌项；2 用法错误。
失败后的下一步: 冲突键——先在文案表的「键冲突清单」里定处置并把对照列改成「改文案 `键`」，或换键名，再重跑。"""
import json
import os
import re
import sys

ROOT = os.path.abspath(os.path.join(os.path.dirname(os.path.abspath(__file__)), '..'))
DOC_DEFAULT = None
ZH = os.path.join(ROOT, 'apps/desktop/src/lib/i18n/zh-CN.json')
# 05「键冲突清单」里明确“允许改文案”的键（其余冲突键须在对照列写「改文案 `键`」）
OVERRIDE_OK = {'history.empty', 'history.title', 'history.search.label', 'minutes.title', 'confirm.title', 'confirm.discard', 'wizard.vmic.missing'}

ROW = re.compile(r'^\|\s*`([^`]+)`\s*\|(.*)\|\s*$')
USE = re.compile(r'^沿用\s*`([^`]+)`')  # 只认对照列开头；「新增（原沿用 …语义偏差）」不是别名
REWRITE = re.compile(r'^改文案\s*`([^`]+)`')


def norm(s):
    """比较用：忽略首尾空白与占位符名（{n}/{name} 视为同一占位）。"""
    return re.sub(r'\{[^}]*\}', '{}', s.strip())


def parse_doc(path):
    rows = {}
    in_body = False
    for line in open(path, encoding='utf8'):
        if line.startswith('## 文案正文'):
            in_body = True
            continue
        if in_body and re.match(r'## 2\d\.', line):
            break
        if not in_body:
            continue
        m = ROW.match(line.rstrip('\n'))
        if not m:
            continue
        cells = [c.strip() for c in m.group(2).split(' | ')]
        # 第 1 列已被正则取走；剩余 = 原句｜位置｜对照｜备注（最后一列可为空）
        if len(cells) < 3:
            cells = [c.strip() for c in m.group(2).split('|')]
        text = cells[0]
        compare = cells[2] if len(cells) > 2 else ''
        rows.setdefault(m.group(1), (text, compare))
    return rows


def used_keys(keys):
    """非测试源码里被引用的键（与 i18n.test.ts 的守卫同口径）。"""
    chunks = []
    for base, exts in (('apps/desktop/src', ('.ts', '.svelte')), ('apps/desktop/src-tauri/src', ('.rs',))):
        for dp, _dn, fns in os.walk(os.path.join(ROOT, base)):
            for fn in fns:
                if not fn.endswith(exts) or fn.endswith('.test.ts') or fn == 'bindings.ts':
                    continue
                chunks.append(open(os.path.join(dp, fn), encoding='utf8').read())
    allsrc = '\n'.join(chunks)
    out = set()
    for k in keys:
        if f"'{k}'" in allsrc or f'"{k}"' in allsrc:
            out.add(k)
    # 动态键前缀（模板/拼接）不算“用到”：太宽（任何模块写了 `status.${x}` 就会把整个命名空间灌进来）；动态用法请显式列前缀/完整键
    return out


def main(argv):
    check = used = False
    doc = DOC_DEFAULT
    zh_path = ZH
    sel = []
    it = iter(argv)
    for a in it:
        if a == '--check':
            check = True
        elif a == '--used':
            used = True
        elif a == '--doc':
            doc = next(it, None)
        elif a == '--zh':
            zh_path = next(it, None)
        elif a in ('-h', '--help'):
            print(__doc__)
            return 0
        elif a.startswith('--'):
            print(f'未知参数 {a}（见 --help）', file=sys.stderr)
            return 2
        else:
            sel.append(a)
    if not sel or doc is None or zh_path is None:
        print('需要 --doc <文案表.md>、至少一个键前缀或完整键（见 --help）', file=sys.stderr)
        return 2

    rows = parse_doc(doc)
    zh = json.load(open(zh_path, encoding='utf8'))

    def selected(k):
        for s in sel:
            s2 = s.rstrip('*')
            if k == s2 or k.startswith(s2 if s2.endswith('.') else s2 + '.'):
                return True
        return False

    keys = [k for k in rows if selected(k)]
    if not keys:
        print('没有匹配的键：核对前缀拼写与 05 表', file=sys.stderr)
        return 2
    if used:
        u = used_keys(keys)
        keys = [k for k in keys if k in u]

    def resolve(k, seen=()):
        """沿用链解析到最终现键；返回 (最终键, 是否别名)。"""
        text, cmp_ = rows[k]
        m = USE.search(cmp_)
        if not m or m.group(1) == k:
            return k, False
        tgt = m.group(1)
        if tgt in seen:
            raise ValueError(f'沿用链成环：{k} → {tgt}')
        if tgt in rows and tgt not in zh:
            return resolve(tgt, seen + (k,))
        return tgt, True

    add, conflicts, missing = {}, [], []
    for k in keys:
        text, cmp_ = rows[k]
        try:
            final, alias = resolve(k)
        except ValueError as e:
            conflicts.append(str(e))
            continue
        if alias:
            if final not in zh:
                missing.append(f'{k} 沿用 {final}，但 zh-CN.json 里没有该键')
            continue
        if final != k:  # 链到了另一个 05 键
            continue
        if k in zh:
            if norm(zh[k]) == norm(text):
                continue
            rw = REWRITE.search(cmp_)
            if k in OVERRIDE_OK or (rw and rw.group(1) == k):
                add[k] = text
            else:
                conflicts.append(f'{k}：现有「{zh[k]}」≠ 05「{text}」')
            continue
        add[k] = text

    for c in conflicts:
        print('冲突（拒绝，见 --help 的下一步）：' + c, file=sys.stderr)
    for m in missing:
        print('缺键：' + m, file=sys.stderr)
    if conflicts or missing:
        return 1
    if not add:
        print('无改动（已同步）')
        return 0
    print(('待灌 ' if check else '灌入 ') + f'{len(add)} 个键：' + ', '.join(add))
    if check:
        return 1
    zh.update(add)  # 新键追加在末尾；既有键保持原序
    with open(zh_path, 'w', encoding='utf8') as f:
        f.write(json.dumps(zh, ensure_ascii=False, indent=2) + '\n')
    return 0


if __name__ == '__main__':
    sys.exit(main(sys.argv[1:]))
