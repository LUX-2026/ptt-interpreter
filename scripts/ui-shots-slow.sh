#!/usr/bin/env bash
# 用法: bash scripts/ui-shots-slow.sh [--out <目录>] [--skip-build] [--keep-open] [--pid <PID>] [--wait <秒>] [--all] [--window <名字片段>] [--env KEY=VALUE]... [--help]
#
# 慢环接线图：用 scripts/e2e-setup.sh --debug 准备测试 app（源码没变会跳过构建），启动后按 PID 用
# scripts/window-shot.sh 截 1 张真实窗口图（默认第一个可见窗口）。拍的是真实 Tauri 壳、真实窗口尺寸与权限表现；
# 需要全部窗口时加 --all，或 --window <名字片段> 指定窗口。
#   --env  透传覆盖开关（如 PTT_E2E_PERM_OVERRIDE=denied），可重复；只在本次启动生效。启动时总会带上 PTT_E2E=1，
#          否则覆盖开关不生效（见 apps/desktop/e2e/README.md「H9」）。
#   --pid  不启动新进程，直接截已运行的测试 app（此时不会构建，也不会替你关掉它）。
#   --wait 等第一个窗口出现的秒数（默认 60）。
#   --all  截全部可见窗口；--window 只截窗口名包含该片段的窗口（可重复出现时取第一个）。
# 产物默认 .cache/ui-shots/slow-<时间戳>/（.cache 已被 git 忽略）。只支持 macOS。
# 退出码：0 成功；1 失败；2 用法错误。
set -euo pipefail
. "$(dirname "$0")/lib/common.sh"
OUT=""; SKIP=0; KEEP=0; PID=""; WAIT=60; ALL=0; WINDOW=""; ENVS=()
need_val() { [ $# -ge 2 ] || usage_err "$1 需要值"; }
while [ $# -gt 0 ]; do
  case "$1" in
    --help|-h) usage; exit 0 ;;
    --out) need_val "$@"; shift; OUT="$1" ;;
    --skip-build) SKIP=1 ;;
    --keep-open) KEEP=1 ;;
    --pid) need_val "$@"; shift; PID="$1" ;;
    --wait) need_val "$@"; shift; WAIT="$1" ;;
    --all) ALL=1 ;;
    --window) need_val "$@"; shift; WINDOW="$1" ;;
    --env) need_val "$@"; shift; ENVS+=("$1") ;;
    *) usage_err "未知参数：$1" ;;
  esac
  shift
done
case "$PID" in *[!0-9]*) usage_err "--pid 必须是数字" ;; esac
# window-shot.sh 用 0 表示「不过滤 PID」，会截到别的应用；显式 --pid 0 拒绝。
[ -z "$PID" ] || [ "$PID" -gt 0 ] || usage_err "--pid 必须大于 0"
case "$WAIT" in ''|*[!0-9]*) usage_err "--wait 必须是秒数" ;; esac
[ "$(uname -s)" = "Darwin" ] || die "只支持 macOS（当前：$(uname -s)）"
enter_root
need_cmd swift
need_cmd screencapture
[ -n "$OUT" ] || OUT="$PTT_ROOT/.cache/ui-shots/slow-$(date +%Y%m%d-%H%M%S)"
mkdir -p "$OUT"

STARTED=0
# 用一个函数包住退出清理：_ptt_exit 仍由本 trap 调用，临时目录等 register_cleanup 契约不受影响。
cleanup_app() {
  local rc=$?
  if [ "$STARTED" = 1 ] && [ "$KEEP" = 0 ]; then
    kill "$PID" 2>/dev/null || true
  fi
  return "$rc"
}
trap 'cleanup_app; _ptt_exit' EXIT

if [ -z "$PID" ]; then
  if [ "$SKIP" = 1 ]; then
    say "按 --skip-build 跳过构建，使用现有测试 app。"
  else
    bash "$PTT_ROOT/scripts/e2e-setup.sh" --debug
  fi
  APP="$PTT_ROOT/.cache/e2e-app/同传箱E2E.app"
  [ -d "$APP" ] || die "缺测试 app：${APP}。下一步：bash scripts/e2e-setup.sh --debug"
  EXE="$(plutil -extract CFBundleExecutable raw -o - "$APP/Contents/Info.plist" 2>/dev/null || true)"
  [ -n "$EXE" ] || die "读不到 CFBundleExecutable：${APP}/Contents/Info.plist"
  # PTT_E2E=1 是覆盖开关生效的前提；调用方重复传时以调用方为准。
  has_e2e=0
  for e in ${ENVS[@]+"${ENVS[@]}"}; do
    case "$e" in PTT_E2E=*) has_e2e=1 ;; esac
  done
  if [ "$has_e2e" = 1 ]; then
    env ${ENVS[@]+"${ENVS[@]}"} "$APP/Contents/MacOS/$EXE" >/dev/null 2>&1 &
  else
    env PTT_E2E=1 ${ENVS[@]+"${ENVS[@]}"} "$APP/Contents/MacOS/$EXE" >/dev/null 2>&1 &
  fi
  PID=$!
  STARTED=1
fi

# 等第一个可见窗口出现，再开始连拍；app 提前退出时立刻报错。
i=0
while [ "$i" -lt "$WAIT" ]; do
  first="$(bash "$PTT_ROOT/scripts/window-shot.sh" --pid "$PID" --list 2>/dev/null | sed -n '1p')"
  [ -n "$first" ] && break
  kill -0 "$PID" 2>/dev/null || die "测试 app 已退出（pid ${PID}），没有可截的窗口。"
  sleep 1
  i=$((i + 1))
done
[ "$i" -lt "$WAIT" ] || die "等待 ${WAIT}s 仍没有可见窗口（pid ${PID}）。可先 bash scripts/window-shot.sh --pid ${PID} --list 排查。"

CAPTURED=0
while IFS=$'\t' read -r id _pid _owner name; do
  [ -n "$id" ] || continue
  if [ "$ALL" = 0 ]; then
    if [ -n "$WINDOW" ]; then
      case "${name:-}" in *"$WINDOW"*) ;; *) continue ;; esac
    elif [ "$CAPTURED" -gt 0 ]; then
      break
    fi
  fi
  safe="$(printf '%s' "${name:-window-$id}" | tr -c 'A-Za-z0-9._-' '_' | cut -c1-60)"
  case "$safe" in *[A-Za-z0-9]*) ;; *) safe="window" ;; esac
  bash "$PTT_ROOT/scripts/window-shot.sh" --id "$id" --out "$OUT/${safe}-${id}.png"
  CAPTURED=$((CAPTURED + 1))
done < <(bash "$PTT_ROOT/scripts/window-shot.sh" --pid "$PID" --list)
# 只认本次实际拍到的张数：复用输出目录时，旧图不能掩盖「窗口在列举后关掉」的失败。
[ "$CAPTURED" -gt 0 ] || die "本次没有截到任何窗口（pid ${PID}）。下一步：bash scripts/window-shot.sh --pid ${PID} --list 确认窗口仍在。"
say "慢环接线图完成：${CAPTURED} 张 → ${OUT}"
printf '%s\n' "$OUT"
