#!/usr/bin/env bash
# 给一类记录出一个没人用过的编号（沿用已有的前缀与位数）。
# 规则：.harness/packs/docs/rules/文档格式与模板.md
#
# 用法：
#   bash .harness/packs/docs/scripts/next-id.sh <目录> [前缀]
#   bash .harness/packs/docs/scripts/next-id.sh --role <文档角色> [前缀]
# 例：
#   bash .harness/packs/docs/scripts/next-id.sh --role traps          →  004
#   bash .harness/packs/docs/scripts/next-id.sh --role frictions F-   →  F-012
# 说明：在目录下递归找文件名形如「<前缀><数字>-…」的 .md，取最大号 +1；
#       传角色根目录，号就在整个角色里唯一（不按日期目录各自重来）。
#       --role 用 python3 .harness/harness.py role <角色> 取实际位置；角色没开时退出 3。
# 判据：编号一律由本脚本给出，不手选、不估号、不沿用记忆里的号。
# 写法：不用 bash 4+ 语法，变量一律 ${var}。
set -u
export LC_ALL=C

case "${1:-}" in
  -h|--help|"") sed -n '2,15p' "$0"; [ -n "${1:-}" ] && exit 0; exit 2 ;;
esac

if [ "${1}" = "--role" ]; then
  ROLE="${2:-}"
  [ -n "${ROLE}" ] || { echo "--role 后面要给角色名" >&2; exit 2; }
  ROOT=$(git rev-parse --show-toplevel 2>/dev/null || pwd)
  [ -f "${ROOT}/.harness/harness.py" ] || { echo "找不到 ${ROOT}/.harness/harness.py，改用目录参数" >&2; exit 2; }
  DIR=$(cd "${ROOT}" && python3 .harness/harness.py role "${ROLE}" 2>/dev/null) || {
    echo "文档角色「${ROLE}」在本仓没开，不出号" >&2; exit 3;
  }
  case "${DIR}" in /*) : ;; *) DIR="${ROOT}/${DIR}" ;; esac
  PREFIX="${3:-}"
else
  DIR="${1}"
  PREFIX="${2:-}"
fi

[ -d "${DIR}" ] || { echo "目录不存在：${DIR}（第一条记录先建目录）" >&2; exit 2; }

MAX=$(find "${DIR}" -type f -name '*.md' 2>/dev/null \
        | sed 's|.*/||' \
        | sed -n "s/^${PREFIX}\([0-9][0-9]*\)-.*/\1/p" \
        | sort -n \
        | tail -1)
W=${#MAX}
[ "${W}" -ge 3 ] || W=3
NEXT=$((10#${MAX:-0} + 1))
printf "%s%0${W}d\n" "${PREFIX}" "${NEXT}"
