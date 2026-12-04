#!/usr/bin/env python3
"""用法: python3 scripts/check-tokens.py   （从仓库任意目录运行；只读、幂等）
扫描 apps/desktop/src 下所有 var(--x) 引用，x 必须在某处被声明（app.css 或组件局部 `--x:`）；
并检查 V2-1T 已废弃的令牌（--listen*/--hud-listen/--speak*/--fs-label）无残留；
N-830 起另有守卫：`text-[Npx]` 字面量字号（应改用 text-small/body/title… 令牌）的出现次数只降不升，
基线存 scripts/text-px-baseline.txt（排除 lib/components/ui/** 生成物与 *.test.ts）。次数下降后跑 `python3 scripts/check-tokens.py --update-baseline` 收紧基线；N-840 目标归零。
N-834 起另有“皮肤拆分”守卫（HUD=字幕窗，与主窗互不依赖，改主窗皮肤不影响 HUD）：
  ① HUD 文件（windows/overlay/**、lib/components/hud/**、lib/quick/Hud*.svelte、OutputPauseNotice、HudSurface）里
     var(--x) 只能是 styles/hud.css 声明的令牌，或皮肤中立的间距/动效/层级令牌（--space-*、--dur*、--ease、--font-mono、--handle-h*、--z-base/--z-sticky）；
     引用 tokens.css/app.css/shadcn-compat.css 里的颜色/圆角/字号/阴影令牌即失败；
  ② HUD 文件不得 import `$lib/components/ui/*` 或主窗组件（lib/components/ 下除 hud/、HudSurface、PillGlyph 外的组件）；
  ③ 已拆分的主窗组件（IconButton/Segmented/Slider/Popover/Tooltip/Kbd/StatusPill/LevelMeter）不得再含 --hud-* 令牌或 skin/variant=hud 分支。
  N-826：HUD 文件不得写裸 px 的 font-size/border-radius、`text-[Npx]`（用 --hud-fs*/--hud-r* 令牌；50% 圆与 0 除外）。
  `--root DIR` 指向另一棵 src。
票 64 起另有“设计一致性闸”（同一棵树，不另起脚本）：
  ④ v3 令牌存在性：内置的六个 v3 色值必须出现在 styles/tokens.css 或 styles/hud.css（大小写不敏感）；
  ⑤ 旧 v2 色值归零：085ad8 / 6945ee / 4cc77f / b4a2ff / ececf0 在 src 下零命中（*.test.ts 除外；
     确需保留的别名注释行在行内写 `check-design-tokens: allow` 白名单）；
  ⑥ 组件裸色值归零：*.svelte 里不得出现裸 hex（变量引用 var(--x) 不算）。
  `--design-only` 只跑 ④⑤⑥，`--selftest` 在临时目录写坏样本→必红、恢复→绿。
失败时列出令牌与文件；下一步：把引用改成 styles/tokens.css 的新令牌，或在 app.css 声明；HUD 文件改用 --hud-*（缺的先加进 styles/hud.css）。"""
import os, re, shutil, subprocess, sys, tempfile
_argv = sys.argv[1:]
_root_arg = _argv[_argv.index('--root') + 1] if '--root' in _argv else None
ROOT = os.path.abspath(_root_arg) if _root_arg else os.path.join(os.path.dirname(os.path.abspath(__file__)), '..', 'apps', 'desktop', 'src')

# ---- 票 64：设计一致性闸（v3 存在 / 旧 v2 归零 / *.svelte 裸 hex 归零） ----
V3_VALUES = ('#3ecfb2', '#e8a33d', '#ededed', '#e5484d', '#ec5d5e', '#0c1214')
V2_VALUES = ('085ad8', '6945ee', '4cc77f', 'b4a2ff', 'ececf0')
DESIGN_ALLOW = 'check-design-tokens: allow'
BARE_HEX = re.compile(r'#[0-9a-fA-F]{3,8}(?![0-9A-Za-z_-])')   # 尾后界：#each 不是裸色值

def _read_in(root, rel):
    p = os.path.join(root, rel)
    return open(p, encoding='utf8').read() if os.path.exists(p) else ''

def design_issues(root):
    """返回设计一致性闸的违规行（空列表 = 通过）。"""
    out = []
    styles = (_read_in(root, os.path.join('styles', 'tokens.css')) + _read_in(root, os.path.join('styles', 'hud.css'))).lower()
    for v in V3_VALUES:
        if v not in styles:
            out.append(f'v3 令牌缺失 {v}：应出现在 styles/tokens.css 或 styles/hud.css（内置 v3 色值）')
    for d, _, fs in os.walk(root):
        for f in fs:
            if not f.endswith(('.svelte', '.ts', '.css')):
                continue
            p = os.path.join(d, f)
            rel = os.path.relpath(p, root).replace(os.sep, '/')
            is_test_ts = f.endswith('.test.ts')
            for i, line in enumerate(open(p, encoding='utf8').read().splitlines(), 1):
                if DESIGN_ALLOW in line:
                    continue
                low = line.lower()
                if not is_test_ts:
                    for v in V2_VALUES:
                        if v in low:
                            out.append(f'旧 v2 色值 #{v}：{rel}:{i}（v3 已删除；别名注释行写 `{DESIGN_ALLOW}` 白名单）')
                if f.endswith('.svelte'):
                    for m in BARE_HEX.finditer(line):
                        out.append(f'组件裸色值 {m.group(0)}：{rel}:{i}（改用 styles/ 令牌变量）')
    return out

