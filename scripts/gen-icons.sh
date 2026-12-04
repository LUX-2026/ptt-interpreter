#!/usr/bin/env bash
# 由 assets/branding/app-icon.svg 生成全套 app 图标（幂等，可重复跑）。
# 用法: bash scripts/gen-icons.sh [--help]
#   1) scripts/lib/svg2png.swift（macOS 自带 AppKit）把 SVG 栅格化成 1024 透明底 PNG；
#   2) `tauri icon`（Tauri CLI，已是项目依赖）生成 icns/ico/各尺寸 png 到临时目录；
#   3) 只把项目使用的 6 个文件拷进 apps/desktop/src-tauri/icons/（与 tauri.conf.json bundle.icon 一致）。
#   另在 .cache/branding-preview/ 留 16/32/64/128/256 的预览 png 供肉眼检查（不入 git）。
# 失败时：缺 swift → 装 Xcode Command Line Tools；缺 tauri → 先 `pnpm -C apps/desktop install`。
# 退出码：0 成功；1 失败；2 用法错误。
set -euo pipefail
. "$(dirname "$0")/lib/common.sh"
enter_root

case "${1:-}" in
  --help|-h) usage; exit 0 ;;
  "") ;;
  *) usage_err "未知参数：$1" ;;
esac

SRC="assets/branding/app-icon.svg"
OUT="apps/desktop/src-tauri/icons"
TAURI="apps/desktop/node_modules/.bin/tauri"
[ -f "$SRC" ] || die "找不到 ${SRC}。"
[ -x "$TAURI" ] || die "找不到 ${TAURI}：先跑 pnpm -C apps/desktop install。"
command -v swift >/dev/null || die "缺 swift：安装 Xcode Command Line Tools（xcode-select --install）。"

make_tmp_dir tmp
swift scripts/lib/svg2png.swift "$SRC" "$tmp/app-icon-1024.png" 1024
"$TAURI" icon "$tmp/app-icon-1024.png" -o "$tmp/out" >/dev/null
for f in 32x32.png 128x128.png 128x128@2x.png icon.png icon.icns icon.ico; do
  [ -f "$tmp/out/$f" ] || die "tauri icon 没有产出 ${f}。"
  cp "$tmp/out/$f" "$OUT/$f"
done

mkdir -p .cache/branding-preview
for px in 16 32 64 128 256; do
  swift scripts/lib/svg2png.swift "$SRC" ".cache/branding-preview/app-icon-${px}.png" "$px"
done
say "图标已更新：${OUT}（预览：.cache/branding-preview/）"
