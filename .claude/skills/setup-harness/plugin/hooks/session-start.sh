#!/usr/bin/env bash
# 当前项目装了 harness 才输出摘要，否则静默；新会话时在 .git 里记下已有改动供 guard 用。任何失败都不影响会话。
d="${CLAUDE_PROJECT_DIR:-$PWD}"
[ -f "$d/.harness/harness.py" ] || exit 0
command -v python3 >/dev/null 2>&1 || exit 0
python3 "$d/.harness/harness.py" brief --hook --root "$d" 2>/dev/null || true
exit 0
