#!/usr/bin/env bash
# 生成 tests/audio-golden/eval/ 的三段固定评测音频（Kokoro 合成，不含真人录音）。幂等：已有文件会被覆盖。
# 前置：bash scripts/fetch-models.sh（Kokoro 模型）与 bash scripts/eval-env.sh（Python 环境）。
# 用法：bash scripts/gen-eval-corpus.sh [--help]
# 输出：tests/audio-golden/eval/{zh2en,en2zh,mixed}.wav 与 manifest.json。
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
EVAL_WORK="$PTT_ROOT/.cache/eval-work" EVAL_OUT="$PTT_ROOT/tests/audio-golden/eval" \
  "$PTT_ROOT/.cache/eval-venv/bin/python" -I "$PTT_ROOT/scripts/py/gen_eval_corpus.py"
say "完成：tests/audio-golden/eval/"
