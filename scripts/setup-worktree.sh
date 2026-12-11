#!/usr/bin/env bash
# Prepare a new git worktree: symlink the large shared resources that are git-ignored in the
# main checkout, so a fresh worktree does not download or rebuild them.
# Usage: bash scripts/setup-worktree.sh [--dry-run] [--no-index] [--unlink] [--selftest] [--help]
#   Only read-only shared resources are linked: .cache/models, .cache/sherpa-libs, .cache/sccache,
#   .cache/*-venv, .cache/e2e-baseline, .cache/eval-data, and apps/desktop/node_modules. Synthetic
#   audio is linked file by file (tests/fixtures/synthetic tracks only expected.json; *.wav is ignored).
#   Writable outputs stay per worktree and are never linked, so parallel worktrees cannot overwrite
#   each other: .cache/e2e, .cache/e2e-app, .cache/e2e-target, .cache/target-gen-bindings,
#   .cache/bundle-staging, .cache/eval-work and .cache/evidence-*.
#   默认初始化本地 codegraph 索引（worktree 没有索引时会回落到主仓索引，可能读到与分支不一致的代码）；
#   --no-index 跳过。codegraph init 失败只警告，不阻断 setup。
#   检测到 sccache 时只提示，不改全局 cargo 配置。
#   --unlink 只删除本脚本建的软链（逐条 unlink），不碰真实目录与文件；旧版整目录 .cache 软链也一并清理。
#   --selftest 在临时 git 仓库里离线验证链接、解链与旧版整目录链接的行为。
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
    --selftest) MODE="selftest" ;;
    *) usage_err "未知参数：${a}" ;;
  esac
done

# Read-only or concurrency-safe subdirectories of the main checkout's .cache. Anything a run writes
# (e2e outputs, eval work, bundle staging, generated targets) is deliberately absent: those must
# stay per worktree.
SHARED_CACHE="models sherpa-libs sccache e2e-venv eval-venv l1-venv e2e-baseline eval-data"

selftest() {
  local tmp repo wt wt2 fail=0 st=0
  need_cmd git "安装 git 后重试"
  make_tmp_dir tmp
  tmp="$(cd "$tmp" && pwd -P)"
  repo="$tmp/main"; wt="$tmp/wt"; wt2="$tmp/wt2"
  mkdir -p "$repo/.cache/models" "$repo/.cache/sherpa-libs" "$repo/.cache/sccache" \
    "$repo/.cache/e2e-baseline" "$repo/.cache/e2e" "$repo/.cache/e2e-app" "$repo/.cache/e2e-target" \
    "$repo/apps/desktop/node_modules" "$repo/tests/fixtures/synthetic"
  : >"$repo/.cache/models/keep.txt"
  : >"$repo/tests/fixtures/synthetic/expected.json"
  : >"$repo/tests/fixtures/synthetic/a.wav"
  printf '/.cache\n*.wav\n' >"$repo/.gitignore"
  # Run the copy that lives inside the temp repo, so PTT_ROOT resolves to the temp worktree.
  mkdir -p "$repo/scripts/lib"
  cp "$PTT_SELF" "$repo/scripts/setup-worktree.sh"
  cp "$(dirname "$PTT_SELF")/lib/common.sh" "$repo/scripts/lib/common.sh"
  git -C "$repo" init -q
  git -C "$repo" config user.email selftest@example.com
  git -C "$repo" config user.name selftest
  git -C "$repo" add .gitignore scripts tests
  git -C "$repo" commit -qm init
  git -C "$repo" worktree add -q "$wt" -b wt-selftest
  ( cd "$wt" && bash scripts/setup-worktree.sh --no-index ) || { warn "selftest：首次 setup 失败"; st=1; }
  assert_link() { if [ -L "$1" ] && [ "$(readlink "$1")" = "$2" ]; then :; else warn "selftest：$1 应为指向 $2 的软链"; fail=1; fi; }
  assert_absent() { if [ -e "$1" ] || [ -L "$1" ]; then warn "selftest：$1 不应存在"; fail=1; fi; }
  assert_link "$wt/.cache/models" "$repo/.cache/models"
  assert_link "$wt/.cache/sherpa-libs" "$repo/.cache/sherpa-libs"
  assert_link "$wt/.cache/sccache" "$repo/.cache/sccache"
  assert_link "$wt/.cache/e2e-baseline" "$repo/.cache/e2e-baseline"
  assert_link "$wt/apps/desktop/node_modules" "$repo/apps/desktop/node_modules"
  assert_link "$wt/tests/fixtures/synthetic/a.wav" "$repo/tests/fixtures/synthetic/a.wav"
  assert_absent "$wt/.cache/e2e"
  assert_absent "$wt/.cache/e2e-app"
  assert_absent "$wt/.cache/e2e-target"
  assert_absent "$wt/.cache/e2e-venv"
  ( cd "$wt" && bash scripts/setup-worktree.sh --no-index ) || { warn "selftest：重复 setup 失败"; st=1; }
  mkdir -p "$wt/.cache/e2e"
  : >"$wt/.cache/e2e/local.txt"
  ( cd "$wt" && bash scripts/setup-worktree.sh --unlink ) || { warn "selftest：--unlink 失败"; st=1; }
  assert_absent "$wt/.cache/models"
  assert_absent "$wt/apps/desktop/node_modules"
  assert_absent "$wt/tests/fixtures/synthetic/a.wav"
  [ -f "$wt/.cache/e2e/local.txt" ] || { warn "selftest：--unlink 删掉了真实目录"; fail=1; }
  git -C "$repo" worktree add -q "$wt2" -b wt2-selftest
  ln -s "$repo/.cache" "$wt2/.cache"
  ( cd "$wt2" && bash scripts/setup-worktree.sh --no-index ) || { warn "selftest：旧版整目录 .cache 场景失败"; st=1; }
  [ -L "$wt2/.cache" ] || { warn "selftest：旧版 .cache 软链被改动"; fail=1; }
  [ ! -L "$repo/.cache/models" ] || { warn "selftest：往主仓 .cache 里写了软链"; fail=1; }
  if [ "$st" = 0 ] && [ "$fail" = 0 ]; then
    say "selftest OK：只读子目录链接、可写目录独立、--unlink 只删链接、旧版整目录链接不被改写。"
  else
    warn "selftest 失败"
    return 1
  fi
}

