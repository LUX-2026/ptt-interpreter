#!/usr/bin/env bash
# 破坏性自检：诊断页「首译」口径必须是「草稿上屏」，不能悄悄放宽成「定稿到达」。
# 做法：先跑定向测试（应绿）→ 把 FIRST_TRANSLATED_STAGE 临时换成定稿阶段 → 同一测试必须变红 → 还原文件。
# 用法：bash scripts/check-diag-metrics.sh [--help]
# 退出码：0 = 自检有效（绿→红→还原）；1 = 测试没红/还原失败；2 = 用法错误。
set -euo pipefail
. "$(dirname "$0")/lib/common.sh"
for a in "$@"; do
  case "$a" in
    --help|-h) usage; exit 0 ;;
    *) usage_err "未知参数：$a" ;;
  esac
done
enter_root
FILE=apps/desktop/src-tauri/src/ipc_diag.rs
TEST='test(ipc_diag::tests::first_translated_uses_draft_not_final)'
[ -f "$FILE" ] || die "缺 ${FILE}（在仓库根运行）"

say "1/3 正向：草稿口径测试应为绿"
cargo nextest run -p ptt-app -E "$TEST" --no-fail-fast >/dev/null 2>&1 \
  || die "正向测试未通过——先修好测试，再谈破坏性自检"

BAK=".cache/check-diag-metrics.bak.rs"
mkdir -p .cache
cp "$FILE" "$BAK" || die "备份 $FILE 失败"
restore() {
  cp "$BAK" "$FILE" || return 1
  grep -q 'FIRST_TRANSLATED_STAGE: &str = "latency_speak_translated_draft_first"' "$FILE" || return 1
  rm -f "$BAK"
}
trap 'restore || echo "还原失败：备份在 ${BAK}，请手动 cp 回去" >&2' EXIT

say "2/3 破坏：首译改指定稿阶段（latency_speak_translated）"
# 只替换常量值，不动测试；若常量写法变了，这里会替换失败并明确报错。
perl -0pi -e 's/(FIRST_TRANSLATED_STAGE: &str = )"latency_speak_translated_draft_first"/$1"latency_speak_translated"/' "$FILE"
grep -q 'FIRST_TRANSLATED_STAGE: &str = "latency_speak_translated"' "$FILE" \
  || die "替换失败：常量写法已变，请更新本脚本（不得跳过破坏性自检）"

make_tmp_file RED
set +e
cargo nextest run -p ptt-app -E "$TEST" --no-fail-fast >"$RED" 2>&1
rc=$?
set -e
if [ "$rc" -eq 0 ]; then
  die "破坏性自检失效：首译换成定稿后测试仍然通过（口径被放宽）"
fi
# 必须真是断言失败：编译错/命令找不到（127）等也算「红」，那会自欺。
grep -q 'first_translated_uses_draft_not_final' "$RED" \
  && grep -qE 'FAIL|failures:' "$RED" \
  || die "测试没通过但不是断言失败（退出码 ${rc}）——先看 $RED 里的编译/运行错误，不得算自检通过"
say "3/3 已变红（断言失败，退出码 ${rc}），还原文件"
restore || die "还原失败：备份保留在 ${BAK}，请手动 cp 回去"
trap - EXIT
say "通过：首译口径 = 草稿上屏；改成定稿必红"
