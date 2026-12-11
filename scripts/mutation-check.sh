#!/usr/bin/env bash
# 变异自检：临时破坏一条真实接线/实现，断言对应用例必须变红——防"功能没接线、验证仍绿"。
# 为什么审计批次 7b：验证体系此前没有能力证明"断言是真的"；这里内置若干条跨层变异（装配/运行时/诊断），
#   每条都是"备份 → 唯一字符串精确替换（不唯一即 die）→ cargo nextest 跑对应过滤 → 期望非零；
#   仍绿 = FAIL（说明那条断言是假的）→ trap EXIT INT TERM 无条件 cp 还原 → 校验文件与备份一致"。
# 禁止使用 git stash / checkout -- / reset / restore / clean：只靠 cp 备份还原，绝不整仓回滚。
# 用法：bash scripts/mutation-check.sh [--list] [--help]
#   --list：只列出内置变异（编号/目标/期望变红的用例），不编译、不改文件。
# 耗时：每条变异都会重新编译 ptt-app 的测试，整轮数分钟。本脚本不接 check.sh；里程碑收工前跑一次
#   （说明见 tests/e2e/README.md）。
# 退出码：0 所有变异都被测试抓到；1 有变异没变红或脚本执行失败；2 用法错误。
set -uo pipefail
. "$(dirname "$0")/lib/common.sh"
LIST=0
for a in "$@"; do
  case "$a" in
    --help|-h) usage; exit 0 ;;
    --list) LIST=1 ;;
    *) usage_err "未知参数：$a" ;;
  esac
done
enter_root

# 每条变异：编号｜目标文件｜nextest 名称过滤（正则）｜说明
MUT_IDS="M1 M2"
M1_FILE="apps/desktop/src-tauri/src/composition/mic_wiring.rs"
M1_FILTER="e2e_wiring_passthrough_without_mic_permission_is_off_with_reason_and_does_not_hammer"
M1_DESC="mic_wiring：去掉开麦失败的 sink.failed 上报"
M2_FILE="apps/desktop/src-tauri/src/speak/mod.rs"
M2_FILTER="live_hung_synth_is_released_by_deadline_and_later_sentences_play_in_order"
M2_DESC="speak：删除 live 合成的 LIVE_TTS_DEADLINE 兜底分支"

if [ "$LIST" = 1 ]; then
  printf '%s\n' "内置变异（编号｜文件｜期望变红的用例）"
  printf '  %s ｜ %s ｜ %s\n    %s\n' M1 "$M1_FILE" "$M1_FILTER" "$M1_DESC"
  printf '  %s ｜ %s ｜ %s\n    %s\n' M2 "$M2_FILE" "$M2_FILTER" "$M2_DESC"
  exit 0
fi

need_cmd cargo "bash scripts/bootstrap.sh（安装 Rust）"
need_cmd cargo-nextest "cargo install cargo-nextest --locked"
need_cmd python3 "bash scripts/bootstrap.sh"
for f in "$M1_FILE" "$M2_FILE"; do [ -f "$f" ] || die "找不到变异目标文件 ${f}（在仓库根运行？）"; done

T=""
make_tmp_dir T
PENDING=""
BACKUP=""
restore_pending() {
  if [ -n "$PENDING" ] && [ -n "$BACKUP" ] && [ -f "$BACKUP" ]; then
    # 不用 cp -p：保留旧 mtime 会让 cargo 认为源码没变、继续用变异后的编译产物；还原后必须 touch。
    cp "$BACKUP" "$PENDING" && touch "$PENDING" || warn "还原失败：${PENDING}（备份在 ${BACKUP}，请手动 cp 回去）"
    PENDING=""; BACKUP=""
  fi
}
trap 'restore_pending' EXIT
trap 'restore_pending; exit 130' INT TERM

# 唯一字符串精确替换（内容从文件读，避免转义地狱）；不唯一即 die 并已还原。
apply_replace() {  # apply_replace 目标 旧片段文件 新片段文件
  python3 - "$1" "$2" "$3" <<'PY'
import sys
path, old_f, new_f = sys.argv[1:4]
s = open(path, encoding="utf-8").read()
old = open(old_f, encoding="utf-8").read()
new = open(new_f, encoding="utf-8").read()
n = s.count(old)
if n != 1:
    print(f"变异串在 {path} 出现 {n} 次（必须恰好 1 次）：拒绝改动", file=sys.stderr)
    sys.exit(1)
open(path, "w", encoding="utf-8").write(s.replace(old, new, 1))
PY
}