def selftest():
    """临时树写坏样本→必红、恢复→绿；返回 0/1（不依赖真实仓库状态）。"""
    script = os.path.abspath(__file__)
    tmp = tempfile.mkdtemp(prefix='ptt-design-tokens-')
    try:
        src = os.path.join(tmp, 'src')
        os.makedirs(os.path.join(src, 'styles'))
        os.makedirs(os.path.join(src, 'lib'))
        tokens = os.path.join(src, 'styles', 'tokens.css')
        hud = os.path.join(src, 'styles', 'hud.css')
        good_tokens = ':root {\n' + ''.join(f'  --t{i}: {v};\n' for i, v in enumerate(V3_VALUES)) + '}\n'
        open(tokens, 'w', encoding='utf8').write(good_tokens)
        open(hud, 'w', encoding='utf8').write(':root {\n  --hud-ink: #e8f0ee;\n}\n')
        clean_svelte = os.path.join(src, 'lib', 'Clean.svelte')
        open(clean_svelte, 'w', encoding='utf8').write('<style>.a { color: var(--t0); }</style>\n')
        legacy = os.path.join(src, 'lib', 'legacy.ts')

        def run():
            return subprocess.run([sys.executable, script, '--root', src],
                                  capture_output=True, text=True).returncode

        cases = []
        cases.append(('干净样本通过', 0, run()))
        open(tokens, 'w', encoding='utf8').write(good_tokens.replace(V3_VALUES[0], '#000000'))
        cases.append(('v3 色值缺失 → 红', 1, run()))
        open(tokens, 'w', encoding='utf8').write(good_tokens)
        open(legacy, 'w', encoding='utf8').write('export const old = "#085ad8";\n')
        cases.append(('旧 v2 色值 → 红', 1, run()))
        open(legacy, 'w', encoding='utf8').write('export const old = "#085ad8"; // check-design-tokens: allow\n')
        cases.append(('白名单行放行 → 绿', 0, run()))
        open(legacy, 'w', encoding='utf8').write('export const ok = 1;\n')
        open(clean_svelte, 'w', encoding='utf8').write('<style>.a { color: #ff0000; }</style>\n')
        cases.append(('svelte 裸 hex → 红', 1, run()))
        open(clean_svelte, 'w', encoding='utf8').write('<style>.a { color: var(--t0); }</style>\n')
        cases.append(('恢复后 → 绿', 0, run()))

        bad = 0
        for name, want, got in cases:
            ok = want == got
            print(('  ok   ' if ok else '  FAIL ') + f'{name}（期望退出码 {want}，实际 {got}）')
            if not ok:
                bad += 1
        print('selftest 通过' if not bad else f'selftest 失败：{bad} 例')
        return 1 if bad else 0
    finally:
        shutil.rmtree(tmp, ignore_errors=True)

if '--selftest' in _argv:
    sys.exit(selftest())
_design = design_issues(ROOT)
if '--design-only' in _argv:
    for _m in _design:
        print(_m)
    print('OK' if not _design else 'FAIL')
    sys.exit(1 if _design else 0)
BANNED = re.compile(r'--(listen|listen-soft|hud-listen|speak|speak-ink|speak-soft|fs-label|good|text-2|ink-1|shadow-pop)\b')
defined, used, banned = set(), {}, []
TEXT_PX = re.compile(r'text-\[\d+px\]')
text_px = 0
for d, _, fs in os.walk(ROOT):
    for f in fs:
        if not f.endswith(('.svelte', '.ts', '.css')):
            continue
        p = os.path.join(d, f)
        s = open(p, encoding='utf8').read()
        rel = os.path.relpath(p, ROOT)
        for m in re.finditer(r'(--[\w-]+)\s*[:=]', s):
            defined.add(m.group(1))
        for m in re.finditer(r'var\((--[\w-]+)', s):
            used.setdefault(m.group(1), set()).add(rel)
        if not f.endswith('.test.ts') and not rel.replace(os.sep, '/').startswith('lib/components/ui/'):
            text_px += len(TEXT_PX.findall(s))
        if not f.endswith('.test.ts'):
            for m in BANNED.finditer(s):
                banned.append((m.group(0), rel))
# Tailwind 内置 theme 变量（node_modules 里定义，src 内无声明）：shadcn 生成物里用到
TAILWIND_BUILTIN = {'--radius-md'}
bad = {k: v for k, v in used.items() if k not in defined and k not in TAILWIND_BUILTIN}
for k, v in sorted(bad.items()):
    print(f'未定义令牌 {k}: {sorted(v)[:3]}')
