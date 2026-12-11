#!/usr/bin/env bash
# 提交前检查：本地手动运行，CI 也会执行同一套检查（spec/engineering.md §9）
# 用法：bash scripts/check.sh [--all] [--full] [--require-frontend] [--help]
#   默认按本次改动涉及的路径选组：纯文档/纯前端/纯 Rust 改动不跑无关的组；--all 强制全组。
#   --full 在 --all 基础上，三组结束后串行追加 scripts/check-contracts.sh，并要求前端依赖存在（缺依赖直接失败）。
#   三组并行：①Rust 主线（fmt → clippy → 绑定漂移 → 许可，共用 cargo 锁，串行）②静态脚本组 ③前端组；
#   组间无依赖，并行跑，失败时打印对应组日志。--require-frontend：缺前端依赖时失败。
# 退出码：0 通过；1 某项检查失败；2 用法错误或缺工具（cargo/pnpm）。不联网、不改文件（cargo 可能写 target/）。
set -euo pipefail
. "$(dirname "$0")/lib/common.sh"
REQUIRE_FRONTEND=0
ALL=0
FULL=0
for a in "$@"; do
  case "$a" in
    --help|-h) usage; exit 0 ;;
    --all) ALL=1 ;;
    --full) ALL=1; FULL=1; REQUIRE_FRONTEND=1 ;;
    --require-frontend) REQUIRE_FRONTEND=1 ;;
    *) usage_err "未知参数：$a" ;;
  esac
done
enter_root
# shellcheck disable=SC1091
[ -f "$HOME/.cargo/env" ] && . "$HOME/.cargo/env"

TMP="$(mktemp -d)"; trap 'rm -r "$TMP"' EXIT
FAILED=""

# ---- 按改动范围选组（--all 强制全跑）----
# 规则只有一份：.github/ci-paths.yml（CI 的 ci-changed-groups.sh 也读它），避免本地与 CI 各写一套后走样。
#   需要 Rust = 存在一个改动文件既不匹配 no_rust 也不匹配 no_rust_tests
#   命中 rust_tests_required 的改动强制跑 Rust（即使匹配 no_rust_tests，例如拉模型/生成夹具的脚本）
#   需要前端 = 存在一个改动文件匹配 frontend_paths
# 任何不确定（git 不可用、取不到 baseline、diff 为空、读不到配置）都按“需要跑”处理。
# 测试钩子：CHECK_CHANGED_FILES 替换改动列表（换行分隔），便于验证选组逻辑。
NEED_RUST=1
NEED_FRONT=1
CI_PATHS=".github/ci-paths.yml"
# 取某个 section 下所有 pattern，用 | 连接（去掉 YAML 的单引号）；读不到时输出空，调用方按全跑处理。
ci_patterns() {
  awk -v sec="$1" '
    /^[A-Za-z_]+:/ { cur = $1; sub(/:$/, "", cur); next }
    cur == sec && /pattern:/ {
      p = $0
      sub(/^[ \t]*-[ \t]*pattern:[ \t]*/, "", p)
      sub(/[ \t]*$/, "", p)
      printf "%s|", p
    }' "$CI_PATHS" 2>/dev/null | tr -d "'"
}
# 同上的 path: 变体，给 rust_tests_required 用（条目是 git 路径前缀，不是正则）。
ci_paths() {
  awk -v sec="$1" '
    /^[A-Za-z_]+:/ { cur = $1; sub(/:$/, "", cur); next }
    cur == sec && /path:/ {
      p = $0
      sub(/^[ \t]*-[ \t]*path:[ \t]*/, "", p)
      sub(/[ \t]*$/, "", p)
      printf "%s|", p
    }' "$CI_PATHS" 2>/dev/null | tr -d "'"
}
if [[ $ALL == 0 ]] && git rev-parse --is-inside-work-tree >/dev/null 2>&1; then
  base="$(git merge-base HEAD origin/main 2>/dev/null || git rev-parse HEAD 2>/dev/null || true)"
  changed="${CHECK_CHANGED_FILES-}"
  if [ -z "$changed" ] && [ -n "$base" ]; then
    changed="$(git -c core.quotePath=false diff --name-only --no-renames "$base" 2>/dev/null || true)"
    changed="$changed$(printf '\n%s' "$(git ls-files --others --exclude-standard 2>/dev/null || true)")"
  fi
  changed="$(printf '%s\n' "$changed" | sed '/^[[:space:]]*$/d')"
  skip_re="$(ci_patterns no_rust || true)";        skip_re="${skip_re%|}"
  extra_re="$(ci_patterns no_rust_tests || true)"; extra_re="${extra_re%|}"
  front_re="$(ci_patterns frontend_paths || true)"; front_re="${front_re%|}"
  required_re="$(ci_paths rust_tests_required || true)"; required_re="${required_re%|}"
  if [ -z "$skip_re" ] || [ -z "$extra_re" ] || [ -z "$front_re" ] || [ -z "$required_re" ]; then
    echo "!! 读不到 $CI_PATHS 的选组规则，按全组检查处理"
  elif [ -n "$changed" ]; then
    grep -qvE "^($skip_re|$extra_re)" <<< "$changed" || NEED_RUST=0
    if [ -n "$required_re" ] && grep -qE "^($required_re)" <<< "$changed"; then NEED_RUST=1; fi
    grep -qE "^($front_re)" <<< "$changed" || NEED_FRONT=0
  fi
