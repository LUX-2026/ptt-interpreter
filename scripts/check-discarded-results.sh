#!/usr/bin/env bash
# 静态守卫：测试与测试辅助代码里丢弃可失败返回值（`let _ = ...;`）必须写明理由。
# 为什么：`let _ = do_work();` 会把超时/错误当成功，测试依旧变绿——审计缺口"失败可被静默丢弃"。
# 扫描范围（PTT_DISCARDED_ROOT 可覆盖，供 --self-test 用）：
#   apps/desktop/src-tauri/tests/**/*.rs、crates/*/tests/**/*.rs（整份文件）；
#   apps/desktop/src-tauri/src/**/*.rs、crates/*/src/**/*.rs（仅含 #[cfg(test)] 的文件里的测试模块区间）。
# 判据：`let _ = ...;` 且同行/上一行没有 `// 允许丢弃：<理由>`（理由不得为空）→ 报红列 `文件:行:内容`。
#   删除返回值绑定（改成 assert/expect）比豁免更好；确属故意丢弃（清理临时文件、事件扇出、Drop 里不等结果等）
#   就在上一行写具名理由。
# 用法：bash scripts/check-discarded-results.sh [--self-test] [--help]
#   --self-test：临时目录造好/坏样本，断言好样本退出 0、坏样本退出 1（验证本守卫自身的判据没写反）。
# 退出码：0 通过；1 发现违规（逐条列 文件:行:内容）；2 用法错误。
set -euo pipefail
. "$(dirname "$0")/lib/common.sh"
SELF_TEST=0
for a in "$@"; do
  case "$a" in
    --help|-h) usage; exit 0 ;;
    --self-test) SELF_TEST=1 ;;
    *) usage_err "未知参数：$a" ;;
  esac
done
enter_root
ROOT="${PTT_DISCARDED_ROOT:-$PTT_ROOT}"

