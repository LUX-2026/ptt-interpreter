#!/usr/bin/env bash
# 发版前置检查（release 包「发版七步」第 4 步）。只读，不改任何文件。
#
# 用法（在仓库任意目录执行均可）：
#   bash .harness/packs/release/scripts/preflight.sh --gate "<项目全量检查命令>" [--delivered <需求目录名>]...
#
#   --gate CMD        项目规定的全量检查命令（见 {role:repo-rules}），用 bash -c 执行。必填。
#   --delivered NAME  本次已交付的需求目录名（需求工作区下的一级目录名），可重复。
#                     只检查这些目录已被清掉；其他进行中的需求目录不阻塞发版。
#   -h, --help        打印本说明。
#   环境变量 PREFLIGHT_TIMEOUT：全量检查的超时秒数，默认 1800。
#
# 检查项与判据：
#   1. 全量检查：--gate 命令退出码为 0。未给出、失败、超时都算不过；超时单独报。
#   2. 变更记录：changelog 角色已启用时，自上一个 git 标签以来该位置有新增或改动
#      （没有任何标签时，要求至少已有一条记录）。角色未启用则跳过并说明。
#   3. 需求工作区：--delivered 点名的目录在需求工作区（scratch 角色）下已不存在。
#      其余目录只列出，不算失败。角色未启用则跳过并说明。
#   4. git 工作区：没有未提交改动。
# 退出码：0 可发；1 有检查项不过；2 用法错误或不在仓库内。
#
# 文档位置一律用 `python3 .harness/harness.py role <角色>` 取，不写死路径。
# 按 POSIX sh / bash 3.2 最低公分母编写（可移植性约束）：变量写 ${var}，不用 bash 4+ 语法。
set -uo pipefail
export LC_ALL=C

usage() { sed -n '2,23p' "$0" | sed 's/^# \{0,1\}//'; }

