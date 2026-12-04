#!/usr/bin/env bash
# 用法: bash scripts/e2e-baseline.sh [--runs N] [--scenario ID[,ID]] [--dir DIR] [--sleep 秒] [--summary-only] [--help]
#
# N-1040 基线标定：连续跑 N 轮（缺省 20）L3 端到端，每轮一个独立产物目录，最后汇总各指标的
# 中位数/P95/最大值，作为 tests/e2e/thresholds.toml 取阈值的依据（流程见 tests/e2e/README.md）。
#   --runs N       轮数（缺省 20；标定要求 ≥ policy.baseline_runs_required）
#   --scenario ID  只跑指定场景（逗号分隔，如 M3-a,R2；缺省跑全部 L3）
#   --dir DIR      产物目录（缺省 .cache/e2e-baseline/<YYYYMMDD>；同一目录可断点续跑）
#   --sleep 秒     轮间等待（缺省 3 秒，让音频设备与单实例锁落定）
#   --summary-only 不跑用例，只对已有产物重算 summary.md / summary.json
# 断点续跑：已存在且能解析的 round-NN/report.json 会跳过；删掉该目录可重跑该轮（本脚本不删任何文件）。
# 产物：<dir>/round-NN/{report.json,report.md,…}（指向 .cache/e2e/baseline/<名>/round-NN 的符号链接）、
#       round-NN.log、rounds.tsv、summary.md、summary.json。
# 为什么不直接跑在 <dir> 下：e2e 钩子只接受“系统临时目录或 .cache/e2e/ 之下”的 H1/H2 路径（spec/ipc/18）；
# 直接跑会让被测 app 拒绝钩子路径、全部用例失败。真实产物在 .cache/e2e/baseline/<名>/，<dir> 里是指向它的链接，
# 两者是同一份数据（不复制、不搬动）。
# 每轮耗时：本机 M4 Pro 全量 L3 实测约 4 分钟（单场景更短）；20 轮约 80 分钟，建议放到后台跑。
# 前置：bash scripts/e2e-setup.sh 已完成、bash scripts/e2e-doctor.sh 全绿（需一次性授权）。
# 退出码：0 标定有效（summary.json 的 calibration.valid=true）；1 有轮次没跑出报告；2 用法错误或缺前置；
#         3 标定无效（轮数不足 / 多 git sha / 有失败轮；原因打印在 stderr，不能把无效汇总当基线用）。
# 约定：与 scripts/e2e.sh 相同——只向指定设备出声，不改系统默认输入输出，不碰 /Applications；.cache 下的内容绝不删除。
set -uo pipefail
. "$(dirname "$0")/lib/common.sh"
RUNS=20; SCEN=""; DIR=""; SLEEP=3; SUMMARY_ONLY=0
while [ $# -gt 0 ]; do
  case "$1" in
    --help|-h) usage; exit 0 ;;
    --runs) shift; [ $# -gt 0 ] || usage_err "--runs 需要参数"; RUNS="$1" ;;
    --scenario) shift; [ $# -gt 0 ] || usage_err "--scenario 需要参数"; SCEN="$1" ;;
    --dir) shift; [ $# -gt 0 ] || usage_err "--dir 需要参数"; DIR="$1" ;;
    --sleep) shift; [ $# -gt 0 ] || usage_err "--sleep 需要参数"; SLEEP="$1" ;;
    --summary-only) SUMMARY_ONLY=1 ;;
    *) usage_err "未知参数：$1" ;;
  esac
  shift
