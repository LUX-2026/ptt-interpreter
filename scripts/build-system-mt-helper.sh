#!/usr/bin/env bash
# 编译系统翻译 Swift helper（Apple Translation），产出 Tauri externalBin 需要的带 target-triple 后缀二进制。
# 用法: bash scripts/build-system-mt-helper.sh [target-triple]
#   默认从 rustc 取 host triple；支持 universal-apple-darwin / aarch64-apple-darwin / x86_64-apple-darwin。
#   universal：arm64 与 x86_64 各编一份再 lipo 合并，产物不能只含宿主架构。
#   产物：apps/desktop/src-tauri/binaries/system-mt-helper-<triple>
#   另拷贝到已存在的 target/{debug,release}，方便 `cargo run`/`tauri dev` 在未设 PTT_SYSTEM_MT_HELPER 时也能找到。
# 退出码：0 成功；1 编译失败。
set -euo pipefail
. "$(dirname "$0")/lib/common.sh"
enter_root

for a in "$@"; do
  case "$a" in
    --help|-h) usage; exit 0 ;;
    -*) usage_err "未知参数：$a" ;;
  esac
done

TRIPLE="${1:-$(rustc -vV | sed -n 's/^host: //p')}"
[ -n "$TRIPLE" ] || die "取不到 target triple（rustc 不可用？）"
SRC="$PTT_ROOT/apps/desktop/src-tauri/system-mt-helper/main.swift"
[ -f "$SRC" ] || die "缺少 Swift 源：$SRC"
command -v xcrun >/dev/null 2>&1 || die "缺少 xcrun。下一步：安装 Xcode Command Line Tools（xcode-select --install）。"

OUTDIR="$PTT_ROOT/apps/desktop/src-tauri/binaries"
mkdir -p "$OUTDIR"
OUT="$OUTDIR/system-mt-helper-$TRIPLE"

# 单架构编译：显式指定 macOS 15.0 部署目标，与 Info.plist 的最低系统一致。
compile_arch() {
  local arch="$1" out="$2"
  xcrun swiftc -O -target "${arch}-apple-macosx15.0" -o "$out" "$SRC"
}

case "$TRIPLE" in
  universal-apple-darwin)
    make_tmp_file ARM_BIN
    make_tmp_file X64_BIN
    compile_arch arm64 "$ARM_BIN"
    compile_arch x86_64 "$X64_BIN"
    xcrun lipo -create "$ARM_BIN" "$X64_BIN" -output "$OUT"
    ;;
  aarch64-apple-darwin)
    compile_arch arm64 "$OUT"
    ;;
  x86_64-apple-darwin)
    compile_arch x86_64 "$OUT"
    ;;
  *)
    die "未知 target triple：${TRIPLE}（支持 universal-apple-darwin / aarch64-apple-darwin / x86_64-apple-darwin）"
    ;;
esac

# 架构断言：失败要明确报错，不能静默产出只含宿主架构的 universal 包。
ARCHS="$(xcrun lipo -archs "$OUT" 2>/dev/null || true)"
[ -n "$ARCHS" ] || die "生成的 helper 不是有效的 Mach-O：$OUT"
case "$TRIPLE" in
  universal-apple-darwin)
    for a in arm64 x86_64; do
      case " $ARCHS " in
        *" $a "*) ;;
        *) die "universal helper 缺少 ${a} 架构（实际：${ARCHS}）。产物：${OUT}" ;;
      esac
    done
    ;;
  aarch64-apple-darwin)
    case " $ARCHS " in
      *" arm64 "*) ;;
      *) die "helper 架构不是 arm64（实际：${ARCHS}）。产物：${OUT}" ;;
    esac
    ;;
  x86_64-apple-darwin)
    case " $ARCHS " in
      *" x86_64 "*) ;;
      *) die "helper 架构不是 x86_64（实际：${ARCHS}）。产物：${OUT}" ;;
    esac
    ;;
esac
say "已编译系统翻译 helper：${OUT}（架构：${ARCHS}）"

for d in \
  "$PTT_ROOT/target/$TRIPLE/debug" \
  "$PTT_ROOT/target/$TRIPLE/release" \
  "$PTT_ROOT/target/debug" \
  "$PTT_ROOT/target/release"; do
  if [ -d "$d" ]; then
    cp "$OUT" "$d/system-mt-helper"
    say "已放置开发副本：$d/system-mt-helper"
  fi
done
