#!/usr/bin/env bash
# 用法: bash scripts/check-shell-var-encoding.sh [--help]
#
# 拦截 macOS 自带 bash 3.2 的一类 unbound variable：变量引用后紧邻多字节 UTF-8 字符
# （中文/全角标点，如逗号、括号、句号）时，bash 3.2 会把这些字节当成变量名的一部分，
# 于是“变量名+中文标点”被解析成一个不存在的变量，set -u 下直接报 unbound variable。
# 修法：一律写花括号形式。扫描 scripts/ 下所有 *.sh（含 scripts/lib/）。
# 只读、不联网、幂等。说明见 docs/pitfalls.md「脚本健壮性」。
# 退出码：0 无命中；1 有命中（输出 文件:行号:内容）；2 用法错误。
set -euo pipefail
. "$(dirname "$0")/lib/common.sh"
for a in "$@"; do
  case "$a" in
    --help|-h) usage; exit 0 ;;
    *) usage_err "未知参数：$a" ;;
  esac
done
enter_root
# LC_ALL=C + grep -E：macOS 的 BSD grep 不支持 -P；[^ -~] 表示“空格到波浪号之外的可打印 ASCII”
# 即多字节 UTF-8 的首字节；按字节比较，不受终端 locale 影响。不解析引号：单引号里的
# 字面写法也会被提示（改成花括号无害）。
PAT='\$[A-Za-z_][A-Za-z0-9_]*[^ -~]'
hits="$(LC_ALL=C grep -rnE --include='*.sh' "$PAT" scripts 2>/dev/null || true)"
if [ -n "$hits" ]; then
  printf '%s\n' "$hits" >&2
  say "失败：上面每行的变量引用后紧邻非 ASCII 字节，macOS bash 3.2 会把它并入变量名（set -u 下报 unbound variable）。"
  say "下一步：改成花括号形式 \${NAME}；说明见 docs/pitfalls.md「脚本健壮性」。"
  exit 1
fi
say "通过：scripts/ 下没有“变量引用紧邻非 ASCII 字节”的写法。"
