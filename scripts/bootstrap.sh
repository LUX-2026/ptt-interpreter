#!/usr/bin/env bash
# 新机器一键初始化：工具链 → 依赖 → 模型 → 校验。幂等，可重复运行。
# 用法：bash scripts/bootstrap.sh [--skip-models] [--skip-frontend] [--with-dev-tools] [--with-blackhole-hint] [--help]
#   --with-dev-tools       可选：cargo install cargo-nextest cargo-deny typos-cli git-cliff（已装跳过；联网失败只 warn，不使整体失败；较慢）
#   --with-blackhole-hint  可选：结尾“下一步”里展开 BlackHole 安装提示（只提示，脚本绝不自动安装；需管理员密码，由你亲自执行）
#   新机器一条命令：bash scripts/bootstrap.sh（构建/开发所需联网依赖已在仓库启用；只有 Playwright UI 冒烟需可选安装，见 CONTRIBUTING.md）。
# 行为：不使用 set -e（某一步失败要继续跑完并在末尾汇总）；每个联网步骤都有超时；
#   Rust 安装默认走 rustup 官方源；网络需要镜像时自行设置 RUSTUP_DIST_SERVER / RUSTUP_UPDATE_ROOT；
#   下载的 rustup 安装脚本执行前会打印来源（只落在 mktemp 临时文件，退出即删）；
#   cargo fetch 只用 --locked（绝不改 Cargo.lock）；pnpm 有锁文件时用 --frozen-lockfile；未知参数报错退出 2。
# 退出码：0 全部通过；1 存在失败项（见汇总与 CONTRIBUTING.md「本机环境出问题时先跑 doctor.sh」）；2 用法错误或需要你先操作（如装 Xcode CLT）。
set -uo pipefail
. "$(dirname "$0")/lib/common.sh" || exit 1
enter_root

SKIP_MODELS=0; SKIP_FRONTEND=0; WITH_DEV_TOOLS=0; WITH_BLACKHOLE_HINT=0
for a in "$@"; do
  case "$a" in
    --skip-models) SKIP_MODELS=1 ;;
    --skip-frontend) SKIP_FRONTEND=1 ;;
    --with-dev-tools) WITH_DEV_TOOLS=1 ;;
    --with-blackhole-hint) WITH_BLACKHOLE_HINT=1 ;;
    --help|-h) usage; exit 0 ;;
    *) usage_err "未知参数：$a" ;;
  esac
done

RESULTS=()
ok()   { echo "✓ $1"; RESULTS+=("✓ $1"); }
warn() { echo "! $1"; RESULTS+=("! $1"); }
HAS_FAIL=0
fail() { echo "✗ $1"; RESULTS+=("✗ $1"); HAS_FAIL=1; }
step() { echo; echo "==> $1"; }

# 运行命令，输出先存临时文件；失败时回显末尾 40 行（成功则静默），返回原退出码
run_logged() {
  local log rc=0
  make_tmp_file log
  "$@" >"$log" 2>&1 || rc=$?
  if [[ $rc -ne 0 ]]; then tail -n 40 "$log"; fi
  return $rc
}

[[ "$(uname -s)" == "Darwin" ]] || { echo "当前仅支持 macOS（Windows 为未来计划）"; exit 1; }
MACOS_VER="$(sw_vers -productVersion)"
echo "macOS ${MACOS_VER}，芯片 $(uname -m)"
if is_rosetta; then
  warn "当前终端运行在 Rosetta 下（uname -m 显示 x86_64，但机器是 Apple 芯片）：rustup 会装成 x86_64 主机工具链，构建与模型架构判断会按 Intel 处理。建议在“原生”终端（Terminal/iTerm 关闭“使用 Rosetta 打开”）重跑"
