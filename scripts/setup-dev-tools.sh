#!/usr/bin/env bash
# 开发辅助工具：检查/安装 sccache、cargo-nextest、typescript-language-server、svelte-language-server、rustup 组件，
# 并在“用户级” ~/.cargo/config.toml 启用 sccache；Claude Code 插件只打印命令，不自动装。幂等，可重复运行。
# 用法：bash scripts/setup-dev-tools.sh [--check | --apply] [--help]
#   --check（默认）只检查并打印缺什么与安装命令，不改任何东西；--apply 才安装缺失项并写 ~/.cargo/config.toml 的 sccache 段。
# 源：默认使用 Homebrew / npm / crates.io 官方源；需要镜像请在本机环境变量或 ~/.npmrc / ~/.cargo/config.toml 自行配置。
# 行为：sccache 优先 brew（无 brew 则 cargo install --locked）；nextest 用 cargo install --locked；npm 全局包绑定当前 node 版本（fnm 切换版本后需重装）；
#   用户级 cargo 配置：文件不存在则新建；已含 rustc-wrapper 则跳过；已有 [build] 段但无 rustc-wrapper 时不擅自改，打印手工步骤。不动项目 .cargo/config.toml，不清 target。
# 退出码：0 全部就绪（或 --apply 成功）；1 --check 发现缺项或 --apply 有失败；2 用法错误。详见 CONTRIBUTING.md「测试与检查」。
set -uo pipefail
. "$(dirname "$0")/lib/common.sh" || exit 1

MODE="check"
for a in "$@"; do
  case "$a" in
    --help|-h) usage; exit 0 ;;
    --check) MODE="check" ;;
    --apply) MODE="apply" ;;
    *) usage_err "未知参数：$a" ;;
  esac
done
enter_root

MISSING=0; FAILED=0

ok()   { say "  ok   $1"; }
miss() { say "  缺   $1"; MISSING=$((MISSING+1)); }
try()  { # try 描述 命令...
  local d="$1"; shift
  say "  装   $d"
  if "$@"; then return 0; fi
  warn "$d 失败。下一步：手动运行 $*"; FAILED=$((FAILED+1)); return 1
}

say "== 1. sccache（Rust 编译缓存）"
if command -v sccache >/dev/null 2>&1; then ok "sccache $(sccache --version 2>/dev/null | head -n 1)"
else
  miss "sccache"
  if [ "$MODE" = apply ]; then
    if command -v brew >/dev/null 2>&1; then
      try "brew install sccache" brew install sccache
    else
      try "cargo install --locked sccache" cargo install --locked sccache
    fi
  else say "       安装：brew install sccache（或 cargo install --locked sccache）"; fi
fi

say "== 2. cargo-nextest"
if command -v cargo-nextest >/dev/null 2>&1; then ok "cargo-nextest $(cargo nextest --version 2>/dev/null | head -n 1)"
else
  miss "cargo-nextest"
  if [ "$MODE" = apply ]; then try "cargo install --locked cargo-nextest" cargo install --locked cargo-nextest
  else say "       安装：cargo install --locked cargo-nextest"; fi
fi

say "== 3. rustup 组件（rust-analyzer 等，见 rust-toolchain.toml）"
if command -v rustup >/dev/null 2>&1; then
  if rust-analyzer --version >/dev/null 2>&1; then ok "rust-analyzer $(rust-analyzer --version 2>/dev/null)"
  else
    miss "rust-analyzer 组件（~/.cargo/bin/rust-analyzer 只是 rustup 空壳）"
    if [ "$MODE" = apply ]; then try "rustup component add rust-analyzer" rustup component add rust-analyzer
    else say "       安装：在仓库根目录运行 rustup component add rust-analyzer"; fi
  fi
else miss "rustup（见 CONTRIBUTING.md「环境要求」）"; fi

say "== 4. Node 全局语言服务（绑定当前 node 版本：$(node --version 2>/dev/null || echo 未找到)）"
if command -v npm >/dev/null 2>&1; then
  NPM_MISS=""
  command -v typescript-language-server >/dev/null 2>&1 && ok "typescript-language-server" || { miss "typescript-language-server"; NPM_MISS="$NPM_MISS typescript typescript-language-server"; }
  command -v svelteserver >/dev/null 2>&1 && ok "svelteserver（svelte-language-server）" || { miss "svelteserver（svelte-language-server）"; NPM_MISS="$NPM_MISS svelte-language-server"; }
  if [ -n "$NPM_MISS" ]; then
    if [ "$MODE" = apply ]; then
      # shellcheck disable=SC2086
      try "npm i -g${NPM_MISS}" npm i -g $NPM_MISS
    else say "       安装：npm i -g$NPM_MISS"; fi
  fi
else miss "npm（先装 Node，见 CONTRIBUTING.md「环境要求」）"; fi

say "== 5. 用户级 sccache 配置（~/.cargo/config.toml 的 [build] rustc-wrapper）"
CFG="${CARGO_HOME:-$HOME/.cargo}/config.toml"
if [ -f "$CFG" ] && grep -qE '^[[:space:]]*rustc-wrapper' "$CFG"; then ok "$CFG 已含 rustc-wrapper"
elif [ -f "$CFG" ] && grep -qE '^[[:space:]]*\[build\]' "$CFG"; then
  miss "$CFG 已有 [build] 段但无 rustc-wrapper"
  say "       请手工在其 [build] 下加一行：rustc-wrapper = \"sccache\"（脚本不擅自改你已有的配置）"
else
  miss "$CFG 未启用 sccache"
  if [ "$MODE" = apply ]; then
    if [ -f "$CFG" ]; then printf '\n[build]\nrustc-wrapper = "sccache"\n' >> "$CFG"
    else mkdir -p "$(dirname "$CFG")" && printf '[build]\nrustc-wrapper = "sccache"\n' > "$CFG"; fi \
      && say "  写入 $CFG" || { warn "写入 $CFG 失败。下一步：手工创建并加 [build] rustc-wrapper = \"sccache\""; FAILED=$((FAILED+1)); }
  else say "       --apply 会写入：[build] rustc-wrapper = \"sccache\""; fi
fi

say "== 6. Claude Code 插件（只提示，不自动装；需用户级 scope，装完重启会话生效）"
if command -v claude >/dev/null 2>&1; then
  PL="$(claude plugin list 2>/dev/null || true)"
  for p in rust-analyzer-lsp typescript-lsp; do
    if printf '%s\n' "$PL" | grep -q "$p@claude-plugins-official"; then ok "$p"
    else say "  缺   ${p}：claude plugin install $p@claude-plugins-official"; fi
  done
  say "  注：官方市场没有 Svelte LSP 插件，.svelte 文件暂无 LSP"
else say "  未找到 claude 命令，跳过插件检查"; fi

echo
if [ "$MODE" = apply ]; then
  if [ "$FAILED" -ne 0 ]; then say "有 $FAILED 项安装失败，见上方“下一步”。"; exit 1; fi
  say "完成。建议再运行 bash scripts/setup-dev-tools.sh --check 复验；sccache 统计：sccache --show-stats"; exit 0
fi
if [ "$MISSING" -ne 0 ]; then say "缺 $MISSING 项。确认后运行：bash scripts/setup-dev-tools.sh --apply"; exit 1; fi
say "全部就绪。"; exit 0