for k, rel in banned:
    print(f'已废弃令牌 {k}: {rel}')
# ---- N-834/N-826：HUD 与主窗皮肤拆分 + HUD 令牌化守卫 ----
def _read(rel):
    p = os.path.join(ROOT, rel)
    return open(p, encoding='utf8').read() if os.path.exists(p) else ''
def _decls(text):
    return set(m.group(1) for m in re.finditer(r'(--[\w-]+)\s*:', text))
hud_tokens = _decls(_read('styles/hud.css'))
main_tokens = set()
for rel in ('styles/tokens.css', 'app.css', 'styles/shadcn-compat.css'):
    main_tokens |= _decls(_read(rel))
main_tokens -= hud_tokens
NEUTRAL = re.compile(r'^--(space-\d+|dur(-fast|-enter)?|ease|font-mono|handle-h(-locked)?|z-(base|sticky))$')
HUD_PREFIX = ('windows/overlay/', 'lib/components/hud/')
HUD_FILES = {'lib/components/HudSurface.svelte', 'lib/quick/OutputPauseNotice.svelte'}
HUD_OK_COMPONENTS = {'HudSurface', 'PillGlyph'}
SPLIT_MAIN = ['IconButton', 'Segmented', 'Slider', 'Popover', 'Tooltip', 'Kbd', 'StatusPill', 'LevelMeter']
HARD_FS = re.compile(r'font-size:\s*\d+(\.\d+)?px')
HARD_RADIUS = re.compile(r'border-radius:\s*(?!0\b)\d+(\.\d+)?px')
def _is_hud(rel):
    rel = rel.replace(os.sep, '/')
    if rel.endswith(('.test.ts', '.test.svelte')):
        return False
    return rel.startswith(HUD_PREFIX) or rel in HUD_FILES or (rel.startswith('lib/quick/Hud') and rel.endswith('.svelte'))
main_comps = set()
cd = os.path.join(ROOT, 'lib', 'components')
if os.path.isdir(cd):
    main_comps = {f[:-7] for f in os.listdir(cd) if f.endswith('.svelte') and not f.endswith('.test.svelte')} - HUD_OK_COMPONENTS
skin = []
for d, _, fs in os.walk(ROOT):
    for f in fs:
        if not f.endswith(('.svelte', '.ts', '.css')):
            continue
        rel = os.path.relpath(os.path.join(d, f), ROOT).replace(os.sep, '/')
        if not _is_hud(rel):
            continue
        s = open(os.path.join(d, f), encoding='utf8').read()
        for m in re.finditer(r'var\((--[\w-]+)', s):
            x = m.group(1)
            if x in main_tokens and not NEUTRAL.match(x):
                skin.append(f'HUD 文件引用主窗令牌 {x}: {rel}')
        for m in re.finditer(r"from\s+['\"]\$lib/components/(ui/[^'\"]*|(\w+)\.svelte)['\"]", s):
            name = m.group(2)
            if m.group(1).startswith('ui/') or (name and name in main_comps):
                skin.append(f'HUD 文件引用主窗组件 {m.group(1)}: {rel}')
        if f.endswith(('.svelte', '.css')):
            if HARD_FS.search(s) or HARD_RADIUS.search(s):
                skin.append(f'HUD 文件有裸 px 的 font-size/border-radius（改用 --hud-fs*/--hud-r*）: {rel}')
            if TEXT_PX.search(s):
                skin.append(f'HUD 文件有 text-[Npx]（改用 --hud-fs*）: {rel}')
for name in SPLIT_MAIN:
    s = _read(f'lib/components/{name}.svelte')
    if re.search(r"--hud-|--z-hud|--hit-hud|--shadow-hud|variant\s*=\s*['\"]hud|skin\??:\s*['\"]light['\"]\s*\|\s*['\"]hud|'hud'", s):
        skin.append(f'已拆分的主窗组件仍含 HUD 皮肤: lib/components/{name}.svelte')
for m in skin:
    print(m)
for m in _design:
    print(m)
BASE = os.path.join(os.path.dirname(os.path.abspath(__file__)), 'text-px-baseline.txt')
if '--update-baseline' in sys.argv:
    open(BASE, 'w').write(f'{text_px}\n')
    print(f'text-[Npx] 基线已写为 {text_px}')
base = int(open(BASE).read().strip()) if os.path.exists(BASE) else text_px
over = text_px > base
if over:
    print(f'text-[Npx] 字面量字号 {text_px} 处，超过基线 {base}：新代码请用 text-small/body/title-sm/title/lead/display（app.css @theme 映射）')
elif text_px < base:
    print(f'text-[Npx] 现 {text_px} 处，低于基线 {base}：请跑 python3 scripts/check-tokens.py --update-baseline 收紧基线（只降不升）')
print('OK' if not bad and not banned and not over and not skin and not _design else 'FAIL')
sys.exit(1 if bad or banned or over or skin or _design else 0)