fi
awk -v v="$MACOS_VER" 'BEGIN{split(v,a,".");exit !((a[1]>15)||(a[1]==15&&a[2]>=0))}' \
  && ok "系统版本 ≥15.0" || warn "系统低于 15.0：v1 仅支持 macOS ≥15.0，运行与真机验收需升级"

for t in curl shasum tar; do
  command -v "$t" >/dev/null 2>&1 || { fail "缺少系统命令 ${t}（macOS 自带，PATH 可能被改坏）"; echo "汇总：环境异常，先修 PATH 后重试"; exit 1; }
done

step "1/6 Xcode 命令行工具"
if xcode-select -p >/dev/null 2>&1; then ok "Xcode CLT 已安装"
else
  warn "未安装 Xcode CLT，正在触发安装弹窗，装完后重新运行本脚本"
  xcode-select --install 2>/dev/null || true
  exit 2
fi

step "2/6 源配置"
# 仓库内配置必须存在（C10）；默认官方源，用户如在本机设置镜像则沿用
[[ -f .cargo/config.toml ]] && ok ".cargo/config.toml" \
  || fail "缺少 .cargo/config.toml（应包含 sherpa 静态库缓存目录设置；重新 clone 仓库可恢复）"
[[ -f .npmrc ]] && grep -q 'registry' .npmrc \
  && ok ".npmrc（npm registry）" || fail "缺少 .npmrc 的 registry 配置（重新 clone 仓库可恢复）"
mkdir -p "$HOME/.cargo"
# rustup 镜像变量对本次初始化全程生效（含 rust-toolchain.toml 触发的工具链下载）；用户已设置则尊重
if [[ -n "${RUSTUP_DIST_SERVER:-}" ]]; then echo "使用自定义 RUSTUP_DIST_SERVER=$RUSTUP_DIST_SERVER"; fi
if [[ -n "${RUSTUP_UPDATE_ROOT:-}" ]]; then echo "使用自定义 RUSTUP_UPDATE_ROOT=$RUSTUP_UPDATE_ROOT"; fi

install_rust() {
  local installer
  make_tmp_file installer
  echo "下载 rustup 安装脚本：https://sh.rustup.rs"
  if ! curl -fsSL --connect-timeout 15 --max-time 60 --retry 2 --retry-delay 2 https://sh.rustup.rs -o "$installer" || [[ ! -s "$installer" ]]; then
    fail "无法下载 rustup-init。下一步：检查网络/代理后重跑，或手动按 https://rustup.rs 安装"; return 1
  fi
  echo "即将执行来自 https://sh.rustup.rs 的 rustup 安装脚本（未做签名校验，如不信任请 Ctrl-C 后手动安装）"
  if with_timeout 1800 sh "$installer" -y --profile minimal; then ok "Rust 已安装"; return 0; fi
  fail "Rust 安装失败。下一步：检查网络后重跑本脚本（rustup 安装可重复执行）"; return 1
}
if [[ ! -f "$HOME/.cargo/env" ]] && ! command -v rustup >/dev/null; then
  echo "安装 Rust（rustup）"
  install_rust
fi
# shellcheck disable=SC1091
[[ -f "$HOME/.cargo/env" ]] && source "$HOME/.cargo/env"
if command -v cargo >/dev/null; then
  if cargo --version >/dev/null 2>&1; then :
  else
    echo "cargo 首次运行失败（多半是按 rust-toolchain.toml 下载工具链失败），重试一次"
    with_timeout 1800 cargo --version >/dev/null 2>&1 || true
  fi
  if v="$(cargo --version 2>/dev/null)"; then ok "cargo $(echo "$v" | awk '{print $2}')"
  else fail "cargo 无法运行。下一步：手动 rustup toolchain install（版本见 rust-toolchain.toml）后重跑"; fi
