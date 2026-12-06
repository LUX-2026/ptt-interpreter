#!/usr/bin/env bash
# 提交前检查：本地手动运行，CI 也会执行同一套检查（spec/engineering.md §9）
# 用法：bash scripts/check.sh [--require-frontend] [--help]
#   三组并行：①Rust 主线（fmt → clippy → 绑定漂移 → 许可，共用 cargo 锁，串行）②静态脚本组 ③前端组；
#   组间无依赖，并行跑，失败时打印对应组日志。--require-frontend：缺前端依赖时失败。
# 退出码：0 通过；1 某项检查失败；2 用法错误或缺工具（cargo/pnpm）。不联网、不改文件（cargo 可能写 target/）。
set -euo pipefail
. "$(dirname "$0")/lib/common.sh"
REQUIRE_FRONTEND=0
for a in "$@"; do
  case "$a" in
    --help|-h) usage; exit 0 ;;
    --require-frontend) REQUIRE_FRONTEND=1 ;;
    *) usage_err "未知参数：$a" ;;
  esac
done
enter_root
# shellcheck disable=SC1091
[ -f "$HOME/.cargo/env" ] && . "$HOME/.cargo/env"
need_cmd cargo "先运行 bash scripts/bootstrap.sh（安装 Rust），或 source ~/.cargo/env"

TMP="$(mktemp -d)"; trap 'rm -r "$TMP"' EXIT
FAILED=""

# 组 2：静态脚本（纯文件扫描；仅在 cargo-about 已安装时额外校验生成清单，避免缺工具的机器误报）
(
  set -e
  echo "==> 平台隔离";      bash scripts/check-platform-isolation.sh
  echo "==> 模型计划成员守卫"; bash scripts/check-model-plan.sh
  echo "==> 配置真值（键存在 / 重复 writer / 生效时机 / lang.peer=auto）"; bash scripts/check-config-truth.sh
  echo "==> 丢弃可失败返回值（let _ = 须写理由）"; bash scripts/check-discarded-results.sh
  echo "==> shell 变量编码"; bash scripts/check-shell-var-encoding.sh
  echo "==> 设计一致性闸（v3 令牌存在 / 旧 v2 归零 / 组件裸 hex 归零 / HUD 皮肤拆分 / 字号基线）"; python3 scripts/check-tokens.py
  echo "==> 文档清单（唯一清单 / 预算 / 过程产物门禁）"; python3 scripts/check-docs-manifest.py
  echo "==> 清单与第三方许可文档一致"; bash scripts/gen-licenses.sh --check-docs
  echo "==> 第三方许可清单自检（--selftest，离线、假 cargo）"; bash scripts/gen-licenses.sh --selftest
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
if [[ -d apps/desktop/node_modules ]]; then
  need_cmd pnpm "bash scripts/bootstrap.sh（或 corepack enable）；前端依赖已装但找不到 pnpm"
  (
    set -e
    echo "==> 前端 check（svelte-check + eslint）";  pnpm -C apps/desktop check
    echo "==> 前端 test（vitest）";                  pnpm -C apps/desktop test
    echo "==> 前端 build";                           pnpm -C apps/desktop build
  ) > "$TMP/front.log" 2>&1 &
  FRONT_PID=$!
else
  FRONT_SKIPPED=1
fi

# 组 1：Rust 主线（fmt → clippy → 绑定漂移 → 许可；均需 cargo 锁，串行）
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

if [ -n "$FAILED" ]; then
  echo "失败：${FAILED# } 组未通过（日志见上）"
  exit 1
fi
if [[ $FRONT_SKIPPED == 1 ]]; then
  echo "!! 前端未检查（缺依赖）：请运行 pnpm -C apps/desktop install 后重试"
  if [[ $REQUIRE_FRONTEND == 1 ]]; then echo "失败：指定了 --require-frontend"; exit 1; fi
  echo "Rust 与静态检查通过（前端未检查）"
else
  echo "全部通过"
fi
