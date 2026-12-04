#!/usr/bin/env bash
# 用 Kokoro 合成 3 说话人×中英各 6 句，写入 tests/fixtures/synthetic/（wav 不入 git，仅 expected.json 入库）。幂等（同输入同输出，会覆盖重生成）。
# 用法：bash scripts/gen-fixtures.sh [--help]
# 前置：scripts/fetch-models.sh 已拉到 Kokoro；评测环境由 scripts/eval-env.sh 自动准备（联网装依赖，见其说明）。
# 退出码：0 成功；1 失败（缺环境/模型，输出里有下一步）；2 用法错误。
set -euo pipefail
. "$(dirname "$0")/lib/common.sh"
for a in "$@"; do
  case "$a" in
    --help|-h) usage; exit 0 ;;
    *) usage_err "未知参数：$a" ;;
  esac
done
enter_root
bash scripts/eval-env.sh
# shellcheck disable=SC1091
source .cache/eval-venv/bin/activate
mkdir -p tests/fixtures/synthetic
EVAL_WORK=.cache/eval-work FIX_DIR=tests/fixtures/synthetic python scripts/py/gen_fixtures.py
