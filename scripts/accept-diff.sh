#!/usr/bin/env bash
# 用法: bash scripts/accept-diff.sh <base> <head> [选项]
#
# 一条命令做「验收这一版到底是哪一版」的八项检查，人只读 √ / × 结果：
#   1) base 与 head 的短 SHA / 全 SHA；
#   2) head 的树 SHA（给了 --tree 时要求与它相等，例如核对合并提交的树与声称的源树相同）；
#   3) base..head 的 diff --stat 与 diff --name-only；
#   4) 改动文件是否都在允许清单内（--allow / --allow-file，多出即 ×）；
#   5) 区间内每个提交的作者/提交者是否允许（直接调 scripts/check-commit-identity.py，不另写一套白名单）；
#   6) 工作区是否干净（git status --porcelain 为空）；
#   7) head 是否还在某个远端分支上（不在即提示「分支可能已删」）。
#
# 选项:
#   --allow <path>       允许改动的路径，可重复。目录以 / 结尾表示前缀，含 * 按通配匹配。
#   --allow-file <file>  每行一个允许路径；空行与 # 开头的行忽略。
#   --tree <rev>         head 的树必须等于该 rev 的树，例如核对一个合并提交与它声称的源树。
#   --help, -h
#
# 输出：每行以 √（通过）/ ×（失败）/ –（跳过或仅提示）开头，最后一行汇总。
# 退出码：0 全部通过；1 有 ×；2 用法错误。
set -euo pipefail

usage() {
  # 头部注释块以空行结束：打印到第一行非注释为止，不写死行号，改动头部就不会被截断。
  awk 'NR > 1 { if (/^#/) { sub(/^# ?/, ""); print; next } exit }' "$0"
}

die() { echo "accept-diff: $*" >&2; exit 2; }

say_ok()   { printf '√ %s\n' "$1"; }
say_bad()  { printf '× %s\n' "$1"; FAIL=$((FAIL + 1)); }
say_info() { printf '– %s\n' "$1"; }

BASE=""; HEAD_REV=""; TREE_REV=""
ALLOW=(); ALLOW_SET=0

while [ $# -gt 0 ]; do
  case "$1" in
    --help|-h) usage; exit 0 ;;
    --allow) shift; [ $# -gt 0 ] || die "--allow 需要参数"; ALLOW+=("$1"); ALLOW_SET=1 ;;
    --allow-file)
      shift; [ $# -gt 0 ] || die "--allow-file 需要参数"
      [ -f "$1" ] || die "找不到允许清单：$1"
      while IFS= read -r line || [ -n "$line" ]; do
        line="${line%%$'\r'}"
        [ -z "$line" ] && continue
        case "$line" in \#*) continue ;; esac
        ALLOW+=("$line")
      done < "$1"
      ALLOW_SET=1
      ;;
    --tree) shift; [ $# -gt 0 ] || die "--tree 需要参数"; TREE_REV="$1" ;;
    --*) die "未知参数：$1" ;;
    *)
      if [ -z "$BASE" ]; then BASE="$1"
      elif [ -z "$HEAD_REV" ]; then HEAD_REV="$1"
      else die "多余的参数：$1"
      fi
      ;;
  esac
  shift
done

[ -n "$BASE" ] && [ -n "$HEAD_REV" ] || die "需要 <base> <head> 两个参数（--help 看用法）"
git rev-parse --git-dir >/dev/null 2>&1 || die "当前目录不是 git 仓库"

for rev in "$BASE" "$HEAD_REV"; do
  git rev-parse --verify "${rev}^{commit}" >/dev/null 2>&1 || die "解析不到提交：$rev"
done

FAIL=0
ROOT=$(git rev-parse --show-toplevel)

BASE_SHA=$(git rev-parse "${BASE}^{commit}")
HEAD_SHA=$(git rev-parse "${HEAD_REV}^{commit}")
BASE_SHORT=$(git rev-parse --short "$BASE_SHA")
HEAD_SHORT=$(git rev-parse --short "$HEAD_SHA")

# 1) SHA
say_info "base ${BASE_SHORT} (${BASE_SHA})"
say_info "head ${HEAD_SHORT} (${HEAD_SHA})"

# 2) 树
HEAD_TREE=$(git rev-parse "${HEAD_SHA}^{tree}")
BASE_TREE=$(git rev-parse "${BASE_SHA}^{tree}")
if [ "$HEAD_TREE" = "$BASE_TREE" ]; then
  say_info "树 ${HEAD_TREE}（与 base 相同，内容没有差异）"
else
  say_info "树 ${HEAD_TREE}（base 树 ${BASE_TREE}）"
