#!/usr/bin/env bash
# 收尾门：止血没登记 backlog、只审没列缺口、P0 没变异验收时，让 agent 补一次再停（只拦一次）。
# 没装 harness 或任何失败都放行。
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
python3 "$h" stop --root "$d" 2>/dev/null || true
exit 0
