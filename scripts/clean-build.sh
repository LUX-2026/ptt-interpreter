#!/usr/bin/env bash
# 清理 Rust 编译产物，腾磁盘。
# 用法: bash scripts/clean-build.sh [--dry-run] [--deep] [--worktrees] [--caches] [--help]
#   默认        只清 target/debug/incremental（dev 已关增量，残留的只会占空间）与 target/flycheck*。
#   --deep      再清 target/debug 整个目录（下次编译靠 sccache 命中，较慢一次）；release 与 sherpa 预编译库保留。
#   --worktrees 同时清本仓库其他 git worktree 的 target（当前检出除外，它用默认/--deep）。
#   --caches    清 .cache 下的大块编译缓存：e2e-target，以及 target-gen-bindings 下每个 worktree 的
#               键目录（只认数字键与旧版 debug/，其余留着并打印）。下次构建重新编译。
#   --scratch D 清 D 下的 *-target 与 target（agent 留在 scratchpad 的独立编译目录；D 必须已存在）。
#   --dry-run   只列出将删除的目录与大小，不删除。
# 只清编译产物；除 --caches 明列的几项外不碰 .cache/（模型、venv、sccache 都保留）、.secrets/（签名）、assets/、源码。
# 前置：没有 cargo/rustc/nextest 在跑（否则拒绝执行，退出 1，先等它们结束）。
# 退出码：0 成功/空跑；1 失败；2 用法错误。
set -euo pipefail
. "$(dirname "$0")/lib/common.sh"
enter_root

DRY=0; DEEP=0; WT=0; CACHES=0; SCRATCH=""
while [ "$#" -gt 0 ]; do
  case "$1" in
    --help|-h) usage; exit 0 ;;
    --dry-run) DRY=1 ;;
    --deep) DEEP=1 ;;
    --worktrees) WT=1 ;;
    --caches) CACHES=1 ;;
    --scratch) [ "$#" -ge 2 ] || usage_err "--scratch 需要一个目录"; SCRATCH="$2"; shift ;;
    *) usage_err "未知参数：${1}" ;;
  esac
  shift
done

if [ "$DRY" = 0 ] && pgrep -f '(^|/)(cargo|rustc|cargo-nextest)( |$)' >/dev/null 2>&1; then
  die "检测到 cargo/rustc/nextest 正在运行，请等它们结束后重试（或先加 --dry-run 看清单）。"
fi

TARGETS=()
add() { [ -e "$1" ] && TARGETS+=("$1") || true; }
add target/debug/incremental
for d in target/flycheck*; do add "$d"; done
[ "$DEEP" = 1 ] && add target/debug
# 本仓库所有 git worktree（并行 checkout、临时检出）的 target，按 worktree 根校验后再删。
WT_TARGETS=(); WT_ROOTS=()
if [ "$WT" = 1 ]; then
  if ! WT_LIST="$(git worktree list --porcelain)"; then
    die "git worktree list 失败，未做任何删除。"
  fi
  PTT_PHYS="$(cd "$PTT_ROOT" && pwd -P)"
  COMMON_PHYS="$(cd "$PTT_ROOT" && cd "$(git rev-parse --git-common-dir)" && pwd -P)"
  while IFS= read -r wt; do
    [ -n "$wt" ] || continue
    # 用物理路径比对：从软链进入时，git 报的是物理路径。
    [ "$(cd "$wt" 2>/dev/null && pwd -P)" = "$PTT_PHYS" ] && continue
    [ -d "$wt/target" ] || continue
    # 登记过期或旧路径被别的仓库复用时，git 仍会列出它；只采纳共享同一 .git 的检出。
    wt_common="$(git -C "$wt" rev-parse --git-common-dir 2>/dev/null || true)"
    case "$wt_common" in
      "") continue ;;
      /*) ;;
      *) wt_common="$wt/$wt_common" ;;
    esac
    [ "$(cd "$wt_common" 2>/dev/null && pwd -P)" = "$COMMON_PHYS" ] || continue
    WT_TARGETS+=("$wt/target"); WT_ROOTS+=("$wt")
  done <<< "$(printf '%s\n' "$WT_LIST" | sed -n 's/^worktree //p')"
fi

SCRATCH_TARGETS=()
if [ -n "$SCRATCH" ]; then
  [ -d "$SCRATCH" ] || die "--scratch 目录不存在：${SCRATCH}"
  SCRATCH="$(cd "$SCRATCH" && pwd)"
  for d in "$SCRATCH"/*-target "$SCRATCH"/target; do [ -d "$d" ] && SCRATCH_TARGETS+=("$d") || true; done
fi

# .cache 下的大块编译缓存。三项都是可重建的，别的一概不列：模型、venv、sccache、bundle-staging 都不进这里。
CACHE_TARGETS=()
if [ "$CACHES" = 1 ]; then
  if [ -d "$PTT_ROOT/.cache/e2e-target" ]; then
    CACHE_TARGETS+=("$PTT_ROOT/.cache/e2e-target")
  fi
  # target-gen-bindings 下每个键是一份按 worktree 隔离的 target；#171 之前的扁平 debug/ 也在这层。
  # 白名单而不是排除表：只认数字键（cksum）与 debug，sherpa-onnx-prebuilt 和将来新增的目录都留着。
  for d in "$PTT_ROOT"/.cache/target-gen-bindings/*/; do
    d="${d%/}"
    [ -d "$d" ] || continue
    case "$(basename "$d")" in
      debug) ;;
      sherpa-onnx-prebuilt) continue ;;  # 预编译静态库，不是构建缓存
      *[!0-9]*) say "保留未识别的缓存目录 ${d#"$PTT_ROOT"/}（--caches 只删键目录与旧版 debug/）"; continue ;;
    esac
    CACHE_TARGETS+=("$d")
  done