mutate_and_expect_red() {  # mutate_and_expect_red 编号 文件 过滤 旧片段文件 新片段文件 说明
  local id="$1" file="$2" filter="$3" oldf="$4" newf="$5" desc="$6"
  say "== ${id}：$desc"
  PENDING="$file"
  local bak="$T/$id.bak"
  BACKUP="$bak"
  cp -p "$file" "$bak" || die "${id}：备份 $file 失败"
  # 变异前该文件是否干净：干净就要求还原后 git diff --quiet；工作区本来就有本批未提交改动时改比 diff 摘要。
  local clean_before=0
  git diff --quiet -- "$file" 2>/dev/null && clean_before=1
  local diff_before
  diff_before="$(git diff -- "$file" 2>/dev/null | shasum | awk '{print $1}')"
  if ! apply_replace "$file" "$oldf" "$newf"; then
    restore_pending
    die "${id}：目标串不唯一（已还原），见上方说明"
  fi
  local out rc=0
  out="$(with_timeout 1800 cargo nextest run -p ptt-app -E "test(/$filter/)" --no-fail-fast 2>&1)" || rc=$?
  restore_pending
  if ! cmp -s "$bak" "$file"; then
    die "${id}：还原后 $file 与备份不一致（备份 ${bak}）"
  fi
  if [ "$clean_before" = 1 ]; then
    git diff --quiet -- "$file" || die "${id}：还原后 git diff 仍非空（${file}）"
  else
    diff_after="$(git diff -- "$file" 2>/dev/null | shasum | awk '{print $1}')"
    [ "$diff_after" = "$diff_before" ] || die "${id}：还原后该文件的未提交改动与变异前不一致（${file}）"
  fi
  case "$out" in
    *"could not compile"*|*"error[E"*)
      printf '%s\n' "$out" | tail -n 20 >&2
      die "${id}：变异导致编译错误，这条变异无效（不是测试抓到）"
      ;;
  esac
  if [ "$rc" = 0 ]; then
    printf '%s\n' "$out" | tail -n 15 >&2
    flunk "${id}：破坏「${file}」后对应用例仍然全绿——说明断言是假的（过滤：${filter}）"
    return 0
  fi
  say "   OK：$id 已变红（退出码 ${rc}）；$file 已还原"
  pass "$id"
  return 0
}

PASS=0; FAILN=0
pass() { PASS=$((PASS + 1)); return 0; }
flunk() { FAILN=$((FAILN + 1)); echo "FAIL $1" >&2; return 0; }

# ---- M1：开麦失败上报（装配层）——去掉 sink.failed，权限错误用例应红
cat > "$T/m1.old" <<'EOF'
                self.sink.failed(code, tag);
EOF
cat > "$T/m1.new" <<'EOF'
                // [mutation-check M1] 故意去掉开麦失败上报
EOF
mutate_and_expect_red M1 "$M1_FILE" "$M1_FILTER" "$T/m1.old" "$T/m1.new" "$M1_DESC"

# ---- M2：live 合成 deadline（运行时层）——删除 select 兜底分支，挂起句用例应红
cat > "$T/m2.old" <<'EOF'
                    () = tokio::time::sleep(LIVE_TTS_DEADLINE) => {
                        tracing::warn!(
                            target: "ptt::speak",
                            stage = "live_synth_deadline",
                            utt,
                            "synth deadline"
                        );
                        Err(SpeakError::Tts("live synth deadline".into()))
                    }
EOF
cat > "$T/m2.new" <<'EOF'
                    // [mutation-check M2] 故意删除 deadline 分支
EOF
mutate_and_expect_red M2 "$M2_FILE" "$M2_FILTER" "$T/m2.old" "$T/m2.new" "$M2_DESC"

echo
if [ "$FAILN" -ne 0 ]; then
  echo "mutation-check：通过 ${PASS}，失败 ${FAILN}。失败=破坏实现后用例仍绿，说明断言是假的；先补强断言再重跑。" >&2
  exit 1
fi
echo "mutation-check：${PASS} 条变异全部被测试抓到（断言是真的）"
