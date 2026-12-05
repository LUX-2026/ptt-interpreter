#!/usr/bin/env bash
# 压缩 cargo test/clippy/build/check 输出以节省 token。
# 用法: cargo nextest run 2>&1 | bash scripts/filter-cargo-output.sh
# 保留: error/warning 块（到空行止）、failures 段整段、FAILED/panicked 行及其后 2 行、
#       `test result:` 汇总行、Finished（仅有问题时）。丢弃: Compiling/Running/ok 测试行等。
# 全部通过且无 warning: 只输出一行摘要。退出码: 检测到 error/FAILED 则 1，否则 0。
# 绕过: 命令前加 CARGO_NO_FILTER=1（自行处理），或不经本脚本直接 tail。
# 参数: 只接受 --help；stdin 是终端（忘了接管道）时直接提示退出 2，不卡住等输入。

set -u

case "${1:-}" in
  "") ;;
  --help|-h)
    sed -n '2,/^[^#]/p' "$0" | sed 's/^# \{0,1\}//'
    exit 0
    ;;
  *)
    echo "用法错误: 未知参数 $1（见 --help）" >&2
    exit 2
    ;;
esac

if [ -t 0 ]; then
  echo "用法错误: 请通过管道输入，例如 cargo nextest run 2>&1 | bash scripts/filter-cargo-output.sh" >&2
  exit 2
fi

awk '
function emit(s) { out[++n] = s }
{
  line = $0
  if (infail) {                       # failures 段整段保留，直到 test result
    if (line ~ /^test result:/) { infail = 0 } else { emit(line); next }
  }
  if (inblock) {                      # error/warning 块到空行止
    if (line ~ /^[[:space:]]*$/) { inblock = 0; emit("") } else { emit(line); next }
  }
  if (line ~ /^failures:[[:space:]]*$/) { infail = 1; bad = 1; emit(line); next }
  if (line ~ /^error(\[E[0-9]+\])?:/) { bad = 1; inblock = 1; emit(line); next }
  if (line ~ /^warning:/) {
    if (line ~ /generated [0-9]+ warning/ || line ~ /^warning: build failed/) { emit(line) }
    else { warned = 1; inblock = 1; emit(line) }
    next
  }
  if (line ~ /^test result:/) {
    emit(line); results++
    if (line ~ /FAILED/ || line ~ /[1-9][0-9]* failed/) bad = 1
    if (match(line, /[0-9]+ passed/)) passed += substr(line, RSTART, RLENGTH - 7)
    next
  }
  if (line ~ /FAILED|panicked|^thread .* panicked/) { bad = 1; emit(line); tail = 2; next }
  if (line ~ /^[[:space:]]*Finished/) { fin = line; next }
  if (line ~ /could not compile|aborting due to/) { bad = 1; emit(line); next }
  if (tail > 0) { tail--; if (line !~ /^[[:space:]]*$/) emit(line) }
}
END {
  if (!bad && fin == "" && results == 0) {   # 无 error/FAILED、无 test result、无 Finished：上游多半被杀
    for (i = 1; i <= n; i++) print out[i]
    print "上游异常退出，疑似超时/被终止，用 CARGO_NO_FILTER=1 重跑"
    exit 1
  }
  if (!bad && !warned) {
    printf "OK: %d test result line(s), %d passed, no errors/warnings. %s\n", results, passed, fin
    exit 0
  }
  for (i = 1; i <= n; i++) print out[i]
  if (fin != "") print fin
  exit bad ? 1 : 0
}'