fi

if [ "${#TARGETS[@]}" -eq 0 ] && [ "${#WT_TARGETS[@]}" -eq 0 ] && [ "${#SCRATCH_TARGETS[@]}" -eq 0 ] && [ "${#CACHE_TARGETS[@]}" -eq 0 ]; then say "没有可清理的编译产物。"; exit 0; fi
for t in ${TARGETS[@]+"${TARGETS[@]}"}; do
  sz="$(du -sh "$t" 2>/dev/null | cut -f1)"
  if [ "$DRY" = 1 ]; then say "[dry-run] 将删除 ${t}（${sz}）"; continue; fi
  safe_rm_rf "$PTT_ROOT/$t" "$PTT_ROOT"
  say "已删除 ${t}（${sz}）"
done
if [ "${#WT_TARGETS[@]}" -gt 0 ]; then
  i=0
  while [ "$i" -lt "${#WT_TARGETS[@]}" ]; do
    t="${WT_TARGETS[$i]}"; root="${WT_ROOTS[$i]}"; i=$((i + 1))
    sz="$(du -sh "$t" 2>/dev/null | cut -f1)"
    if [ "$DRY" = 1 ]; then say "[dry-run] 将删除 ${t}（${sz}）"; continue; fi
    safe_rm_rf "$t" "$root"
    say "已删除 ${t}（${sz}）"
  done
fi
if [ "${#SCRATCH_TARGETS[@]}" -gt 0 ]; then
  for t in "${SCRATCH_TARGETS[@]}"; do
    sz="$(du -sh "$t" 2>/dev/null | cut -f1)"
    if [ "$DRY" = 1 ]; then say "[dry-run] 将删除 ${t}（${sz}）"; continue; fi
    safe_rm_rf "$t" "$SCRATCH"
    say "已删除 ${t}（${sz}）"
  done
fi
if [ "${#CACHE_TARGETS[@]}" -gt 0 ]; then
  for t in "${CACHE_TARGETS[@]}"; do
    sz="$(du -sh "$t" 2>/dev/null | cut -f1)"
    if [ "$DRY" = 1 ]; then say "[dry-run] 将删除 ${t#"$PTT_ROOT"/}（${sz}）"; continue; fi
    safe_rm_rf "$t" "$PTT_ROOT/.cache"
    say "已删除 ${t#"$PTT_ROOT"/}（${sz}）"
  done
fi
[ "$DRY" = 1 ] && say "空跑结束。真实执行去掉 --dry-run。"
say "提示：下一次构建会重新编译被清掉的部分，sccache 命中后很快。"
