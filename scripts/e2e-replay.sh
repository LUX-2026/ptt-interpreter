#!/usr/bin/env bash
# 端到端回放验收（T-0047，无需真机）：fixtures 音频 + mock 平台 + 假 LLM + fake ASR/TTS，
# 跑“旁听→VAD→识别→翻译→字幕(→朗读)”与“发言→确认→合成→虚拟麦”两条链，断言事件序列与
# spec/state-machine.md 的业务闭环一致（含失败分支：翻译失败→仅原文待补并补译、暂停后迟到事件丢弃）。
#
# 用法：bash scripts/e2e-replay.sh [--gen] [--timeout 秒] [--help]
#   --gen        fixtures 缺失时自动运行 scripts/gen-fixtures.sh（需 eval 环境与 Kokoro 模型，较慢）
#   --timeout N  cargo test 的整体超时（默认 240，上限 250）
# 退出码：0=全部通过；1=fixtures 缺失或测试失败；2=参数错误；124=超时。
# 幂等：只读 fixtures、不写文件；cargo 一律 --offline。真实 ASR/TTS/tap/BlackHole 不在范围。
set -euo pipefail
. "$(dirname "$0")/lib/common.sh"

GEN=0
TMO=240
while [ $# -gt 0 ]; do
  case "$1" in
    --help|-h) usage; exit 0 ;;
    --gen) GEN=1 ;;
    --timeout)
      shift
      case "${1:-}" in ''|*[!0-9]*) usage_err "--timeout 需要正整数秒" ;; esac
      [ "$1" -ge 1 ] || usage_err "--timeout 需要 ≥1 的整数秒"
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

FIX=tests/fixtures/synthetic

# 1) fixtures：expected.json 与其登记的每个 wav 必须存在且非空
fixtures_missing() {
  [ -s "$FIX/expected.json" ] || { echo "缺 $FIX/expected.json"; return 1; }
  local f bad=0 n=0
  # 用 jq 递归取出所有 "file" 字符串字段（jq 为必备依赖，见上方 need_cmd）；先校验 JSON 有效性，避免管道里 jq 失败被吞掉
  jq empty "$FIX/expected.json" >/dev/null 2>&1 || { echo "$FIX/expected.json 不是有效 JSON"; return 1; }
  for f in $(jq -r '.. | objects | .file? | select(type == "string")' "$FIX/expected.json"); do
    n=$((n + 1))
    [ -s "$FIX/$f" ] || { echo "缺 $FIX/$f"; bad=1; }
  done
  # 防空过：expected.json 至少登记 1 条 "file"，否则视为 fixtures 异常
  [ "$n" -ge 1 ] || { echo "$FIX/expected.json 未登记任何 \"file\" 条目"; return 1; }
  [ "$bad" -eq 0 ]
}

echo "==> 检查 fixtures（${FIX}）"
if ! fixtures_missing; then
  if [ "$GEN" -eq 1 ]; then
    echo "==> 生成 fixtures（scripts/gen-fixtures.sh）"
    bash scripts/gen-fixtures.sh
    fixtures_missing || { echo "生成后 fixtures 仍不完整；查看 scripts/gen-fixtures.sh 输出。" >&2; exit 1; }
  else
    echo "失败：fixtures 缺失。下一步：bash scripts/gen-fixtures.sh（或加 --gen 重跑本脚本）。" >&2
    echo "      若 .cache/eval-venv 或 Kokoro 模型不存在，先 bash scripts/bootstrap.sh && bash scripts/fetch-models.sh。" >&2
    exit 1
  fi
fi
# 采样率与登记一致（需 eval venv；缺 venv 时跳过，Rust 测试内也会校验 wav 格式）
if [ -f .cache/eval-venv/bin/activate ]; then
  bash scripts/check-fixtures.sh || { echo "失败：fixtures 与 expected.json 不符。下一步：bash scripts/gen-fixtures.sh 重新生成。" >&2; exit 1; }
else
  echo "（跳过 check-fixtures.sh：无 .cache/eval-venv；仅做存在性检查）"
fi

# 2) 跑 e2e_replay_* 集成测试（apps/desktop/src-tauri/tests/e2e_replay.rs）
echo "==> cargo test --offline -p ptt-app --test e2e_replay（超时 ${TMO}s）"
set +e
with_timeout "$TMO" cargo test --offline -p ptt-app --test e2e_replay -- --test-threads=1
rc=$?
set -e
if [ "$rc" -ne 0 ]; then
  echo >&2
  if [ "$rc" -eq 124 ] || [ "$rc" -eq 142 ]; then
    echo "失败：超过 ${TMO}s 超时。下一步：加大 --timeout（≤250），或单跑某个测试定位挂住的链路。" >&2
    rc=124
  else
    echo "失败（退出码 ${rc}）。下一步怎么查：" >&2
    rc=1
  fi
  cat >&2 <<'EOF'
  1. 看上方 panic 信息：测试名 e2e_replay_listen_* 是旁听链路（core step 事件序列），e2e_replay_speak_* 是发言链路（speak::Actor 通知序列）；
     “日志缺 …/未按序出现”会打印实际序列，对照 spec/state-machine.md 与 tests/e2e/README.md。
  2. 单跑一个：cargo test --offline -p ptt-app --test e2e_replay <测试名> -- --nocapture
  3. 输出被 hook 过滤时加环境变量重跑：CARGO_NO_FILTER=1 bash scripts/e2e-replay.sh
  4. 编译失败/依赖缺失：确认 --offline 缓存可用（见 docs/pitfalls.md 的依赖与离线相关条目），不要联网升级依赖。
  5. fixtures 异常：bash scripts/gen-fixtures.sh && bash scripts/check-fixtures.sh
EOF
  exit "$rc"
fi
echo "e2e-replay: OK"
