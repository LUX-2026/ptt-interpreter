#!/usr/bin/env bash
# Bash 命令碰红线 2（整批 add、stash、reset --hard、clean -f、强推、删或挪会话前已有的改动）时让 Claude Code 问用户。
# 没装 harness 或任何失败都放行：守卫出错不能挡住正常工作。
d="${CLAUDE_PROJECT_DIR:-$PWD}"
[ -f "$d/.harness/harness.py" ] || exit 0
command -v python3 >/dev/null 2>&1 || exit 0
python3 "$d/.harness/harness.py" guard --root "$d" 2>/dev/null || true
exit 0
