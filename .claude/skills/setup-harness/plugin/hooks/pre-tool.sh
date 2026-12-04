#!/usr/bin/env bash
# Bash 命令碰红线 2（整批 add、stash、reset --hard、clean -f、强推、删或挪会话前已有的改动）时让 Claude Code 问用户。
# 没装 harness 或任何失败都放行：守卫出错不能挡住正常工作。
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
python3 "$h" guard --root "$d" 2>/dev/null || true
exit 0
