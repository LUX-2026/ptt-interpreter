#!/usr/bin/env bash
# 在指定目录里跑一条命令：限时、落日志、终端只回显末尾，给 worktree 里的 agent 与长命令用。
# 用法: bash scripts/wt-run.sh [--timeout 秒] [--log 绝对路径] [--tail N] <绝对目录> <命令> [参数…]
#   <绝对目录>  命令的工作目录（worktree 根、apps/desktop 等）
#   --timeout   超时秒数；超时退出 124（macOS 无 timeout 时用 perl 兜底）
#   --log       完整输出写文件，终端只打印末尾 N 行（默认 20）与退出码
#   --tail      配合 --log 的末尾行数
# 额外环境：UTF-8 locale、~/.cargo/env（若存在）、关闭 pnpm 依赖检查。
# 退出码：被执行命令的退出码；124 超时；2 用法错误。
set -euo pipefail
# shellcheck disable=SC1091
. "$(dirname "$0")/lib/common.sh"

TMO=""
LOG=""
TAILN=20
while [ $# -gt 0 ]; do
  case "$1" in
    --help|-h) usage; exit 0 ;;
    --timeout)
      shift
      [ $# -gt 0 ] || usage_err "--timeout 需要秒数"
      TMO="$1"
      ;;
    --log)
      shift
      [ $# -gt 0 ] || usage_err "--log 需要文件路径"
      LOG="$1"
      ;;
    --tail)
      shift
      [ $# -gt 0 ] || usage_err "--tail 需要行数"
      TAILN="$1"
      ;;
    --) shift; break ;;
    -*) usage_err "未知参数：$1" ;;
    *) break ;;
  esac
  shift
done

[ $# -ge 2 ] || usage_err "需要 <绝对目录> 与 <命令>"
DIR="$1"
shift
case "$DIR" in /*) ;; *) usage_err "目录必须是绝对路径：${DIR}" ;; esac
[ -d "$DIR" ] || usage_err "目录不存在：${DIR}"
case "$TMO" in ''|*[!0-9]*) [ -z "$TMO" ] || usage_err "--timeout 须为正整数秒" ;; esac
case "$TAILN" in ''|*[!0-9]*) usage_err "--tail 须为整数" ;; esac
case "$LOG" in ''|/*) ;; *) usage_err "--log 须为绝对路径：${LOG}" ;; esac

ensure_utf8_locale
# shellcheck disable=SC1091
[ -f "${HOME}/.cargo/env" ] && . "${HOME}/.cargo/env" || true
export npm_config_verify_deps_before_run=false
export pnpm_config_verify_deps_before_run=false

cd "$DIR" || die "无法进入 ${DIR}"

rc=0
if [ -n "${LOG}" ]; then
  mkdir -p "$(dirname "${LOG}")"
  if [ -n "${TMO}" ]; then
    with_timeout "${TMO}" "$@" > "${LOG}" 2>&1 </dev/null || rc=$?
  else
    "$@" > "${LOG}" 2>&1 </dev/null || rc=$?
  fi
  tail -n "${TAILN}" "${LOG}" || true
  say "wt-run：退出码 ${rc}；完整输出：${LOG}"
else
  if [ -n "${TMO}" ]; then
    with_timeout "${TMO}" "$@" </dev/null || rc=$?
  else
    "$@" </dev/null || rc=$?
  fi
fi
exit "${rc}"