fi
if [[ $NEED_RUST == 0 ]]; then echo "==> Rust：本次改动不涉及，跳过（--all 强制全跑）"; fi
if [[ $NEED_FRONT == 0 ]]; then echo "==> 前端：本次改动不涉及，跳过（--all 强制全跑）"; fi

# 组 2：静态脚本（不调 cargo，纯文件扫描）
(
  set -e
  echo "==> 平台隔离";      bash scripts/check-platform-isolation.sh
  echo "==> 模型计划成员守卫"; bash scripts/check-model-plan.sh
  echo "==> 配置真值（键存在 / 重复 writer / 生效时机 / lang.peer=auto）"; bash scripts/check-config-truth.sh
  echo "==> 拒绝码字面量（spec/ipc 的 rejected:<id> ↔ 代码双向一致）"; python3 scripts/check-rejected-codes.py
  echo "==> 命令覆盖（注册表 ↔ e2e 遍历表）"; python3 scripts/check-command-coverage.py
  echo "==> 硬编码中文（界面文案须走 i18n）"; python3 -I scripts/py/check_hardcoded_cn.py .
  echo "==> 脚本套件（语法 / 孤儿门禁 / 离线自检）"; python3 -I scripts/check-scripts.py --selftest
  echo "==> 丢弃可失败返回值（let _ = 须写理由）"; bash scripts/check-discarded-results.sh
  echo "==> shell 变量编码"; bash scripts/check-shell-var-encoding.sh
  echo "==> 设计一致性闸（v3 令牌存在 / 旧 v2 归零 / 组件裸 hex 归零 / HUD 皮肤拆分 / 字号基线）"; python3 scripts/check-tokens.py
  echo "==> 文档清单（唯一清单 / 预算 / 过程产物门禁）"; python3 scripts/check-docs-manifest.py
  echo "==> 清单与第三方许可文档一致"; bash scripts/gen-licenses.sh --check-docs
  echo "==> 生成清单漂移（cargo-about --check）"
  if cargo about --version >/dev/null 2>&1; then
    bash scripts/gen-licenses.sh --check
  else
    echo "!! 跳过：未安装 cargo-about。下一步：cargo install --locked cargo-about（或 bash scripts/bootstrap.sh --with-dev-tools）"
  fi
) > "$TMP/static.log" 2>&1 &
SIDE_PID=$!

# 组 3：前端（svelte-check → vitest → build，彼此有产物依赖，组内串行）
FRONT_SKIPPED=0
FRONT_SKIP_REASON=""
if [[ $NEED_FRONT == 0 ]]; then
  FRONT_SKIPPED=1; FRONT_SKIP_REASON=nochange
