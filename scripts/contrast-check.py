#!/usr/bin/env python3
"""用法: python3 scripts/contrast-check.py [--alpha 0.82]   （只读、幂等，不改任何文件）
读 apps/desktop/src/styles/tokens.css + hud.css 的令牌（v3 固定暗色，唯一真值 docs/design/令牌.md §2），
与 contrast.test.ts 同口径输出各配对对比度：
  界面：v3 单套令牌；文字门槛 4.5，非文本/图形 3；danger-ink 是错误文字档（4.5），accent-danger 只作图形。
  HUD：面板 α=0.70 与默认(0.82，可用 --alpha 增列一列)叠纯白画面；胶囊/标签垫 --hud-chip-base 后再叠半透明底。
有未达标项时退出码 1，并标 FAIL。PR 里附本脚本输出。
失败后的下一步：调 styles/*.css 令牌值，或回 令牌.md §2 让设计改值；改完同步 contrast.test.ts。"""
import os
import re
import sys

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), '..')
CSS = '\n'.join(open(os.path.join(ROOT, 'apps/desktop/src/styles', f), encoding='utf8').read() for f in ('tokens.css', 'hud.css'))


def parse(v):
    v = v.strip()
    m = re.fullmatch(r'#([0-9a-fA-F]{6})', v)
    if m:
        n = m.group(1)
        return [int(n[i:i + 2], 16) for i in (0, 2, 4)] + [1.0]
    m = re.fullmatch(r'rgba?\(\s*(\d+)\s*,\s*(\d+)\s*,\s*(\d+)\s*(?:,\s*([\d.]+)\s*)?\)', v)
    if m:
        return [int(m.group(1)), int(m.group(2)), int(m.group(3)), float(m.group(4) or 1)]
    return None


def block_text(start):
    m = re.search(start, CSS, re.M)
    if not m:
        sys.exit(f'styles/*.css 里找不到 {start}')
    i = CSS.index('{', m.start())
    depth = 0
    for j in range(i, len(CSS)):
        depth += CSS[j] == '{'
        depth -= CSS[j] == '}'
        if depth == 0:
            return CSS[i + 1:j]


def block(start):
    out = {}
    for name, val in re.findall(r'(--[\w-]+)\s*:\s*([^;]+);', block_text(start)):
        c = parse(val)
        if c:
            out[name] = c
    return out


def over(fg, bg, a=None):
    a = fg[3] if a is None else a
    return [fg[i] * a + bg[i] * (1 - a) for i in range(3)] + [1.0]


def lum(c):
    def f(x):
        x = round(x) / 255
        return x / 12.92 if x <= 0.03928 else ((x + 0.055) / 1.055) ** 2.4
    return 0.2126 * f(c[0]) + 0.7152 * f(c[1]) + 0.0722 * f(c[2])


def ratio(fg, bg):
    fg = over(fg, bg)
    a, b = lum(fg), lum(bg)
    return (max(a, b) + 0.05) / (min(a, b) + 0.05)


fails = 0


def row(label, r, mn):
    global fails
    ok = r + 1e-9 >= mn
    fails += not ok
    print(f'  {"ok  " if ok else "FAIL"} {r:5.2f} (≥{mn})  {label}')


t = block(r'^:root\s*\{')
PAIRS = [
    ('--ink', '--canvas', 4.5), ('--ink', '--surface', 4.5), ('--ink', '--raised', 4.5),
    ('--ink-2', '--canvas', 4.5), ('--ink-2', '--surface', 4.5), ('--ink-2', '--raised', 4.5),
    ('--ink-3', '--canvas', 4.5), ('--ink-3', '--surface', 4.5), ('--ink-3', '--raised', 4.5),
    ('--accent-listen', '--canvas', 4.5), ('--accent-listen', '--surface', 4.5), ('--accent-listen', '--raised', 4.5),
    ('--accent-speak', '--surface', 3), ('--accent-speak', '--canvas', 3),
    ('--accent-primary', '--surface', 3), ('--on-accent-primary', '--accent-primary', 4.5),
    ('--danger-ink', '--surface', 4.5), ('--danger-ink', '--raised', 4.5),
    ('--accent-danger', '--surface', 3),
    ('--line-strong', '--surface', 3), ('--line-strong', '--raised', 3),
    ('--switch-thumb', '--surface', 3),
    ('--state-ok', '--surface', 3), ('--state-warn', '--surface', 3), ('--state-limited', '--surface', 3),
]
print('界面 v3（固定暗色）')
for fg, bg, mn in PAIRS:
    row(f'{fg} / {bg}', ratio(t[fg], t[bg]), mn)
row('--ink / --accent-danger（填充上的字形）', ratio(t['--ink'], t['--accent-danger']), 3)

hud = block(r'^:root\s*\{\s*\n\s*--hud-bg')
alphas = [0.7, hud['--hud-bg'][3]]
if '--alpha' in sys.argv:
    alphas.append(float(sys.argv[sys.argv.index('--alpha') + 1]))
white = [255, 255, 255, 1.0]
for a in alphas:
    print(f'HUD 面板 α={a}（叠纯白画面）')
    panel = over(hud['--hud-bg'], white, a)
    for k in ('--hud-ink', '--hud-ink-2', '--hud-ink-sub'):
        row(f'{k} 文字', ratio(hud[k], panel), 4.5)
    row('--hud-err 错误文字', ratio(hud['--hud-err'], panel), 4.5)
    for k in ('--hud-orig', '--hud-tr', '--hud-bad', '--hud-speak', '--hud-warn', '--hud-ink-3'):
        row(f'{k} 非文本', ratio(hud[k], panel), 3)
print('HUD 胶囊/标签（垫 --hud-chip-base，与 α 无关）')
base = hud['--hud-chip-base']
for label, fg, tint in [
    ('原声胶囊（中性）', hud['--hud-orig-ink'], [255, 255, 255, .1]), ('译音胶囊（青绿）', hud['--hud-tr-ink'], [62, 207, 178, .22]),
    ('错误胶囊', hud['--hud-bad-ink'], [229, 72, 77, .24]), ('积压条', hud['--hud-warn'], [255, 255, 255, 0]),
]:
    row(label, ratio(fg, over(tint, base)), 4.5)
print('FAIL' if fails else 'OK', f'（未达标 {fails} 项）')
sys.exit(1 if fails else 0)