# 只在测试模块区间内找 `let _ =`，并跳过有豁免理由的行。WANT_REGION=1 时按 #[cfg(test)] 跟踪大括号深度。
AWK_SCAN='
function has_reason(s,  t) {
  t = s
  if (sub(/.*允许丢弃：/, "", t) == 0) return 0
  gsub(/[[:space:]]/, "", t)
  return length(t) > 0
}
{
  cur = $0
  if (want_region) {
    if (pending) { if (index(cur, "{")) { intest = 1; pending = 0; depth = 0 } else pending = 0 }
    if (cur ~ /#\[cfg\(test\)\]/) { if (index(cur, "{")) { intest = 1; depth = 0 } else pending = 1 }
  } else {
    intest = 1
  }
  if (intest && cur ~ /^[[:space:]]*let[[:space:]]+_[[:space:]]*=/) {
    if (!(has_reason(cur) || has_reason(prev))) print FILENAME ":" FNR ":" cur
  }
  if (want_region && intest) {
    x = cur; o = gsub(/\{/, "", x)
    x = cur; c = gsub(/\}/, "", x)
    depth += o - c
    if (depth <= 0) intest = 0
  }
  prev = cur
}
'

viol=""
scan_file() {  # scan_file 文件 want_region(0/1)
  local out
  out="$(awk -v want_region="$2" "$AWK_SCAN" "$1")" || true
  if [ -n "$out" ]; then viol="${viol}${out}
"; fi
  return 0
}
scan_root() {  # scan_root 根目录
  local r="$1" f
  viol=""
  if [ -d "$r/apps/desktop/src-tauri/tests" ]; then
    for f in $(find "$r/apps/desktop/src-tauri/tests" -name '*.rs' -type f 2>/dev/null || true); do scan_file "$f" 0; done
  fi
  for f in $(find "$r"/crates/*/tests -name '*.rs' -type f 2>/dev/null || true); do scan_file "$f" 0; done
  if [ -d "$r/apps/desktop/src-tauri/src" ]; then
    for f in $(find "$r/apps/desktop/src-tauri/src" -name '*.rs' -type f 2>/dev/null || true); do
      if grep -q '#\[cfg(test)\]' "$f" 2>/dev/null; then scan_file "$f" 1; fi
    done
  fi
  for f in $(find "$r"/crates/*/src -name '*.rs' -type f 2>/dev/null || true); do
    if grep -q '#\[cfg(test)\]' "$f" 2>/dev/null; then scan_file "$f" 1; fi
  done
  return 0
}

if [ "$SELF_TEST" = 1 ]; then
  make_tmp_dir ST
  mkdir -p "$ST/good/apps/desktop/src-tauri/tests" "$ST/good/crates/core/src" \
           "$ST/bad/apps/desktop/src-tauri/tests" "$ST/bad/crates/core/src"
  # 好样本：豁免理由在上一行（测试文件）
  printf '%s\n' '// 允许丢弃：清理临时文件失败不影响断言' 'let _ = std::fs::remove_file("/nonexistent");' > "$ST/good/apps/desktop/src-tauri/tests/a.rs"
  # 好样本：豁免理由在同行（src 测试模块）
  printf '%s\n' '#[cfg(test)]' 'mod tests {' '    #[test]' '    fn t() {' '        let _ = std::fs::remove_dir_all("/nonexistent"); // 允许丢弃：临时目录清理' '    }' '}' > "$ST/good/crates/core/src/b.rs"
  # 坏样本：测试文件里裸丢弃
  printf '%s\n' 'let _ = do_fallible_thing();' > "$ST/bad/apps/desktop/src-tauri/tests/a.rs"
  # 坏样本：src 测试模块里裸丢弃
  printf '%s\n' '#[cfg(test)]' 'mod tests {' '    #[test]' '    fn t() {' '        let _ = do_fallible_thing();' '    }' '}' > "$ST/bad/crates/core/src/b.rs"
  # 坏样本：空理由不算豁免；测试模块之外的生产代码不扫
  printf '%s\n' 'let _ = do_fallible_thing(); // 允许丢弃：' > "$ST/bad/apps/desktop/src-tauri/tests/c.rs"
  printf '%s\n' '#[cfg(test)]' 'mod tests { fn t() {} }' 'pub fn prod() {' '    let _ = do_fallible_thing();' '}' > "$ST/good/crates/core/src/c.rs"
  rc_good=0; ( PTT_DISCARDED_ROOT="$ST/good" ROOT="$ST/good" bash "$PTT_SELF" 2>/dev/null ) >/dev/null 2>&1 || rc_good=$?
  rc_bad=0; out_bad="$( PTT_DISCARDED_ROOT="$ST/bad" bash "$PTT_SELF" 2>&1 )" || rc_bad=$?
  ok=1
  [ "$rc_good" = 0 ] || { warn "自测失败：好样本应退出 0，实际 $rc_good"; ok=0; }
  [ "$rc_bad" = 1 ] || { warn "自测失败：坏样本应退出 1，实际 $rc_bad"; ok=0; }
  case "$out_bad" in *"a.rs:"*"do_fallible_thing"*) ;; *) warn "自测失败：坏样本没有被逐条列出"; ok=0 ;; esac
  case "$out_bad" in *"c.rs:"*) ;; *) ok=0; warn "自测失败：空理由（允许丢弃：）应被报红，不能当成豁免" ;; esac
  [ "$ok" = 1 ] && { say "check-discarded-results 自测通过（好样本 0 / 坏样本 1）"; exit 0; }
  die "check-discarded-results 自测失败：判据或豁免逻辑写反了"
fi

scan_root "$ROOT"
if [ -n "$viol" ]; then
  printf '%s' "$viol" | sed 's/^/FAIL: /' >&2
  n="$(printf '%s' "$viol" | grep -c . || true)"
  echo "失败：发现 ${n} 处丢弃可失败返回值且没有理由（文件:行:内容 见上）。" >&2
  echo "下一步：能断言就改成 assert/expect（或 match 后显式处理）；确属故意丢弃，在上一行写 // 允许丢弃：<理由>。" >&2
  exit 1
fi
say "check-discarded-results: OK（测试与测试辅助代码里没有无理由的 let _ =）"