GATE=""
DELIVERED=""
while [ $# -gt 0 ]; do
  case "$1" in
    --gate)
      [ $# -ge 2 ] || { echo "--gate 缺少命令" >&2; exit 2; }
      GATE="$2"; shift 2 ;;
    --delivered)
      [ $# -ge 2 ] || { echo "--delivered 缺少目录名" >&2; exit 2; }
      case "$2" in
        ""|*/*|.|..) echo "--delivered 只接受一级目录名，收到：$2" >&2; exit 2 ;;
      esac
      DELIVERED="${DELIVERED}$2
"
      shift 2 ;;
    -h|--help) usage; exit 0 ;;
    *) echo "未知参数：$1（见 --help）" >&2; exit 2 ;;
  esac
done

SCRIPT_DIR=$(cd "$(dirname "$0")" && pwd) || exit 2
ROOT=$(cd "${SCRIPT_DIR}/../../../.." && pwd) || exit 2
if [ ! -d "${ROOT}/.harness" ]; then
  echo "找不到 ${ROOT}/.harness：脚本应位于 .harness/packs/release/scripts/ 下" >&2
  exit 2
fi
cd "${ROOT}" || exit 2
if ! git rev-parse --is-inside-work-tree >/dev/null 2>&1; then
  echo "${ROOT} 不是 git 仓库" >&2
  exit 2
fi

FAIL=0
START=$(date +%s)
bad()  { printf '✗ %s\n' "$1"; FAIL=$((FAIL + 1)); }
ok()   { printf '✓ %s\n' "$1"; }
note() { printf '· %s\n' "$1"; }

# 取文档角色位置；角色未启用或 harness.py 不可用时返回非 0。
role_path() {
  _p=$(python3 .harness/harness.py role "$1" 2>/dev/null) || return 1
  [ -n "${_p}" ] || return 1
  printf '%s\n' "${_p%/}"
}

echo "== 1. 项目全量检查"
if [ -z "${GATE}" ]; then
  bad "没有给出 --gate：发版前必须跑项目规定的全量检查（命令见 {role:repo-rules}）"
else
  TMO="${PREFLIGHT_TIMEOUT:-1800}"
  LOG=$(mktemp "${TMPDIR:-/tmp}/preflight.XXXXXX") || exit 2
  if command -v perl >/dev/null 2>&1; then
    perl -e 'alarm shift; exec @ARGV' "${TMO}" bash -c "${GATE}" > "${LOG}" 2>&1
    rc=$?
  else
    note "没有 perl，全量检查不设超时"
    bash -c "${GATE}" > "${LOG}" 2>&1
    rc=$?
  fi
  if [ "${rc}" -eq 0 ]; then
    ok "全量检查通过：${GATE}"
  elif [ "${rc}" -eq 142 ]; then
    tail -20 "${LOG}"
    bad "全量检查超时（${TMO} 秒）：${GATE}；完整输出 ${LOG}"
  else
    tail -20 "${LOG}"
    bad "全量检查失败（退出码 ${rc}）：${GATE}；完整输出 ${LOG}"
  fi
  [ "${rc}" -eq 0 ] && rm -f "${LOG}"
fi

echo "== 2. 变更记录"
if CL=$(role_path changelog); then
  LAST_TAG=$(git describe --tags --abbrev=0 2>/dev/null || true)
  if [ -n "${LAST_TAG}" ]; then
    changed=$(git log --format=%H "${LAST_TAG}..HEAD" -- "${CL}" 2>/dev/null | head -1)
    pending=$(git status --porcelain -- "${CL}" 2>/dev/null | head -1)
    if [ -n "${changed}" ]; then
      ok "自 ${LAST_TAG} 以来 ${CL} 有新记录"
    elif [ -n "${pending}" ]; then
      bad "${CL} 有新记录但还没提交"
    else
      bad "自上次发版 ${LAST_TAG} 以来 ${CL} 没有新增记录"
    fi
  else
    if [ -f "${CL}" ] && [ -s "${CL}" ]; then
      ok "没有历史标签，${CL} 已有内容"
    elif [ -d "${CL}" ] && [ -n "$(find "${CL}" -type f -name '*.md' ! -name 'README.md' 2>/dev/null | head -1)" ]; then
      ok "没有历史标签，${CL} 已有记录"
    else
      bad "没有历史标签，且 ${CL} 下没有任何记录"
    fi
  fi
else
  note "changelog 角色未启用，跳过（项目另有发布记录方式时以 {role:repo-rules} 为准）"
fi

echo "== 3. 已交付需求的工作区"
if SC=$(role_path scratch); then
  if [ -z "${DELIVERED}" ]; then
    note "没有用 --delivered 点名本次交付的需求目录，跳过"
  else
    OLD_IFS="${IFS}"
    IFS='
'
    set -f
    for name in ${DELIVERED}; do
      if [ -e "${SC}/${name}" ]; then
        bad "${SC}/${name} 仍在：已交付需求的工作区要先清掉"
      else
        ok "${SC}/${name} 已清"
      fi
    done
    set +f
    IFS="${OLD_IFS}"
  fi
  if [ -d "${SC}" ]; then
    others=$(find "${SC}" -mindepth 1 -maxdepth 1 -type d 2>/dev/null | sed "s|^${SC}/||" | sort | tr '\n' ' ')
    [ -n "${others}" ] && note "进行中的需求目录（不阻塞发版）：${others}"
  fi
else
  note "scratch 角色未启用，跳过"
fi

echo "== 4. git 工作区"
if [ -z "$(git status --porcelain 2>/dev/null)" ]; then
  ok "工作区干净"
else
  git status --short | head -20
  bad "还有未提交改动"
fi

END=$(date +%s)
echo "用时 $((END - START)) 秒"
if [ "${FAIL}" -eq 0 ]; then
  echo "结论：可发。真实环境验收仍须由人签字确认。"
  exit 0
else
  echo "结论：不可发，共 ${FAIL} 项未过。"
  exit 1
fi
