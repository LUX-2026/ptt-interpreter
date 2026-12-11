#!/usr/bin/env bash
# 用法: bash scripts/e2e-setup.sh [--deps-only] [--skip-build] [--rebuild] [--debug] [--dry-run] [--help]
#
# 一键准备 e2e 环境（幂等；可重复运行，已就绪的步骤直接跳过）：
#   1) Python 环境：tests/e2e/pyproject.toml + uv.lock → .cache/e2e-venv（uv sync --frozen --all-extras；锁文件已固定版本与哈希）。
#   2) 构建被测 app（e2e 构建）：独立 bundle id com.local.tongchuanxiang.e2e、产品名“同传箱E2E”、特性 e2e-hooks（默认构建与发布包不含），
#      CARGO_TARGET_DIR=.cache/e2e-target（不动仓库 target/），用本机固定证书 “TongChuanXiang Local Sign” 签名
#      （重编译后系统授权不失效；证书 SHA-1 由 PTT_SIGN_SHA1 或 .secrets/signing/cert-sha1.txt 提供），产物放 .cache/e2e-app/同传箱E2E.app（不碰 /Applications 里已装的 app）。
#      源码（apps/ crates/ spec/ Cargo.lock）自上次构建以来没变且工作区干净 → 跳过；--rebuild 强制重建。
#      构建后硬校验产物身份（E2E-1）：codesign -dv --verbose=4 必须含 Identifier=com.local.tongchuanxiang.e2e 与本机证书 authority，
#      Info.plist 的 CFBundleIdentifier 必须同 id；不符即失败。
#   --deps-only  只做第 1 步（无需 cargo/pnpm/证书；L1 与 doctor 够用）。
#   --skip-build 只做第 1 步 + 打印构建提示。
#   --debug      构建 debug 版（更快、产物小；**时序不代表发布版**，只用来验证流程，正式 L3 请用默认 release）。
#   --dry-run    只打印将执行的步骤，不装依赖、不构建、不签名。
# 铁律：不动系统设置；不改 /Applications；不删 target/ 或 .cache 里任何已有内容（只原子替换 .cache/e2e-app 里的本测试 app）；
#   钥匙串口令/管理员密码从不经过本脚本（签名身份已在登录钥匙串里；缺则提示你自己运行 make-signing-cert.sh）。
# 失败给下一步：缺 uv → brew install uv；缺证书 → bash scripts/make-signing-cert.sh --apply；缺 rust target → rustup target add（联网）。
# 环境变量：E2E_TARGET_DIR 覆盖构建目录（默认 .cache/e2e-target；磁盘紧张时可指到别处）；PTT_SIGN_SHA1 覆盖证书 SHA-1。
# 退出码：0 就绪；1 失败；2 用法错误或需要你操作。兼容 macOS 自带 bash 3.2。
set -euo pipefail
# shellcheck source=lib/signing-common.sh
. "$(dirname "$0")/lib/signing-common.sh"

DEPS_ONLY=0; SKIP_BUILD=0; REBUILD=0; DEBUG=0; DRY_RUN=0
while [ $# -gt 0 ]; do
  case "$1" in
    --help|-h) usage; exit 0 ;;
    --deps-only) DEPS_ONLY=1 ;;
    --skip-build) SKIP_BUILD=1 ;;
    --rebuild) REBUILD=1 ;;
    --debug) DEBUG=1 ;;
    --dry-run) DRY_RUN=1 ;;
    *) usage_err "未知参数：$1" ;;
  esac
  shift
done
enter_root
E2E_BUNDLE_ID="com.local.tongchuanxiang.e2e"
E2E_NAME="同传箱E2E"
VENV="$ROOT/.cache/e2e-venv"
OUT_DIR="$ROOT/.cache/e2e-app"
APP_OUT="$OUT_DIR/$E2E_NAME.app"
TGT="${E2E_TARGET_DIR:-$ROOT/.cache/e2e-target}"
PROFILE_DIR="release"; [ "$DEBUG" = 1 ] && PROFILE_DIR="debug"
ENTITLEMENTS="$ROOT/apps/desktop/src-tauri/Entitlements.plist"
STAMP="$OUT_DIR/.built-stamp"
dry() { [ "$DRY_RUN" = 1 ]; }

# ---- 1. Python 环境
say "== 1/2 Python 环境（.cache/e2e-venv，锁文件 tests/e2e/uv.lock）"
if dry; then
  say "  [dry-run] UV_PROJECT_ENVIRONMENT=$VENV uv sync --project tests/e2e --frozen --all-extras"
