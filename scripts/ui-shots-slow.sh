#!/usr/bin/env bash
# 用法: bash scripts/ui-shots-slow.sh [--out <目录>] [--skip-build] [--keep-open] [--pid <PID>] [--wait <秒>] [--env KEY=VALUE]... [--help]
#
# 慢环连拍：用 scripts/e2e-setup.sh --debug 准备测试 app（源码没变会跳过构建），启动后按 PID 用
# scripts/window-shot.sh 逐窗口截真实窗口图。拍的是真实 Tauri 壳、真实窗口尺寸与权限表现。
#   --env  透传覆盖开关（如 PTT_E2E_PERM_OVERRIDE=denied），可重复；只在本次启动生效。
#   --pid  不启动新进程，直接截已运行的测试 app（此时不会替你关掉它）。
#   --wait 等第一个窗口出现的秒数（默认 60）。
# 产物默认 .cache/ui-shots/slow-<时间戳>/（.cache 已被 git 忽略）。只支持 macOS。
# 退出码：0 成功；1 失败；2 用法错误。
set -euo pipefail
. "$(dirname "$0")/lib/common.sh"
OUT=""; SKIP=0; KEEP=0; PID=""; WAIT=60; ENVS=()
while [ $# -gt 0 ]; do
  case "$1" in
    --help|-h) usage; exit 0 ;;
    --out) shift; OUT="${1:-}" ;;
    --skip-build) SKIP=1 ;;
    --keep-open) KEEP=1 ;;
    --pid) shift; PID="${1:-}" ;;
    --wait) shift; WAIT="${1:-}" ;;
    --env) shift; ENVS+=("${1:-}") ;;
    *) usage_err "未知参数：$1" ;;
  esac
  shift
done
case "$PID" in *[!0-9]*) usage_err "--pid 必须是数字" ;; esac
case "$WAIT" in ''|*[!0-9]*) usage_err "--wait 必须是秒数" ;; esac
[ "$(uname -s)" = "Darwin" ] || die "只支持 macOS（当前：$(uname -s)）"
enter_root
need_cmd swift
need_cmd screencapture
[ -n "$OUT" ] || OUT="$PTT_ROOT/.cache/ui-shots/slow-$(date +%Y%m%d-%H%M%S)"
mkdir -p "$OUT"

if [ "$SKIP" = 1 ]; then
  say "按 --skip-build 跳过构建，使用现有测试 app。"
else
  bash "$PTT_ROOT/scripts/e2e-setup.sh" --debug
fi
APP="$PTT_ROOT/.cache/e2e-app/同传箱E2E.app"
[ -d "$APP" ] || die "缺测试 app：${APP}。下一步：bash scripts/e2e-setup.sh --debug"

STARTED=0
if [ -z "$PID" ]; then
  EXE="$(plutil -extract CFBundleExecutable raw -o - "$APP/Contents/Info.plist" 2>/dev/null || true)"
  [ -n "$EXE" ] || die "读不到 CFBundleExecutable：$APP/Contents/Info.plist"
  if [ ${#ENVS[@]} -gt 0 ]; then
    env "${ENVS[@]}" "$APP/Contents/MacOS/$EXE" >/dev/null 2>&1 &
  else
    "$APP/Contents/MacOS/$EXE" >/dev/null 2>&1 &
  fi
  PID=$!
  STARTED=1
fi
cleanup() {
  if [ "$STARTED" = 1 ] && [ "$KEEP" = 0 ]; then
    kill "$PID" 2>/dev/null || true
  fi
}
trap cleanup EXIT

# 等第一个可见窗口出现，再开始连拍。
i=0
while [ "$i" -lt "$WAIT" ]; do
  first="$(bash "$PTT_ROOT/scripts/window-shot.sh" --pid "$PID" --list 2>/dev/null | sed -n '1p')"
  [ -n "$first" ] && break
  sleep 1
  i=$((i + 1))
done
[ "$i" -lt "$WAIT" ] || die "等待 ${WAIT}s 仍没有可见窗口（pid ${PID}）。可先 bash scripts/window-shot.sh --pid ${PID} --list 排查。"

bash "$PTT_ROOT/scripts/window-shot.sh" --pid "$PID" --list | while IFS=$'\t' read -r id _pid _owner name; do
  [ -n "$id" ] || continue
  safe="$(printf '%s' "${name:-window-$id}" | tr -c 'A-Za-z0-9._-' '_' | cut -c1-60)"
  case "$safe" in *[A-Za-z0-9]*) ;; *) safe="window-$id" ;; esac
  bash "$PTT_ROOT/scripts/window-shot.sh" --id "$id" --out "$OUT/${safe}-${id}.png"
done
say "慢环截图完成：$(find "$OUT" -name '*.png' | wc -l | tr -d ' ') 张 → ${OUT}"
printf '%s\n' "$OUT"
