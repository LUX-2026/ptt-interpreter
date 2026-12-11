#!/usr/bin/env bash
# 无设备闭环自测（N-230，spec/audio-pipeline.md §16）：真实 compose + mock 平台，麦克风持续送“人声”，抓虚拟麦写入端
# 还原成播出时间线（WAV），逐 100ms 窗口分析，并逐环诊断：麦克风采集 → 直通决策 → 写入虚拟麦 → 降噪/门限(原声能量) → 回采连续性。
# 两类场景：health_*（必须全绿）与 fault_*（注入故障后必须变红且指出出错那一环——证明自测灵敏）。
# 覆盖：默认状态（无会话只直通）、按键翻译/键入发言期间与之后自动回直通、蓝牙式采样率来回切换、直通被暂停/配置关闭/虚拟麦中途失效。
# 不覆盖（需真机）：真实 BlackHole 回采、会议软件里选的设备、真实蓝牙 HFP。
#
# 用法：bash scripts/closed-loop-test.sh [--out 目录] [--timeout 秒] [--help]
#   --out DIR     WAV/JSON 落盘目录（默认临时目录，脚本结束后打印路径；只含数值与环名，不入库）
#   --timeout N   cargo 整体超时（默认 240，上限 250）
# 退出码：0=全绿（含故障注入场景按预期变红）；1=有场景未按预期；2=用法错误/缺依赖；124=超时。
# 幂等：只写 --out 目录；cargo 默认 --offline。
set -euo pipefail
. "$(dirname "$0")/lib/common.sh"

OUT=""
TMO=240
while [ $# -gt 0 ]; do
  case "$1" in
    --help|-h) usage; exit 0 ;;
    --out) shift; OUT="${1:-}"; [ -n "$OUT" ] || usage_err "--out 需要目录" ;;
    --timeout)
      shift
      case "${1:-}" in ''|*[!0-9]*) usage_err "--timeout 需要正整数秒" ;; esac
      TMO="$1" ;;
    *) usage_err "未知参数：$1" ;;
  esac
  shift
done
[ "$TMO" -gt 250 ] && TMO=250

enter_root
# shellcheck disable=SC1091
[ -f "$HOME/.cargo/env" ] && . "$HOME/.cargo/env"
need_cmd cargo "先运行 bash scripts/bootstrap.sh，或 source ~/.cargo/env"
need_cmd jq "brew install jq，或先运行 bash scripts/bootstrap.sh"

if [ -z "$OUT" ]; then
  make_tmp_dir OUT
fi
mkdir -p "$OUT"
rm -f "$OUT"/*.json "$OUT"/*.wav

say "==> 跑闭环 e2e（输出：${OUT}，超时 ${TMO}s）"
set +e
PTT_LOOP_OUT="$OUT" with_timeout "$TMO" cargo test --offline -p ptt-app --test e2e_closed_loop -- --test-threads=1 >"$OUT/cargo.log" 2>&1
rc=$?
set -e
if [ "$rc" -eq 124 ]; then
  echo "失败：超时。下一步：加大 --timeout，或单独跑 cargo test -p ptt-app --test e2e_closed_loop 看卡在哪个场景。" >&2
  exit 124
fi

n=0
bad=0
for f in "$OUT"/*.json; do
  [ -e "$f" ] || break
  n=$((n + 1))
  scene=$(jq -r .scene "$f")
  failed=$(jq -r '.failed_stage // "无"' "$f")
  case "$scene" in
    fault_*)
      if [ "$failed" = "无" ]; then
        say "红×  ${scene}：注入了故障却没有变红（自测失灵！）"; bad=$((bad + 1))
      else
        say "绿✓  ${scene}：故障被抓到，出错环节 = $failed"
      fi ;;
    *)
      if [ "$failed" = "无" ]; then
        say "绿✓  ${scene}：五环全通过（峰值 $(jq -r '.peak_dbfs | floor' "$f") dBFS）"
      else
        say "红×  ${scene}：出错环节 = $failed"
        jq -r '.stages[] | select(.level=="red") | "       - " + .name + "：" + .detail' "$f"
        bad=$((bad + 1))
      fi ;;
  esac
done
[ "$n" -ge 1 ] || { echo "失败：没有产出任何场景结果。下一步：看 $OUT/cargo.log。" >&2; exit 1; }
if [ "$rc" -ne 0 ] && [ "$bad" -eq 0 ]; then
  echo "失败：cargo 测试失败但场景结论无红。下一步：看 $OUT/cargo.log。" >&2
  exit 1
fi
if [ "$bad" -ne 0 ]; then
  echo "结论：红（$bad 个场景未按预期）。WAV 与详情在 ${OUT}。" >&2
  exit 1
fi
say "结论：绿（$n 个场景全部符合预期；WAV 与详情在 ${OUT}）。真实 BlackHole/会议软件/蓝牙设备项需另做真机验证。"