else
  need_cmd uv "brew install uv（或见 CONTRIBUTING.md「环境要求」）"
  mkdir -p "$ROOT/.cache"
  if ! UV_PROJECT_ENVIRONMENT="$VENV" with_timeout 900 uv sync --project tests/e2e --frozen --all-extras; then
    die "uv sync 失败（多半是网络问题）。下一步：检查网络/代理后重试；或临时设置 UV_DEFAULT_INDEX 指向可用镜像（锁文件记录了官方 PyPI 地址与哈希）。"
  fi
  say "  Python 环境就绪：$("$VENV/bin/python" -c 'import sys;print(sys.version.split()[0])')"
fi
[ "$DEPS_ONLY" = 1 ] && { say "完成（仅依赖）。下一步：bash scripts/e2e-doctor.sh"; exit 0; }

# ---- 2. 构建被测 app
say "== 2/2 被测 app（e2e 构建：${E2E_BUNDLE_ID}，特性 e2e-hooks）"
case "$(uname -m)" in arm64) TRIPLE="aarch64-apple-darwin" ;; *) TRIPLE="x86_64-apple-darwin" ;; esac
tree_stamp() {
  { git rev-parse "HEAD:apps/desktop" "HEAD:crates" "HEAD:spec" "HEAD:Cargo.lock" 2>/dev/null || echo "no-git"; echo "$PROFILE_DIR"; } | tr '\n' ' '
}
dirty() { [ -n "$(git status --porcelain -- apps crates spec Cargo.lock 2>/dev/null)" ]; }
if [ "$SKIP_BUILD" = 1 ]; then
  say "  已按 --skip-build 跳过。要构建：bash scripts/e2e-setup.sh（不带 --skip-build）"
  exit 0
fi
if [ "$REBUILD" = 0 ] && [ -d "$APP_OUT" ] && [ -f "$STAMP" ] && ! dirty && [ "$(cat "$STAMP")" = "$(tree_stamp)" ]; then
  say "  被测 app 已是最新（源码未变），跳过构建。强制重建：--rebuild"
  say "完成。下一步：bash scripts/e2e-doctor.sh"
  exit 0
fi

SHA="${PTT_SIGN_SHA1:-}"
[ -n "$SHA" ] || { [ -f "$SHA1_FILE" ] && SHA="$(head -n 1 "$SHA1_FILE")"; } || true
if [ -z "$SHA" ]; then
  need_user "未找到固定签名证书的 SHA-1（e2e 需要稳定 TCC 授权）。下一步：运行 bash scripts/make-signing-cert.sh --apply 创建 “TongChuanXiang Local Sign”，或设置 PTT_SIGN_SHA1=<证书 SHA-1>。"
fi
SHA="$(normalize_sha1 "$SHA")"
OVERLAY="{\"identifier\":\"$E2E_BUNDLE_ID\",\"productName\":\"$E2E_NAME\"}"
BUILD_CMD="CARGO_TARGET_DIR=$TGT apps/desktop/node_modules/.bin/tauri build --target $TRIPLE --bundles app --features e2e-hooks --config '$OVERLAY'"
[ "$DEBUG" = 1 ] && BUILD_CMD="$BUILD_CMD --debug"
if dry; then
  say "  [dry-run] 检查签名身份 $SHA 在钥匙串里；缺则提示 bash scripts/make-signing-cert.sh --apply"
  say "  [dry-run] $BUILD_CMD"
  say "  [dry-run] 产物 $TGT/$TRIPLE/$PROFILE_DIR/bundle/macos/$E2E_NAME.app → 复核 CFBundleIdentifier=${E2E_BUNDLE_ID}、二进制含 PTT_E2E_SINK"
  say "  [dry-run] 逐个签嵌套 Mach-O → 主可执行文件 → app（codesign --force --timestamp=none --entitlements $ENTITLEMENTS -s ${SHA}）→ codesign --verify --deep --strict → 核对 DR 含 identifier 与证书 SHA-1"
  say "  [dry-run] 原子替换到 ${APP_OUT}（只替换本测试 app，不碰 /Applications）"
  exit 0
fi
for tool in cargo pnpm codesign security plutil ditto; do need_cmd "$tool"; done
[ -f "$ENTITLEMENTS" ] || die "缺 $ENTITLEMENTS"
if ! security find-identity -p codesigning 2>/dev/null | grep -qi -- "$SHA"; then
  need_user "钥匙串里找不到签名身份 ${SHA}（TongChuanXiang Local Sign）。下一步：确认登录钥匙串已解锁；证书丢失则运行 bash scripts/make-signing-cert.sh --apply（会询问钥匙串口令，由你本人输入；授权需重新给一次）。"