fi
if [ -n "$TREE_REV" ]; then
  WANT_TREE=$(git rev-parse "${TREE_REV}^{tree}" 2>/dev/null) || die "解析不到 --tree 的树：$TREE_REV"
  if [ "$HEAD_TREE" = "$WANT_TREE" ]; then
    say_ok "树与 ${TREE_REV} 相同：${WANT_TREE}（同一版）"
  else
    say_bad "树与 ${TREE_REV} 不同：head ${HEAD_TREE} / 要求 ${WANT_TREE}"
  fi
fi

# 3) diff
echo "---- diff --stat ${BASE_SHORT} ${HEAD_SHORT} ----"
if ! git --no-pager diff --stat "$BASE_SHA" "$HEAD_SHA"; then
  say_bad "git diff --stat 执行失败（${BASE_SHORT}..${HEAD_SHORT}）"
fi
# --no-renames：清单要看到被删掉的那一侧，重命名只报落地路径会放过「从允许目录搬出文件」。
CHANGED=$(git -c core.quotePath=false diff --name-only --no-renames "$BASE_SHA" "$HEAD_SHA")
echo "---- diff --name-only ----"
if [ -z "$CHANGED" ]; then
  say_info "（没有改动文件）"
else
  printf '%s\n' "$CHANGED"
fi

# 4) 允许清单
if [ "$ALLOW_SET" = 1 ] && [ ${#ALLOW[@]} -eq 0 ]; then
  die "给了 --allow / --allow-file 但里面没有有效路径（空清单不能当作「全部允许」）"
fi
if [ ${#ALLOW[@]} -eq 0 ]; then
  say_info "没给 --allow / --allow-file，跳过「多出的文件」判定"
elif [ -z "$CHANGED" ]; then
  say_ok "没有改动文件，允许清单为空集也通过"
else
  EXTRA=""
  while IFS= read -r path; do
    [ -z "$path" ] && continue
    hit=0
    for rule in "${ALLOW[@]}"; do
      case "$rule" in
        *'*'*)
          # 这里的 $rule 是一个通配模式，必须按 glob 展开，引号会把它变成字面量。
          # shellcheck disable=SC2254
          case "$path" in $rule) hit=1 ;; esac ;;
        */)    case "$path" in "$rule"*) hit=1 ;; esac ;;
        *)     [ "$path" = "$rule" ] && hit=1 ;;
      esac
      [ "$hit" = 1 ] && break
    done
    [ "$hit" = 1 ] || EXTRA="${EXTRA}${path}"$'\n'
  done <<< "$CHANGED"
  if [ -z "$EXTRA" ]; then
    say_ok "改动文件都在允许清单内（$(printf '%s\n' "$CHANGED" | wc -l | tr -d ' ') 个）"
  else
    say_bad "有改动文件不在允许清单内："
    printf '%s' "$EXTRA" | sed 's/^/    /'
  fi
fi

# 5) 提交身份：白名单只有一份，在 check-commit-identity.py 里
IDENTITY="$ROOT/scripts/check-commit-identity.py"
if [ ! -f "$IDENTITY" ]; then
  say_info "仓库里没有 scripts/check-commit-identity.py，跳过身份判定"
elif out=$(python3 -I "$IDENTITY" --base "$BASE_SHA" --head "$HEAD_SHA" 2>&1); then
  say_ok "提交身份：区间内作者与提交者都在允许清单内"
else
  say_bad "提交身份不合格："
  printf '%s\n' "$out" | sed 's/^/    /'
fi

# 6) 工作区
DIRTY=$(git status --porcelain)
if [ -z "$DIRTY" ]; then
  say_ok "工作区干净（git status --porcelain 为空）"
else
  say_bad "工作区有未提交改动 $(printf '%s\n' "$DIRTY" | wc -l | tr -d ' ') 项："
  printf '%s\n' "$DIRTY" | sed 's/^/    /'
fi

# 7) 分支提示：查询失败与「查到了但没有」分开报，不把 git 错误当成空结果
if ! REFS=$(git branch -r --contains "$HEAD_SHA" 2>/dev/null); then
  say_bad "查询 head 所在远端分支失败（git branch -r --contains 返回非零）"
  REF=""
else
  REF=$(printf '%s\n' "$REFS" | sed 's/^ *//' | head -5)
fi
if [ -z "$REF" ]; then
  say_info "head 不在任何远端分支上（分支可能已删，正常：并入后即删）"
else
  say_info "head 所在远端分支：$(printf '%s\n' "$REF" | tr '\n' ' ')"
fi

echo "---- 结论 ----"
if [ "$FAIL" -eq 0 ]; then
  echo "全部通过：${BASE_SHORT}..${HEAD_SHORT}"
  exit 0
fi
echo "不通过：${FAIL} 项 ×（${BASE_SHORT}..${HEAD_SHORT}）"
exit 1
