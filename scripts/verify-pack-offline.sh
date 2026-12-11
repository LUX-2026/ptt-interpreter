#!/usr/bin/env bash
# 用法: bash scripts/verify-pack-offline.sh --app <同传箱.app> [--seconds 25] [--keep-home] [--help]
#
# 断网首启门禁（acceptance 1/2 的构建侧可执行入口）：用隔离的 HOME 直接启动 .app 的可执行文件，
# 等待 N 秒后退出，断言 app.log 里没有 `models_download started`。推荐包若随包成员齐全，首启应就地
# 读取 Resources/models，不产生下载事件；最小包在用户选择前也不应自动下载。
#
# 为什么不在 GitHub Actions 里强制：首启需要 GUI 会话、系统音频/麦克风权限与首次运行交互，
# hosted runner 不保证，容易把发布流程卡在环境上。CI 做挂载探针（scripts/verify-dmg.sh）；
# 本脚本用于本机/真机发布前人工门禁。检查只读 app.log 与隔离 HOME，不改系统设置。
#
# 退出码：0 无下载事件；1 观察到下载事件/日志缺失；2 用法错误。
set -euo pipefail
. "$(dirname "$0")/lib/common.sh"
enter_root

APP=""
SECONDS_TO_RUN=25
KEEP_HOME=0
while [ $# -gt 0 ]; do
  case "$1" in
    --help|-h) usage; exit 0 ;;
    --app) shift; [ $# -gt 0 ] || usage_err "--app 需要参数"; APP="$1" ;;
    --seconds) shift; [ $# -gt 0 ] || usage_err "--seconds 需要参数"; SECONDS_TO_RUN="$1" ;;
    --keep-home) KEEP_HOME=1 ;;
    *) usage_err "未知参数：$1" ;;
  esac
  shift
done
[ -n "$APP" ] || usage_err "必须给 --app <同传箱.app>"
case "$SECONDS_TO_RUN" in ''|*[!0-9]*) usage_err "--seconds 必须是整数秒" ;; esac
[ -d "$APP" ] || die "找不到 app：$APP"
[ -f "$APP/Contents/Info.plist" ] || die "不是有效的 .app（缺 Contents/Info.plist）：$APP"
need_cmd plutil "macOS 自带 plutil"

EXE_NAME="$(plutil -extract CFBundleExecutable raw -o - "$APP/Contents/Info.plist" 2>/dev/null || true)"
BUNDLE_ID="$(plutil -extract CFBundleIdentifier raw -o - "$APP/Contents/Info.plist" 2>/dev/null || true)"
[ -n "$EXE_NAME" ] || die "Info.plist 缺 CFBundleExecutable：$APP"
[ -n "$BUNDLE_ID" ] || die "Info.plist 缺 CFBundleIdentifier：$APP"
EXE="$APP/Contents/MacOS/$EXE_NAME"
[ -x "$EXE" ] || die "找不到可执行文件：$EXE"

# 包型只读包内标记；不推断、不查模型计划。
PACK="minimal"
[ -f "$APP/Contents/Resources/model-pack.json" ] && PACK="recommended"
say "被测 app：${APP}（包型：${PACK}，bundle id：${BUNDLE_ID}）"

make_tmp_dir HOME_DIR
mkdir -p "$HOME_DIR/Library/Application Support" "$HOME_DIR/Library/Logs" "$HOME_DIR/Library/Caches"
OUT="$HOME_DIR/launch.stdout.txt"
PID=""
# shellcheck disable=SC2329  # EXIT trap 间接调用
_offline_exit() {
  local rc=$?
  if [ -n "$PID" ] && kill -0 "$PID" >/dev/null 2>&1; then
    kill "$PID" >/dev/null 2>&1 || true
    wait "$PID" >/dev/null 2>&1 || true
  fi
  [ "$KEEP_HOME" = 1 ] && PTT_CLEANUP_LIST=""
  trap '_ptt_exit' EXIT
  exit "$rc"
}
trap '_offline_exit' EXIT

say "-- 隔离 HOME 启动 ${SECONDS_TO_RUN}s（${HOME_DIR}；不联网断言只看本地日志）"
HOME="$HOME_DIR" "$EXE" >"$OUT" 2>&1 &
PID=$!
sleep "$SECONDS_TO_RUN"
kill "$PID" >/dev/null 2>&1 || true
wait "$PID" >/dev/null 2>&1 || true
PID=""

LOG="$(find "$HOME_DIR/Library/Logs" -name 'app.log' -type f -print -quit 2>/dev/null || true)"
[ -n "$LOG" ] || { warn "应用没有写出 app.log（GUI 会话/权限不足？）。stdout/stderr：$OUT"; sed -n '1,40p' "$OUT" >&2 || true; exit 1; }
say "日志：$LOG"

fail=0
if grep -q 'models_download started' "$LOG"; then
  printf '[FAIL] 首启出现模型下载事件（models_download started）\n' >&2
  grep -n 'models_download started' "$LOG" >&2 || true
  fail=1
else
  printf '[ok] 首启无模型下载事件（app.log 无 models_download started）\n'
fi
if grep -qiE 'models_download (failed|completed)' "$LOG"; then
  printf '[FAIL] 首启出现模型下载完成/失败事件\n' >&2
  fail=1
fi

if [ "$PACK" = "recommended" ]; then
  # 推荐包应就地读 Resources/models；隔离 HOME 里不应出现用户模型副本。
  USER_MODELS="$(find "$HOME_DIR/Library/Application Support" -type f -path '*/models/*' -print -quit 2>/dev/null || true)"
  if [ -n "$USER_MODELS" ]; then
    printf '[FAIL] 推荐包首启在用户目录写了模型副本：%s\n' "$USER_MODELS" >&2
    fail=1
  else
    printf '[ok] 推荐包未在用户目录写模型副本\n'
  fi
fi

if [ "$fail" = 0 ]; then
  printf 'verify-pack-offline: OK\n'
  exit 0
fi
printf 'verify-pack-offline: FAIL\n'
exit 1
