#!/usr/bin/env bash
# 用法: bash scripts/e2e-doctor.sh [--json] [--help]
#
# e2e 环境预检（只读）：Python 依赖、命令行工具、磁盘、本地签名身份、虚拟设备（BlackHole 2ch 必需；16ch 可选；
# ZoomAudioDevice 仅信息，本 app 的送出口固定为 BlackHole 2ch）、宿主进程的 麦克风/屏幕与系统音频录制/辅助功能 授权状态、
# 测试 app（.cache/e2e-app/同传箱E2E.app：存在、独立 identifier、含 e2e-hooks、签名有效、无残留进程）、测试音频与转写模型，
# 以及 fixture wav（tests/fixtures/synthetic/，按 expected.json 的 file 字段逐条检查；wav 不入 git，缺失时需先生成）。
# 缺项时分两类输出：
#   “可自动补齐” → bash scripts/e2e-setup.sh；
#   “你只需要做这几项” → 只能用户点的系统授权/装驱动，每条带可照做的精确说明。
# 铁律：只读；不改任何系统设置、不触发权限弹窗、不处理密码。授权给谁：运行测试的应用（你执行 e2e.sh 的终端，或 Claude 桌面应用），
# 以及 e2e 构建的 同传箱E2E（它第一次启动时由系统弹窗，你点允许即可）。
# 退出码：0 全部就绪；2 有缺项（输出里有下一步）；1 内部错误。
# 实现：tests/e2e/ptt_e2e/env_check.py（无 venv 时用系统 python3 也能跑，依赖项会显示“缺 → 先 e2e-setup”）。
set -uo pipefail
. "$(dirname "$0")/lib/common.sh"
JSON=0
for a in "$@"; do
  case "$a" in
    --help|-h) usage; exit 0 ;;
    --json) JSON=1 ;;
    *) usage_err "未知参数：$a" ;;
  esac
done
enter_root

# fixture wav 检查（只读）：按 expected.json 的 file 字段逐条确认 wav 存在且非空。
# 返回 0 全部存在；2 缺失或清单不可用（输出里有下一步）。--json 时提示走 stderr，保证 stdout 仍是合法 JSON。
FIX_DIR="tests/fixtures/synthetic"
FIX_NEXT="下一步：bash scripts/gen-fixtures.sh（需先 bash scripts/fetch-models.sh 与 eval-env）"
check_fixtures() {
  local exp="$FIX_DIR/expected.json" f n=0 miss=0 out
  if [ ! -s "$exp" ]; then
    out="需要你操作：缺 fixture 清单 ${exp}（缺 expected.json）。${FIX_NEXT}"
  elif ! command -v jq >/dev/null 2>&1; then
    out="需要你操作：缺少 jq，无法检查 fixture。下一步：brew install jq"
  elif ! jq empty "$exp" >/dev/null 2>&1; then
    out="需要你操作：$exp 不是有效 JSON。$FIX_NEXT"
  else
    for f in $(jq -r '.. | objects | .file? | select(type == "string")' "$exp"); do
      n=$((n + 1))
      [ -s "$FIX_DIR/$f" ] || miss=$((miss + 1))
    done
    if [ "$n" -eq 0 ]; then
      out="需要你操作：$exp 中没有任何 file 条目。$FIX_NEXT"
    elif [ "$miss" -gt 0 ]; then
      out="需要你操作：缺 ${miss} 个 fixture wav。$FIX_NEXT"
    else
      say "fixture wav：expected.json 列出的 ${n} 个 wav 全部存在。"
      return 0
    fi
  fi
  if [ "$JSON" -eq 1 ]; then printf '%s\n' "$out" >&2; else printf '%s\n' "$out"; fi
  return 2
}

PY=".cache/e2e-venv/bin/python"
[ -x "$PY" ] || PY="$(command -v python3 || true)"
[ -n "$PY" ] || need_user "找不到 python3。下一步：安装 Python 3（brew install python），或先跑 bash scripts/e2e-setup.sh"

# 原先是 exec；现在要在 Python 预检之后再跑 fixture 检查，所以不再 exec，并保留 Python 的退出码。
rc=0
PYTHONPATH="tests/e2e" "$PY" -m ptt_e2e.env_check "$@" || rc=$?
fx=0
check_fixtures || fx=$?
# 退出码约定：1（内部错误）优先保留；否则 Python 与 fixture 任一为 2 则整体为 2。
if [ "$rc" -ne 1 ] && [ "$fx" -ne 0 ]; then rc=2; fi
exit "$rc"
