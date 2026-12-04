#!/usr/bin/env bash
# 含糊话检查：在各文档角色的实际位置里找禁用词。
# 规则：.harness/packs/docs/rules/写结论不写叙事.md
#
# 用法：bash .harness/packs/docs/scripts/check-terms.sh
# 禁用词表（一行 `词|理由`，# 开头是注释），按顺序取第一个存在的：
#   1. 环境变量 TERMINOLOGY_FILE 指定的文件
#   2. 项目规则目录下的 terminology.txt（目录由 python3 .harness/harness.py role repo-rules 给出）
#   3. 本包示例表 .harness/packs/docs/templates/terminology.txt
# 扫哪里：下列角色中本仓开着的（harness.py role 取位置，没开的跳过），只看 .md：
#   state glossary requirements architecture decisions adr open-questions backlog
#   traps frictions research-notes review-log changelog design
#   repo-rules（规则要拿这些词当反例）和 archive（只读）不扫。
# 判据：命中任一词退出 1，逐条打印「文件:行号 词（理由）」；表里某行没写理由也算失败；
#       没有命中退出 0；找不到 .harness/harness.py 退出 2。
# 写法：不用 bash 4+ 语法，变量一律 ${var}。
set -u
export LC_ALL=C

case "${1:-}" in
  -h|--help) sed -n '2,16p' "$0"; exit 0 ;;
esac

ROOT=$(git rev-parse --show-toplevel 2>/dev/null || pwd)
cd "${ROOT}" || exit 2
[ -f .harness/harness.py ] || { echo "找不到 .harness/harness.py（harness 没装好？）" >&2; exit 2; }

role_path() {
  python3 .harness/harness.py role "$1" 2>/dev/null
}

LIST=""
if [ -n "${TERMINOLOGY_FILE:-}" ]; then
  LIST="${TERMINOLOGY_FILE}"
else
  rr=$(role_path repo-rules) || rr=""
  if [ -n "${rr}" ] && [ -f "${rr%/}/terminology.txt" ]; then
    LIST="${rr%/}/terminology.txt"
  else
    LIST=".harness/packs/docs/templates/terminology.txt"
  fi
fi
[ -f "${LIST}" ] || { echo "禁用词表不存在：${LIST}" >&2; exit 2; }
echo "禁用词表：${LIST}"

TARGETS=""
for r in state glossary requirements architecture decisions adr open-questions backlog \
         traps frictions research-notes review-log changelog design; do
  p=$(role_path "${r}") || continue
  [ -n "${p}" ] || continue
  [ -e "${p}" ] || continue
  TARGETS="${TARGETS}${p}
"
done
if [ -z "${TARGETS}" ]; then
  echo "  ok 没有开着且存在的文档角色，跳过"
  exit 0
fi

search() {
  # $1 = 词；在每个目标里找，输出 文件:行号:内容
  printf '%s' "${TARGETS}" | while IFS= read -r t; do
    [ -n "${t}" ] || continue
    if [ -d "${t}" ]; then
      grep -rnF --include='*.md' -- "$1" "${t}" 2>/dev/null
    else
      case "${t}" in
        *.md) grep -nF -- "$1" "${t}" 2>/dev/null | sed "s|^|${t}:|" ;;
      esac
    fi
  done
}

BAD=0
while IFS='|' read -r term reason; do
  [ -n "${term}" ] || continue
  case "${term}" in '#'*) continue ;; esac
  if [ -z "${reason}" ]; then
    echo "  ✗ 禁用词表里「${term}」没写理由"
    BAD=$((BAD + 1))
    continue
  fi
  hits=$(search "${term}")
  if [ -n "${hits}" ]; then
    while IFS=: read -r f ln rest; do
      [ -n "${f}" ] || continue
      echo "  ✗ ${f}:${ln} 用了「${term}」（${reason}）"
      BAD=$((BAD + 1))
    done <<HITS
${hits}
HITS
  fi
done < "${LIST}"

if [ "${BAD}" -eq 0 ]; then
  echo "  ok 没有含糊话"
  exit 0
fi
echo ""
echo "FAIL ${BAD} 处"
exit 1