elif [[ -d apps/desktop/node_modules ]]; then
  need_cmd pnpm "bash scripts/bootstrap.sh（或 corepack enable）；前端依赖已装但找不到 pnpm"
  (
    set -e
    echo "==> 前端 check（svelte-check + eslint）";  pnpm -C apps/desktop check
    # At the default concurrency this machine's load turns vitest's 60–120 s timeouts into red
    # (i18n orphan-key scan, pr-body-check selftest) that pass on a re-run, so a full run cost a
    # second round every time. CI's concurrency does not depend on this machine: it keeps the
    # default.
    if [ -n "${CI:-}" ]; then
      echo "==> 前端 test（vitest）";                pnpm -C apps/desktop test
    else
      echo "==> 前端 test（vitest，--maxWorkers=2）"; pnpm -C apps/desktop test --maxWorkers=2
    fi
    echo "==> 前端 build";                           pnpm -C apps/desktop build
  ) > "$TMP/front.log" 2>&1 &
  FRONT_PID=$!
else
  FRONT_SKIPPED=1; FRONT_SKIP_REASON=nodeps
fi

# 组 1：Rust 主线（fmt → clippy → 绑定漂移 → 许可；均需 cargo 锁，串行）
RUST_PID=""
if [[ $NEED_RUST == 1 ]]; then
  # 只有真的要跑 Rust 组才要求 cargo：纯文档/纯前端改动在不装 Rust 的机器上也能自查。
  need_cmd cargo "先运行 bash scripts/bootstrap.sh（安装 Rust），或 source ~/.cargo/env"
  {
    echo "==> cargo fmt";    cargo fmt --all -- --check
    echo "==> cargo clippy"; cargo clippy --workspace --all-targets -- -D warnings
    echo "==> IPC 绑定漂移（gen-bindings --check）"; bash scripts/gen-bindings.sh --check
    echo "==> 许可（cargo deny）"
    if command -v cargo-deny >/dev/null 2>&1; then
      cargo deny check licenses
    else
      echo "!! 跳过：未安装 cargo-deny。下一步：brew install cargo-deny 或 cargo install cargo-deny --locked（deny.toml 已备好放行清单）"
    fi
  } > "$TMP/rust.log" 2>&1 &
  RUST_PID=$!
fi

# 并行等待；任一失败即打印该组日志（先不中断其它组，便于一次看全）
for name in rust static front; do
  case "$name" in
    rust)   pid=$RUST_PID;   log="$TMP/rust.log" ;;
    static) pid=$SIDE_PID;   log="$TMP/static.log" ;;
    front)  pid=${FRONT_PID:-}; log="$TMP/front.log" ;;
  esac
  [ -n "$pid" ] || continue
  if wait "$pid"; then
    cat "$log"
  else
    cat "$log"
    FAILED="${FAILED} ${name}"
  fi
done

# --full：三组结束后串行跑契约检查；不占 cargo 锁，也不因静态组提前失败而跳过。
if [[ $FULL == 1 ]]; then
  echo "==> 契约检查（check-contracts）"
  if bash scripts/check-contracts.sh; then
    :
  else
    FAILED="${FAILED} contracts"
  fi
fi

if [ -n "$FAILED" ]; then
  echo "失败：${FAILED# } 组未通过（日志见上）"
  exit 1
fi
if [[ $FRONT_SKIPPED == 1 ]]; then
  if [[ $FRONT_SKIP_REASON == nochange ]]; then
    echo "通过（本次改动不涉及前端，前端组已跳过；--all 可强制全跑）"
  else
    echo "!! 前端未检查（缺依赖）：请运行 pnpm -C apps/desktop install 后重试"
    if [[ $REQUIRE_FRONTEND == 1 ]]; then echo "失败：指定了 --require-frontend"; exit 1; fi
    echo "Rust 与静态检查通过（前端未检查）"
  fi
else
  echo "全部通过"
fi

# 本脚本看不到 PR 正文：正文小节、界面截图与门禁放宽由 CI 的 PR self-check 校验。
echo "提示：PR 正文、界面截图与门禁放宽不在本脚本内；开 PR 前自查："
echo "      python3 scripts/pr-body-check.py --body-file <正文文件> --base origin/main --head HEAD"