else fail "缺少 cargo"; fi
# 双架构 target：--arch universal（build-dmg 默认）与 sherpa 的两份归档都依赖它；rustup 已装才执行，幂等
if command -v rustup >/dev/null 2>&1; then
  if with_timeout 900 rustup target add aarch64-apple-darwin x86_64-apple-darwin >/dev/null 2>&1; then ok "Rust target：aarch64 与 x86_64 已就绪"
  else fail "rustup target add 失败（universal 打包需要双架构）。下一步：检查网络后重跑本脚本，或手动 rustup target add aarch64-apple-darwin x86_64-apple-darwin"; fi
fi
echo "依赖默认走 crates.io 与 npm 官方源；需要镜像请在本机 ~/.cargo/config.toml 或 ~/.npmrc 自行配置"

step "3/6 基础工具（jq / Node / pnpm / uv）"
have_brew=0; command -v brew >/dev/null && have_brew=1
install_hint() { echo "  请安装：$1（brew install $1，或见 CONTRIBUTING.md「环境要求」）"; }
brew_install() { with_timeout 900 brew install "$1"; }
if command -v jq >/dev/null; then ok "jq"; else
  if [[ $have_brew -eq 1 ]]; then brew_install jq && ok "jq 已安装" || fail "jq 安装失败（检查网络；可重跑）"; else fail "缺少 jq（且无 Homebrew）"; install_hint jq; fi
fi
if command -v node >/dev/null; then
  ok "node $(node -v)"
  node_major="$(node -v | sed 's/^v//; s/\..*//')"
  case "$node_major" in ''|*[!0-9]*) ;; *) [[ "$node_major" -ge 24 ]] || warn "node 低于 24：.npmrc 开启了 engine-strict，pnpm install 会失败（brew upgrade node）" ;; esac
else
  if [[ $have_brew -eq 1 ]]; then brew_install node && ok "node 已安装" || fail "node 安装失败（检查网络；可重跑）"; else fail "缺少 node（且无 Homebrew）"; install_hint node; fi
fi
if command -v pnpm >/dev/null; then ok "pnpm $(pnpm -v 2>/dev/null || echo '?')"; else
  # 版本以 apps/desktop/package.json 的 packageManager 为准（jq 读取；jq 缺失或取不到则 latest）
  pnpm_spec=""
  command -v jq >/dev/null 2>&1 && pnpm_spec="$(jq -r '(.packageManager // "") | select(startswith("pnpm@"))' apps/desktop/package.json 2>/dev/null | head -n 1)"
  pnpm_spec="${pnpm_spec:-pnpm@latest}"
  if command -v corepack >/dev/null; then
    ( with_timeout 300 corepack enable && with_timeout 300 corepack prepare "$pnpm_spec" --activate ) \
      && ok "pnpm 已启用（${pnpm_spec}）" || fail "pnpm 启用失败（corepack；可重跑，或 npm install -g pnpm）"
  elif command -v npm >/dev/null; then
    with_timeout 300 npm install -g pnpm && ok "pnpm 已安装" || fail "pnpm 安装失败（全局目录无权限时不要 sudo，改用 corepack 或 brew install pnpm）"
  else fail "缺少 pnpm（先装 node）"; fi
fi
if command -v uv >/dev/null; then ok "uv（e2e 测试环境用）"; else
  warn "未安装 uv：端到端测试环境（scripts/e2e-setup.sh）需要；首启与出包不受影响（brew install uv）"
fi
# sccache：用户级 ~/.cargo/config.toml 配了 rustc-wrapper 而命令不存在时，所有 cargo 命令都会失败。只提示，绝不改用户配置
user_wrapper=""
for cfg in "$HOME/.cargo/config.toml" "$HOME/.cargo/config"; do
  [[ -f "$cfg" ]] || continue
  user_wrapper="$(grep -E '^[[:space:]]*rustc-wrapper[[:space:]]*=' "$cfg" 2>/dev/null | head -n 1 | awk -F'"' '{print $2}')"
  [[ -n "$user_wrapper" ]] && break
