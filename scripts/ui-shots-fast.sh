#!/usr/bin/env bash
# 用法: bash scripts/ui-shots-fast.sh [--out <目录>] [--windows main,panel] [--only voice,toast] [--all-sizes]
#        [--baseline <旧目录>] [--columns N] [--no-grid] [--no-geometry] [--help]
#
# 快环截图：Playwright 打开 vite dev 页面，用页面内 mock（?mock=1 与各覆盖开关）逐窗口、逐场景出 PNG。
# 不编译 Rust、不启动 Tauri，秒级到分钟级；产物默认写 .cache/ui-shots/<时间戳>（.cache 已被 git 忽略）。
# 截图前先跑几何断言（横向溢出 / 文字截断 / 控件出界 / 文字重叠），失败即红；几何按默认视口判定。
# 截完自动拼带标签的宫格图（grids/grid-<窗口>.png）；给 --baseline 时再出改前/改后/红框三栏 Diff，未变跳过。
# 每个窗口只跑它真实会渲染的场景（清单见 apps/desktop/e2e/shots-data.ts）；--windows 选窗口，--only 按场景名子串过滤，
# --all-sizes 额外补每个窗口的最小尺寸。
# 依赖：apps/desktop/node_modules；dev server 由 apps/desktop/playwright.config.ts 自动拉起（1420 端口）。
# 退出码：0 成功；1 失败（含几何断言）；2 用法错误。
set -euo pipefail
. "$(dirname "$0")/lib/common.sh"
OUT=""; WINDOWS=""; ONLY=""; ALL=0; BASELINE=""; COLUMNS=4; GRID=1; GEOM=1
need_val() { [ $# -ge 2 ] || usage_err "$1 需要值"; }
while [ $# -gt 0 ]; do
  case "$1" in
    --help|-h) usage; exit 0 ;;
    --out) need_val "$@"; shift; OUT="$1" ;;
    --windows) need_val "$@"; shift; WINDOWS="$1" ;;
    --only) need_val "$@"; shift; ONLY="$1" ;;
    --all-sizes) ALL=1 ;;
    --baseline) need_val "$@"; shift; BASELINE="$1" ;;
    --columns) need_val "$@"; shift; COLUMNS="$1" ;;
    --no-grid) GRID=0 ;;
    --no-geometry) GEOM=0 ;;
    *) usage_err "未知参数：$1" ;;
  esac
  shift
done
case "$COLUMNS" in ''|*[!0-9]*) usage_err "--columns 必须是正整数" ;; esac
[ "$COLUMNS" -ge 1 ] || usage_err "--columns 必须 ≥ 1"
enter_root
need_cmd pnpm "安装 pnpm 后重试（见 CONTRIBUTING.md「环境要求」）"
need_cmd python3 "安装 Python 3（Diff/宫格与脚本门禁用）"
[ -d apps/desktop/node_modules ] || die "缺 apps/desktop/node_modules。下一步：pnpm -C apps/desktop install"
# 宫格与 Diff 依赖 Pillow；在几何与截图之前先查，避免跑完才失败。--no-grid 且无基线时可跳过。
if [ "$GRID" = 1 ] || [ -n "$BASELINE" ]; then
  python3 -c 'import PIL' 2>/dev/null ||
    die "缺少 Pillow（宫格与 Diff 依赖）。下一步：python3 -m pip install Pillow；或加 --no-grid 跳过宫格"
fi
[ -n "$OUT" ] || OUT="$PTT_ROOT/.cache/ui-shots/$(date +%Y%m%d-%H%M%S)"
mkdir -p "$OUT"
# Playwright 在 apps/desktop 下运行；相对 --out 必须先落成绝对路径，否则产物与统计目录不一致。
OUT="$(cd "$OUT" && pwd)"
if [ "$GEOM" = 1 ]; then
  geom_env=(PTT_GEOM=1)
  [ -n "$WINDOWS" ] && geom_env+=(PTT_GEOM_WINDOWS="$WINDOWS")
  [ -n "$ONLY" ] && geom_env+=(PTT_GEOM_NAMES="$ONLY")
  say "几何断言（溢出 / 截断 / 出界 / 重叠）"
  (cd "$PTT_ROOT/apps/desktop" && env ${geom_env[@]+"${geom_env[@]}"} pnpm exec playwright test e2e/geometry.spec.ts --reporter=line)
fi
export PTT_SHOT=1 PTT_SHOT_DIR="$OUT"
[ -n "$WINDOWS" ] && export PTT_SHOT_WINDOWS="$WINDOWS"
[ -n "$ONLY" ] && export PTT_SHOT_NAMES="$ONLY"
[ "$ALL" = 1 ] && export PTT_SHOT_ALL_SIZES=1
say "批量截图"
(cd "$PTT_ROOT/apps/desktop" && pnpm exec playwright test e2e/shots.spec.ts --reporter=line)
if [ "$GRID" = 1 ] || [ -n "$BASELINE" ]; then
  montage_args=(--columns "$COLUMNS")
  [ "$GRID" = 1 ] || montage_args+=(--no-grid)
  [ -n "$BASELINE" ] && montage_args+=(--baseline "$BASELINE")
  python3 "$PTT_ROOT/scripts/ui-shots-montage.py" "$OUT" ${montage_args[@]+"${montage_args[@]}"}
fi
n="$(find "$OUT" -name '*.png' -not -path '*/grids/*' -not -path '*/diffs/*' | wc -l | tr -d ' ')"
say "快环截图完成：${n} 张 → ${OUT}"
[ "$GRID" = 1 ] && say "宫格：${OUT}/grids；Diff（若给基线）：${OUT}/diffs"
printf '%s\n' "$OUT"
