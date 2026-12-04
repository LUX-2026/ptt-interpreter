#!/usr/bin/env bash
# 票的状态与收口检查（对应 planning 包「票的状态与收口」）。
#
# 用法：bash .harness/packs/planning/scripts/check-ticket-closure.sh [--dir <需求工作区>]
#   默认用 `python3 .harness/harness.py role scratch` 取需求工作区；角色没开时跳过（退出 0）。
#   只查 <需求工作区>/*/issues/*.md。
#
# 判据（命中即报红，退出 1）：
#   1. 票没有 `状态:` 行，或状态词不在「待办 / 进行中 / 阻塞 / 已完成 / 不做」之内；
#   2. 状态为「已完成」的票：缺 `## 验收` 节，或该节下还有未勾的 `- [ ]`；
#   3. 状态为「已完成」或「不做」的票：`## 完成记录` 缺失或没有实际内容
#      （模板里括号包住的提示行不算内容）。
# 退出码：0 通过或跳过；1 有票没收口；2 参数错误。
set -u
export LC_ALL=C

ROOT=$(git rev-parse --show-toplevel 2>/dev/null) || ROOT=$(cd "$(dirname "$0")/../../../.." && pwd)
cd "${ROOT}" || exit 2

SDIR=""
while [ $# -gt 0 ]; do
  case "$1" in
    --dir) SDIR="${2:-}"; shift 2 || { printf '缺 --dir 的值\n' >&2; exit 2; } ;;
    -h|--help) sed -n '2,14p' "$0"; exit 0 ;;
    *) printf '未知参数：%s\n' "$1" >&2; exit 2 ;;
  esac
done

if [ -z "${SDIR}" ]; then
  if ! SDIR=$(python3 .harness/harness.py role scratch 2>/dev/null) || [ -z "${SDIR}" ]; then
    printf 'SKIP 需求工作区角色（scratch）未启用\n'
    exit 0
  fi
fi
SDIR=${SDIR%/}
[ -d "${SDIR}" ] || { printf 'SKIP 没有 %s 目录\n' "${SDIR}"; exit 0; }

LIST="${TMPDIR:-/tmp}/ticket-closure.$$"
trap 'rm -f "${LIST}"' EXIT
find "${SDIR}" -path '*/issues/*.md' -type f 2>/dev/null | sort > "${LIST}"

BAD=0
N=0
bad() { printf '  x %s：%s\n' "$1" "$2"; BAD=$((BAD + 1)); }

# 取某个二级标题下的正文（到下一个二级标题为止，不含标题行）
section() {
  awk -v h="$2" '
    /^## / { inside = (index($0, "## " h) == 1); next }
    inside { print }
  ' "$1"
}

while IFS= read -r f; do
  [ -n "${f}" ] || continue
  N=$((N + 1))
  # 状态行：允许「状态:」「状态：」「**状态**:」
  line=$(grep -m1 -E '^(\*\*)?状态(\*\*)?[[:space:]]*(:|：)' "${f}" || true)
  if [ -z "${line}" ]; then
    bad "${f}" "缺「状态:」行"
    continue
  fi
  state=$(printf '%s\n' "${line}" | sed -E 's/^(\*\*)?状态(\*\*)?[[:space:]]*(:|：)[[:space:]]*//; s/[[:space:]]+$//')
  case "${state}" in
    待办|进行中|阻塞) continue ;;
    已完成|不做) : ;;
    *) bad "${f}" "状态「${state}」不在 待办/进行中/阻塞/已完成/不做 之内"; continue ;;
  esac

  if [ "${state}" = "已完成" ]; then
    if ! grep -qE '^## 验收' "${f}"; then
      bad "${f}" "标了已完成，但缺「## 验收」节"
    else
      open=$(section "${f}" "验收" | grep -cE '^[[:space:]]*[-*][[:space:]]+\[[[:space:]]\]' || true)
      [ "${open:-0}" -gt 0 ] && bad "${f}" "标了已完成，验收还有 ${open} 项没勾"
    fi
  fi

  if ! grep -qE '^## 完成记录' "${f}"; then
    bad "${f}" "标了${state}，但缺「## 完成记录」节"
  else
    body=$(section "${f}" "完成记录" | grep -vE '^[[:space:]]*$' | grep -vE '^[[:space:]]*(（|\().*(）|\))[[:space:]]*$' | grep -c . || true)
    [ "${body:-0}" -lt 1 ] && bad "${f}" "标了${state}，但完成记录是空的"
  fi
done < "${LIST}"

if [ "${BAD}" -eq 0 ]; then
  printf 'PASS 共 %s 张票，状态词合规，完成的票都收口了\n' "${N}"
  exit 0
fi
printf '\nFAIL %s 处问题（共 %s 张票）\n' "${BAD}" "${N}"
exit 1
