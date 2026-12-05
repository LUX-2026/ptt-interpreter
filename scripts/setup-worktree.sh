#!/usr/bin/env bash
# 新 git worktree 的一键准备：把主仓库里被 gitignore 的大目录软链进来，避免重复下载与首编译失败。
# 用法: bash scripts/setup-worktree.sh [--dry-run] [--no-index] [--unlink] [--help]
#   链接 .cache（模型、sherpa 预编译库）与 apps/desktop/node_modules；合成音频按文件补链
#   （tests/fixtures/synthetic 只有 expected.json 入库，*.wav 被忽略）。
#   默认初始化本地 codegraph 索引（worktree 没有索引时会回落到主仓索引，可能读到与分支不一致的代码）；
#   --no-index 跳过。codegraph init 失败只警告，不阻断 setup。
#   检测到 sccache 时只提示，不改全局 cargo 配置。
#   --unlink 只删除本脚本建的软链（逐条 unlink），不碰真实目录与文件。
#   主仓库里运行则什么都不做；幂等；已存在的真实目录不覆盖。
# 退出码：0 成功/无事可做；1 失败；2 用法错误。
set -euo pipefail
# shellcheck disable=SC1091
. "$(dirname "$0")/lib/common.sh"

DRY=0
INDEX=1
MODE="link"
for a in "$@"; do
  case "$a" in
    --help|-h) usage; exit 0 ;;
    --dry-run) DRY=1 ;;
    --no-index) INDEX=0 ;;
    --unlink) MODE="unlink" ;;
    *) usage_err "未知参数：${a}" ;;
  esac
done

enter_root

if [ "$MODE" = unlink ]; then
  n=0
  drop() {
    if [ -L "$1" ]; then
      if [ "$DRY" = 1 ]; then say "[dry-run] 将 unlink $1"; else unlink "$1"; say "已 unlink：$1"; fi
      n=$((n + 1))
    fi
  }
  for rel in .cache apps/desktop/node_modules; do
    drop "${PTT_ROOT}/${rel}"
  done
  if [ -d "${PTT_ROOT}/tests/fixtures/synthetic" ]; then
    for f in "${PTT_ROOT}"/tests/fixtures/synthetic/*.wav; do
      drop "$f"
    done
  fi
  say "完成：${n} 条软链。"
  exit 0
fi

common_dir="$(git rev-parse --git-common-dir 2>/dev/null)" || die "不在 git 仓库内。"
main="$(cd "${common_dir}/.." && pwd -P)"
if [ "${main}" = "${PTT_ROOT}" ]; then
  say "当前就是主仓库，无需准备。"
  exit 0
fi

link_one() {
  rel="$1"
  src="${main}/${rel}"
  dst="${PTT_ROOT}/${rel}"
  [ -e "${src}" ] || { warn "主仓库没有 ${rel}，跳过。"; return 0; }
  if [ -L "${dst}" ]; then say "已链接：${rel}"; return 0; fi
  if [ -e "${dst}" ]; then warn "${rel} 已存在且不是链接，不覆盖。"; return 0; fi
  if [ "$DRY" = 1 ]; then say "[dry-run] 将链接 ${rel} → ${src}"; return 0; fi
  mkdir -p "$(dirname "${dst}")"
  ln -s "${src}" "${dst}"
  say "已链接：${rel} → ${src}"
}

link_fixture_files() {
  src_dir="${main}/tests/fixtures/synthetic"
  dst_dir="${PTT_ROOT}/tests/fixtures/synthetic"
  [ -d "${src_dir}" ] || return 0
  [ -d "${dst_dir}" ] || return 0
  n=0
  for f in "${src_dir}"/*.wav; do
    [ -e "$f" ] || continue
    b="$(basename "$f")"
    if [ -e "${dst_dir}/${b}" ] || [ -L "${dst_dir}/${b}" ]; then continue; fi
    if [ "$DRY" = 1 ]; then say "[dry-run] 将链接 tests/fixtures/synthetic/${b}"; continue; fi
    ln -s "$f" "${dst_dir}/${b}"
    n=$((n + 1))
  done
  if [ "$n" -gt 0 ]; then say "已补链合成音频 ${n} 个文件。"; fi
}

link_one .cache
link_one apps/desktop/node_modules
link_fixture_files

# 悬空软链：目标被删或移动时给出恢复步骤
for rel in .cache apps/desktop/node_modules; do
  p="${PTT_ROOT}/${rel}"
  if [ -L "$p" ] && [ ! -e "$p" ]; then
    warn "${rel} 是悬空软链（目标 $(readlink "$p") 不存在）。先在主仓库恢复它，再删掉这条软链重跑本脚本。"
  fi
done

if command -v sccache >/dev/null 2>&1; then
  say "检测到 sccache：各 worktree 共用编译缓存可显著减少依赖重编；是否启用由本机配置决定。"
fi

if command -v codegraph >/dev/null 2>&1; then
  if [ -d "${PTT_ROOT}/.codegraph" ]; then
    say "codegraph 索引已存在，跳过初始化。"
  elif [ "$INDEX" = 0 ]; then
    say "已指定 --no-index：跳过 codegraph 初始化（查询会回落到主仓索引）。"
  elif [ "$DRY" = 1 ]; then
    say "[dry-run] 将运行 codegraph init -y"
  else
    make_tmp_file CGLOG
    say "初始化 codegraph 索引（期间无输出）..."
    cg_start=$SECONDS
    if ( cd "${PTT_ROOT}" && codegraph init -y >"${CGLOG}" 2>&1 ); then
      say "codegraph 索引已建立（耗时 $((SECONDS - cg_start)) 秒）。"
    else
      warn "codegraph init 失败（不影响 setup）：$(tail -n 1 "${CGLOG}" 2>/dev/null)。下一步：手动运行 codegraph init -y 查看原因。"
    fi
  fi
fi

say "完成。手动跑 pnpm 前先 export npm_config_verify_deps_before_run=false（脚本内部已关闭），或直接用 apps/desktop/node_modules/.bin/ 下的工具。"
say "提示：worktree 的 base 是创建时的本地 HEAD，之后主仓合并的提交它看不到；门禁与检查结论以合并后的主仓为准。"
