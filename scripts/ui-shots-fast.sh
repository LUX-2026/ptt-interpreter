#!/usr/bin/env bash
# 用法: bash scripts/ui-shots-fast.sh [--out <目录>] [--windows main,panel] [--only voice,toast] [--all-sizes] [--help]
#
# 快环批量截图：Playwright 打开 vite dev 页面，用页面内 mock（?mock=1 与各覆盖开关）逐窗口、逐场景出 PNG。
# 不编译 Rust、不启动 Tauri，秒级到分钟级；产物默认写 .cache/ui-shots/<时间戳>（.cache 已被 git 忽略）。
# 每个窗口只跑它真实会渲染的场景（清单见 apps/desktop/e2e/shots.spec.ts）；--windows 选窗口，--only 按场景名子串过滤，
# --all-sizes 额外补每个窗口的最小尺寸。
# 依赖：apps/desktop/node_modules；dev server 由 apps/desktop/playwright.config.ts 自动拉起（1420 端口）。
# 退出码：0 成功；1 失败；2 用法错误。
set -euo pipefail
. "$(dirname "$0")/lib/common.sh"
OUT=""; WINDOWS=""; ONLY=""; ALL=0
need_val() { [ $# -ge 2 ] || usage_err "$1 需要值"; }
while [ $# -gt 0 ]; do
  case "$1" in
    --help|-h) usage; exit 0 ;;
    --out) need_val "$@"; shift; OUT="$1" ;;
    --windows) need_val "$@"; shift; WINDOWS="$1" ;;
    --only) need_val "$@"; shift; ONLY="$1" ;;
    --all-sizes) ALL=1 ;;
    *) usage_err "未知参数：$1" ;;
  esac
  shift
done
enter_root
need_cmd pnpm "安装 pnpm 后重试（见 CONTRIBUTING.md「环境要求」）"
[ -d apps/desktop/node_modules ] || die "缺 apps/desktop/node_modules。下一步：pnpm -C apps/desktop install"
[ -n "$OUT" ] || OUT="$PTT_ROOT/.cache/ui-shots/$(date +%Y%m%d-%H%M%S)"
mkdir -p "$OUT"
# Playwright 在 apps/desktop 下运行；相对 --out 必须先落成绝对路径，否则产物与统计目录不一致。
OUT="$(cd "$OUT" && pwd)"
export PTT_SHOT=1 PTT_SHOT_DIR="$OUT"
[ -n "$WINDOWS" ] && export PTT_SHOT_WINDOWS="$WINDOWS"
[ -n "$ONLY" ] && export PTT_SHOT_NAMES="$ONLY"
[ "$ALL" = 1 ] && export PTT_SHOT_ALL_SIZES=1
(cd "$PTT_ROOT/apps/desktop" && pnpm exec playwright test e2e/shots.spec.ts --reporter=line)
n="$(find "$OUT" -name '*.png' | wc -l | tr -d ' ')"
say "快环截图完成：${n} 张 → ${OUT}"
printf '%s\n' "$OUT"
