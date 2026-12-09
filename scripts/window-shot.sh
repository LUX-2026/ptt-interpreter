#!/usr/bin/env bash
# 用法: bash scripts/window-shot.sh (--pid <PID> | --owner <名称> | --id <CGWindowID>) [--title <标题>] [--out <png>] [--list] [--help]
#
# 只截一个窗口（不带桌面背景、不带阴影）的 e2e 截图工具（E2E-4，做法见 apps/desktop/e2e/README.md）：
#   1) 用 CGWindowListCopyWindowInfo 取目标窗口的 CGWindowID（--pid/--owner/--title 过滤；--list 先列出候选）；
#   2) 用 screencapture -l <CGWindowID> -o <out.png> 截该窗口（-o 去掉投影）。
# --id 直接给定窗口 id，跳过查找。
# 缺省输出 .cache/e2e/shots/window-<id>-<时间戳>.png。找不到窗口、截图失败或产物为空时退出码非 0。
# 只支持 macOS；标题（kCGWindowName）可能受“屏幕录制”权限限制，拿不到时用 --pid/--owner 过滤。
# 退出码：0 成功；1 失败；2 用法错误。
set -euo pipefail
. "$(dirname "$0")/lib/common.sh"
enter_root

PID=""; OWNER=""; WID=""; TITLE=""; OUT=""; LIST=0
while [ $# -gt 0 ]; do
  case "$1" in
    --help|-h) usage; exit 0 ;;
    --list) LIST=1 ;;
    --pid) shift; PID="${1:-}" ;;
    --owner) shift; OWNER="${1:-}" ;;
    --title) shift; TITLE="${1:-}" ;;
    --id) shift; WID="${1:-}" ;;
    --out) shift; OUT="${1:-}" ;;
    *) usage_err "未知参数：$1" ;;
  esac
  shift
done
[ "$LIST" = 1 ] || [ -n "$WID" ] || [ -n "$PID" ] || [ -n "$OWNER" ] \
  || usage_err "至少给 --pid / --owner / --id 之一（或 --list）"
case "$PID$WID" in *[!0-9]*) usage_err "--pid/--id 必须是数字" ;; esac
[ "$(uname -s)" = "Darwin" ] || die "只支持 macOS（当前：$(uname -s)）"
need_cmd swift
need_cmd screencapture

list_windows() {
  WS_PID="$PID" WS_OWNER="$OWNER" WS_TITLE="$TITLE" swift - <<'SWIFT'
import CoreGraphics
import Foundation

let env = ProcessInfo.processInfo.environment
let wantPid = Int(env["WS_PID"] ?? "") ?? 0
let wantOwner = env["WS_OWNER"] ?? ""
let wantTitle = env["WS_TITLE"] ?? ""

let opts = CGWindowListOption(arrayLiteral: .optionOnScreenOnly, .excludeDesktopElements)
let windows = (CGWindowListCopyWindowInfo(opts, kCGNullWindowID) as? [[String: Any]]) ?? []
for w in windows {
    let id = w[kCGWindowNumber as String] as? Int ?? 0
    if id == 0 { continue }
    let pid = w[kCGWindowOwnerPID as String] as? Int ?? 0
    let owner = w[kCGWindowOwnerName as String] as? String ?? ""
    let name = w[kCGWindowName as String] as? String ?? ""
    if wantPid != 0 && pid != wantPid { continue }
    if !wantOwner.isEmpty && !owner.localizedCaseInsensitiveContains(wantOwner) { continue }
    if !wantTitle.isEmpty && !name.localizedCaseInsensitiveContains(wantTitle) { continue }
    print("\(id)\t\(pid)\t\(owner)\t\(name)")
}
SWIFT
}

if [ "$LIST" = 1 ]; then
  list_windows
  exit 0
fi
if [ -z "$WID" ]; then
  # 读完整流再取第一行：`head -n 1` 读一行就关管道，swift 再写会吃 SIGPIPE，
  # `set -euo pipefail` 下整条管道非零、脚本无提示退出（匹配到多个窗口时必现）。
  WID="$(list_windows | cut -f 1 | sed -n '1p')"
fi
[ -n "$WID" ] || die "没找到匹配窗口（--pid/--owner/--title 太严或窗口不在屏上）。下一步：bash scripts/window-shot.sh --list 看候选。"
if [ -z "$OUT" ]; then
  mkdir -p "$PTT_ROOT/.cache/e2e/shots"
  OUT="$PTT_ROOT/.cache/e2e/shots/window-${WID}-$(date +%Y%m%d-%H%M%S).png"
else
  mkdir -p "$(dirname "$OUT")"
fi
screencapture -l "$WID" -o "$OUT"
[ -s "$OUT" ] || die "screencapture 没有产出图片：$OUT"
say "已截窗口 ${WID} → ${OUT}"
printf '%s\n' "$OUT"