done
if [[ -z "$user_wrapper" ]]; then ok "用户级 cargo 未配置 rustc-wrapper（sccache 可选）"
elif command -v "$user_wrapper" >/dev/null 2>&1; then ok "rustc-wrapper=$user_wrapper 已就绪"
else fail "~/.cargo/config.toml 配置了 rustc-wrapper = \"$user_wrapper\"，但本机没有该命令，所有 cargo 命令都会失败。下一步：brew install ${user_wrapper}；或删除该配置行（本脚本不改你的用户配置；仓库内 .cargo/config.toml 不受影响）"
fi
# libclang：signalsmith-stretch 经 bindgen 构建需要；通常随 Xcode CLT 提供
clang_lib="$(xcode-select -p 2>/dev/null)/usr/lib/libclang.dylib"
if [[ -n "${LIBCLANG_PATH:-}" || -f "$clang_lib" ]]; then ok "libclang 可用（signalsmith-stretch 构建用）"
else warn "未找到 libclang（${clang_lib}）：signalsmith-stretch 的 bindgen 构建会失败。下一步：xcode-select --install，或设置 LIBCLANG_PATH 为含 libclang.dylib 的目录"; fi

if [[ $WITH_DEV_TOOLS -eq 1 ]]; then
  echo "可选开发工具（--with-dev-tools；cargo install 联网编译较慢，失败只告警）"
  if ! command -v cargo >/dev/null; then warn "缺少 cargo，跳过开发工具"; else
    # 格式：crate:检测用的可执行文件名
    for spec in cargo-nextest:cargo-nextest cargo-deny:cargo-deny cargo-about:cargo-about typos-cli:typos git-cliff:git-cliff; do
      crate="${spec%%:*}"; bin="${spec##*:}"
      if command -v "$bin" >/dev/null 2>&1; then ok "$crate 已安装"; continue; fi
      if run_logged with_timeout 1800 cargo install --locked "$crate"; then ok "$crate 已安装"
      else warn "$crate 安装失败（网络/编译问题；可稍后单独 cargo install --locked ${crate}，不影响其余步骤）"; fi
    done
  fi
fi

step "4/6 项目依赖"
if command -v cargo >/dev/null; then
  # 只用 --locked：失败就报告，绝不退回到会改写 Cargo.lock 的无 --locked 形式
  if run_logged with_timeout 900 cargo fetch --locked; then ok "cargo 依赖已获取"
  else warn "cargo fetch --locked 失败（不修改锁文件；先确认网络，Cargo.lock 与 Cargo.toml 不一致时需先更新锁文件再重跑）"; fi
fi
if [[ $SKIP_FRONTEND -eq 1 ]]; then warn "已跳过前端依赖"
elif [[ -f apps/desktop/package.json ]] && command -v pnpm >/dev/null; then
  pnpm_args=(install)
  [[ -f apps/desktop/pnpm-lock.yaml ]] && pnpm_args=(install --frozen-lockfile)
  if (cd apps/desktop && with_timeout 900 pnpm "${pnpm_args[@]}"); then ok "前端依赖已安装"
  else fail "pnpm install 失败（锁文件与 package.json 不一致时先在开发分支更新锁文件；网络问题可重跑）"; fi
else warn "前端目录尚无 package.json 或缺 pnpm，跳过"; fi

step "5/6 sherpa-onnx 静态库、模型与驱动（本地缓存 .cache/，不入库）"
# sherpa 静态库：sherpa-onnx-sys 的 build.rs 在 SHERPA_ONNX_ARCHIVE_DIR 缺文件时直接报错，check 必失败；与 --skip-models 无关，故不跳过
bash scripts/fetch-sherpa-libs.sh && ok "sherpa-onnx 静态库已就绪（arm64 与 x64，.cache/sherpa-libs）" \
  || fail "sherpa-onnx 静态库下载/校验失败（可重跑续传；网络不稳可设 PTT_GITHUB_PROXY，见 fetch-sherpa-libs.sh --help）"
