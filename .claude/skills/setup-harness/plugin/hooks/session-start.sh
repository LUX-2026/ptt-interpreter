#!/usr/bin/env bash
# 当前项目装了 harness 才输出摘要，否则静默；新会话时在 .git 里记下已有改动供 guard 用。任何失败都不影响会话。
# 安装目录：$HARNESS_DIR（相对仓根）> .harness > .personal/harness。
d="${CLAUDE_PROJECT_DIR:-$PWD}"
h=""
if [ -n "$HARNESS_DIR" ] && [ -f "$d/$HARNESS_DIR/harness.py" ]; then
  h="$d/$HARNESS_DIR/harness.py"
else
  for c in .harness .personal/harness; do
    if [ -f "$d/$c/harness.py" ]; then h="$d/$c/harness.py"; break; fi
  done
fi
[ -n "$h" ] || exit 0
command -v python3 >/dev/null 2>&1 || exit 0
python3 "$h" brief --hook --root "$d" 2>/dev/null || true
exit 0