done
case "$RUNS" in ''|*[!0-9]*) usage_err "--runs 必须是正整数" ;; esac
[ "$RUNS" -ge 1 ] || usage_err "--runs 必须 ≥ 1"
case "$SLEEP" in ''|*[!0-9]*) usage_err "--sleep 必须是非负整数" ;; esac
enter_root
PY=".cache/e2e-venv/bin/python"
[ -x "$PY" ] || need_user "还没有 e2e 环境。下一步：bash scripts/e2e-setup.sh（建 venv、装依赖、构建测试 app）"
[ -n "$DIR" ] || DIR=".cache/e2e-baseline/$(date +%Y%m%d)"
mkdir -p "$DIR" || die "无法创建产物目录 $DIR"
DIR_ABS="$(cd "$DIR" && pwd)"
# 真实运行目录必须在 .cache/e2e/ 之下（钩子路径限制）；DIR 里放符号链接，保持“结果都在 DIR 下”的入口。
RUNROOT="$PTT_ROOT/.cache/e2e/baseline/$(basename "$DIR_ABS")"
mkdir -p "$RUNROOT" || die "无法创建运行目录 $RUNROOT"
TSV="$DIR_ABS/rounds.tsv"
[ -f "$TSV" ] || printf 'round\texit\tduration_s\treport\n' > "$TSV"
# report.json 可解析才跳过：半截文件（上次中断）会重跑该轮。
round_done() {
  [ -s "$1/report.json" ] || return 1
  "$PY" -c 'import json,sys; json.load(open(sys.argv[1]))' "$1/report.json" >/dev/null 2>&1
}

summarize() {
  say "== 汇总基线：$DIR"
  ( cd "$PTT_ROOT" && PYTHONPATH=tests/e2e "$PY" -m ptt_e2e.calibration "$DIR_ABS" )
}

# A-07：标定无效（轮数不足 / 多 git sha / 有失败轮）不能 exit 0 —— 否则会被后续当成有效基线用。
check_calibration() {
  ( cd "$PTT_ROOT" && PYTHONPATH=tests/e2e "$PY" -m ptt_e2e.calibration --check "$DIR_ABS/summary.json" )
}

if [ "$SUMMARY_ONLY" = 1 ]; then
  summarize; sum_rc=$?
  [ "$sum_rc" -eq 0 ] || exit "$sum_rc"
  check_calibration; exit $?
fi

say "e2e 基线标定：$RUNS 轮，场景=${SCEN:-全部 L3}，产物=$DIR"
MISSING=0
i=1
while [ "$i" -le "$RUNS" ]; do
  n="$(printf '%02d' "$i")"
  d="$RUNROOT/round-$n"
  link="$DIR_ABS/round-$n"
  if round_done "$d"; then
    [ -e "$link" ] || ln -s "$d" "$link"
    say "第 $i/$RUNS 轮：已有报告，跳过（断点续跑）"
    i=$((i + 1)); continue
  fi
  mkdir -p "$d"
  if [ -e "$link" ] && [ ! -L "$link" ]; then
    die "round-$n 已存在且不是符号链接（旧版脚本的中断产物）。下一步：改名（如 round-$n.broken）后重跑"
  fi
  [ -e "$link" ] || ln -s "$d" "$link"
  log="$DIR_ABS/round-$n.log"
  say "第 $i/$RUNS 轮：开始（日志 ${log}）"
  t0="$(date +%s)"
  sc=""; [ -n "$SCEN" ] && sc="--scenario $SCEN"
  # shellcheck disable=SC2086
  bash scripts/e2e.sh --level l3 $sc --run-dir "$d" > "$log" 2>&1
  rc=$?
  t1="$(date +%s)"; secs=$((t1 - t0))
  if round_done "$d"; then
    printf 'round-%s\t%s\t%s\t%s\n' "$n" "$rc" "$secs" "round-$n/report.json" >> "$TSV"
    say "第 $i/$RUNS 轮：结束，退出码 ${rc}，用时 ${secs}s（逐用例结果见 ${link}/report.md）"
  else
    printf 'round-%s\t%s\t%s\t%s\n' "$n" "$rc" "$secs" "缺失" >> "$TSV"
    warn "第 $i/$RUNS 轮：没有产出可解析的 report.json（退出码 ${rc}），看 ${log}；该轮不计入标定"
    MISSING=$((MISSING + 1))
  fi
  i=$((i + 1))
  if [ "$i" -le "$RUNS" ]; then sleep "$SLEEP"; fi
done
summarize; sum_rc=$?
if [ "$MISSING" != 0 ]; then
  warn "有 $MISSING 轮没有产出报告（不计入标定）。下一步：看对应 round-NN.log，修好后重跑本脚本（已完成的轮次会自动跳过）"
  exit 1
fi
[ "$sum_rc" -eq 0 ] || exit "$sum_rc"
check_calibration; exit $?