if [[ $SKIP_MODELS -eq 1 ]]; then warn "已跳过模型"
else
  bash scripts/fetch-models.sh && ok "模型已就绪" || fail "模型下载失败（可重复运行续传；网络不稳可设 PTT_GITHUB_PROXY，见 fetch-models.sh --help）"
  if vlog_out="$(bash scripts/verify-models.sh 2>&1)"; then ok "模型 sha256 校验通过"
  else printf '%s\n' "$vlog_out"; fail "模型校验未通过（重跑 scripts/fetch-models.sh；仍不符请检查网络代理或磁盘空间）"; fi
fi

step "6/6 自检"
bash scripts/check.sh && ok "scripts/check.sh 通过" || fail "scripts/check.sh 未通过"
if run_logged bash scripts/check-contracts.sh; then ok "契约一致性通过"; else fail "契约检查未通过（上方为末尾输出；完整输出：bash scripts/check-contracts.sh）"; fi
# 悬浮字幕的非激活/盖全屏能力依赖 tauri-nspanel；它不是默认启用项，需人工批准后才启用（不影响 check，只 warn）
if grep -q 'tauri-nspanel' apps/desktop/src-tauri/Cargo.toml 2>/dev/null; then ok "tauri-nspanel 已在 src-tauri/Cargo.toml 声明"
else warn "tauri-nspanel 未启用：悬浮字幕的非激活/盖全屏为空实现（不影响 check）。下一步（人工）：bash scripts/enable-online-deps.sh --only tauri-nspanel 预览，批准后 bash scripts/enable-online-deps.sh --apply --only tauri-nspanel"; fi

echo; echo "================ 汇总 ================"
printf '%s\n' ${RESULTS[@]+"${RESULTS[@]}"}
if [[ $HAS_FAIL -ne 0 ]]; then echo "存在失败项，见上方；排查环境问题可运行 bash scripts/doctor.sh"; exit 1; fi
echo "初始化完成。下一步：阅读 CONTRIBUTING.md，用 bash scripts/bootstrap.sh --help 查看可用参数。"
echo
echo "---------- 下一步清单（脚本不会替你做这些）----------"
echo "1.（可选）Playwright UI 冒烟依赖：bash scripts/enable-online-deps.sh --apply --only playwright（先不带 --apply 预览）；构建/开发所需联网依赖（sherpa-onnx / genai / tauri-nspanel / rusqlite / rubato-rtrb 等）已在仓库启用，无需再跑 enable-online-deps.sh"
echo "2. BlackHole 虚拟声卡：需管理员密码、装完音频会中断 1–2 秒，请你亲自安装，脚本不自动装（见 CONTRIBUTING.md「开发运行」）"
if [[ $WITH_BLACKHOLE_HINT -eq 1 ]]; then
  echo "     提示：安装包 BlackHole 2ch 0.7.1 由 scripts/fetch-models.sh 下载到 .cache/models/（sha256 已校验）；在 Finder 里双击该 .pkg 按向导安装；"
  echo "     装完在“音频 MIDI 设置”里确认出现 BlackHole 2ch；会议软件的麦克风选它，并关闭会议软件的回声消除/自动音量。"
fi
echo "3. 本机签名证书（自用 TCC 授权稳定）：bash scripts/make-signing-cert.sh  默认 --dry-run 只预览；确认后才加 --apply（会写登录钥匙串）"
echo "4. 开发辅助工具（sccache/nextest/LSP，可选，不默认安装）：先检查  bash scripts/setup-dev-tools.sh --check  ，缺项再 --apply；见 CONTRIBUTING.md「测试与检查」"
[[ $WITH_DEV_TOOLS -eq 1 ]] || echo "5. 可选开发工具（nextest/deny/typos/git-cliff）：bash scripts/bootstrap.sh --with-dev-tools"
