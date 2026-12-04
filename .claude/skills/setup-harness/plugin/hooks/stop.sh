#!/usr/bin/env bash
# 收尾门：止血没登记 backlog、只审没列缺口、P0 没变异验收时，让 agent 补一次再停（只拦一次）。
# 没装 harness 或任何失败都放行。
d="${CLAUDE_PROJECT_DIR:-$PWD}"
[ -f "$d/.harness/harness.py" ] || exit 0
command -v python3 >/dev/null 2>&1 || exit 0
python3 "$d/.harness/harness.py" stop --root "$d" 2>/dev/null || true
exit 0
