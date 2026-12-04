#!/usr/bin/env bash
# 红线里机器能查的部分：脚本里的危险 git 写法、残留 stash、冲突残留文件、过程目录进了版本库。
# 用法：bash .harness/core/scripts/check-agent-violations.sh [--script-only] [脚本目录...]
#   默认扫描 scripts/、.githooks/、.husky/、.harness/ 下的 shell 脚本；可追加目录。
# 判据：命中即退出 1，并打印文件与行号。行内带「# allow-danger」注释的豁免。
set -u
export LC_ALL=C

ROOT=$(git rev-parse --show-toplevel 2>/dev/null) || ROOT=$(cd "$(dirname "$0")/../../.." && pwd)
cd "${ROOT}" || exit 1

SCRIPT_ONLY=0
DIRS="scripts .githooks .husky .harness"
for a in "$@"; do
  case "${a}" in
    -h|--help) sed -n '2,5p' "$0"; exit 0 ;;
    --script-only) SCRIPT_ONLY=1 ;;
    *) DIRS="${DIRS} ${a}" ;;
  esac
done

BAD=0
hit() { printf '  ✗ %s\n' "$1"; BAD=$((BAD + 1)); }

PATTERN='git[[:space:]]+(add[[:space:]]+(-A|--all|\.)([[:space:]]|$)|stash([[:space:]]|$)|reset[[:space:]]+--hard|clean[[:space:]]+-[a-zA-Z]*f|push[[:space:]].*(--force([[:space:]]|$)|-f([[:space:]]|$)))'

# 1) 脚本里的危险写法
for d in ${DIRS}; do
  [ -d "${d}" ] || continue
  find "${d}" -type f \( -name '*.sh' -o -name 'pre-commit' -o -name 'pre-push' -o -name 'commit-msg' \) 2>/dev/null
done | sort -u > "${TMPDIR:-/tmp}/cav.$$"
while IFS= read -r f; do
  case "${f}" in *check-agent-violations.sh) continue ;; esac
  grep -nE "${PATTERN}" "${f}" 2>/dev/null | while IFS= read -r line; do
    case "${line}" in *allow-danger*) continue ;; esac
    printf '%s:%s\n' "${f}" "${line}"
  done
done < "${TMPDIR:-/tmp}/cav.$$" > "${TMPDIR:-/tmp}/cav-hits.$$"
rm -f "${TMPDIR:-/tmp}/cav.$$"
while IFS= read -r h; do
  hit "危险 git 写法：${h}"
done < "${TMPDIR:-/tmp}/cav-hits.$$"
rm -f "${TMPDIR:-/tmp}/cav-hits.$$"

if [ "${SCRIPT_ONLY}" = "0" ] && git rev-parse --is-inside-work-tree >/dev/null 2>&1; then
  # 2) 残留 stash
  n=$(git stash list 2>/dev/null | wc -l | tr -d ' ')
  [ "${n}" != "0" ] && hit "还有 ${n} 条 stash 没处理"
  # 3) 冲突残留文件（只看未被忽略的）
  for f in $(git ls-files --others --exclude-standard -- '*.orig' '*.rej' 2>/dev/null | head -5); do
    hit "冲突残留文件：${f}"
  done
  # 4) 需求工作区进了版本库
  SCRATCH=$(python3 .harness/harness.py role scratch 2>/dev/null || true)
  if [ -n "${SCRATCH}" ]; then
    SCRATCH=${SCRATCH%/}
    c=$(git ls-files -- "${SCRATCH}/" 2>/dev/null | grep -v -e '/README.md$' -e '/.gitignore$' | grep -vc '^$' || true)
    [ "${c:-0}" != "0" ] && hit "需求工作区 ${SCRATCH}/ 有 ${c} 个文件进了版本库（它只留在本地）"
  fi
fi

if [ "${BAD}" -eq 0 ]; then printf '  ok 无违规痕迹\n'; exit 0; fi
printf '\nFAIL %s 处\n' "${BAD}"; exit 1