if [ "$MODE" = selftest ]; then
  selftest || die "setup-worktree selftest 失败"
  exit 0
fi

enter_root

if [ "$MODE" = unlink ]; then
  n=0
  drop() {
    if [ -L "$1" ]; then
      if [ "$DRY" = 1 ]; then say "[dry-run] 将 unlink $1"; else unlink "$1"; say "已 unlink：$1"; fi
      n=$((n + 1))
    fi
  }
  # Legacy whole-directory link first, then the per-subdirectory links.
  drop "${PTT_ROOT}/.cache"
  if [ -d "${PTT_ROOT}/.cache" ]; then
    for name in $SHARED_CACHE; do
      drop "${PTT_ROOT}/.cache/${name}"
    done
  fi
  drop "${PTT_ROOT}/apps/desktop/node_modules"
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
  [ -e "${src}" ] || { say "主仓库没有 ${rel}，跳过。"; return 0; }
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

cache_dir="${PTT_ROOT}/.cache"
if [ -L "${cache_dir}" ]; then
  warn "worktree 的 .cache 仍是旧版整目录软链；先运行 bash scripts/setup-worktree.sh --unlink，再重跑本脚本。本次跳过 .cache 子目录链接。"
else
  for name in $SHARED_CACHE; do
    link_one ".cache/${name}"
  done
fi
link_one apps/desktop/node_modules
link_fixture_files

# 悬空软链：目标被删或移动时给出恢复步骤
for rel in $SHARED_CACHE; do
  p="${PTT_ROOT}/.cache/${rel}"
  if [ -L "$p" ] && [ ! -e "$p" ]; then
    warn ".cache/${rel} 是悬空软链（目标 $(readlink "$p") 不存在）。先在主仓库恢复它，再删掉这条软链重跑本脚本。"
  fi
done
p="${PTT_ROOT}/apps/desktop/node_modules"
if [ -L "$p" ] && [ ! -e "$p" ]; then
  warn "apps/desktop/node_modules 是悬空软链（目标 $(readlink "$p") 不存在）。先在主仓库恢复它，再删掉这条软链重跑本脚本。"
fi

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
