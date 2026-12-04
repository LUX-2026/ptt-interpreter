#!/usr/bin/env bash
# 校验 tests/fixtures/synthetic：expected.json 存在且非空、每个 wav 存在、采样率与记录一致（只读，不联网）。
# 用法：bash scripts/check-fixtures.sh [--help]
# 退出码：0 通过；1 fixtures 缺失/不符（下一步：bash scripts/gen-fixtures.sh）；2 用法错误或缺评测环境。
set -euo pipefail
. "$(dirname "$0")/lib/common.sh"
for a in "$@"; do
  case "$a" in
    --help|-h) usage; exit 0 ;;
    *) usage_err "未知参数：$a" ;;
  esac
done
enter_root
D=tests/fixtures/synthetic
[ -f "$D/expected.json" ] || { echo "缺 expected.json，先跑 scripts/gen-fixtures.sh"; exit 1; }
[ -f .cache/eval-venv/bin/activate ] || need_user "缺评测环境 .cache/eval-venv。下一步：bash scripts/eval-env.sh（需先 bash scripts/fetch-models.sh）"
# shellcheck disable=SC1091
source .cache/eval-venv/bin/activate
python - "$D" <<'PY'
import json, sys
import soundfile as sf
d = sys.argv[1]
items = json.load(open(d + "/expected.json"))
bad = 0
if not items:
    print("expected.json 没有任何条目"); bad += 1
for it in items:
    try:
        i = sf.info(d + "/" + it["file"])
        if i.samplerate != it["sr"]:
            print("采样率不符", it["file"]); bad += 1
    except Exception:
        print("缺失", it["file"]); bad += 1
sys.exit(1 if bad else 0)
PY
echo "check-fixtures OK"
