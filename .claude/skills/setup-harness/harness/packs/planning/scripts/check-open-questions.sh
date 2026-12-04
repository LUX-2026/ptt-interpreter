#!/usr/bin/env bash
# 未决问题台账检查（对应 planning 包「未决问题要立账」）。
#
# 用法：bash .harness/packs/planning/scripts/check-open-questions.sh [--stale-days N] [--file <台账>]
#   默认用 `python3 .harness/harness.py role open-questions` 取台账位置；角色没开或文件不存在时跳过（退出 0）。
#
# 台账是一张 Markdown 表，表头必须含「问题」「关闭条件」，以及「卡住了什么」（或「卡在什么」）；
# 可选「登记日期」列（YYYY-MM-DD）。占位行（首格以「（」开头且其余为空）不计。
#
# 判据：
#   报红（退出 1）：问题 / 卡住了什么 / 关闭条件 任一为空；
#                   关闭条件写成不可观察的说法（以后再说、待定、有空、再看、TBD 等）；
#                   找不到符合要求的表头。
#   只提示（不影响退出码）：登记日期早于 N 天（默认 120），提醒复核。
set -u
export LC_ALL=C

ROOT=$(git rev-parse --show-toplevel 2>/dev/null) || ROOT=$(cd "$(dirname "$0")/../../../.." && pwd)
cd "${ROOT}" || exit 2

STALE=120
FILE=""
while [ $# -gt 0 ]; do
  case "$1" in
    --stale-days) STALE="${2:-}"; shift 2 || { printf '缺 --stale-days 的值\n' >&2; exit 2; } ;;
    --file) FILE="${2:-}"; shift 2 || { printf '缺 --file 的值\n' >&2; exit 2; } ;;
    -h|--help) sed -n '2,15p' "$0"; exit 0 ;;
    *) printf '未知参数：%s\n' "$1" >&2; exit 2 ;;
  esac
done
case "${STALE}" in ''|*[!0-9]*) printf '%s\n' '--stale-days 要是正整数' >&2; exit 2 ;; esac

if [ -z "${FILE}" ]; then
  if ! FILE=$(python3 .harness/harness.py role open-questions 2>/dev/null) || [ -z "${FILE}" ]; then
    printf 'SKIP 未决问题角色（open-questions）未启用\n'
    exit 0
  fi
fi
[ -f "${FILE}" ] || { printf 'SKIP 台账 %s 还没建\n' "${FILE}"; exit 0; }

python3 - "${FILE}" "${STALE}" <<'PY'
import datetime, io, re, sys

path, stale = sys.argv[1], int(sys.argv[2])
VAGUE = re.compile(r"以后再说|待定|有空|再看|再议|看情况|TBD|TODO", re.I)

def cells(line):
    return [c.strip() for c in line.strip().strip("|").split("|")]

header = None
rows = bad = old = 0
today = datetime.date.today()
for raw in io.open(path, encoding="utf-8"):
    line = raw.rstrip("\n")
    if not line.lstrip().startswith("|"):
        continue
    c = cells(line)
    if all(re.fullmatch(r":?-+:?", x or "-") for x in c):
        continue
    if header is None:
        names = c
        def find(*keys):
            for i, n in enumerate(names):
                if n in keys:
                    return i
            return None
        q, b, k, d = find("问题"), find("卡住了什么", "卡在什么"), find("关闭条件"), find("登记日期")
        if q is None or b is None or k is None:
            continue
        header = (q, b, k, d)
        continue
    q, b, k, d = header
    def get(i):
        return c[i] if i is not None and i < len(c) else ""
    if c and c[0].startswith("（") and not any(x for x in c[1:]):
        continue
    rows += 1
    label = get(q) or line.strip()
    missing = [n for n, i in (("问题", q), ("卡住了什么", b), ("关闭条件", k)) if not get(i)]
    if missing:
        print("  x 缺 %s：%s" % ("、".join(missing), label)); bad += 1
    elif VAGUE.search(get(k)):
        print("  x 关闭条件不可观察（「%s」）：%s" % (get(k), label)); bad += 1
    ds = get(d)
    if re.fullmatch(r"\d{4}-\d{2}-\d{2}", ds):
        try:
            if (today - datetime.date.fromisoformat(ds)).days > stale:
                print("  · 登记超过 %d 天，复核一下：%s" % (stale, label)); old += 1
        except ValueError:
            print("  x 登记日期不是合法日期（%s）：%s" % (ds, label)); bad += 1

if header is None:
    print("FAIL %s 里找不到含「问题 / 卡住了什么 / 关闭条件」的表头" % path)
    sys.exit(1)
if bad:
    print("\nFAIL %d 条要补：写清卡住了什么、什么可观察的条件下能定" % bad)
    sys.exit(1)
print("PASS 未决问题 %d 条%s" % (rows, "（%d 条较旧，看一眼）" % old if old else ""))
PY
