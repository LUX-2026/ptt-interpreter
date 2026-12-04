#!/usr/bin/env bash
# 合并前后各跑一次项目的全量检查，回答「这次合并有没有引入新的红」。
# 规则：.harness/packs/dispatch/rules/并行车道与合并.md
#
# 用法（在主工作区执行）：
#   MERGE_GATE_CMD='<全量检查命令>' bash .harness/packs/dispatch/scripts/verify-merge.sh --before
#   MERGE_GATE_CMD='<全量检查命令>' bash .harness/packs/dispatch/scripts/verify-merge.sh --after
# 环境变量：
#   MERGE_GATE_CMD       必填。项目规定的全量检查命令（写在项目规则里），用 sh -c 执行
#   MERGE_FAIL_PATTERN   可选。从检查输出里认出「红项」行的扩展正则，
#                        默认 'FAIL|ERROR|✗|✖'；按项目检查工具的输出格式调整
# 基线存在 git 目录里（<git-common-dir>/harness-verify-merge/），不进版本库、不污染工作区。
# 判据：
#   --before 总是退出 0，打印基线提交、检查退出码、红项条数。
#   --after  没有基线时退出 1（不许拿「现在全绿」充当答案）；
#            出现基线里没有的红项退出 1 并列出；基线检查是 0、现在非 0 也退出 1；
#            没有新增红项但检查本身仍非 0（合并前就红）也退出 1，提示先清欠账；
#            只有无新增红项且检查退出 0 才退出 0。
# 写法：不用 bash 4+ 语法，变量一律 ${var}；不改工作区任何文件。
set -u
export LC_ALL=C

case "${1:-}" in
  --before) MODE=before ;;
  --after)  MODE=after ;;
  -h|--help) sed -n '2,19p' "$0"; exit 0 ;;
  *) echo "必须给 --before 或 --after（--help 看用法）" >&2; exit 2 ;;
esac

[ -n "${MERGE_GATE_CMD:-}" ] || {
  echo "没有 MERGE_GATE_CMD：先在项目规则里找到全量检查命令，再用 MERGE_GATE_CMD='<命令>' 传进来" >&2
  exit 2
}
PATTERN="${MERGE_FAIL_PATTERN:-FAIL|ERROR|✗|✖}"

ROOT=$(git rev-parse --show-toplevel 2>/dev/null) || { echo "不在 git 仓里" >&2; exit 2; }
cd "${ROOT}" || exit 2
GITDIR=$(git rev-parse --git-common-dir 2>/dev/null) || exit 2
case "${GITDIR}" in
  /*) : ;;
  *)  GITDIR="${ROOT}/${GITDIR}" ;;
esac
STORE="${GITDIR}/harness-verify-merge"
BASE_META="${STORE}/base.meta"
BASE_RED="${STORE}/base.red"
LOG="${STORE}/gate.log"
NOW_RED="${STORE}/now.red"
mkdir -p "${STORE}" || exit 2

run_gate() {
  sh -c "${MERGE_GATE_CMD}" >"${LOG}" 2>&1
  GATE_CODE=$?
  grep -E "${PATTERN}" "${LOG}" 2>/dev/null | sed 's/[[:space:]]*$//' | sort -u >"$1"
}

count_lines() {
  grep -c . "$1" 2>/dev/null || true
}

if [ "${MODE}" = "before" ]; then
  run_gate "${BASE_RED}"
  rev=$(git rev-parse --short HEAD 2>/dev/null || echo "无提交")
  printf 'rev=%s\ngate_exit=%s\n' "${rev}" "${GATE_CODE}" >"${BASE_META}"
  echo "已记基线：${rev}（检查退出码 ${GATE_CODE}，红项 $(count_lines "${BASE_RED}") 条）"
  echo "检查输出：${LOG}"
  exit 0
fi

[ -f "${BASE_META}" ] && [ -f "${BASE_RED}" ] || {
  echo "没有基线：合并前先跑 --before（拒绝用当前状态充当基线）" >&2
  exit 1
}

run_gate "${NOW_RED}"
echo "基线：$(sed -n 's/^rev=//p' "${BASE_META}")（当时检查退出码 $(sed -n 's/^gate_exit=//p' "${BASE_META}")）"
echo "当前检查退出码：${GATE_CODE}，红项 $(count_lines "${NOW_RED}") 条"
echo "检查输出：${LOG}"

NEW=$(comm -13 "${BASE_RED}" "${NOW_RED}")
if [ -n "${NEW}" ]; then
  echo ""
  echo "合并引入了新的红项："
  echo "${NEW}"
  echo ""
  echo "处置：退回那条车道或当场修，修完再跑 --after"
  exit 1
fi

BASE_CODE=$(sed -n 's/^gate_exit=//p' "${BASE_META}")
if [ "${BASE_CODE}" = "0" ] && [ "${GATE_CODE}" -ne 0 ]; then
  echo ""
  echo "合并前检查是 0，合并后变成 ${GATE_CODE}，但输出里没有匹配 MERGE_FAIL_PATTERN 的行："
  tail -n 20 "${LOG}"
  echo ""
  echo "处置：看 ${LOG} 找出失败项；必要时调整 MERGE_FAIL_PATTERN"
  exit 1
fi

echo "没有新增红项"
if [ "${GATE_CODE}" -ne 0 ]; then
  echo "但检查本身仍不是 0（合并前就红）：先清掉历史欠账，或在项目规则里登记豁免" >&2
  exit 1
fi
echo "PASS 合并干净"
exit 0
