#!/usr/bin/env bash
# 把早于某天的追加型记录整份移进归档，原文不改。
# 规则：.harness/packs/docs/rules/四类文档与生老病死.md
#
# 用法：
#   bash .harness/packs/docs/scripts/archive-doc.sh --before YYYY-MM-DD           # 只列出会动什么（默认）
#   bash .harness/packs/docs/scripts/archive-doc.sh --before YYYY-MM-DD --apply   # 真的移动
# 处理哪些（位置都由 python3 .harness/harness.py role <角色> 给出，没开的角色跳过）：
#   changelog、review-log 下的日期目录 <YYYY-MM-DD>/
#   research-notes 下的日期前缀文件 <YYYY-MM-DD>-<主题>.md
#   必删型（backlog、frictions、traps、open-questions）不归档——它们解决即删。
# 移到哪：<archive 角色>/<今天>/<来源角色>/<原名>；目标已存在就拒绝，不覆盖。
#   归档入口页（<archive>/README.md）最后一行是表格行时，自动追加登记行；否则打印出来让人补。
# 判据：--apply 后，来源目录里不再有早于该日期的条目，归档目录里一一对应；
#   归档角色没开时退出 3（没开归档就直接删，靠 git 留历史，本脚本不代劳）；
#   参数错误退出 2；有任一条移动失败退出 1。
# 写法：不用 bash 4+ 语法，变量一律 ${var}。
set -u
export LC_ALL=C

CUTOFF=""
APPLY=0
while [ "$#" -gt 0 ]; do
  case "${1}" in
    --before) CUTOFF="${2:-}"; shift 2 || shift ;;
    --apply) APPLY=1; shift ;;
    --dry-run) APPLY=0; shift ;;
    -h|--help) sed -n '2,17p' "$0"; exit 0 ;;
    *) echo "未知参数：${1}" >&2; exit 2 ;;
  esac
done

case "${CUTOFF}" in
  [0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]) : ;;
  *) echo "必须给 --before YYYY-MM-DD" >&2; exit 2 ;;
esac

ROOT=$(git rev-parse --show-toplevel 2>/dev/null || pwd)
cd "${ROOT}" || exit 2
[ -f .harness/harness.py ] || { echo "找不到 .harness/harness.py（harness 没装好？）" >&2; exit 2; }

role_path() {
  python3 .harness/harness.py role "$1" 2>/dev/null
}

ARCH=$(role_path archive) || {
  echo "归档角色在本仓没开：过期记录直接删，靠 git 留历史；本脚本不处理" >&2
  exit 3
}
ARCH="${ARCH%/}"
TODAY=$(date +%Y-%m-%d)
DEST_ROOT="${ARCH}/${TODAY}"

N=0
FAIL=0
REGISTER=""

move_one() {
  # $1 = 来源路径，$2 = 来源角色
  src="$1"; role="$2"
  dst="${DEST_ROOT}/${role}/$(basename "${src}")"
  N=$((N + 1))
  if [ "${APPLY}" -eq 0 ]; then
    echo "[只列出] ${src} → ${dst}"
    return 0
  fi
  if [ -e "${dst}" ]; then
    echo "  ✗ 目标已存在，跳过：${dst}" >&2
    FAIL=$((FAIL + 1))
    return 0
  fi
  if mkdir -p "$(dirname "${dst}")" && mv "${src}" "${dst}"; then
    echo "归档 ${src} → ${dst}"
    REGISTER="${REGISTER}| ${TODAY} | ${src} | 过期（早于 ${CUTOFF}），移到 ${dst} |
"
  else
    echo "  ✗ 移动失败：${src}" >&2
    FAIL=$((FAIL + 1))
  fi
}

is_date() {
  case "$1" in
    [0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]) return 0 ;;
  esac
  return 1
}

for role in changelog review-log; do
  p=$(role_path "${role}") || { echo "（${role} 没开，跳过）"; continue; }
  p="${p%/}"
  [ -d "${p}" ] || continue
  for d in "${p}"/*/; do
    [ -d "${d}" ] || continue
    d="${d%/}"
    name=$(basename "${d}")
    is_date "${name}" || continue
    if [ "${name}" \< "${CUTOFF}" ]; then move_one "${d}" "${role}"; fi
  done
done

p=$(role_path research-notes) || p=""
if [ -n "${p}" ] && [ -d "${p%/}" ]; then
  p="${p%/}"
  for f in "${p}"/*.md; do
    [ -f "${f}" ] || continue
    name=$(basename "${f}")
    d=$(printf '%s' "${name}" | cut -c1-10)
    is_date "${d}" || continue
    if [ "${d}" \< "${CUTOFF}" ]; then move_one "${f}" research-notes; fi
  done
else
  echo "（research-notes 没开或不存在，跳过）"
fi

echo ""
echo "共 ${N} 条早于 ${CUTOFF}"

if [ "${APPLY}" -eq 1 ] && [ -n "${REGISTER}" ]; then
  idx="${ARCH}/README.md"
  last=$( [ -f "${idx}" ] && grep -v '^[[:space:]]*$' "${idx}" | tail -1 )
  case "${last}" in
    '|'*) printf '%s' "${REGISTER}" >>"${idx}"; echo "已在 ${idx} 登记" ;;
    *) echo "请在归档入口页登记以下几行："; printf '%s' "${REGISTER}" ;;
  esac
fi

[ "${APPLY}" -eq 1 ] || echo "这只是列出，加 --apply 才移动"
[ "${FAIL}" -eq 0 ] || exit 1
exit 0
