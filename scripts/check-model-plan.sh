#!/usr/bin/env bash
# 模型计划成员静态守卫（spec §5.2 / §9.2）：
#   四个打包脚本的成员选择必须只来自 scripts/lib/model-plan.sh；
#   脚本不得按 core / purpose 自己选成员；lib 只做 profiles 字面量展开。
# 用法：bash scripts/check-model-plan.sh
# 退出码：0 通过；1 有违规；2 用法错误/缺依赖。
set -euo pipefail
# shellcheck disable=SC1091
. "$(dirname "$0")/lib/common.sh"
enter_root

SCRIPTS=(
  scripts/build-dmg.sh
  scripts/verify-models.sh
  scripts/packaging-readiness.sh
  scripts/fetch-models.sh
)
LIB="scripts/lib/model-plan.sh"
fail=0

for f in "${SCRIPTS[@]}"; do
  if [ ! -f "$f" ]; then
    echo "✗ 缺脚本 $f"
    fail=1
    continue
  fi
  if ! grep -qF 'lib/model-plan.sh' "$f"; then
    echo "✗ $f 没有调用 scripts/lib/model-plan.sh"
    fail=1
  fi
  if grep -nF -e '.core' -e '.purpose' "$f"; then
    echo "✗ $f 仍按 core/purpose 选成员（只允许 model-plan.sh 展开 profiles）"
    fail=1
  fi
done

if [ ! -f "$LIB" ]; then
  echo "✗ 缺 $LIB"
  fail=1
else
  # 单引号是故意的：这里要检查源码里是否写了这个 jq 表达式字面量，不展开变量。
  # shellcheck disable=SC2016
  if ! grep -qF '.profiles[$p].slots[]' "$LIB"; then
    echo "✗ $LIB 没有按 profiles 槽值展开成员"
    fail=1
  fi
  if grep -nF -e '.core' -e '.purpose' -e '.tiers' -e '.requires_arch' "$LIB"; then
    echo "✗ $LIB 不得做档位/架构过滤"
    fail=1
  fi
fi

# 清单过渡字段 delivery 已退役（票 14）：不得回归。
if grep -qF '"delivery"' spec/models-manifest.json; then
  echo "✗ spec/models-manifest.json 不应再含 delivery 字段"
  fail=1
fi
if grep -nF 'delivery' "${SCRIPTS[@]}" "$LIB"; then
  echo "✗ 打包脚本不得消费已退役的 delivery 字段"
  fail=1
fi

if [ "$fail" -eq 0 ]; then
  echo "check-model-plan: OK"
fi
exit "$fail"
