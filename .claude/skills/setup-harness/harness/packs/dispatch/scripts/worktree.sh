#!/usr/bin/env bash
# 给子 agent 建独立 worktree，避免多方在同一工作区争暂存区。
# 规则：.harness/packs/dispatch/rules/worktree隔离.md
#
# 用法：
#   bash .harness/packs/dispatch/scripts/worktree.sh new <任务名>
#   bash .harness/packs/dispatch/scripts/worktree.sh list
#   bash .harness/packs/dispatch/scripts/worktree.sh rm <任务名> [--force]
# 环境变量（都可选）：
#   WT_REPO=<仓路径>        操作哪个仓；默认当前目录所在的仓（多仓工作区里指定子仓）
#   WT_DIR=<目录>           worktree 放哪；相对仓根或绝对路径。默认仓外 <仓>-wt-<任务名>
#   WT_INDEX_CMD='<命令>'   new 之后在 worktree 里跑的命令（如重建代码索引）；不给就不跑
#   WT_INDEX_TIMEOUT=<秒>   上面命令的超时，默认 90（本机有 perl 才生效）
# 输出：new 打印 worktree 绝对路径，直接写进派发单的「交付物」。
# 判据：new 退出 0 且打印的路径出现在 git worktree list 里；
#       rm 默认拒删 locked / 有未提交改动 / 未合并进当前分支 / 找不到的 worktree（退出 1），
#       确需丢弃加 --force；脚本从不删除未注册为 worktree 的目录。
# 写法：不用 bash 4+ 语法，变量一律 ${var}。

TARGET="${WT_REPO:-.}"
ROOT=$(git -C "${TARGET}" rev-parse --show-toplevel 2>/dev/null) || {
  echo "不是 git 仓：${TARGET}（用 WT_REPO 指定仓路径）" >&2; exit 1;
}
cd "${ROOT}" || exit 1

CMD="${1:-}"
NAME="${2:-}"
FORCE=0
if [ "${3:-}" = "--force" ]; then FORCE=1; fi

BASE=$(basename "${ROOT}")
PARENT=$(cd "${ROOT}/.." && pwd) || exit 1
if [ -n "${WT_DIR:-}" ]; then
  case "${WT_DIR}" in
    /*) WROOT="${WT_DIR}" ;;
    *)  WROOT="${ROOT}/${WT_DIR}" ;;
  esac
  DIR="${WROOT}/${NAME}"
else
  DIR="${PARENT}/${BASE}-wt-${NAME}"
fi

usage() {
  echo "用法：worktree.sh new|list|rm <任务名> [--force]" >&2
}

valid_name() {
  case "$1" in
    ""|*[!A-Za-z0-9._-]*) return 1 ;;
  esac
  [ "${#1}" -le 60 ] || return 1
  return 0
}

worktree_paths() {
  git worktree list --porcelain 2>/dev/null | sed -n 's/^worktree //p'
}

is_locked() {
  git worktree list --porcelain 2>/dev/null | awk -v d="$1" '
    $1 == "worktree" { w = substr($0, 10) }
    $1 == "locked" && w == d { f = 1 }
    END { exit !f }'
}

run_index_cmd() {
  [ -n "${WT_INDEX_CMD:-}" ] || return 0
  tmo="${WT_INDEX_TIMEOUT:-90}"
  if command -v perl >/dev/null 2>&1; then
    perl -e 'alarm shift; exec @ARGV' "${tmo}" sh -c "${WT_INDEX_CMD}" >/dev/null 2>&1
  else
    sh -c "${WT_INDEX_CMD}" >/dev/null 2>&1
  fi
  if [ "$?" -eq 0 ]; then
    echo "已执行 WT_INDEX_CMD：${WT_INDEX_CMD}" >&2
  else
    echo "WT_INDEX_CMD 没跑成（超时 ${tmo}s 或报错），不影响 worktree 本身" >&2
  fi
}

case "${CMD}" in
  new)
    if [ -z "${NAME}" ]; then usage; exit 2; fi
    valid_name "${NAME}" || { echo "任务名只允许字母、数字、. _ -，且不超过 60 字符" >&2; exit 2; }

    # 已存在：只有本仓注册过的 worktree 才复用，绝不接管同名外部目录
    if [ -e "${DIR}" ]; then
      if worktree_paths | grep -Fqx "${DIR}"; then
        echo "${DIR}"; exit 0
      fi
      echo "目录已存在且不是本仓的 worktree：${DIR}" >&2
      echo "换一个任务名，或人工确认后清理该目录再试" >&2
      exit 1
    fi

    mkdir -p "$(dirname "${DIR}")" || exit 1
    if git show-ref --verify --quiet "refs/heads/wt/${NAME}"; then
      # 分支还在（上次中断）：复用它，不另建名字不同的分支
      out=$(git worktree add "${DIR}" "wt/${NAME}" 2>&1) || { echo "${out}" >&2; exit 1; }
    else
      out=$(git worktree add -b "wt/${NAME}" "${DIR}" 2>&1) || { echo "${out}" >&2; exit 1; }
    fi

    (cd "${DIR}" && run_index_cmd)
    echo "${DIR}"
    ;;
  list)
    git worktree list
    ;;
  rm)
    if [ -z "${NAME}" ]; then usage; exit 2; fi
    valid_name "${NAME}" || { echo "任务名不合法" >&2; exit 2; }

    if ! worktree_paths | grep -Fqx "${DIR}"; then
      echo "没有这个 worktree：${DIR}（WT_DIR 与建的时候一致吗？）" >&2
      exit 1
    fi

    if is_locked "${DIR}"; then
      if [ "${FORCE}" -eq 0 ]; then
        echo "拒绝：${DIR} 被 locked（有 agent 在用）。确认后 git worktree unlock，或加 --force" >&2
        exit 1
      fi
      git worktree unlock "${DIR}" >/dev/null 2>&1 || true
    fi

    if [ "${FORCE}" -eq 0 ]; then
      if [ -n "$(git -C "${DIR}" status --porcelain 2>/dev/null)" ]; then
        echo "拒绝：${DIR} 有未提交改动。先让 agent 提交并回报，或加 --force" >&2
        exit 1
      fi
      if ! git branch --merged HEAD --format='%(refname:short)' 2>/dev/null | grep -qx "wt/${NAME}"; then
        echo "拒绝：wt/${NAME} 未合并进当前分支（请在主工作区执行）。确需丢弃加 --force" >&2
        exit 1
      fi
    fi

    # 先删浅层软链，防止删除时顺着软链误伤主仓
    find "${DIR}" -maxdepth 2 -type l -print 2>/dev/null | while IFS= read -r l; do rm -f "${l}"; done

    if [ "${FORCE}" -eq 1 ]; then
      git worktree remove --force "${DIR}" || { echo "删除失败：${DIR}" >&2; exit 1; }
      git branch -D "wt/${NAME}" >/dev/null 2>&1 || true
    else
      git worktree remove "${DIR}" || { echo "删除失败：${DIR}" >&2; exit 1; }
      git branch -d "wt/${NAME}" >/dev/null 2>&1 || true
    fi
    echo "已清理 ${DIR}"
    ;;
  *)
    usage
    exit 2
    ;;
esac