fi
free_gb="$(df -g "$ROOT" | awk 'NR==2{print $4}')"
if [ "${free_gb:-0}" -lt 12 ] && [ "$DEBUG" = 0 ]; then
  warn "磁盘剩余仅 ${free_gb}GB：release 构建约需 6–10GB。可先 bash scripts/clean-build.sh（不动 .cache），或 E2E_TARGET_DIR 指到空间大的盘。"
fi

say "-- 构建：$BUILD_CMD"
BUILD_START="$(date +%s)"
# worktree 里 node_modules 可能是指向主检出的软链：pnpm 的依赖自检会想重装并因无 TTY 中止，这里关闭自检
if [ -L "$ROOT/apps/desktop/node_modules" ]; then export npm_config_verify_deps_before_run=false pnpm_config_verify_deps_before_run=false; fi   # pnpm 11 认 pnpm_config_ 前缀
cd "$ROOT/apps/desktop"
CARGO_TARGET_DIR="$TGT" "./node_modules/.bin/tauri" build --target "$TRIPLE" --bundles app --features e2e-hooks --config "$OVERLAY" $([ "$DEBUG" = 1 ] && echo --debug) \
  || die "构建失败。向上翻 cargo/tauri 报错；缺 rust target：rustup target add ${TRIPLE}；缺前端依赖：pnpm -C apps/desktop install。"
cd "$ROOT"
BUILT="$TGT/$TRIPLE/$PROFILE_DIR/bundle/macos/$E2E_NAME.app"
[ -d "$BUILT" ] || die "没有生成 ${BUILT}。检查 tauri 是否按 productName 覆盖生成了别的名字：ls $TGT/$TRIPLE/$PROFILE_DIR/bundle/macos/"

PLIST="$BUILT/Contents/Info.plist"
plist_get() { plutil -extract "$1" raw -o - "$PLIST" 2>/dev/null || true; }
[ "$(plist_get CFBundleIdentifier)" = "$E2E_BUNDLE_ID" ] || die "产物 CFBundleIdentifier 不是 ${E2E_BUNDLE_ID}（--config 覆盖没生效？）。"
EXE="$BUILT/Contents/MacOS/$(plist_get CFBundleExecutable)"
grep -aq "PTT_E2E_SINK" "$EXE" || die "产物二进制不含 e2e 钩子（--features e2e-hooks 没生效）。"
[ -n "$(plist_get NSMicrophoneUsageDescription)" ] || die "产物 Info.plist 缺 NSMicrophoneUsageDescription。"

say "-- 签名（由内到外，固定证书 ${SHA}）"
sign_nested_parallel "$BUILT" "$EXE" "$ENTITLEMENTS" "$SHA" || die "嵌套 Mach-O 签名失败，已中止。"
codesign --force --timestamp=none --entitlements "$ENTITLEMENTS" -s "$SHA" "$EXE"
codesign --force --timestamp=none --entitlements "$ENTITLEMENTS" -s "$SHA" "$BUILT"
codesign --verify --deep --strict "$BUILT"
DR="$(extract_dr "$(codesign -d -r- "$BUILT" 2>&1)")"
low="$(printf '%s' "$SHA" | tr 'A-F' 'a-f')"
case "$DR" in
  *"identifier \"$E2E_BUNDLE_ID\""*"H\"$low\""*) say "  DR 校验通过：含 e2e bundle id 与固定证书 SHA-1。" ;;
  *) die "DR 不含预期的 identifier/证书 SHA-1，授权不会稳定：$DR" ;;
esac

mkdir -p "$OUT_DIR"
NEW_TMP="$OUT_DIR/.new.$$.app"
ditto "$BUILT" "$NEW_TMP"
atomic_replace_dir "$NEW_TMP" "$APP_OUT" || die "替换 $APP_OUT 失败（旧版若存在仍保留）。"
verify_bundle_identity "$APP_OUT" "$E2E_BUNDLE_ID" "$CERT_NAME" \
  || die "产物身份校验失败：$APP_OUT 不是 e2e 测试包。绝不能用生产 bundle id 打包：重编译会丢 TCC 授权，tccutil reset 会清掉生产授权。"
tree_stamp > "$STAMP"
say "完成：${APP_OUT}（用时 $(( $(date +%s) - BUILD_START )) 秒）。下一步：bash scripts/e2e-doctor.sh"
